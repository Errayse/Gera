//! Zero-copy reader for `".gpk`" v1 archives.

use std::collections::BTreeMap;
use std::path::Path;

use gera_render::{Meshlet, PbrVertex};
use gera_schema::SceneSpec;
use serde::Serialize;

use crate::buffer::{AlignedBuffer, GPK_ALIGNMENT};
use crate::error::AssetError;
use crate::format::{
    AssetId, AssetKind, GPK_MAGIC, GPK_SHA_OFFSET, GPK_VERSION, GpkHeader, GpkTocEntry,
    content_digest,
};
use crate::manifest::PackManifest;

/// Lookup key: asset id or asset name.
#[derive(Debug, Clone, Copy)]
pub enum AssetRef<'a> {
    Id(AssetId),
    Name(&'a str),
}

impl<'a> From<&'a str> for AssetRef<'a> {
    fn from(name: &'a str) -> Self {
        Self::Name(name)
    }
}

impl From<AssetId> for AssetRef<'_> {
    fn from(id: AssetId) -> Self {
        Self::Id(id)
    }
}

impl From<u64> for AssetRef<'_> {
    fn from(id: u64) -> Self {
        Self::Id(AssetId(id))
    }
}

/// Zero-copy view of a baked mesh inside the archive buffer.
#[derive(Debug, Clone, Copy)]
pub struct MeshView<'a> {
    pub name: &'a str,
    pub asset_id: AssetId,
    pub vertices: &'a [PbrVertex],
    pub indices: &'a [u32],
    pub meshlets: &'a [Meshlet],
    pub meshlet_vertices: &'a [u32],
    pub meshlet_triangles: &'a [u8],
    pub bounding_sphere: [f32; 4],
}

/// Loaded and validated `".gpk`" archive owning a 64-byte aligned buffer.
#[derive(Debug, Clone)]
pub struct GpkArchive {
    buffer: AlignedBuffer,
    header: GpkHeader,
    toc: Vec<GpkTocEntry>,
    manifest: PackManifest,
    by_id: BTreeMap<u64, usize>,
    by_name: BTreeMap<String, usize>,
}

fn to_usize(v: u64, what: &'static str) -> Result<usize, AssetError> {
    usize::try_from(v).map_err(|_| AssetError::OutOfBounds {
        what,
        offset: v,
        len: 0,
    })
}

fn check_aligned(offset: u64, what: &'static str) -> Result<(), AssetError> {
    if !(offset as usize).is_multiple_of(GPK_ALIGNMENT) {
        return Err(AssetError::Misaligned {
            what,
            offset,
            align: GPK_ALIGNMENT as u64,
        });
    }
    Ok(())
}

impl GpkArchive {
    /// Read and validate a `".gpk`" file.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, AssetError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(|source| AssetError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_bytes(&bytes)
    }

    /// Validate `bytes` (copied once into a 64-byte aligned buffer) and parse header, TOC and manifest.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, AssetError> {
        if bytes.len() < std::mem::size_of::<GpkHeader>() {
            return Err(AssetError::TooSmall(bytes.len()));
        }
        let buffer = AlignedBuffer::from_bytes(bytes);
        let header: GpkHeader = buffer.cast_one(0)?;
        if header.magic != GPK_MAGIC {
            return Err(AssetError::BadMagic);
        }
        if header.version != GPK_VERSION {
            return Err(AssetError::UnsupportedVersion(header.version));
        }
        if header.payload_len != bytes.len() as u64 {
            return Err(AssetError::Corrupt(format!(
                "payload_len {} != file length {}",
                header.payload_len,
                bytes.len()
            )));
        }
        let stored = header.content_sha256;
        let computed = content_digest(buffer.as_bytes());
        if stored != computed {
            return Err(AssetError::Integrity {
                stored: gera_sculta::sha256::hex(&stored),
                computed: gera_sculta::sha256::hex(&computed),
            });
        }

        check_aligned(header.toc_offset, "toc")?;
        check_aligned(header.manifest_offset, "manifest")?;
        let toc_offset = to_usize(header.toc_offset, "toc offset")?;
        let count = header.entry_count as usize;
        let toc: Vec<GpkTocEntry> = buffer.cast_slice::<GpkTocEntry>(toc_offset, count)?.to_vec();
        let manifest_offset = to_usize(header.manifest_offset, "manifest offset")?;
        let manifest_len = to_usize(header.manifest_len, "manifest len")?;
        let manifest_bytes = buffer.range(manifest_offset, manifest_len)?;
        let manifest: PackManifest = serde_json::from_slice(manifest_bytes)
            .map_err(|e| AssetError::Manifest(e.to_string()))?;
        if manifest.assets.len() != toc.len() {
            return Err(AssetError::Corrupt(format!(
                "manifest lists {} assets but toc has {}",
                manifest.assets.len(),
                toc.len()
            )));
        }

        let mut by_id = BTreeMap::new();
        let mut by_name = BTreeMap::new();
        for (i, (entry, asset)) in toc.iter().zip(manifest.assets.iter()).enumerate() {
            if entry.asset_id != asset.asset_id.0 {
                return Err(AssetError::Corrupt(format!(
                    "toc/manifest id mismatch for '{}'",
                    asset.name
                )));
            }
            if AssetKind::from_u32(entry.kind) != Some(asset.kind) {
                return Err(AssetError::Corrupt(format!(
                    "toc/manifest kind mismatch for '{}'",
                    asset.name
                )));
            }
            Self::validate_entry(&buffer, entry, asset.kind)?;
            by_id.insert(entry.asset_id, i);
            by_name.insert(asset.name.clone(), i);
        }
        let _ = GPK_SHA_OFFSET;
        Ok(Self {
            buffer,
            header,
            toc,
            manifest,
            by_id,
            by_name,
        })
    }

    fn validate_entry(
        buffer: &AlignedBuffer,
        e: &GpkTocEntry,
        kind: AssetKind,
    ) -> Result<(), AssetError> {
        let sections = [
            ("data", e.data_offset, e.data_len),
            ("vertices", e.vertex_offset, e.vertex_bytes),
            ("indices", e.index_offset, e.index_bytes),
            ("meshlets", e.meshlet_offset, e.meshlet_bytes),
            (
                "meshlet_vertices",
                e.meshlet_vertex_offset,
                e.meshlet_vertex_bytes,
            ),
            (
                "meshlet_triangles",
                e.meshlet_triangle_offset,
                e.meshlet_triangle_bytes,
            ),
        ];
        for (what, off, len) in sections {
            check_aligned(off, what)?;
            buffer.range(to_usize(off, what)?, to_usize(len, what)?)?;
        }
        if kind == AssetKind::Mesh {
            let vs = std::mem::size_of::<PbrVertex>() as u64;
            let ms = std::mem::size_of::<Meshlet>() as u64;
            if e.vertex_bytes != u64::from(e.vertex_count) * vs {
                return Err(AssetError::Corrupt("vertex_bytes mismatch".to_owned()));
            }
            if e.index_bytes != u64::from(e.index_count) * 4 {
                return Err(AssetError::Corrupt("index_bytes mismatch".to_owned()));
            }
            if e.meshlet_bytes != u64::from(e.meshlet_count) * ms {
                return Err(AssetError::Corrupt("meshlet_bytes mismatch".to_owned()));
            }
            if !e.meshlet_vertex_bytes.is_multiple_of(4) {
                return Err(AssetError::Corrupt("meshlet_vertex_bytes mismatch".to_owned()));
            }
            let vertices = buffer.cast_slice::<PbrVertex>(
                to_usize(e.vertex_offset, "vertices")?,
                e.vertex_count as usize,
            )?;
            let indices = buffer.cast_slice::<u32>(
                to_usize(e.index_offset, "indices")?,
                e.index_count as usize,
            )?;
            if indices.iter().any(|&i| i as usize >= vertices.len()) {
                return Err(AssetError::Corrupt("index out of vertex range".to_owned()));
            }
        }
        Ok(())
    }

    /// Parsed header.
    pub fn header(&self) -> &GpkHeader {
        &self.header
    }

    /// Table of contents.
    pub fn toc(&self) -> &[GpkTocEntry] {
        &self.toc
    }

    /// Embedded manifest.
    pub fn manifest(&self) -> &PackManifest {
        &self.manifest
    }

    /// Backing aligned buffer.
    pub fn buffer(&self) -> &AlignedBuffer {
        &self.buffer
    }

    /// Raw archive bytes.
    pub fn as_bytes(&self) -> &[u8] {
        self.buffer.as_bytes()
    }

    /// Hex SHA-256 stored in the header.
    pub fn content_sha256_hex(&self) -> String {
        gera_sculta::sha256::hex(&self.header.content_sha256)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.toc.len()
    }

    pub fn is_empty(&self) -> bool {
        self.toc.is_empty()
    }

    /// Recompute and compare the content SHA-256.
    pub fn verify_integrity(&self) -> bool {
        content_digest(self.buffer.as_bytes()) == self.header.content_sha256
    }

    fn index_of(&self, key: AssetRef<'_>) -> Option<usize> {
        match key {
            AssetRef::Id(id) => self.by_id.get(&id.0).copied(),
            AssetRef::Name(name) => self.by_name.get(name).copied(),
        }
    }

    /// Name of an asset by id.
    pub fn name_of(&self, id: AssetId) -> Option<&str> {
        let i = *self.by_id.get(&id.0)?;
        self.manifest.assets.get(i).map(|a| a.name.as_str())
    }

    /// Kind of an asset.
    pub fn kind_of<'a>(&self, key: impl Into<AssetRef<'a>>) -> Option<AssetKind> {
        let i = self.index_of(key.into())?;
        self.manifest.assets.get(i).map(|a| a.kind)
    }

    /// Whether the archive contains the asset.
    pub fn contains<'a>(&self, key: impl Into<AssetRef<'a>>) -> bool {
        self.index_of(key.into()).is_some()
    }

    /// Raw payload bytes of an asset (zero-copy). For meshes this is the vertex section.
    pub fn raw<'a>(&self, key: impl Into<AssetRef<'a>>) -> Option<&[u8]> {
        let i = self.index_of(key.into())?;
        let e = self.toc.get(i)?;
        self.buffer
            .range(e.data_offset as usize, e.data_len as usize)
            .ok()
    }

    /// Zero-copy mesh view. Returns `None` if the asset is missing or not a mesh.
    pub fn mesh_view<'a>(&self, key: impl Into<AssetRef<'a>>) -> Option<MeshView<'_>> {
        let i = self.index_of(key.into())?;
        let e = self.toc.get(i)?;
        let meta = self.manifest.assets.get(i)?;
        if meta.kind != AssetKind::Mesh {
            return None;
        }
        let vertices = self
            .buffer
            .cast_slice::<PbrVertex>(e.vertex_offset as usize, e.vertex_count as usize)
            .ok()?;
        let indices = self
            .buffer
            .cast_slice::<u32>(e.index_offset as usize, e.index_count as usize)
            .ok()?;
        let meshlets = self
            .buffer
            .cast_slice::<Meshlet>(e.meshlet_offset as usize, e.meshlet_count as usize)
            .ok()?;
        let meshlet_vertices = self
            .buffer
            .cast_slice::<u32>(
                e.meshlet_vertex_offset as usize,
                (e.meshlet_vertex_bytes / 4) as usize,
            )
            .ok()?;
        let meshlet_triangles = self
            .buffer
            .range(
                e.meshlet_triangle_offset as usize,
                e.meshlet_triangle_bytes as usize,
            )
            .ok()?;
        Some(MeshView {
            name: meta.name.as_str(),
            asset_id: meta.asset_id,
            vertices,
            indices,
            meshlets,
            meshlet_vertices,
            meshlet_triangles,
            bounding_sphere: e.bounding_sphere,
        })
    }

    /// Names of all mesh assets, in TOC order.
    pub fn mesh_names(&self) -> Vec<&str> {
        self.manifest
            .assets
            .iter()
            .filter(|a| a.kind == AssetKind::Mesh)
            .map(|a| a.name.as_str())
            .collect()
    }

    /// Decode the baked canonical scene JSON.
    pub fn scene_spec(&self) -> Result<SceneSpec, AssetError> {
        let name = format!("scene:{}", self.manifest.scene.name);
        let bytes = self
            .raw(name.as_str())
            .or_else(|| {
                let i = self
                    .manifest
                    .assets
                    .iter()
                    .position(|a| a.kind == AssetKind::Scene)?;
                let e = self.toc.get(i)?;
                self.buffer
                    .range(e.data_offset as usize, e.data_len as usize)
                    .ok()
            })
            .ok_or_else(|| AssetError::Corrupt("archive has no scene asset".to_owned()))?;
        serde_json::from_slice(bytes).map_err(|e| AssetError::Scene(e.to_string()))
    }

    /// JSON inspection report: manifest plus integrity and layout metrics.
    pub fn inspect_report(&self) -> InspectReport {
        InspectReport {
            format: "gpk".to_owned(),
            version: self.header.version,
            bytes: self.buffer.len(),
            sha256: self.content_sha256_hex(),
            integrity_ok: self.verify_integrity(),
            entries: self.toc.len(),
            aligned_64: self.buffer.is_aligned(),
            manifest: self.manifest.clone(),
        }
    }
}

/// Report returned by [`GpkArchive::inspect_report`].
#[derive(Debug, Clone, Serialize)]
pub struct InspectReport {
    pub format: String,
    pub version: u32,
    pub bytes: usize,
    pub sha256: String,
    pub integrity_ok: bool,
    pub entries: usize,
    pub aligned_64: bool,
    pub manifest: PackManifest,
}
