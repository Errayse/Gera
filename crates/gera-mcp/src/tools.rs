use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Declarative MCP tool descriptor returned by `tools/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDescriptor {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ValidateArgs {
    /// Optional path to a .json or .ron file.
    pub path: Option<String>,
    /// Optional inline JSON string to validate.
    pub json: Option<String>,
    /// Spec kind: "auto", "scene", "project", or "test".
    #[serde(default = "default_auto")]
    pub kind: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct LoadSceneArgs {
    /// Session identifier to store the loaded world under.
    #[serde(default = "default_session")]
    pub session_id: String,
    /// Optional path to a .json or .ron scene file.
    pub path: Option<String>,
    /// Optional inline scene JSON string.
    pub scene_json: Option<String>,
    /// Deterministic PRNG seed.
    #[serde(default)]
    pub seed: u64,
    /// Fixed simulation rate in Hz.
    #[serde(default = "default_hz")]
    pub fixed_hz: u16,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct InputArg {
    pub tick: Option<u64>,
    pub action: String,
    #[serde(default = "default_true")]
    pub pressed: bool,
    pub axis: Option<[f32; 2]>,
    pub client_id: Option<u8>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct StepObserveRenderArgs {
    #[serde(default = "default_session")]
    pub session_id: String,
    /// Optional input events to inject before stepping.
    #[serde(default)]
    pub inputs: Vec<InputArg>,
    /// Number of fixed simulation ticks to advance.
    #[serde(default = "default_one_u64")]
    pub ticks: u64,
    /// When true, return full entity list instead of compact delta since previous observation.
    #[serde(default)]
    pub full_snapshot: bool,
    /// When true, perform a deterministic headless PNG render via gera-headless.
    #[serde(default)]
    pub render: bool,
    #[serde(default = "default_width")]
    pub render_width: u32,
    #[serde(default = "default_height")]
    pub render_height: u32,
    /// "single" or "quad".
    #[serde(default = "default_view")]
    pub render_view: String,
    /// Optional PNG output path; defaults to a temporary file under /tmp.
    pub render_out_path: Option<String>,
    /// When true and render is enabled, include base64-encoded PNG bytes in the JSON output.
    #[serde(default)]
    pub include_base64: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct InspectArgs {
    #[serde(default = "default_session")]
    pub session_id: String,
    /// Optional Gera selector (e.g. "*", "@player", "tag:actor").
    pub selector: Option<String>,
    /// Optional tick for delta inspection.
    pub since_tick: Option<u64>,
    /// Run Spatial Contact Graph lint.
    #[serde(default)]
    pub lint_spatial: bool,
    /// Include audio inspection telemetry.
    #[serde(default = "default_true")]
    pub include_audio: bool,
    /// Include physics contact records.
    #[serde(default = "default_true")]
    pub include_contacts: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TestArgs {
    /// Path to a .test.json or .test.ron file.
    pub test_path: Option<String>,
    /// Optional inline test JSON (requires scene_json or scene path).
    pub test_json: Option<String>,
    /// Optional inline scene JSON paired with test_json.
    pub scene_json: Option<String>,
    #[serde(default)]
    pub randomize_schedule: bool,
    #[serde(default = "default_three")]
    pub schedule_seeds: usize,
    /// When >= 1, run 1-server + N-client deterministic multiplayer sync check.
    #[serde(default)]
    pub net_clients: usize,
    #[serde(default = "default_two_u32")]
    pub net_latency_ticks: u32,
    #[serde(default)]
    pub net_loss_pct: f32,
    #[serde(default = "default_budget")]
    pub net_budget_ticks: u64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct NetSimArgs {
    /// Optional existing session_id to take the scene from.
    pub session_id: Option<String>,
    /// Optional path to a scene file.
    pub scene_path: Option<String>,
    /// Optional inline scene JSON.
    pub scene_json: Option<String>,
    #[serde(default = "default_two_usize")]
    pub clients: usize,
    #[serde(default = "default_twenty_u64")]
    pub ticks: u64,
    #[serde(default = "default_budget")]
    pub budget_ticks: u64,
    #[serde(default = "default_two_u32")]
    pub latency_ticks: u32,
    #[serde(default)]
    pub jitter_ticks: u32,
    #[serde(default)]
    pub packet_loss_pct: f32,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_hz")]
    pub fixed_hz: u16,
    #[serde(default)]
    pub inputs: Vec<InputArg>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct BenchArgs {
    /// Number of entities for SoA ECS benchmark.
    #[serde(default = "default_bench_entities")]
    pub entities: usize,
    /// Number of ticks for ECS benchmark.
    #[serde(default = "default_twenty_usize")]
    pub ticks: usize,
    /// Number of clients for delta-snapshot/rollback net benchmark.
    #[serde(default = "default_two_usize")]
    pub net_clients: usize,
    /// Number of ticks for net benchmark.
    #[serde(default = "default_twenty_u64")]
    pub net_ticks: u64,
}


#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct PackArgs {
    /// "compile" (scene -> .gpk) or "inspect" (load and verify a .gpk).
    #[serde(default = "default_compile")]
    pub mode: String,
    /// Scene path (.json/.ron) for compile, or .gpk path for inspect.
    pub path: String,
    /// Optional output .gpk path for compile (default: input path with .gpk extension).
    pub output: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct AnimInspectArgs {
    /// Number of joints (16 uses procedural humanoid; any other value uses procedural chain).
    #[serde(default = "default_sixteen")]
    pub joints: usize,
    /// Fixed simulation tick to sample.
    #[serde(default)]
    pub tick: u64,
    /// Fixed simulation rate in Hz.
    #[serde(default = "default_hz")]
    pub sim_hz: u16,
    /// Optional blend weight in [0.0, 1.0] against secondary clip.
    #[serde(default)]
    pub blend_weight: f32,
    /// Use additive blending instead of linear blending when blend_weight > 0.
    #[serde(default)]
    pub additive: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct UiSnapshotArgs {
    /// Optional path to a declarative UI JSON file. If omitted and ui_json is omitted, uses the built-in demo HUD.
    pub path: Option<String>,
    /// Optional inline declarative UI JSON string.
    pub ui_json: Option<String>,
    /// Optional viewport override [width, height].
    pub viewport: Option<[f32; 2]>,
    /// Optional PNG output path to rasterize the UI deterministically.
    pub png_out: Option<String>,
}

fn default_sixteen() -> usize {
    16
}

fn default_compile() -> String {
    "compile".to_owned()
}

fn default_auto() -> String {
    "auto".to_owned()
}
fn default_session() -> String {
    "default".to_owned()
}
fn default_hz() -> u16 {
    60
}
fn default_true() -> bool {
    true
}
fn default_one_u64() -> u64 {
    1
}
fn default_width() -> u32 {
    320
}
fn default_height() -> u32 {
    240
}
fn default_view() -> String {
    "single".to_owned()
}
fn default_three() -> usize {
    3
}
fn default_two_u32() -> u32 {
    2
}
fn default_two_usize() -> usize {
    2
}
fn default_twenty_u64() -> u64 {
    20
}
fn default_twenty_usize() -> usize {
    20
}
fn default_budget() -> u64 {
    30
}
fn default_seed() -> u64 {
    42
}
fn default_bench_entities() -> usize {
    10_000
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct NavPathArgs {
    /// Start world position `[x, y, z]`.
    #[serde(default = "default_nav_start")]
    pub start: [f32; 3],
    /// Goal world position `[x, y, z]`.
    #[serde(default = "default_nav_goal")]
    pub goal: [f32; 3],
    /// Optional `.gpk` file path to extract geometry from (uses built-in procedural arena if omitted).
    pub gpk_path: Option<String>,
    /// Apply deterministic funnel/string-pulling smoothing.
    #[serde(default = "default_true")]
    pub smooth: bool,
    /// Optional number of ORCA crowd agents to simulate for 60 ticks.
    #[serde(default)]
    pub crowd_agents: Option<usize>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct RenderVisBufferArgs {
    /// Output image width in pixels.
    #[serde(default = "default_vis_w")]
    pub width: u32,
    /// Output image height in pixels.
    #[serde(default = "default_vis_h")]
    pub height: u32,
    /// Enable DDGI octahedral irradiance probes.
    #[serde(default = "default_true")]
    pub ddgi: bool,
    /// Visualization mode: "pbr_ddgi", "meshlet_id", "triangle_id", or "ddgi_only".
    #[serde(default = "default_vis_mode")]
    pub mode: String,
    /// Optional output PNG path.
    pub out_png: Option<String>,
    /// Optional reference PNG path to compare against using pure-Rust SSIM/PSNR.
    pub reference_png: Option<String>,
}

fn default_nav_start() -> [f32; 3] { [-7.0, 0.0, 0.0] }
fn default_nav_goal() -> [f32; 3] { [7.0, 0.0, 0.0] }
fn default_vis_w() -> u32 { 320 }
fn default_vis_h() -> u32 { 240 }
fn default_vis_mode() -> String { "pbr_ddgi".to_owned() }

fn to_schema_value<T: JsonSchema>() -> Value {
    serde_json::to_value(schema_for!(T)).unwrap_or_else(|_| serde_json::json!({ "type": "object" }))
}

/// Build the full list of MCP tools with auto-generated JSON schemas.
pub fn list_tool_descriptors() -> Vec<McpToolDescriptor> {
    vec![
        McpToolDescriptor {
            name: "gera_validate".to_owned(),
            description: "Statically validate a Gera scene, project, or test spec from a file path or inline JSON.".to_owned(),
            input_schema: to_schema_value::<ValidateArgs>(),
        },
        McpToolDescriptor {
            name: "gera_load_scene".to_owned(),
            description: "Load a Gera scene (from path or inline JSON) into a named world session.".to_owned(),
            input_schema: to_schema_value::<LoadSceneArgs>(),
        },
        McpToolDescriptor {
            name: "gera_step_observe_render".to_owned(),
            description: "Fused 1-turn AI primitive: inject optional inputs, advance N ticks, return compact ECS diff + physics/audio telemetry + state_hash + optional headless PNG render.".to_owned(),
            input_schema: to_schema_value::<StepObserveRenderArgs>(),
        },
        McpToolDescriptor {
            name: "gera_inspect".to_owned(),
            description: "Inspect entities, components, physics contacts, audio telemetry, and optional Spatial Contact Graph lint for a session.".to_owned(),
            input_schema: to_schema_value::<InspectArgs>(),
        },
        McpToolDescriptor {
            name: "gera_test".to_owned(),
            description: "Execute a declarative .test.json integration test, optionally with schedule randomization and --net-clients multiplayer verification.".to_owned(),
            input_schema: to_schema_value::<TestArgs>(),
        },
        McpToolDescriptor {
            name: "gera_net_sim".to_owned(),
            description: "Run a deterministic 1-server + N-client multiplayer simulation with configurable latency, jitter, packet loss, and convergence budget.".to_owned(),
            input_schema: to_schema_value::<NetSimArgs>(),
        },
        McpToolDescriptor {
            name: "gera_bench".to_owned(),
            description: "Run built-in SoA ECS and multiplayer delta-snapshot/rollback microbenchmarks and return structured JSON metrics.".to_owned(),
            input_schema: to_schema_value::<BenchArgs>(),
        },
        McpToolDescriptor {
            name: "gera_pack".to_owned(),
            description: "Compile a declarative scene into a deterministic zero-copy GPU-ready .gpk v1 asset pack (mode=compile), or load a .gpk, verify SHA-256 and return its embedded JSON manifest (mode=inspect).".to_owned(),
            input_schema: to_schema_value::<PackArgs>(),
        },
        McpToolDescriptor {
            name: "gera_anim_inspect".to_owned(),
            description: "Sample and optionally blend a deterministic SoA skeletal animation at a fixed tick, returning joint world positions, pose_hash, palette_hash, and quantization ratio.".to_owned(),
            input_schema: to_schema_value::<AnimInspectArgs>(),
        },
        McpToolDescriptor {
            name: "gera_ui_snapshot".to_owned(),
            description: "Parse and lay out a declarative AI-native UI tree (from path, inline JSON, or built-in demo HUD), returning an AccessKit-inspired UiSnapshot JSON with layout_hash and optional PNG rasterization.".to_owned(),
            input_schema: to_schema_value::<UiSnapshotArgs>(),
        },
        McpToolDescriptor {
            name: "gera_nav_path".to_owned(),
            description: "Build a deterministic heightfield navmesh (from .gpk or built-in arena), execute A* + funnel string-pulling pathfinding, and optionally run ORCA local avoidance, returning waypoints, navmesh_hash, and path_hash.".to_owned(),
            input_schema: to_schema_value::<NavPathArgs>(),
        },
        McpToolDescriptor {
            name: "gera_render_visbuffer".to_owned(),
            description: "Render a 3D scene headless via R32Uint Visibility Buffer + DDGI octahedral irradiance probes (wgpu/Lavapipe), optionally writing PNG and comparing against a reference PNG via SSIM/PSNR.".to_owned(),
            input_schema: to_schema_value::<RenderVisBufferArgs>(),
        },
        McpToolDescriptor {
            name: "gera_script".to_owned(),
            description: "Скомпилировать и выполнить детерминированный скрипт Q32.32 с лимитом топлива; возвращает script_hash, состояние и ошибки с указанием узла.".to_owned(),
            input_schema: to_schema_value::<crate::phase13::ScriptArgs>(),
        },
        McpToolDescriptor {
            name: "gera_hot_reload".to_owned(),
            description: "Запустить детерминированный hot-reload сцен, UI, скриптов и .gpk-оверлеев на границе тика; поддерживает живые сессии и возвращает reload_hash и журнал.".to_owned(),
            input_schema: to_schema_value::<crate::phase13::HotReloadArgs>(),
        },
        McpToolDescriptor {
            name: "gera_virtual_geometry".to_owned(),
            description: "Построить DAG кластерных LOD, выбрать разрез с бюджетом треугольников, загрузить страницы и отрендерить через Visibility Buffer; возвращает lod_hash.".to_owned(),
            input_schema: to_schema_value::<crate::phase13::VirtualGeometryArgs>(),
        },
        McpToolDescriptor {
            name: "gera_unified".to_owned(),
            description: "Запустить единую симуляцию GeraApp: скрипты, XPBD-физика, hot-reload и сетевой rollback с проверкой хэшей.".to_owned(),
            input_schema: to_schema_value::<gera_test::live::UnifiedRunArgs>(),
        },
        McpToolDescriptor {
            name: "gera_live".to_owned(),
            description: "Управлять живой сессией: запуск на паузе, step, resume, pause, точки останова, hot-reload, ввод, контрольные точки и сохранение в файл.".to_owned(),
            input_schema: to_schema_value::<gera_test::live::LiveArgs>(),
        },
        McpToolDescriptor {
            name: "gera_live_assets".to_owned(),
            description: "Показать поколения ассетов живой сессии, историю версий и журнал hot-reload.".to_owned(),
            input_schema: to_schema_value::<crate::phase14::AssetsArgs>(),
        },
        McpToolDescriptor {
            name: "gera_live_trace".to_owned(),
            description: "Получить ограниченную трассировку инструкций и эффектов скриптов с фильтрами и пагинацией.".to_owned(),
            input_schema: to_schema_value::<crate::phase14::TraceArgs>(),
        },
        McpToolDescriptor {
            name: "gera_clusters".to_owned(),
            description: "Запечь DAG кластеров в .gpk, проверить запечённый DAG или выполнить асинхронную загрузку и сравнить GPU- и CPU-отсечение.".to_owned(),
            input_schema: to_schema_value::<gera_test::clusters::ClusterArgs>(),
        },
        McpToolDescriptor {
            name: "gera_gpu_frame".to_owned(),
            description: "GPU-driven кадр большого мира: GPU Hi-Z, двухпроходное GPU-отсечение кластеров, косвенная растеризация в VisBuffer без обязательного чтения GPU→CPU и стриминг страниц DAG по GPU-обратной связи; сверка с CPU-эталоном (0 потерянных кластеров).".to_owned(),
            input_schema: to_schema_value::<gera_test::phase15::GpuFrameArgs>(),
        },
        McpToolDescriptor {
            name: "gera_character".to_owned(),
            description: "Прогнать детерминированного персонажа (контроллер-капсула, анимационный граф, ragdoll) несколько раз, сравнить SHA-256 бинарной точки GCP1, проверить реплей GRP1 и возобновление из середины; опционально записать GCP1/GRP1.".to_owned(),
            input_schema: to_schema_value::<gera_test::phase15::CharacterArgs>(),
        },
        McpToolDescriptor {
            name: "gera_replay".to_owned(),
            description: "Проверить реплей GRP1: восстановить начальную точку GCP1, воспроизвести ввод и сверить хэш единого состояния каждого тика.".to_owned(),
            input_schema: to_schema_value::<gera_test::phase15::ReplayArgs>(),
        },
        McpToolDescriptor {
            name: "gera_late_join".to_owned(),
            description: "Поздний вход клиента в единый rollback по UDP loopback: снимок GLJ1 фрагментами GFR1 с запросом пропусков GNK1, ввод GIN1, подтверждения GRB1; итоговые хэши клиентов и сервера.".to_owned(),
            input_schema: to_schema_value::<gera_test::phase15::LateJoinArgs>(),
        },
        McpToolDescriptor {
            name: "gera_gpu_lod".to_owned(),
            description: "GPU-выбор LOD-среза DAG кластеров без CPU-списка кандидатов: многопроходный обход BVH групп косвенными диспетчами, резидентность страниц из GPU-пула слотов; сверка с CPU-эталоном бит-в-бит (несовпадения, нарушения среза).".to_owned(),
            input_schema: to_schema_value::<gera_test::phase16::GpuLodArgs>(),
        },
        McpToolDescriptor {
            name: "gera_open_world".to_owned(),
            description: "Открытый мир: тайлы с Floating Origin на координатах ~1e7 м, сжатые страницы DAG в .gpk на диске, потоковая загрузка по GPU-обратной связи в пределах бюджета памяти, GPU-выбор LOD; точность, байты с диска, степень сжатия.".to_owned(),
            input_schema: to_schema_value::<gera_test::phase16::OpenWorldArgs>(),
        },
        McpToolDescriptor {
            name: "gera_ragdoll".to_owned(),
            description: "Ragdoll из твёрдых тел (XPBD) с пределами swing/twist и записью позы в скелет, IK стоп, толкание динамических тел контроллером; метрики ошибок шарниров и пределов.".to_owned(),
            input_schema: to_schema_value::<gera_test::phase16::RagdollArgs>(),
        },
        McpToolDescriptor {
            name: "gera_net_character".to_owned(),
            description: "Два сетевых персонажа по сети с потерями: рукопожатие PSK и ChaCha20-Poly1305, согласование задержки ввода по RTT, интерполяция удалённых персонажей, ресинк GLJ1 после намеренной рассинхронизации; итоговые хэши клиентов и сервера.".to_owned(),
            input_schema: to_schema_value::<gera_test::phase16::NetCharacterArgs>(),
        },
    ]
}
