//! Версионирование ассетов и транзакционный hot-reload на границе фиксированного тика.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::archive::GpkArchive;
use crate::error::AssetError;
use crate::format::{AssetKind, fnv1a64, sha256_hex};
use crate::vfs::AssetVfs;

/// Тип загружаемого ассета.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadKind {
    Scene,
    Ui,
    Script,
    Raw,
}

impl ReloadKind {
    pub fn infer(name: &str) -> Self {
        if name.ends_with(".ui.json") || name.ends_with(".ui.ron") {
            Self::Ui
        } else if name.ends_with(".script.json") {
            Self::Script
        } else if name.ends_with(".scene.json")
            || name.ends_with(".scene.ron")
            || name == "scene.json"
            || name.ends_with("/scene.json")
            || name == "scene:main"
        {
            Self::Scene
        } else {
            Self::Raw
        }
    }

    pub fn from_asset_kind(kind: AssetKind, name: &str) -> Self {
        match kind {
            AssetKind::Scene => Self::Scene,
            _ => Self::infer(name),
        }
    }
}

/// Одна операция изменения VFS.
#[derive(Debug, Clone)]
pub enum ReloadChange {
    Set {
        name: String,
        kind: ReloadKind,
        bytes: Vec<u8>,
    },
    /// Скрыть ассет полностью.
    Delete {
        name: String,
    },
    /// Убрать индивидуальную замену и вернуть значение нижних слоёв.
    Reset {
        name: String,
    },
    /// Смонтировать или заменить именованный .gpk-оверлей.
    SetOverlay {
        label: String,
        bytes: Vec<u8>,
    },
    RemoveOverlay {
        label: String,
    },
}

/// Транзакция: либо применяются все операции, либо ни одна.
#[derive(Debug, Clone)]
pub struct ReloadTransaction {
    pub tick: u64,
    /// Порядок внутри одного тика; меньшие значения применяются раньше.
    pub order: u64,
    pub label: String,
    pub expected_generations: BTreeMap<String, u64>,
    pub changes: Vec<ReloadChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetChange {
    pub name: String,
    pub kind: ReloadKind,
    pub old_generation: u64,
    pub new_generation: u64,
    pub old_sha256: Option<String>,
    pub new_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReloadStatus {
    Applied,
    Unchanged,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReloadRecord {
    pub index: u64,
    pub scheduled_tick: u64,
    pub applied_tick: u64,
    pub order: u64,
    pub label: String,
    pub status: ReloadStatus,
    pub generation: u64,
    pub changes: Vec<AssetChange>,
    pub error: Option<String>,
    pub reload_hash: String,
}

#[derive(Debug, Clone)]
pub struct AssetVersion {
    pub generation: u64,
    pub tick: u64,
    pub kind: ReloadKind,
    pub sha256: Option<String>,
    pub bytes: Option<Arc<Vec<u8>>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetVersionInfo {
    pub name: String,
    pub generation: u64,
    pub tick: u64,
    pub kind: ReloadKind,
    pub sha256: Option<String>,
    pub byte_len: usize,
    pub retained_versions: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Override {
    pub bytes: Option<Arc<Vec<u8>>>,
    pub kind: ReloadKind,
    pub revision: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Overlay {
    pub archive: Arc<GpkArchive>,
    pub revision: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct Watch {
    pub name: String,
    pub path: PathBuf,
    pub kind: ReloadKind,
    pub overlay: bool,
    pub observed: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct HotState {
    pub revision: u64,
    pub generation: u64,
    pub overrides: BTreeMap<String, Override>,
    pub overlays: BTreeMap<String, Overlay>,
    pub frozen_loose: BTreeMap<String, Arc<Vec<u8>>>,
    pub history: BTreeMap<String, Vec<AssetVersion>>,
}

impl Default for HotState {
    fn default() -> Self {
        Self {
            revision: 0,
            generation: 1,
            overrides: BTreeMap::new(),
            overlays: BTreeMap::new(),
            frozen_loose: BTreeMap::new(),
            history: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
struct Queued {
    tx: ReloadTransaction,
    sequence: u64,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ReloadManager {
    pub state: Option<HotState>,
    queue: Vec<Queued>,
    sequence: u64,
    last_tick: Option<u64>,
    journal: Vec<ReloadRecord>,
    watches: BTreeMap<String, Watch>,
    recorded: Option<Arc<Vec<Arc<ReloadTransaction>>>>,
}

pub(crate) enum HotLookup<'a> {
    Override {
        bytes: Option<&'a Arc<Vec<u8>>>,
        kind: ReloadKind,
    },
    Overlay {
        label: &'a str,
        archive: &'a GpkArchive,
    },
    Frozen(&'a Arc<Vec<u8>>),
    Fallthrough,
}

impl HotState {
    pub fn lookup(&self, name: &str) -> HotLookup<'_> {
        let ov = self.overrides.get(name);
        let mut best: Option<(&str, &Overlay)> = None;
        for (label, o) in &self.overlays {
            if o.archive.contains(name) && best.is_none_or(|(_, b)| o.revision > b.revision) {
                best = Some((label.as_str(), o));
            }
        }
        if let Some(o) = ov
            && best.is_none_or(|(_, b)| o.revision > b.revision) {
                return HotLookup::Override {
                    bytes: o.bytes.as_ref(),
                    kind: o.kind,
                };
            }
        if let Some((label, o)) = best {
            return HotLookup::Overlay {
                label,
                archive: &o.archive,
            };
        }
        if let Some(b) = self.frozen_loose.get(name) {
            return HotLookup::Frozen(b);
        }
        if name.contains(':')
            && let Some(b) = self.frozen_loose.get(&name.replace(':', "/")) {
                return HotLookup::Frozen(b);
            }
        HotLookup::Fallthrough
    }
}

fn reload_err(s: impl Into<String>) -> AssetError {
    AssetError::Reload(s.into())
}

/// Проверить относительное имя виртуального ассета.
pub fn valid_asset_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && !name.starts_with('\\')
        && !name.contains('\0')
        && !name.split(['/', '\\']).any(|p| p == "..")
}

/// Разобрать и проверить сцену JSON или RON.
pub fn parse_reload_scene(name: &str, bytes: &[u8]) -> Result<gera_schema::SceneSpec, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{name}: не UTF-8: {e}"))?;
    let format = if name.ends_with(".ron") {
        gera_schema::Format::Ron
    } else {
        gera_schema::Format::Json
    };
    let scene = gera_schema::load_scene_str(text, format).map_err(|e| format!("{name}: {e}"))?;
    let report = gera_schema::validate_scene(&scene);
    if !report.valid {
        let details: Vec<String> = report
            .diagnostics
            .iter()
            .filter(|d| d.severity == gera_schema::Severity::Error)
            .map(|d| format!("{}: {}", d.path, d.message))
            .collect();
        return Err(format!(
            "{name}: некорректная сцена: {}",
            details.join("; ")
        ));
    }
    Ok(scene)
}

fn scan_dir(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, Arc<Vec<u8>>>,
) -> Result<(), AssetError> {
    let entries = std::fs::read_dir(dir).map_err(|source| AssetError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    let mut paths = Vec::new();
    for e in entries {
        let e = e.map_err(|source| AssetError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        paths.push(e.path());
    }
    paths.sort();
    for p in paths {
        let ft = std::fs::symlink_metadata(&p)
            .map_err(|source| AssetError::Io {
                path: p.clone(),
                source,
            })?
            .file_type();
        if ft.is_dir() {
            scan_dir(root, &p, out)?;
        } else if p.is_file()
            && let Ok(rel) = p.strip_prefix(root) {
                let name = rel.to_string_lossy().replace('\\', "/");
                let bytes = std::fs::read(&p).map_err(|source| AssetError::Io {
                    path: p.clone(),
                    source,
                })?;
                out.insert(name, Arc::new(bytes));
            }
    }
    Ok(())
}

const HISTORY_LIMIT: usize = 8;

impl AssetVfs {
    fn all_known_names(&self) -> BTreeSet<String> {
        let mut names: BTreeSet<String> = self
            .base_asset_kinds()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        if let Some(h) = &self.reload.state {
            names.extend(h.overrides.keys().cloned());
            names.extend(h.frozen_loose.keys().cloned());
            names.extend(h.history.keys().cloned());
            for o in h.overlays.values() {
                names.extend(o.archive.manifest().assets.iter().map(|a| a.name.clone()));
            }
        }
        names
    }

    fn resolved_version(&self, name: &str) -> Result<(Option<Vec<u8>>, ReloadKind), AssetError> {
        let bytes = self.read(name)?;
        let mut kind = self.base_kind(name).map_or_else(
            || ReloadKind::infer(name),
            |k| ReloadKind::from_asset_kind(k, name),
        );
        if let Some(h) = &self.reload.state {
            match h.lookup(name) {
                HotLookup::Override { kind: k, .. } => kind = k,
                HotLookup::Overlay { archive, .. } => {
                    if let Some(k) = archive.kind_of(name) {
                        kind = ReloadKind::from_asset_kind(k, name);
                    }
                }
                HotLookup::Frozen(_) => kind = ReloadKind::infer(name),
                HotLookup::Fallthrough => {}
            }
        }
        Ok((bytes, kind))
    }

    /// Включить версионирование и зафиксировать текущий снимок loose-файлов.
    pub fn enable_hot_reload(&mut self) -> Result<(), AssetError> {
        if self.reload.state.is_some() {
            return Ok(());
        }
        let mut h = HotState::default();
        if let Some(dir) = self.loose_directory()
            && dir.is_dir() {
                scan_dir(dir, dir, &mut h.frozen_loose)?;
            }
        self.reload.state = Some(h);
        let names = self.all_known_names();
        for name in names {
            let (bytes, kind) = self.resolved_version(&name)?;
            if let Some(bytes) = bytes {
                let sha = sha256_hex(&bytes);
                if let Some(h) = &mut self.reload.state {
                    h.history.insert(
                        name,
                        vec![AssetVersion {
                            generation: 1,
                            tick: 0,
                            kind,
                            sha256: Some(sha),
                            bytes: Some(Arc::new(bytes)),
                        }],
                    );
                }
            }
        }
        Ok(())
    }

    pub fn hot_reload_enabled(&self) -> bool {
        self.reload.state.is_some()
    }

    /// Общая генерация VFS (0 до включения hot-reload, начальная — 1).
    pub fn generation(&self) -> u64 {
        self.reload.state.as_ref().map_or(0, |h| h.generation)
    }

    /// Генерация конкретного ассета; 0 если ассет неизвестен.
    pub fn asset_generation(&self, name: &str) -> u64 {
        self.asset_history(name).last().map_or(0, |v| v.generation)
    }

    /// Сохранённые версии ассета, включая удалённые (tombstone).
    pub fn asset_history(&self, name: &str) -> &[AssetVersion] {
        self.reload
            .state
            .as_ref()
            .and_then(|h| h.history.get(name))
            .map_or(&[], Vec::as_slice)
    }

    pub fn reload_kind(&self, name: &str) -> Result<ReloadKind, AssetError> {
        self.resolved_version(name).map(|(_, k)| k)
    }

    pub fn versioned_assets(&self) -> Vec<AssetVersionInfo> {
        let Some(h) = &self.reload.state else {
            return Vec::new();
        };
        h.history
            .iter()
            .filter_map(|(name, versions)| {
                versions.last().map(|v| AssetVersionInfo {
                    name: name.clone(),
                    generation: v.generation,
                    tick: v.tick,
                    kind: v.kind,
                    sha256: v.sha256.clone(),
                    byte_len: v.bytes.as_ref().map_or(0, |b| b.len()),
                    retained_versions: versions.len(),
                })
            })
            .collect()
    }

    /// Поставить транзакцию в очередь. Содержимое фиксируется в момент постановки.
    pub fn queue_transaction(&mut self, tx: ReloadTransaction) -> Result<u64, AssetError> {
        self.enable_hot_reload()?;
        if let Some(last) = self.reload.last_tick
            && tx.tick <= last {
                return Err(reload_err(format!(
                    "тик {} уже прошёл границу применения (последний тик {last})",
                    tx.tick
                )));
            }
        if tx.changes.is_empty() {
            return Err(reload_err("пустая транзакция hot-reload"));
        }
        for c in &tx.changes {
            match c {
                ReloadChange::Set { name, .. }
                | ReloadChange::Delete { name }
                | ReloadChange::Reset { name } => {
                    if !valid_asset_name(name) {
                        return Err(reload_err(format!("недопустимое имя ассета '{name}'")));
                    }
                }
                ReloadChange::SetOverlay { label, .. } | ReloadChange::RemoveOverlay { label } => {
                    if label.is_empty() {
                        return Err(reload_err("пустая метка .gpk-оверлея"));
                    }
                }
            }
        }
        self.reload.sequence += 1;
        let sequence = self.reload.sequence;
        if let Some(rec) = &mut self.reload.recorded {
            Arc::make_mut(rec).push(Arc::new(tx.clone()));
        }
        self.reload.queue.push(Queued { tx, sequence });
        Ok(sequence)
    }

    pub fn queue_reload(
        &mut self,
        tick: u64,
        label: impl Into<String>,
        change: ReloadChange,
    ) -> Result<u64, AssetError> {
        let order = self.reload.sequence + 1;
        self.queue_transaction(ReloadTransaction {
            tick,
            order,
            label: label.into(),
            expected_generations: BTreeMap::new(),
            changes: vec![change],
        })
    }

    pub fn pending_reloads(&self) -> usize {
        self.reload.queue.len()
    }

    pub fn reload_journal(&self) -> &[ReloadRecord] {
        &self.reload.journal
    }

    /// Цепочечный хэш журнала применённых и отклонённых транзакций.
    pub fn reload_hash(&self) -> String {
        self.reload
            .journal
            .last()
            .map(|r| r.reload_hash.clone())
            .unwrap_or_else(|| format!("{:016x}", fnv1a64(b"gera-reload-v1")))
    }

    /// Хэш текущего содержимого всех версионированных ассетов, не зависящий от истории.
    pub fn content_hash(&self) -> String {
        let mut data = Vec::new();
        for a in self.versioned_assets() {
            if let Some(sha) = a.sha256 {
                data.extend_from_slice(&(a.name.len() as u64).to_le_bytes());
                data.extend_from_slice(a.name.as_bytes());
                data.extend_from_slice(sha.as_bytes());
            }
        }
        format!("{:016x}", fnv1a64(&data))
    }

    /// Отслеживать файл. Если overlay=true, файл является .gpk, а name — меткой оверлея.
    pub fn watch_asset(
        &mut self,
        name: impl Into<String>,
        path: impl Into<PathBuf>,
        kind: ReloadKind,
        overlay: bool,
    ) -> Result<(), AssetError> {
        self.enable_hot_reload()?;
        let name = name.into();
        if !valid_asset_name(&name) {
            return Err(reload_err(format!("недопустимое имя ассета '{name}'")));
        }
        let path = path.into();
        let observed = read_optional(&path)?.map(|b| sha256_hex(&b));
        let key = format!("{}:{name}", if overlay { "overlay" } else { "asset" });
        self.reload.watches.insert(
            key,
            Watch {
                name,
                path,
                kind,
                overlay,
                observed,
            },
        );
        Ok(())
    }

    /// Опросить наблюдаемые файлы в лексикографическом порядке и поставить изменения в очередь.
    pub fn poll_watched(&mut self, tick: u64) -> Result<usize, AssetError> {
        let watches: Vec<(String, Watch)> = self
            .reload
            .watches
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut count = 0;
        for (key, w) in watches {
            let bytes = read_optional(&w.path)?;
            let digest = bytes.as_ref().map(|b| sha256_hex(b));
            if digest == w.observed {
                continue;
            }
            let change = match (w.overlay, bytes) {
                (true, Some(bytes)) => ReloadChange::SetOverlay {
                    label: w.name.clone(),
                    bytes,
                },
                (true, None) => ReloadChange::RemoveOverlay {
                    label: w.name.clone(),
                },
                (false, Some(bytes)) => ReloadChange::Set {
                    name: w.name.clone(),
                    kind: w.kind,
                    bytes,
                },
                (false, None) => ReloadChange::Reset {
                    name: w.name.clone(),
                },
            };
            self.queue_reload(tick, format!("watch:{}", w.name), change)?;
            if let Some(item) = self.reload.watches.get_mut(&key) {
                item.observed = digest;
            }
            count += 1;
        }
        Ok(count)
    }

    /// Применить все готовые изменения на границе тика.
    /// validate проверяет кандидатное состояние VFS; ошибка откатывает транзакцию.
    pub fn apply_reloads<F>(
        &mut self,
        tick: u64,
        mut validate: F,
    ) -> Result<Vec<ReloadRecord>, AssetError>
    where
        F: FnMut(&AssetVfs, &[AssetChange]) -> Result<(), String>,
    {
        self.enable_hot_reload()?;
        if let Some(last) = self.reload.last_tick
            && tick < last {
                return Err(reload_err(format!(
                    "граница тика {tick} раньше предыдущей границы {last}"
                )));
            }
        self.reload.last_tick = Some(tick);
        let mut due = Vec::new();
        let mut rest = Vec::new();
        for q in self.reload.queue.drain(..) {
            if q.tx.tick <= tick {
                due.push(q);
            } else {
                rest.push(q);
            }
        }
        self.reload.queue = rest;
        due.sort_by_key(|a| (a.tx.tick, a.tx.order, a.sequence));

        let mut records = Vec::new();
        for q in due {
            let previous = self.reload.state.clone().unwrap_or_default();
            let affected_before = self.all_known_names();
            let mut outcome = self.prepare_transaction(&q.tx);
            let mut changes = Vec::new();
            let mut versions = Vec::new();

            if outcome.is_ok() {
                let mut names = affected_before;
                names.extend(self.all_known_names());
                for name in names {
                    let before = previous.history.get(&name).and_then(|v| v.last());
                    let after = match self.resolved_version(&name) {
                        Ok(v) => v,
                        Err(e) => {
                            outcome = Err(e);
                            break;
                        }
                    };
                    let after_sha = after.0.as_ref().map(|b| sha256_hex(b));
                    let before_sha = before.and_then(|v| v.sha256.clone());
                    let old_generation = before.map_or(0, |v| v.generation);
                    if before_sha != after_sha
                        || before.is_some_and(|b| after.0.is_some() && b.kind != after.1)
                    {
                        changes.push(AssetChange {
                            name: name.clone(),
                            kind: after.1,
                            old_generation,
                            new_generation: old_generation + 1,
                            old_sha256: before_sha,
                            new_sha256: after_sha.clone(),
                        });
                        versions.push(AssetVersion {
                            generation: old_generation + 1,
                            tick,
                            kind: after.1,
                            sha256: after_sha,
                            bytes: after.0.map(Arc::new),
                        });
                    }
                }
            }
            if outcome.is_ok() && !changes.is_empty() {
                if let Some(h) = &mut self.reload.state {
                    h.generation += 1;
                    for (c, v) in changes.iter().zip(versions) {
                        let hist = h.history.entry(c.name.clone()).or_default();
                        hist.push(v);
                        if hist.len() > HISTORY_LIMIT {
                            hist.remove(0);
                        }
                    }
                }
                if let Err(e) = validate(self, &changes) {
                    outcome = Err(reload_err(e));
                }
            }

            let status = if outcome.is_err() {
                self.reload.state = Some(previous);
                changes.clear();
                ReloadStatus::Rejected
            } else if changes.is_empty() {
                ReloadStatus::Unchanged
            } else {
                ReloadStatus::Applied
            };
            let error = outcome.err().map(|e| e.to_string());
            let mut record = ReloadRecord {
                index: self.reload.journal.len() as u64,
                scheduled_tick: q.tx.tick,
                applied_tick: tick,
                order: q.tx.order,
                label: q.tx.label,
                status,
                generation: self.generation(),
                changes,
                error,
                reload_hash: String::new(),
            };
            let encoded = serde_json::to_vec(&record)?;
            let mut chain = self.reload_hash().into_bytes();
            chain.extend_from_slice(&encoded);
            record.reload_hash = format!("{:016x}", fnv1a64(&chain));
            self.reload.journal.push(record.clone());
            records.push(record);
        }
        Ok(records)
    }

    fn prepare_transaction(&mut self, tx: &ReloadTransaction) -> Result<(), AssetError> {
        for (name, expected) in &tx.expected_generations {
            let actual = self.asset_generation(name);
            if actual != *expected {
                return Err(reload_err(format!(
                    "'{name}': ожидалась генерация {expected}, текущая {actual}"
                )));
            }
        }
        for change in &tx.changes {
            let Some(h) = &mut self.reload.state else {
                return Err(reload_err("hot-reload не включён"));
            };
            h.revision += 1;
            let revision = h.revision;
            match change {
                ReloadChange::Set { name, kind, bytes } => {
                    match kind {
                        ReloadKind::Scene => {
                            parse_reload_scene(name, bytes).map_err(reload_err)?;
                        }
                        ReloadKind::Ui | ReloadKind::Script => {
                            let text = std::str::from_utf8(bytes)
                                .map_err(|e| reload_err(format!("{name}: {e}")))?;
                            if !name.ends_with(".ron") {
                                let _: serde_json::Value = serde_json::from_str(text)
                                    .map_err(|e| reload_err(format!("{name}: JSON: {e}")))?;
                            }
                        }
                        ReloadKind::Raw => {}
                    }
                    h.overrides.insert(
                        name.clone(),
                        Override {
                            bytes: Some(Arc::new(bytes.clone())),
                            kind: *kind,
                            revision,
                        },
                    );
                }
                ReloadChange::Delete { name } => {
                    let kind = h
                        .history
                        .get(name)
                        .and_then(|v| v.last())
                        .map_or_else(|| ReloadKind::infer(name), |v| v.kind);
                    h.overrides.insert(
                        name.clone(),
                        Override {
                            bytes: None,
                            kind,
                            revision,
                        },
                    );
                }
                ReloadChange::Reset { name } => {
                    h.overrides.remove(name);
                }
                ReloadChange::SetOverlay { label, bytes } => {
                    let archive = GpkArchive::from_bytes(bytes)?;
                    for a in &archive.manifest().assets {
                        if a.kind == AssetKind::Scene {
                            let raw = archive.raw(a.name.as_str()).ok_or_else(|| {
                                reload_err(format!("'{label}': нет данных {}", a.name))
                            })?;
                            parse_reload_scene(&a.name, raw).map_err(reload_err)?;
                        }
                    }
                    h.overlays.insert(
                        label.clone(),
                        Overlay {
                            archive: Arc::new(archive),
                            revision,
                        },
                    );
                }
                ReloadChange::RemoveOverlay { label } => {
                    if h.overlays.remove(label).is_none() {
                        return Err(reload_err(format!("оверлей '{label}' не смонтирован")));
                    }
                }
            }
        }
        Ok(())
    }
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, AssetError> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(AssetError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Сериализуемое представление операции hot-reload для сохранения контрольной точки на диск.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SavedReloadChange {
    Set {
        name: String,
        kind: ReloadKind,
        bytes: Vec<u8>,
    },
    Delete {
        name: String,
    },
    Reset {
        name: String,
    },
    SetOverlay {
        label: String,
        bytes: Vec<u8>,
    },
    RemoveOverlay {
        label: String,
    },
}

impl From<&ReloadChange> for SavedReloadChange {
    fn from(c: &ReloadChange) -> Self {
        match c {
            ReloadChange::Set { name, kind, bytes } => Self::Set {
                name: name.clone(),
                kind: *kind,
                bytes: bytes.clone(),
            },
            ReloadChange::Delete { name } => Self::Delete { name: name.clone() },
            ReloadChange::Reset { name } => Self::Reset { name: name.clone() },
            ReloadChange::SetOverlay { label, bytes } => Self::SetOverlay {
                label: label.clone(),
                bytes: bytes.clone(),
            },
            ReloadChange::RemoveOverlay { label } => Self::RemoveOverlay {
                label: label.clone(),
            },
        }
    }
}

impl From<SavedReloadChange> for ReloadChange {
    fn from(c: SavedReloadChange) -> Self {
        match c {
            SavedReloadChange::Set { name, kind, bytes } => Self::Set { name, kind, bytes },
            SavedReloadChange::Delete { name } => Self::Delete { name },
            SavedReloadChange::Reset { name } => Self::Reset { name },
            SavedReloadChange::SetOverlay { label, bytes } => Self::SetOverlay { label, bytes },
            SavedReloadChange::RemoveOverlay { label } => Self::RemoveOverlay { label },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedReloadTransaction {
    pub tick: u64,
    pub order: u64,
    pub label: String,
    pub expected_generations: BTreeMap<String, u64>,
    pub changes: Vec<SavedReloadChange>,
}

impl From<&ReloadTransaction> for SavedReloadTransaction {
    fn from(t: &ReloadTransaction) -> Self {
        Self {
            tick: t.tick,
            order: t.order,
            label: t.label.clone(),
            expected_generations: t.expected_generations.clone(),
            changes: t.changes.iter().map(SavedReloadChange::from).collect(),
        }
    }
}
impl From<SavedReloadTransaction> for ReloadTransaction {
    fn from(t: SavedReloadTransaction) -> Self {
        Self {
            tick: t.tick,
            order: t.order,
            label: t.label,
            expected_generations: t.expected_generations,
            changes: t.changes.into_iter().map(ReloadChange::from).collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedAsset {
    pub name: String,
    pub kind: ReloadKind,
    pub bytes: Option<Vec<u8>>,
    pub generation: u64,
    pub tick: u64,
}

/// Полное сохраняемое содержимое VFS. Текущие ассеты становятся новой базой.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedVfs {
    pub generation: u64,
    pub assets: Vec<SavedAsset>,
    pub pending: Vec<SavedReloadTransaction>,
    pub journal: Vec<ReloadRecord>,
    pub last_tick: Option<u64>,
}

impl AssetVfs {
    /// Запоминать все поставленные в очередь транзакции (для сетевого rollback).
    pub fn enable_reload_recording(&mut self) {
        if self.reload.recorded.is_none() {
            self.reload.recorded = Some(Arc::new(Vec::new()));
        }
    }

    /// Записанные транзакции в порядке постановки в очередь.
    pub fn recorded_reloads(&self) -> Vec<Arc<ReloadTransaction>> {
        self.reload
            .recorded
            .as_ref()
            .map(|r| r.as_ref().clone())
            .unwrap_or_default()
    }

    pub fn recorded_reload_count(&self) -> usize {
        self.reload.recorded.as_ref().map_or(0, |r| r.len())
    }

    /// Перенести транзакции из более поздней линии времени, которых нет в текущем снимке.
    pub fn carry_later_reloads(
        &mut self,
        later: &[Arc<ReloadTransaction>],
        current_tick: u64,
    ) -> Result<usize, AssetError> {
        let have = self.recorded_reload_count();
        let mut count = 0;
        for tx in later.iter().skip(have) {
            let mut t = (**tx).clone();
            if t.tick < current_tick {
                return Err(reload_err(format!(
                    "транзакция '{}' относится к уже прошедшему тику {}",
                    t.label, t.tick
                )));
            }
            t.tick = t.tick.max(current_tick);
            self.queue_transaction(t)?;
            count += 1;
        }
        Ok(count)
    }

    /// Сохранить текущее содержимое, поколения, журнал и ожидающие транзакции.
    pub fn save_state(&self) -> Result<SavedVfs, AssetError> {
        let mut assets = Vec::new();
        if let Some(h) = &self.reload.state {
            for (name, versions) in &h.history {
                if let Some(v) = versions.last() {
                    assets.push(SavedAsset {
                        name: name.clone(),
                        kind: v.kind,
                        bytes: v.bytes.as_ref().map(|b| b.as_ref().clone()),
                        generation: v.generation,
                        tick: v.tick,
                    });
                }
            }
        }
        let mut pending: Vec<&Queued> = self.reload.queue.iter().collect();
        pending.sort_by_key(|q| q.sequence);
        Ok(SavedVfs {
            generation: self.generation(),
            assets,
            pending: pending
                .into_iter()
                .map(|q| SavedReloadTransaction::from(&q.tx))
                .collect(),
            journal: self.reload.journal.clone(),
            last_tick: self.reload.last_tick,
        })
    }

    /// Восстановить VFS из сохранённого состояния.
    pub fn restore_state(saved: &SavedVfs) -> Result<Self, AssetError> {
        let mut vfs = AssetVfs::new();
        vfs.enable_hot_reload()?;
        let mut h = HotState {
            generation: saved.generation,
            ..HotState::default()
        };
        for a in &saved.assets {
            if !valid_asset_name(&a.name) {
                return Err(reload_err(format!("недопустимое имя ассета '{}'", a.name)));
            }
            let bytes = a.bytes.as_ref().map(|b| Arc::new(b.clone()));
            h.revision += 1;
            h.overrides.insert(
                a.name.clone(),
                Override {
                    bytes: bytes.clone(),
                    kind: a.kind,
                    revision: h.revision,
                },
            );
            let sha256 = a.bytes.as_ref().map(|b| sha256_hex(b));
            h.history.insert(
                a.name.clone(),
                vec![AssetVersion {
                    generation: a.generation,
                    tick: a.tick,
                    kind: a.kind,
                    sha256,
                    bytes,
                }],
            );
        }
        vfs.reload.state = Some(h);
        vfs.reload.journal = saved.journal.clone();
        for t in &saved.pending {
            vfs.queue_transaction(ReloadTransaction::from(t.clone()))?;
        }
        vfs.reload.last_tick = saved.last_tick;
        vfs.enable_reload_recording();
        Ok(vfs)
    }
}
