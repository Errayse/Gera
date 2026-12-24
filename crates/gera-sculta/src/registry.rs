//! Process-wide registry of decoded Sculta/GLB models.
//!
//! Scene loading (`gera-scene`) resolves declarative mesh references into models and registers
//! them under a stable key derived from the mesh declaration. Rendering (`gera-headless`) looks
//! models up by the same key computed from the entity's `MeshSpec`, so geometry never has to be
//! stored inside `WorldSnapshot` or checkpoints.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use gera_schema::MeshSpec;

use crate::sha256::{Sha256, hex};
use crate::{
    AssetSource, BridgeConfig, GltfModel, LoadedModel, ModelRequest, ScultaBridge, ScultaError,
    ScultaOptions, source_from_reference,
};

/// Summary of a registered model, exposed to inspection and tests.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelSummary {
    pub key: String,
    pub cache_key: String,
    pub cache_hit: bool,
    pub submeshes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub materials: Vec<String>,
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
}

#[derive(Debug, Clone)]
struct Entry {
    model: Arc<GltfModel>,
    summary: ModelSummary,
}

#[derive(Debug, Clone)]
struct RegistryConfig {
    base_dirs: Vec<PathBuf>,
    cache_dir: PathBuf,
    binary: Option<PathBuf>,
}

fn config() -> &'static Mutex<RegistryConfig> {
    static CFG: OnceLock<Mutex<RegistryConfig>> = OnceLock::new();
    CFG.get_or_init(|| {
        Mutex::new(RegistryConfig {
            base_dirs: vec![PathBuf::from(".")],
            cache_dir: PathBuf::from(crate::DEFAULT_CACHE_DIR),
            binary: None,
        })
    })
}

fn entries() -> &'static Mutex<BTreeMap<String, Entry>> {
    static ENTRIES: OnceLock<Mutex<BTreeMap<String, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Configure asset lookup. `scene_dir` (directory of the scene file) is searched before the
/// current working directory.
pub fn configure(scene_dir: Option<&Path>, cache_dir: Option<&Path>, binary: Option<&Path>) {
    if let Ok(mut cfg) = config().lock() {
        let mut dirs = Vec::new();
        if let Some(d) = scene_dir {
            dirs.push(if d.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                d.to_path_buf()
            });
        }
        dirs.push(PathBuf::from("."));
        cfg.base_dirs = dirs;
        if let Some(c) = cache_dir {
            cfg.cache_dir = c.to_path_buf();
        }
        if let Some(b) = binary {
            cfg.binary = Some(b.to_path_buf());
        }
    }
}

/// Stable registry key for a declarative mesh reference.
pub fn mesh_key(mesh: &MeshSpec) -> Option<String> {
    let mut h = Sha256::new();
    match mesh {
        MeshSpec::Sculta {
            asset,
            script,
            params,
            options,
            ..
        } => {
            h.update(b"sculta\0");
            h.update(asset.as_bytes());
            h.update(b"\0");
            if let Some(s) = script {
                h.update(s.as_bytes());
            }
            h.update(b"\0");
            h.update(serde_json::to_string(params).unwrap_or_default().as_bytes());
            h.update(b"\0");
            h.update(
                serde_json::to_string(options)
                    .unwrap_or_default()
                    .as_bytes(),
            );
        }
        MeshSpec::Gltf { path } => {
            h.update(b"gltf\0");
            h.update(path.as_bytes());
        }
        _ => return None,
    }
    Some(hex(&h.finalize()))
}

/// Build a model request from a declarative mesh spec.
pub fn request_from_mesh(mesh: &MeshSpec) -> Result<Option<ModelRequest>, ScultaError> {
    match mesh {
        MeshSpec::Sculta {
            asset,
            script,
            params,
            options,
            ..
        } => {
            let source = if let Some(s) = script {
                AssetSource::InlineScript(s.clone())
            } else {
                source_from_reference(asset)?
            };
            let options: ScultaOptions = match options {
                Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                    ScultaError::InvalidAsset(format!("invalid sculta options: {e}"))
                })?,
                None => ScultaOptions::default(),
            };
            Ok(Some(ModelRequest {
                source,
                params: params.clone(),
                options,
            }))
        }
        MeshSpec::Gltf { path } => Ok(Some(ModelRequest::new(source_from_reference(path)?))),
        _ => Ok(None),
    }
}

fn base_dirs() -> (Vec<PathBuf>, PathBuf, Option<PathBuf>) {
    config()
        .lock()
        .map(|c| (c.base_dirs.clone(), c.cache_dir.clone(), c.binary.clone()))
        .unwrap_or_else(|_| {
            (
                vec![PathBuf::from(".")],
                PathBuf::from(crate::DEFAULT_CACHE_DIR),
                None,
            )
        })
}

/// Load (or fetch from the registry) the model for a mesh spec. Returns `Ok(None)` for primitives.
pub fn resolve_mesh(mesh: &MeshSpec) -> Result<Option<Arc<GltfModel>>, ScultaError> {
    let Some(key) = mesh_key(mesh) else {
        return Ok(None);
    };
    if let Ok(map) = entries().lock()
        && let Some(e) = map.get(&key)
    {
        return Ok(Some(e.model.clone()));
    }
    let Some(request) = request_from_mesh(mesh)? else {
        return Ok(None);
    };
    let loaded = load_with_base_dirs(&request)?;
    let summary = summarize(&key, &loaded);
    let model = loaded.model.clone();
    if let Ok(mut map) = entries().lock() {
        map.insert(
            key,
            Entry {
                model: model.clone(),
                summary,
            },
        );
    }
    Ok(Some(model))
}

/// Load a request trying each configured base directory.
pub fn load_with_base_dirs(request: &ModelRequest) -> Result<LoadedModel, ScultaError> {
    let (dirs, cache_dir, binary) = base_dirs();
    let mut last_err = None;
    for dir in dirs {
        let bridge = ScultaBridge::new(BridgeConfig {
            binary: binary.clone(),
            cache_dir: cache_dir.clone(),
            base_dir: dir,
        });
        match bridge.load(request) {
            Ok(m) => return Ok(m),
            Err(e @ ScultaError::AssetNotFound(_)) => last_err = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or(ScultaError::AssetNotFound("<no base dir>".to_owned())))
}

fn summarize(key: &str, loaded: &LoadedModel) -> ModelSummary {
    let mut materials: Vec<String> = loaded
        .model
        .submeshes
        .iter()
        .filter_map(|s| s.material.name.clone())
        .collect();
    materials.sort();
    materials.dedup();
    ModelSummary {
        key: key.to_owned(),
        cache_key: loaded.key.clone(),
        cache_hit: loaded.cache_hit,
        submeshes: loaded.model.submeshes.len(),
        vertices: loaded.model.vertex_count(),
        triangles: loaded.model.triangle_count(),
        materials,
        aabb_min: loaded.model.aabb.min,
        aabb_max: loaded.model.aabb.max,
    }
}

/// Look up an already registered model.
pub fn get_model(key: &str) -> Option<Arc<GltfModel>> {
    entries().lock().ok()?.get(key).map(|e| e.model.clone())
}

/// Summary for a mesh spec if it has been registered.
pub fn summary_for_mesh(mesh: &MeshSpec) -> Option<ModelSummary> {
    let key = mesh_key(mesh)?;
    entries().lock().ok()?.get(&key).map(|e| e.summary.clone())
}

/// All registered model summaries (sorted by key).
pub fn registered_models() -> Vec<ModelSummary> {
    entries()
        .lock()
        .map(|m| m.values().map(|e| e.summary.clone()).collect())
        .unwrap_or_default()
}
