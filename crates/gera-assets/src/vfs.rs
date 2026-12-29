//! Layered virtual file system over `".gpk`" archives and an optional loose directory.

use std::path::{Path, PathBuf};

use crate::archive::{GpkArchive, MeshView};
use crate::error::AssetError;
use crate::format::AssetKind;

/// Where a resolved asset came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetOrigin {
    /// Loose file override (dev hot-reload).
    Loose(PathBuf),
    /// Mounted archive index (mount order) and its label.
    Archive { mount: usize, label: String },
    /// Изменение, применённое очередью hot-reload.
    HotReload { generation: u64 },
    /// Именованный .gpk-оверлей hot-reload.
    Overlay { label: String },
}

#[derive(Clone)]
struct Mount {
    label: String,
    priority: i32,
    order: usize,
    archive: std::sync::Arc<GpkArchive>,
}

/// Virtual file system mounting several `".gpk`" archives with priorities.
///
/// Resolution order: loose directory (if mounted and the file exists) first, then archives by
/// descending priority; equal priorities prefer the most recently mounted archive.
#[derive(Default, Clone)]
pub struct AssetVfs {
    mounts: Vec<Mount>,
    loose_dir: Option<PathBuf>,
    pub(crate) reload: crate::hot_reload::ReloadManager,
}

impl AssetVfs {
    pub(crate) fn loose_directory(&self) -> Option<&Path> {
        self.loose_dir.as_deref()
    }

    pub(crate) fn base_asset_kinds(&self) -> Vec<(String, AssetKind)> {
        let mut out = std::collections::BTreeMap::new();
        // Приоритет выше у элементов, записанных позже.
        for m in self.ordered_mounts().into_iter().rev() {
            for a in &m.archive.manifest().assets {
                out.insert(a.name.clone(), a.kind);
            }
        }
        out.into_iter().collect()
    }

    pub(crate) fn base_kind(&self, name: &str) -> Option<AssetKind> {
        let loose = self
            .reload
            .state
            .as_ref()
            .is_some_and(|h| matches!(h.lookup(name), crate::hot_reload::HotLookup::Frozen(_)));
        if loose {
            return None;
        }
        self.ordered_mounts()
            .into_iter()
            .find(|m| m.archive.contains(name))
            .and_then(|m| m.archive.kind_of(name))
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Mount an archive from a file.
    pub fn mount_file(
        &mut self,
        label: impl Into<String>,
        path: impl AsRef<Path>,
        priority: i32,
    ) -> Result<(), AssetError> {
        let archive = GpkArchive::from_file(path)?;
        self.mount_archive(label, archive, priority);
        Ok(())
    }

    /// Mount an already loaded archive.
    pub fn mount_archive(&mut self, label: impl Into<String>, archive: GpkArchive, priority: i32) {
        let order = self.mounts.len();
        self.mounts.push(Mount {
            label: label.into(),
            priority,
            order,
            archive: std::sync::Arc::new(archive),
        });
    }

    /// Mount a loose directory whose files override packed assets by name.
    ///
    /// A loose file is looked up as `"<dir>/<name>`" and, if the name contains `':'`, also as
    /// `"<dir>/<name with ':' replaced by '/'>`".
    pub fn mount_loose_dir(&mut self, dir: impl Into<PathBuf>) {
        self.loose_dir = Some(dir.into());
    }

    /// Number of mounted archives.
    pub fn mount_count(&self) -> usize {
        self.mounts.len()
    }

    fn ordered_mounts(&self) -> Vec<&Mount> {
        let mut v: Vec<&Mount> = self.mounts.iter().collect();
        v.sort_by(|a, b| b.priority.cmp(&a.priority).then(b.order.cmp(&a.order)));
        v
    }

    fn loose_path(&self, name: &str) -> Option<PathBuf> {
        let dir = self.loose_dir.as_ref()?;
        if name.contains("..") || name.starts_with('/') {
            return None;
        }
        let direct = dir.join(name);
        if direct.is_file() {
            return Some(direct);
        }
        if name.contains(':') {
            let nested = dir.join(name.replace(':', "/"));
            if nested.is_file() {
                return Some(nested);
            }
        }
        None
    }

    /// Origin that currently provides `name`, if any.
    pub fn origin(&self, name: &str) -> Option<AssetOrigin> {
        use crate::hot_reload::HotLookup;
        if let Some(h) = &self.reload.state {
            match h.lookup(name) {
                HotLookup::Override { bytes, .. } => {
                    return bytes.map(|_| AssetOrigin::HotReload {
                        generation: self.asset_generation(name),
                    });
                }
                HotLookup::Overlay { label, .. } => {
                    return Some(AssetOrigin::Overlay {
                        label: label.to_owned(),
                    });
                }
                HotLookup::Frozen(_) => {
                    let dir = self.loose_dir.clone().unwrap_or_default();
                    let direct = dir.join(name);
                    let path = if h.frozen_loose.contains_key(name) {
                        direct
                    } else {
                        dir.join(name.replace(':', "/"))
                    };
                    return Some(AssetOrigin::Loose(path));
                }
                HotLookup::Fallthrough => {}
            }
            return self
                .ordered_mounts()
                .into_iter()
                .find(|m| m.archive.contains(name))
                .map(|m| AssetOrigin::Archive {
                    mount: m.order,
                    label: m.label.clone(),
                });
        }
        if let Some(p) = self.loose_path(name) {
            return Some(AssetOrigin::Loose(p));
        }
        for m in self.ordered_mounts() {
            if m.archive.contains(name) {
                return Some(AssetOrigin::Archive {
                    mount: m.order,
                    label: m.label.clone(),
                });
            }
        }
        None
    }

    /// Raw bytes of an asset. Loose overrides are read from disk (owned copy); packed assets are
    /// returned as owned copies too, because the winning layer is chosen dynamically.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, AssetError> {
        use crate::hot_reload::HotLookup;
        if let Some(h) = &self.reload.state {
            match h.lookup(name) {
                HotLookup::Override { bytes, .. } => return Ok(bytes.map(|b| b.as_ref().clone())),
                HotLookup::Overlay { archive, .. } => {
                    return Ok(archive.raw(name).map(<[u8]>::to_vec));
                }
                HotLookup::Frozen(bytes) => return Ok(Some(bytes.as_ref().clone())),
                HotLookup::Fallthrough => {}
            }
            for m in self.ordered_mounts() {
                if let Some(bytes) = m.archive.raw(name) {
                    return Ok(Some(bytes.to_vec()));
                }
            }
            return Ok(None);
        }
        if let Some(p) = self.loose_path(name) {
            let bytes = std::fs::read(&p).map_err(|source| AssetError::Io { path: p, source })?;
            return Ok(Some(bytes));
        }
        for m in self.ordered_mounts() {
            if let Some(bytes) = m.archive.raw(name) {
                return Ok(Some(bytes.to_vec()));
            }
        }
        Ok(None)
    }

    /// Archive providing `name` (loose overrides are ignored), for zero-copy mesh views.
    pub fn archive_for(&self, name: &str) -> Option<&GpkArchive> {
        use crate::hot_reload::HotLookup;
        if let Some(h) = &self.reload.state {
            match h.lookup(name) {
                HotLookup::Override { .. } => return None,
                HotLookup::Overlay { archive, .. } => return Some(archive),
                HotLookup::Frozen(_) | HotLookup::Fallthrough => {}
            }
        }
        self.ordered_mounts()
            .into_iter()
            .find(|m| m.archive.contains(name))
            .map(|m| m.archive.as_ref())
    }

    /// Zero-copy mesh view from the highest-priority archive containing `name`.
    pub fn mesh_view(&self, name: &str) -> Option<MeshView<'_>> {
        self.archive_for(name)?.mesh_view(name)
    }

    /// Kind of a packed asset.
    pub fn kind_of(&self, name: &str) -> Option<AssetKind> {
        self.archive_for(name)?.kind_of(name)
    }

    /// Packed byte length of an asset (loose file size if overridden).
    pub fn byte_len(&self, name: &str) -> Option<usize> {
        use crate::hot_reload::HotLookup;
        if let Some(h) = &self.reload.state {
            return match h.lookup(name) {
                HotLookup::Override { bytes, .. } => bytes.map(|b| b.len()),
                HotLookup::Overlay { archive, .. } => archive.raw(name).map(<[u8]>::len),
                HotLookup::Frozen(bytes) => Some(bytes.len()),
                HotLookup::Fallthrough => self.archive_for(name)?.raw(name).map(<[u8]>::len),
            };
        }
        if let Some(p) = self.loose_path(name) {
            return std::fs::metadata(p).ok().map(|m| m.len() as usize);
        }
        self.archive_for(name)?.raw(name).map(<[u8]>::len)
    }
}
