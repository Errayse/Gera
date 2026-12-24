//! gera-sculta — external-process bridge from Gera to the Sculta modeling engine.
//!
//! - `bridge`: locate and run the `sculta` CLI as a child process (no GPL linking).
//! - `sha256`: safe-Rust SHA-256 for content-addressed caching.
//! - `glb`: zero-unsafe glTF 2.0 Binary decoder (positions, normals, UVs, indices, PBR, node transforms).
//! - `ScultaBridge`: deterministic SHA-256 cache in `.gera-cache/sculta/<sha256>.glb` + `.json`.
//! - `registry`: process-wide registry of decoded models shared by scene loading and rendering.

pub mod bridge;
pub mod glb;
pub mod registry;
pub mod sha256;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

pub use bridge::{
    DEFAULT_SCULTA_FALLBACK, SCULTA_BIN_ENV, ScultaError, ScultaEvalOutput, ScultaOptions,
    apply_params, eval_script_to_glb, find_sculta_binary, sculta_version,
};
pub use glb::{
    Aabb, GlbDecodeOptions, GlbError, GltfMaterial, GltfModel, GltfSubmesh, NormalMode, decode_glb,
    generate_smooth_normals,
};

/// Default cache directory (relative to the current working directory).
pub const DEFAULT_CACHE_DIR: &str = ".gera-cache/sculta";

/// Where a model comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum AssetSource {
    /// Inline Sculta script source.
    InlineScript(String),
    /// Path to a `.sculta` script file.
    ScriptFile(PathBuf),
    /// Path to an existing `.glb` file.
    GlbFile(PathBuf),
}

/// Declarative request for a model.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRequest {
    pub source: AssetSource,
    /// Declarative params prepended to the script as `name = value`.
    pub params: BTreeMap<String, f32>,
    pub options: ScultaOptions,
}

impl ModelRequest {
    pub fn new(source: AssetSource) -> Self {
        Self {
            source,
            params: BTreeMap::new(),
            options: ScultaOptions::default(),
        }
    }
}

/// Metadata stored next to each cached GLB (`<sha256>.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheMetadata {
    pub key: String,
    pub kind: String,
    pub source: String,
    pub sculta_version: String,
    pub options: String,
    pub params: BTreeMap<String, f32>,
    pub glb_sha256: String,
    pub glb_bytes: usize,
    pub submeshes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

/// A resolved, decoded model.
#[derive(Debug, Clone)]
pub struct LoadedModel {
    /// Content-addressed key (SHA-256 hex).
    pub key: String,
    pub glb: Arc<Vec<u8>>,
    pub model: Arc<GltfModel>,
    pub cache_hit: bool,
    pub metadata: CacheMetadata,
}

/// Bridge configuration.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    pub binary: Option<PathBuf>,
    pub cache_dir: PathBuf,
    /// Base directory for relative asset paths.
    pub base_dir: PathBuf,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            binary: None,
            cache_dir: PathBuf::from(DEFAULT_CACHE_DIR),
            base_dir: PathBuf::from("."),
        }
    }
}

fn version_cache() -> &'static Mutex<BTreeMap<PathBuf, String>> {
    static CACHE: OnceLock<Mutex<BTreeMap<PathBuf, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Sculta CLI bridge with a deterministic content-addressed GLB cache.
#[derive(Debug, Clone)]
pub struct ScultaBridge {
    config: BridgeConfig,
}

impl Default for ScultaBridge {
    fn default() -> Self {
        Self::new(BridgeConfig::default())
    }
}

impl ScultaBridge {
    pub fn new(config: BridgeConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &BridgeConfig {
        &self.config
    }

    fn resolve_path(&self, p: &Path) -> PathBuf {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.config.base_dir.join(p)
        }
    }

    fn binary_and_version(&self) -> Result<(PathBuf, String), ScultaError> {
        let binary = find_sculta_binary(self.config.binary.as_deref())?;
        if let Ok(cache) = version_cache().lock()
            && let Some(v) = cache.get(&binary)
        {
            return Ok((binary, v.clone()));
        }
        let version = sculta_version(&binary)?;
        if let Ok(mut cache) = version_cache().lock() {
            cache.insert(binary.clone(), version.clone());
        }
        Ok((binary, version))
    }

    /// Compute the content-addressed cache key for a request.
    /// Returns `(key, kind, source_label, sculta_version)`.
    pub fn cache_key(
        &self,
        request: &ModelRequest,
    ) -> Result<(String, String, String, String), ScultaError> {
        let params_repr = serde_json::to_string(&request.params).unwrap_or_default();
        let (kind, source_label, bytes, version, options) = match &request.source {
            AssetSource::InlineScript(src) => {
                let (_, version) = self.binary_and_version()?;
                let full = apply_params(src, &request.params);
                (
                    "inline_script",
                    "<inline>".to_owned(),
                    full.into_bytes(),
                    version,
                    request.options.cache_repr(),
                )
            }
            AssetSource::ScriptFile(path) => {
                let resolved = self.resolve_path(path);
                let src = std::fs::read_to_string(&resolved)
                    .map_err(|_| ScultaError::AssetNotFound(resolved.display().to_string()))?;
                let (_, version) = self.binary_and_version()?;
                let full = apply_params(&src, &request.params);
                (
                    "script_file",
                    path.display().to_string(),
                    full.into_bytes(),
                    version,
                    request.options.cache_repr(),
                )
            }
            AssetSource::GlbFile(path) => {
                let resolved = self.resolve_path(path);
                let bytes = std::fs::read(&resolved)
                    .map_err(|_| ScultaError::AssetNotFound(resolved.display().to_string()))?;
                (
                    "glb_file",
                    path.display().to_string(),
                    bytes,
                    "n/a".to_owned(),
                    String::new(),
                )
            }
        };
        let mut hasher = sha256::Sha256::new();
        hasher.update(b"gera-sculta-cache-v1\0");
        hasher.update(kind.as_bytes());
        hasher.update(b"\0");
        hasher.update(&bytes);
        hasher.update(b"\0");
        hasher.update(options.as_bytes());
        hasher.update(b"\0");
        hasher.update(params_repr.as_bytes());
        hasher.update(b"\0");
        hasher.update(version.as_bytes());
        let key = sha256::hex(&hasher.finalize());
        Ok((key, kind.to_owned(), source_label, version))
    }

    /// Resolve a request to a decoded model, using the cache when possible.
    pub fn load(&self, request: &ModelRequest) -> Result<LoadedModel, ScultaError> {
        let (key, kind, source_label, version) = self.cache_key(request)?;
        let cache_dir = &self.config.cache_dir;
        let glb_path = cache_dir.join(format!("{key}.glb"));
        let meta_path = cache_dir.join(format!("{key}.json"));

        if let (Ok(glb), Ok(meta_text)) = (
            std::fs::read(&glb_path),
            std::fs::read_to_string(&meta_path),
        ) && let Ok(metadata) = serde_json::from_str::<CacheMetadata>(&meta_text)
            && metadata.key == key
            && metadata.glb_sha256 == sha256::sha256_hex(&glb)
            && let Ok(model) = decode_glb(&glb, &GlbDecodeOptions::default())
        {
            return Ok(LoadedModel {
                key,
                glb: Arc::new(glb),
                model: Arc::new(model),
                cache_hit: true,
                metadata,
            });
        }

        let glb = match &request.source {
            AssetSource::GlbFile(path) => {
                let resolved = self.resolve_path(path);
                std::fs::read(&resolved)
                    .map_err(|_| ScultaError::AssetNotFound(resolved.display().to_string()))?
            }
            AssetSource::InlineScript(src) => {
                let (binary, _) = self.binary_and_version()?;
                let full = apply_params(src, &request.params);
                eval_script_to_glb(&binary, &full, &request.options, cache_dir)?.glb
            }
            AssetSource::ScriptFile(path) => {
                let resolved = self.resolve_path(path);
                let src = std::fs::read_to_string(&resolved)
                    .map_err(|_| ScultaError::AssetNotFound(resolved.display().to_string()))?;
                let (binary, _) = self.binary_and_version()?;
                let full = apply_params(&src, &request.params);
                eval_script_to_glb(&binary, &full, &request.options, cache_dir)?.glb
            }
        };

        let model = decode_glb(&glb, &GlbDecodeOptions::default())?;
        let metadata = CacheMetadata {
            key: key.clone(),
            kind,
            source: source_label,
            sculta_version: version,
            options: request.options.cache_repr(),
            params: request.params.clone(),
            glb_sha256: sha256::sha256_hex(&glb),
            glb_bytes: glb.len(),
            submeshes: model.submeshes.len(),
            vertices: model.vertex_count(),
            triangles: model.triangle_count(),
            aabb_min: model.aabb.min,
            aabb_max: model.aabb.max,
        };

        std::fs::create_dir_all(cache_dir)?;
        let tmp_glb = cache_dir.join(format!("{key}.{}.tmp", std::process::id()));
        std::fs::write(&tmp_glb, &glb)?;
        std::fs::rename(&tmp_glb, &glb_path)?;
        let meta_json = serde_json::to_string_pretty(&metadata)
            .map_err(|e| ScultaError::Cache(e.to_string()))?;
        let tmp_meta = cache_dir.join(format!("{key}.{}.json.tmp", std::process::id()));
        std::fs::write(&tmp_meta, format!("{meta_json}\n"))?;
        std::fs::rename(&tmp_meta, &meta_path)?;

        Ok(LoadedModel {
            key,
            glb: Arc::new(glb),
            model: Arc::new(model),
            cache_hit: false,
            metadata,
        })
    }
}

/// Parse a declarative asset reference into a source.
///
/// Accepted forms: `sculta:<path>.sculta`, `sculta:<path>.glb`, `<path>.sculta`, `<path>.glb`.
pub fn source_from_reference(reference: &str) -> Result<AssetSource, ScultaError> {
    let raw = reference
        .strip_prefix("sculta:")
        .unwrap_or(reference)
        .trim();
    if raw.is_empty() || raw.contains("..") {
        return Err(ScultaError::InvalidAsset(reference.to_owned()));
    }
    let lower = raw.to_ascii_lowercase();
    if lower.ends_with(".glb") {
        Ok(AssetSource::GlbFile(PathBuf::from(raw)))
    } else if lower.ends_with(".gltf") {
        Err(ScultaError::InvalidAsset(format!(
            "'{reference}': only binary .glb is supported, convert .gltf to .glb"
        )))
    } else {
        Ok(AssetSource::ScriptFile(PathBuf::from(raw)))
    }
}
