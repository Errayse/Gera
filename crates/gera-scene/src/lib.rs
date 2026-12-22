pub mod aabb;
pub mod loader;
pub mod patch;
pub mod placement;
pub mod prefab;

use thiserror::Error;

pub use aabb::compute_local_aabb;
pub use loader::{LoadedScene, load_scene_into_app, spawn_scene_headless, spawn_scene_headless_with_config};
pub use patch::{PatchOp, ScenePatch, apply_patch, apply_patch_in_place};
pub use placement::{ResolvedPlacement, resolve_scene_placements};
pub use prefab::{PrefabInstanceOptions, PrefabRegistry, PrefabSpec};

/// Errors produced by `gera-scene`.
#[derive(Debug, Error)]
pub enum SceneError {
    #[error("core runtime error: {0}")]
    Core(#[from] gera_core::GeraError),
    #[error("duplicate entity name '{0}' in scene")]
    DuplicateEntityName(String),
    #[error("placement target '{target}' referenced by entity '{entity}' does not exist")]
    MissingPlacementTarget { entity: String, target: String },
    #[error("relational placement cycle detected involving entities: {}", entities.join(", "))]
    PlacementCycle { entities: Vec<String> },
    #[error("camera '{camera}' look_at target '{target}' does not exist")]
    MissingCameraTarget { camera: String, target: String },
    #[error("duplicate prefab name '{0}'")]
    DuplicatePrefabName(String),
    #[error("prefab '{0}' not found in registry")]
    PrefabNotFound(String),
    #[error("patch target entity '{0}' not found")]
    PatchEntityNotFound(String),
}
