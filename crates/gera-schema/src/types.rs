use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub type Vec3 = [f32; 3];
pub type Vec2 = [f32; 2];
pub type ColorRgb = [f32; 3];
pub type ColorRgba = [f32; 4];

fn default_schema_version() -> String {
    "0.1".to_owned()
}

fn default_true() -> bool {
    true
}

fn default_scale() -> Vec3 {
    [1.0, 1.0, 1.0]
}

fn default_fov_deg() -> f32 {
    60.0
}

fn default_fixed_hz() -> u16 {
    60
}

fn default_white_rgb() -> ColorRgb {
    [1.0, 1.0, 1.0]
}

fn default_white_rgba() -> ColorRgba {
    [1.0, 1.0, 1.0, 1.0]
}

fn default_roughness() -> f32 {
    0.5
}

/// Top-level Gera project manifest (`project.json` / `project.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectSpec {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub entry_scene: String,
    #[serde(default)]
    pub scenes: Vec<String>,
    #[serde(default)]
    pub deterministic: DeterministicSpec,
    #[serde(default)]
    pub sculta: Option<ScultaConfigSpec>,
    #[serde(default)]
    pub net: Option<ProjectNetSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeterministicSpec {
    #[serde(default = "default_fixed_hz")]
    pub fixed_hz: u16,
    #[serde(default)]
    pub seed: u64,
}

impl Default for DeterministicSpec {
    fn default() -> Self {
        Self {
            fixed_hz: default_fixed_hz(),
            seed: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScultaConfigSpec {
    #[serde(default = "default_sculta_bin")]
    pub binary: String,
    #[serde(default = "default_sculta_cache_dir")]
    pub cache_dir: String,
}

fn default_sculta_bin() -> String {
    "sculta".to_owned()
}

fn default_sculta_cache_dir() -> String {
    ".gera-cache/sculta".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectNetSpec {
    pub mode: NetMode,
    #[serde(default = "default_net_tick_hz")]
    pub tick_rate_hz: u16,
    #[serde(default = "default_max_players")]
    pub max_players: u8,
}

fn default_net_tick_hz() -> u16 {
    20
}

fn default_max_players() -> u8 {
    6
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetMode {
    Singleplayer,
    HostClient,
    Dedicated,
}

/// Declarative 3D/2D scene specification (`*.scene.json` / `*.scene.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneSpec {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub gravity: Option<Vec3>,
    #[serde(default)]
    pub ambient_light: Option<AmbientLightSpec>,
    #[serde(default)]
    pub entities: Vec<EntitySpec>,
    #[serde(default)]
    pub lights: Vec<LightSpec>,
    #[serde(default)]
    pub cameras: Vec<CameraSpec>,
    #[serde(default)]
    pub mechanics: Vec<MechanicSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AmbientLightSpec {
    #[serde(default = "default_white_rgb")]
    pub color: ColorRgb,
    pub brightness: f32,
}

/// Single semantic entity in a Gera scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EntitySpec {
    /// Unique entity identifier without leading `@`. Referenced via `@<name>`.
    pub name: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub transform: Option<TransformSpec>,
    #[serde(default)]
    pub place: Option<PlaceSpec>,
    #[serde(default)]
    pub mesh: Option<MeshSpec>,
    #[serde(default)]
    pub material: Option<MaterialSpec>,
    #[serde(default)]
    pub collider: Option<ColliderSpec>,
    #[serde(default)]
    pub net: Option<NetEntitySpec>,
    /// Extensible custom gameplay components addressable via `has:<component>`.
    #[serde(default)]
    pub components: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransformSpec {
    #[serde(default)]
    pub position: Vec3,
    #[serde(default)]
    pub rotation_deg: Vec3,
    #[serde(default = "default_scale")]
    pub scale: Vec3,
}

impl Default for TransformSpec {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            scale: default_scale(),
        }
    }
}

/// Relational placement so AI agents avoid floating or intersecting objects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceSpec {
    /// Target entity reference (e.g. `"@floor"`).
    pub on: String,
    #[serde(default)]
    pub align: AlignSpec,
    #[serde(default)]
    pub offset: Vec3,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlignSpec {
    #[default]
    Center,
    MinX,
    MaxX,
    MinZ,
    MaxZ,
    Top,
    Bottom,
}

/// Visual mesh specification: procedural primitive, Sculta procedural model, or glTF asset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MeshSpec {
    Box {
        size: Vec3,
    },
    Sphere {
        radius: f32,
    },
    Cylinder {
        radius: f32,
        height: f32,
    },
    Capsule {
        radius: f32,
        length: f32,
    },
    Plane {
        size: Vec2,
    },
    Sculta {
        /// Sculta asset URI starting with `sculta:`, e.g. `sculta:assets/hero.sculta`.
        asset: String,
        #[serde(default)]
        params: BTreeMap<String, f32>,
        #[serde(default)]
        lod: Option<u8>,
    },
    Gltf {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaterialSpec {
    #[serde(default = "default_white_rgba")]
    pub base_color: ColorRgba,
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default)]
    pub emissive: Option<ColorRgb>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum ColliderSpec {
    Auto,
    Box { size: Vec3 },
    Sphere { radius: f32 },
    Capsule { radius: f32, length: f32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LightSpec {
    pub name: String,
    pub kind: LightKind,
    #[serde(default = "default_white_rgb")]
    pub color: ColorRgb,
    pub intensity: f32,
    #[serde(default)]
    pub position: Option<Vec3>,
    #[serde(default)]
    pub direction: Option<Vec3>,
    #[serde(default = "default_true")]
    pub shadows: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    Directional,
    Point,
    Spot,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CameraSpec {
    pub name: String,
    pub position: Vec3,
    pub look_at: CameraTarget,
    #[serde(default = "default_fov_deg")]
    pub fov_deg: f32,
    #[serde(default = "default_true")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum CameraTarget {
    Point(Vec3),
    /// Semantic selector pointing to target entity (e.g. `"@player"`).
    Entity(String),
}

/// Declarative gameplay mechanic: trigger -> list of actions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MechanicSpec {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub trigger: TriggerSpec,
    pub actions: Vec<ActionSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TriggerSpec {
    OnTick,
    OnInput {
        action: String,
        #[serde(default)]
        selector: Option<String>,
    },
    OnContact {
        a: String,
        b: String,
    },
    OnNear {
        a: String,
        b: String,
        radius: f32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionSpec {
    Move {
        target: String,
        velocity: Vec3,
    },
    ApplyImpulse {
        target: String,
        impulse: Vec3,
    },
    SetComponent {
        target: String,
        component: String,
        value: serde_json::Value,
    },
    Spawn {
        entity: Box<EntitySpec>,
    },
    Despawn {
        target: String,
    },
    EmitEvent {
        name: String,
        #[serde(default)]
        payload: Option<serde_json::Value>,
    },
}

/// Declarative networking annotation on an entity (maps to `gera-net` / `bevy_replicon`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetEntitySpec {
    pub sync: Vec<NetSyncField>,
    pub authority: NetAuthority,
    #[serde(default)]
    pub interpolation: Option<NetInterpolation>,
    #[serde(default)]
    pub tick_rate_hz: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetSyncField {
    Transform,
    Velocity,
    State,
    Custom(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetAuthority {
    Server,
    ClientPredicted,
    LocalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetInterpolation {
    None,
    Linear,
    Hermite,
}

/// Declarative deterministic headless test specification (`*.test.json` / `*.test.ron`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestSpec {
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    pub name: String,
    pub scene: String,
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_fixed_hz")]
    pub fixed_hz: u16,
    pub ticks: u32,
    #[serde(default)]
    pub inputs: Vec<TestInputSpec>,
    pub asserts: Vec<TestAssertSpec>,
    #[serde(default)]
    pub net_clients: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TestInputSpec {
    pub tick: u32,
    pub action: String,
    #[serde(default = "default_true")]
    pub pressed: bool,
    #[serde(default)]
    pub client_id: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TestAssertSpec {
    EntityExists {
        selector: String,
    },
    EntityCount {
        selector: String,
        expected: usize,
    },
    PositionNear {
        selector: String,
        expected: Vec3,
        tolerance: f32,
    },
    NoFloating {
        selector: String,
        max_gap: f32,
    },
    NoInterpenetration {
        selector: String,
    },
    Contact {
        a: String,
        b: String,
    },
    ComponentEquals {
        selector: String,
        component: String,
        expected: serde_json::Value,
    },
}
