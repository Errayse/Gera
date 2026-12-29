//! Self-describing JSON manifest embedded in every `".gpk`" archive.

use serde::{Deserialize, Serialize};

use crate::format::{AssetId, AssetKind};

/// PBR material parameters recorded for AI inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestMaterial {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: [f32; 3],
}

/// One asset listed in the manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestAsset {
    pub name: String,
    pub asset_id: AssetId,
    pub kind: AssetKind,
    /// SHA-256 of the asset payload bytes (all sections of the asset concatenated).
    pub sha256: String,
    pub vertex_count: u32,
    pub index_count: u32,
    pub meshlet_count: u32,
    pub byte_len: u64,
    pub bounding_sphere: [f32; 4],
    /// Source description (e.g. `"primitive:box`", `"gltf:hut.glb`", `"sculta:tower.sculta`").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Material of this asset when it is a material, or the glTF materials of a mesh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub materials: Vec<ManifestMaterial>,
}

/// Edge of the dependency graph (`from` depends on `to`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ManifestDependency {
    pub from: String,
    pub to: String,
    /// How the dependency is used: `"mesh`", `"material`", `"audio`".
    pub relation: String,
}

/// Scene-level metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManifestScene {
    pub name: String,
    pub schema_version: String,
    pub entity_count: usize,
    pub light_count: usize,
    pub camera_count: usize,
    pub mechanic_count: usize,
    pub audio_sfx_count: usize,
}

/// Embedded JSON manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackManifest {
    pub format: String,
    pub version: u32,
    pub generator: String,
    pub scene: ManifestScene,
    pub asset_count: usize,
    pub mesh_count: usize,
    pub total_vertices: u64,
    pub total_indices: u64,
    pub total_meshlets: u64,
    pub assets: Vec<ManifestAsset>,
    pub dependencies: Vec<ManifestDependency>,
}
