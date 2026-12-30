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
    /// Declarative procedural audio configuration (buses, SFX recipes, listener).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioSpec>,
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
        /// May also reference a ready `.glb` (`sculta:assets/hero.glb`). Optional when `script` is set.
        #[serde(default)]
        asset: String,
        /// Inline Sculta-Pipe script source (alternative to `asset`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script: Option<String>,
        #[serde(default)]
        params: BTreeMap<String, f32>,
        #[serde(default)]
        lod: Option<u8>,
        /// Optional `sculta eval` options (`dialect`, `unit`, `pivot`, `strict`, `smooth`, `critique`, `scene`, `final_part_only`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<serde_json::Value>,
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
    /// Play a declared SFX recipe, optionally positioned at an entity.
    PlaySfx {
        sfx: String,
        /// Entity selector providing the 3D position (e.g. "@crate").
        #[serde(default)]
        at: Option<String>,
        #[serde(default)]
        gain: Option<f32>,
        /// Only trigger once per scene run.
        #[serde(default)]
        once: bool,
    },
}

fn default_sample_rate() -> u32 {
    48_000
}

fn default_one() -> f32 {
    1.0
}

fn default_sfx_bus() -> String {
    "sfx".to_owned()
}

fn default_freq() -> f32 {
    440.0
}

fn default_duration() -> f32 {
    0.25
}

fn default_min_distance() -> f32 {
    1.0
}

fn default_max_distance() -> f32 {
    50.0
}

fn default_duck_threshold() -> f32 {
    -30.0
}

fn default_duck_amount() -> f32 {
    12.0
}

fn default_duck_attack() -> f32 {
    10.0
}

fn default_duck_release() -> f32 {
    250.0
}

/// Declarative procedural audio section of a scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioSpec {
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_one")]
    pub master_gain: f32,
    /// Soft-clip (tanh) limiter on the master bus (default true).
    #[serde(default = "default_true")]
    pub master_limiter: bool,
    /// Entity or camera used as the 3D listener (e.g. "@player"); default: active camera.
    #[serde(default)]
    pub listener: Option<String>,
    #[serde(default)]
    pub buses: Vec<AudioBusSpec>,
    #[serde(default)]
    pub sfx: Vec<SfxSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AudioBusSpec {
    /// Bus name. "master", "sfx", "music", "ambient", "voice" are built in; others are custom.
    pub name: String,
    /// Output bus (default "master"; "master" itself has no output).
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default = "default_one")]
    pub gain: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub duck: Option<DuckSpec>,
    /// Enable tanh soft-clip limiter on this bus.
    #[serde(default)]
    pub limiter: bool,
}

/// Sidechain ducking: lower this bus while "source" bus is loud.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DuckSpec {
    pub source: String,
    #[serde(default = "default_duck_threshold")]
    pub threshold_db: f32,
    #[serde(default = "default_duck_amount")]
    pub amount_db: f32,
    #[serde(default = "default_duck_attack")]
    pub attack_ms: f32,
    #[serde(default = "default_duck_release")]
    pub release_ms: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SfxSpec {
    pub name: String,
    #[serde(default = "default_sfx_bus")]
    pub bus: String,
    #[serde(default = "default_one")]
    pub gain: f32,
    /// Enable 3D positioning (distance attenuation + stereo panning) relative to the listener.
    #[serde(default)]
    pub spatial: bool,
    #[serde(default)]
    pub rolloff: RolloffSpec,
    #[serde(default = "default_min_distance")]
    pub min_distance: f32,
    #[serde(default = "default_max_distance")]
    pub max_distance: f32,
    pub layers: Vec<SfxLayerSpec>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RolloffSpec {
    #[default]
    Inverse,
    Linear,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaveformSpec {
    #[default]
    Sine,
    Triangle,
    Saw,
    Square,
    WhiteNoise,
    PinkNoise,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SfxLayerSpec {
    #[serde(default)]
    pub generator: WaveformSpec,
    #[serde(default = "default_freq")]
    pub frequency: f32,
    #[serde(default = "default_one")]
    pub gain: f32,
    /// Layer duration in seconds.
    #[serde(default = "default_duration")]
    pub duration: f32,
    /// Start offset in seconds.
    #[serde(default)]
    pub delay: f32,
    #[serde(default)]
    pub adsr: AdsrSpec,
    /// Linear pitch glide from "frequency" to "pitch_sweep.to" over "pitch_sweep.time" seconds.
    #[serde(default)]
    pub pitch_sweep: Option<PitchSweepSpec>,
    /// Vibrato / frequency modulation.
    #[serde(default)]
    pub fm: Option<FmSpec>,
    #[serde(default)]
    pub filter: Option<FilterSpec>,
}

fn default_attack() -> f32 {
    0.005
}
fn default_decay() -> f32 {
    0.05
}
fn default_sustain() -> f32 {
    0.7
}
fn default_release() -> f32 {
    0.1
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AdsrSpec {
    #[serde(default = "default_attack")]
    pub attack: f32,
    #[serde(default = "default_decay")]
    pub decay: f32,
    #[serde(default = "default_sustain")]
    pub sustain: f32,
    #[serde(default = "default_release")]
    pub release: f32,
}

impl Default for AdsrSpec {
    fn default() -> Self {
        Self {
            attack: default_attack(),
            decay: default_decay(),
            sustain: default_sustain(),
            release: default_release(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PitchSweepSpec {
    pub to: f32,
    #[serde(default)]
    pub time: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FmSpec {
    pub rate_hz: f32,
    /// Peak deviation in Hz.
    pub depth_hz: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FilterSpec {
    pub kind: FilterKindSpec,
    pub cutoff_hz: f32,
    #[serde(default = "default_q")]
    pub q: f32,
}

fn default_q() -> f32 {
    0.707
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterKindSpec {
    LowPass,
    HighPass,
    BandPass,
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
    /// An entity uses a Sculta/GLB mesh resolved to real geometry with at least "min_triangles".
    ScultaModelLoaded {
        selector: String,
        #[serde(default)]
        min_triangles: usize,
    },
    /// The named SFX was triggered at least "min_count" times (default 1).
    AudioEventFired {
        sfx: String,
        #[serde(default = "default_min_count")]
        min_count: usize,
    },
    /// Peak level of a bus over the run is at least "min_db".
    AudioBusPeakAbove {
        bus: String,
        min_db: f32,
    },
    /// No bus reported clipping during the run.
    AudioNoClipping,
    /// Verify procedural skeletal animation sampling + blending + skinning palette is bitwise deterministic at `tick`.
    AnimPoseDeterministic {
        #[serde(default = "default_anim_joints")]
        joints: usize,
        #[serde(default)]
        tick: u64,
    },
    /// Load a declarative UI JSON spec, run deterministic layout, and verify node count / interactivity / layout hash stability.
    UiSnapshotValid {
        ui_path: String,
        #[serde(default = "default_min_count")]
        min_nodes: usize,
        #[serde(default)]
        expected_interactive: Option<usize>,
    },
    /// Verify deterministic navmesh build + A* + funnel pathfinding yields bit-identical path_hash.
    NavPathDeterministic {
        start: [f32; 3],
        goal: [f32; 3],
        #[serde(default = "default_true_assert")]
        smooth: bool,
        #[serde(default)]
        min_length: Option<f32>,
        #[serde(default)]
        max_length: Option<f32>,
    },
    /// Проверить детерминированность скрипта и, при необходимости, значение поля.
    ScriptDeterministic {
        #[serde(default)]
        script: Option<String>,
        #[serde(default)]
        scene: Option<String>,
        #[serde(default = "default_script_ticks")]
        ticks: u64,
        #[serde(default)]
        expected_state_hash: Option<String>,
        #[serde(default)]
        entity: Option<String>,
        #[serde(default)]
        field: Option<String>,
        #[serde(default)]
        expected: Option<f64>,
    },
    /// Проверить детерминированность hot-reload и число применённых/отклонённых изменений.
    HotReloadDeterministic {
        #[serde(default)]
        scenario: Option<String>,
        #[serde(default)]
        expected_applied: Option<usize>,
        #[serde(default)]
        expected_rejected: Option<usize>,
        #[serde(default)]
        expected_reload_hash: Option<String>,
    },
    /// Проверить бюджет треугольников и детерминированность разреза виртуальной геометрии.
    VirtualGeometryBudget {
        #[serde(default)]
        scene: Option<String>,
        #[serde(default = "default_vg_budget")]
        triangle_budget: u32,
        #[serde(default)]
        error_threshold: f32,
        #[serde(default)]
        min_levels: u32,
        /// Дополнительно дважды отрендерить кадр через Visibility Buffer.
        #[serde(default)]
        render: bool,
    },
    /// Единая симуляция со скриптами и физикой воспроизводится после сетевого rollback.
    UnifiedRollbackDeterministic {
        #[serde(default)]
        scenario: Option<String>,
        #[serde(default)]
        expected_state_hash: Option<String>,
        #[serde(default)]
        min_rollbacks: u64,
        #[serde(default)]
        expected_reloads: Option<usize>,
    },
    /// Запечённый DAG загружается без перестроения, а GPU не удаляет видимые кластеры.
    ClusterCullingConservative {
        #[serde(default)]
        pack: Option<String>,
        #[serde(default)]
        asset: Option<String>,
        /// auto, gpu или cpu.
        #[serde(default)]
        backend: Option<String>,
        #[serde(default)]
        expected_build_hash: Option<String>,
        #[serde(default)]
        min_visible: usize,
    },
    /// GPU-driven кадр большого мира: GPU-отсечение без потерь кластеров, Hi-Z на GPU, косвенная
    /// растеризация в VisBuffer и замеряемые кадры без обязательного чтения GPU→CPU.
    GpuDrivenFrame {
        #[serde(default)]
        grid: Option<u32>,
        #[serde(default)]
        detail: Option<u32>,
        #[serde(default)]
        min_instances: usize,
    },
    /// Персонаж (контроллер + анимационный граф + ragdoll) даёт одинаковый SHA-256 при двойном прогоне.
    CharacterDeterministic {
        #[serde(default)]
        scenario: Option<String>,
        #[serde(default)]
        expected_sha256: Option<String>,
        #[serde(default)]
        min_jumps: u32,
        #[serde(default)]
        require_ragdoll: bool,
    },
    /// Реплей GRP1 и возобновление из бинарной точки GCP1 (со звуком) совпадают по хэшам каждого тика.
    ReplayVerified {
        #[serde(default)]
        scenario: Option<String>,
    },
    /// Поздний вход по UDP loopback: снимок GLJ1 + фрагменты GFR1/GNK1, клиенты сходятся с сервером.
    LateJoinSynced {
        #[serde(default)]
        scenario: Option<String>,
        #[serde(default)]
        ticks: Option<u64>,
        #[serde(default)]
        join_tick: Option<u64>,
    },
    /// GPU-выбор LOD-среза (Этап 16): срез на GPU бит-в-бит совпадает с CPU-эталоном.
    GpuLodExact {
        #[serde(default)]
        grid: Option<u32>,
        #[serde(default)]
        gpu_page_slots: Option<usize>,
    },
    /// Открытый мир (Этап 16): страницы DAG читаются с диска (.gpk, сжатые) по GPU-обратной
    /// связи в пределах бюджета памяти, тайлы с Floating Origin.
    OpenWorldStreamed {
        #[serde(default)]
        frames: Option<u32>,
        #[serde(default)]
        memory_bytes: Option<usize>,
    },
    /// Ragdoll (Этап 16): шарниры и пределы swing/twist в допуске, поза записывается в скелет.
    RagdollWithinLimits {
        #[serde(default)]
        scenario: Option<String>,
        #[serde(default)]
        max_anchor_error: Option<f32>,
    },
    /// Сетевой персонаж (Этап 16): два персонажа по сети с потерями, шифрование, ресинк, без рассинхронизации.
    NetCharacterSynced {
        #[serde(default)]
        scenario: Option<String>,
        #[serde(default)]
        ticks: Option<u64>,
        #[serde(default)]
        loss_pct: Option<f32>,
    },
    /// Render the reference VisBuffer+DDGI scene and compare against a golden PNG with SSIM/PSNR tolerances.
    ImageMatchesReference {
        reference_png: String,
        #[serde(default = "default_ref_width")]
        width: u32,
        #[serde(default = "default_ref_height")]
        height: u32,
        #[serde(default = "default_min_ssim")]
        min_ssim: f64,
        #[serde(default = "default_min_psnr")]
        min_psnr_db: f64,
        #[serde(default = "default_max_mae")]
        max_mae: f64,
        #[serde(default = "default_true_assert")]
        ddgi: bool,
    },
}

fn default_script_ticks() -> u64 {
    20
}
fn default_vg_budget() -> u32 {
    10_000
}
fn default_true_assert() -> bool {
    true
}
fn default_ref_width() -> u32 {
    320
}
fn default_ref_height() -> u32 {
    240
}
fn default_min_ssim() -> f64 {
    0.99
}
fn default_min_psnr() -> f64 {
    38.0
}
fn default_max_mae() -> f64 {
    1.5
}

fn default_anim_joints() -> usize {
    16
}

fn default_min_count() -> usize {
    1
}
