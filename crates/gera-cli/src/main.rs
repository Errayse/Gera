mod bench;
mod bench13;
mod bench14;
mod bench15;
mod bench16;
mod phase13;
mod phase14;
mod phase15;
mod phase16;
mod spec_docs;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use gera_headless::{HeadlessRenderer, RenderOptions, RenderView, write_png};
use gera_inspect::{GeraInspector, serve_http};
use gera_scene::spawn_scene_headless;
use gera_schema::{
    Diagnostic, Severity, ValidationReport, load_project_file, load_scene_file, load_test_file,
    project_json_schema, scene_json_schema, test_json_schema, validate_project, validate_scene,
    validate_test,
};
use gera_test::{TestRunOptions, run_test_file};
use spec_docs::{SpecTopic, render_topic};

#[derive(Debug, Parser)]
#[command(
    name = "gera",
    version,
    about = "Gera — AI-native game engine CLI (spec, validate, run, inspect, render, test)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print compact, token-efficient engine specification or Draft 2020-12 JSON Schema
    Spec {
        #[arg(long, value_enum, default_value_t = SpecTopic::All)]
        topic: SpecTopic,
        /// Output full JSON Schema instead of compact text guide
        #[arg(long)]
        json_schema: bool,
    },
    /// Render a scene headless with its procedural audio and print AudioInspection JSON (optionally write WAV)
    Audio {
        /// Path to a .json or .ron scene file
        scene: PathBuf,
        /// Fixed ticks to simulate (each tick renders sample_rate / hz audio frames)
        #[arg(long, default_value_t = 120)]
        ticks: u64,
        /// Deterministic PRNG seed
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Fixed simulation rate in Hz
        #[arg(long, default_value_t = 60)]
        hz: u16,
        /// Optional output WAV path (16-bit stereo PCM)
        #[arg(long)]
        wav: Option<PathBuf>,
    },
    /// Statically validate a Gera scene, project, or test file (< 100 ms, no ECS/wgpu startup)
    Validate {
        /// Path to a .json or .ron spec file
        path: PathBuf,
        #[arg(long, value_enum, default_value_t = SpecKind::Auto)]
        kind: SpecKind,
        /// Emit structured JSON validation report
        #[arg(long)]
        json: bool,
        /// Print nothing on success (0 tokens when valid)
        #[arg(long, short)]
        quiet: bool,
    },
    /// Validate a scene, run it headless for N deterministic fixed ticks, and output a snapshot
    Run {
        /// Path to a .json or .ron scene file
        scene: PathBuf,
        /// Number of deterministic fixed ticks to simulate
        #[arg(long, default_value_t = 60)]
        ticks: u64,
        /// Deterministic PRNG seed
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Fixed simulation rate in Hz
        #[arg(long, default_value_t = 60)]
        hz: u16,
        /// Output final WorldSnapshot as pretty JSON
        #[arg(long)]
        json: bool,
    },
    /// Inspect ECS state (query, delta-first observe, spatial lint, or HTTP JSON-RPC 2.0 server)
    Inspect {
        /// Path to a .json or .ron scene file
        scene: PathBuf,
        /// Semantic selector filter (e.g. 'tag:actor', '@player')
        #[arg(long)]
        selector: Option<String>,
        /// Emit delta-first ObservationDelta since this tick
        #[arg(long)]
        since_tick: Option<u64>,
        /// Number of fixed ticks to advance before inspecting
        #[arg(long, default_value_t = 0)]
        ticks: u64,
        /// Run Spatial Contact Graph linter instead of entity query/observe
        #[arg(long)]
        lint_spatial: bool,
        /// Include audio state and loaded Sculta models in the JSON output
        #[arg(long)]
        audio: bool,
        /// Serve BRP-compatible JSON-RPC 2.0 over HTTP on this address (e.g. 127.0.0.1:15702)
        #[arg(long)]
        serve: Option<String>,
        /// Deterministic PRNG seed
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Fixed simulation rate in Hz
        #[arg(long, default_value_t = 60)]
        hz: u16,
        /// Emit structured JSON output
        #[arg(long)]
        json: bool,
    },
    /// Render a scene offscreen to PNG via wgpu 30 / Lavapipe (single camera or 4-view quad)
    Render {
        /// Path to a .json or .ron scene file
        scene: PathBuf,
        /// Named scene camera to use in single-view mode
        #[arg(long)]
        camera: Option<String>,
        /// Viewport layout: single camera or 2x2 studio quad contact sheet
        #[arg(long, value_enum, default_value_t = RenderViewArg::Single)]
        view: RenderViewArg,
        /// Semantic selector to auto-frame camera(s) around
        #[arg(long)]
        focus: Option<String>,
        /// Output PNG width in pixels
        #[arg(long, default_value_t = 800)]
        width: u32,
        /// Output PNG height in pixels
        #[arg(long, default_value_t = 600)]
        height: u32,
        /// Fixed ticks to simulate before rendering
        #[arg(long, default_value_t = 0)]
        ticks: u64,
        /// Output PNG path
        #[arg(long, default_value = "render.png")]
        out: PathBuf,
        /// Optional JSON render manifest output path
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Deterministic PRNG seed
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Fixed simulation rate in Hz
        #[arg(long, default_value_t = 60)]
        hz: u16,
        /// Use R32Uint Visibility Buffer pipeline instead of classic forward PBR
        #[arg(long)]
        visbuffer: bool,
        /// Enable DDGI octahedral irradiance probes (used with --visbuffer)
        #[arg(long)]
        ddgi: bool,
        /// Visibility Buffer debug/shading mode: pbr_ddgi, meshlet_id, triangle_id, ddgi_only
        #[arg(long, default_value = "pbr_ddgi")]
        vis_mode: String,
        /// Optional reference PNG path to compare against with pure-Rust SSIM/PSNR
        #[arg(long)]
        reference: Option<PathBuf>,
        #[command(flatten)]
        virtual_args: phase13::VirtualArgs,
    },
    /// Run a declarative .test.json / .test.ron deterministic integration test
    Test {
        /// Path to a .test.json or .test.ron file
        test_file: PathBuf,
        /// Re-run with gera-ecs Schedule shuffle_seed to catch ordering bugs
        #[arg(long)]
        randomize_schedule: bool,
        /// Number of randomized schedule seeds to run when --randomize-schedule is set
        #[arg(long, default_value_t = 3)]
        schedule_seeds: usize,
        /// When >= 1, also run a 1-server + N-client deterministic multiplayer sync check via gera-net
        #[arg(long, default_value_t = 0)]
        net_clients: usize,
        /// Simulated one-way latency in ticks for --net-clients
        #[arg(long, default_value_t = 2)]
        net_latency_ticks: u32,
        /// Simulated packet loss percentage (0.0..100.0) for --net-clients
        #[arg(long, default_value_t = 0.0)]
        net_loss_pct: f32,
        /// Maximum extra ticks allowed for clients to converge to the server hash
        #[arg(long, default_value_t = 30)]
        net_budget_ticks: u64,
        /// Emit structured JSON test report
        #[arg(long)]
        json: bool,
    },
    /// Compile a scene (.json/.ron) into a zero-copy GPU-ready .gpk v1 asset pack, or inspect a .gpk
    Pack {
        /// Scene file (.json/.ron) to compile, or .gpk file when --inspect is set
        path: PathBuf,
        /// Output .gpk path (default: input path with .gpk extension)
        #[arg(long, short)]
        out: Option<PathBuf>,
        /// Load and verify a .gpk, printing its JSON manifest and load metrics
        #[arg(long)]
        inspect: bool,
    },
    /// Sample, blend, inspect, or bake (.gpk) deterministic SoA skeletal animations
    Anim {
        /// Inspect skeleton pose & skinning palette as JSON
        #[arg(long)]
        inspect: bool,
        /// Number of joints (16 = procedural humanoid, other = procedural chain)
        #[arg(long, default_value_t = 16)]
        joints: usize,
        /// Fixed simulation tick to sample
        #[arg(long, default_value_t = 0)]
        tick: u64,
        /// Fixed simulation rate in Hz
        #[arg(long, default_value_t = 60)]
        hz: u16,
        /// Blend weight in [0.0, 1.0] against secondary clip
        #[arg(long, default_value_t = 0.0)]
        blend_weight: f32,
        /// Use additive blending instead of linear blending
        #[arg(long)]
        additive: bool,
        /// Optional output .gpk path to bake skeleton + clips as POD sections
        #[arg(long)]
        gpk_out: Option<PathBuf>,
        /// Output Draft 2020-12 JSON Schemas for SkeletonSpec and AnimClipSpec
        #[arg(long)]
        schema: bool,
    },
    /// Parse, lay out, inspect (JSON snapshot), or rasterize (PNG) a declarative AI-native UI tree
    Ui {
        /// Optional path to a declarative UI JSON file (uses built-in demo HUD if omitted)
        path: Option<PathBuf>,
        /// Emit AccessKit-inspired UiSnapshot JSON
        #[arg(long)]
        snapshot: bool,
        /// Optional PNG output path for deterministic headless UI rasterization
        #[arg(long)]
        png: Option<PathBuf>,
        /// Optional viewport width override
        #[arg(long)]
        width: Option<f32>,
        /// Optional viewport height override
        #[arg(long)]
        height: Option<f32>,
        /// Output Draft 2020-12 JSON Schema for UiTreeSpec
        #[arg(long)]
        schema: bool,
    },
    /// Build deterministic navmesh, run A* + funnel pathfinding, ORCA crowd avoidance, or export JSON Schema
    Nav {
        /// Optional .gpk archive to extract triangle geometry from (uses built-in arena if omitted)
        #[arg(long)]
        gpk: Option<PathBuf>,
        /// Optional output .gpk path to bake NavMesh (AssetKind::NavMesh) into
        #[arg(long)]
        gpk_out: Option<PathBuf>,
        /// Execute a deterministic A* + funnel path query
        #[arg(long)]
        path: bool,
        /// Start world coordinate as x,y,z
        #[arg(long, default_value = "-7,0,0", allow_hyphen_values = true)]
        start: String,
        /// Goal world coordinate as x,y,z
        #[arg(long, default_value = "7,0,0", allow_hyphen_values = true)]
        goal: String,
        /// Disable funnel/string-pulling smoothing
        #[arg(long)]
        no_smooth: bool,
        /// Optional number of ORCA local-avoidance crowd agents to simulate
        #[arg(long, default_value_t = 0)]
        crowd_agents: usize,
        /// Number of fixed ticks to run ORCA crowd simulation
        #[arg(long, default_value_t = 120)]
        crowd_ticks: usize,
        /// Output Draft 2020-12 JSON Schemas for NavPathQuery and AgentConfig
        #[arg(long)]
        schema: bool,
    },
    /// Скомпилировать и выполнить детерминированный скрипт (JSON -> байткод Q32.32)
    Script(phase13::ScriptArgs),
    /// Запустить детерминированный hot-reload сцен, UI, скриптов и .gpk-оверлеев
    Reload(phase13::ReloadArgs),
    /// Единая симуляция: скрипты, XPBD-физика, hot-reload, checkpoint и сетевой rollback
    Unified(phase14::UnifiedCli),
    /// Интерактивная live-инспекция и пошаговое выполнение через JSONL
    Live(phase14::LiveCli),
    /// Запекание DAG кластеров в .gpk, потоковая загрузка и GPU/CPU-отсечение
    Clusters {
        #[command(subcommand)]
        command: phase14::ClustersCli,
    },
    /// GPU-driven кадр большого мира: GPU Hi-Z, GPU-отсечение, косвенный VisBuffer, стриминг по GPU-обратной связи
    GpuFrame(phase15::GpuFrameCli),
    /// Детерминированный персонаж: контроллер-капсула, анимационный граф, ragdoll, GCP1/GRP1
    Character(phase15::CharacterCli),
    /// Проверить реплей GRP1 (ввод + хэши каждого тика)
    Replay(phase15::ReplayCli),
    /// Поздний вход клиента в единый rollback по UDP loopback (GLJ1 + GFR1/GNK1)
    LateJoin(phase15::LateJoinCli),
    /// GPU-выбор LOD-среза без CPU-списка кандидатов, сверка с CPU-эталоном
    GpuLod(phase16::GpuLodCli),
    /// Открытый мир: тайлы с Floating Origin, сжатые страницы .gpk с диска по GPU-обратной связи
    OpenWorld(phase16::OpenWorldCli),
    /// Ragdoll с пределами swing/twist, запись позы, IK стоп, толкание тел
    Ragdoll(phase16::RagdollCli),
    /// Два сетевых персонажа по сети с потерями: шифрование, задержка ввода, интерполяция, ресинк
    NetCharacter(phase16::NetCharacterCli),
    /// Run the AI-native Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio
    Mcp,
    /// Export Draft 2020-12 JSON Schemas (project, scene, test) to a directory
    SchemaExport {
        #[arg(long, default_value = "schemas")]
        out_dir: PathBuf,
    },
    /// Run native gera-ecs + gera-jobs + GeraApp performance benchmark and emit JSON report
    Bench {
        /// Number of entities for SoA ECS spawn/iter/despawn benchmark
        #[arg(long, default_value_t = 100_000)]
        entities: usize,
        /// Number of simulation ticks to average
        #[arg(long, default_value_t = 100)]
        ticks: usize,
        /// Run only the multiplayer delta-snapshot and rollback network benchmark
        #[arg(long)]
        net: bool,
        /// Run only the zero-copy .gpk asset pipeline benchmark (section assets_gpk)
        #[arg(long)]
        assets: bool,
        /// Run only the skeletal animation benchmark (section anim)
        #[arg(long)]
        anim: bool,
        /// Run only the AI-native UI layout/rasterize benchmark (section ui)
        #[arg(long)]
        ui: bool,
        /// Run only the deterministic navigation + ORCA avoidance benchmark (section nav)
        #[arg(long)]
        nav: bool,
        /// Run only the Visibility Buffer + DDGI headless frame benchmark (section visbuffer)
        #[arg(long)]
        visbuffer: bool,
        /// Только бенчмарк детерминированного скриптинга (section script)
        #[arg(long)]
        script: bool,
        /// Только бенчмарк hot-reload (section hot_reload)
        #[arg(long)]
        hot_reload: bool,
        /// Только бенчмарк виртуальной геометрии (section virtual_geometry)
        #[arg(long)]
        virtual_geometry: bool,
        /// Только бенчмарк единого рантайма и запечённых кластеров (section unified)
        #[arg(long)]
        unified: bool,
        /// Только бенчмарки Этапа 15: GPU-driven кадр, персонаж, GCP1/GRP1, поздний вход (section phase15)
        #[arg(long)]
        phase15: bool,
        /// Только бенчмарки Этапа 16: GPU-LOD, открытый мир, ragdoll/IK, сетевой персонаж, шифрование (section phase16)
        #[arg(long)]
        phase16: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SpecKind {
    Auto,
    Scene,
    Project,
    Test,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum RenderViewArg {
    Single,
    Quad,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Spec { topic, json_schema } => run_spec(topic, json_schema),
        Command::Audio {
            scene,
            ticks,
            seed,
            hz,
            wav,
        } => run_audio_cmd(&scene, ticks, seed, hz, wav.as_deref()),
        Command::Validate {
            path,
            kind,
            json,
            quiet,
        } => run_validate(&path, kind, json, quiet),
        Command::Run {
            scene,
            ticks,
            seed,
            hz,
            json,
        } => run_scene(&scene, ticks, seed, hz, json),
        Command::Inspect {
            scene,
            selector,
            since_tick,
            ticks,
            lint_spatial,
            audio,
            serve,
            seed,
            hz,
            json,
        } => run_inspect(
            &scene,
            selector.as_deref(),
            since_tick,
            ticks,
            lint_spatial,
            audio,
            serve.as_deref(),
            seed,
            hz,
            json,
        ),
        Command::Render {
            scene,
            camera,
            view,
            focus,
            width,
            height,
            ticks,
            out,
            manifest,
            seed,
            hz,
            visbuffer,
            ddgi,
            vis_mode,
            reference,
            virtual_args,
        } => {
            if virtual_args.virtual_geometry {
                phase13::run_virtual_render(
                    phase13::RenderParams {
                        scene: &scene,
                        camera: camera.as_deref(),
                        width,
                        height,
                        ticks,
                        seed,
                        hz,
                        out: &out,
                        manifest: manifest.as_deref(),
                        ddgi,
                        vis_mode: &vis_mode,
                        reference: reference.as_deref(),
                    },
                    &virtual_args,
                )
            } else if visbuffer {
                run_render_visbuffer(
                    width,
                    height,
                    ddgi,
                    &vis_mode,
                    &out,
                    reference.as_deref(),
                )
            } else {
                run_render(
                    &scene,
                    camera,
                    view,
                    focus,
                    width,
                    height,
                    ticks,
                    &out,
                    manifest.as_deref(),
                    seed,
                    hz,
                )
            }
        },
        Command::Test {
            test_file,
            randomize_schedule,
            schedule_seeds,
            net_clients,
            net_latency_ticks,
            net_loss_pct,
            net_budget_ticks,
            json,
        } => run_test_cmd(
            &test_file,
            randomize_schedule,
            schedule_seeds,
            net_clients,
            net_latency_ticks,
            net_loss_pct,
            net_budget_ticks,
            json,
        ),
        Command::Pack { path, out, inspect } => run_pack_cmd(&path, out.as_deref(), inspect),
        Command::Anim {
            inspect: _,
            joints,
            tick,
            hz,
            blend_weight,
            additive,
            gpk_out,
            schema,
        } => run_anim_cmd(joints, tick, hz, blend_weight, additive, gpk_out.as_deref(), schema),
        Command::Ui {
            path,
            snapshot,
            png,
            width,
            height,
            schema,
        } => run_ui_cmd(path.as_deref(), snapshot, png.as_deref(), width, height, schema),
        Command::Mcp => run_mcp_cmd(),
        Command::Script(a) => phase13::run_script(a),
        Command::Reload(a) => phase13::run_reload(a),
        Command::Unified(a) => phase14::run_unified_cmd(a),
        Command::Live(a) => phase14::run_live(a),
        Command::Clusters { command } => phase14::run_clusters(command),
        Command::GpuFrame(a) => phase15::run_gpu_frame(a),
        Command::Character(a) => phase15::run_character(a),
        Command::Replay(a) => phase15::run_replay(a),
        Command::LateJoin(a) => phase15::run_late_join(a),
        Command::GpuLod(a) => phase16::run_gpu_lod(a),
        Command::OpenWorld(a) => phase16::run_open_world(a),
        Command::Ragdoll(a) => phase16::run_ragdoll(a),
        Command::NetCharacter(a) => phase16::run_net_character(a),
        Command::SchemaExport { out_dir } => run_schema_export(&out_dir),
        Command::Nav {
            gpk,
            gpk_out,
            path,
            start,
            goal,
            no_smooth,
            crowd_agents,
            crowd_ticks,
            schema,
        } => run_nav_cmd(
            gpk.as_deref(),
            gpk_out.as_deref(),
            path,
            &start,
            &goal,
            !no_smooth,
            crowd_agents,
            crowd_ticks,
            schema,
        ),
        Command::Bench {
            entities,
            ticks,
            net,
            assets,
            anim,
            ui,
            nav,
            visbuffer,
            script,
            hot_reload,
            virtual_geometry,
            unified,
            phase15,
            phase16,
        } => {
            if phase16 {
                run_bench13(crate::bench16::run())
            } else if phase15 {
                run_bench13(crate::bench15::run())
            } else if unified {
                run_bench13(crate::bench14::run())
            } else if script {
                run_bench13(crate::bench13::run_script_bench())
            } else if hot_reload {
                run_bench13(crate::bench13::run_reload_bench())
            } else if virtual_geometry {
                run_bench13(crate::bench13::run_virtual_geometry_bench())
            } else {
                run_bench_cmd(entities, ticks, net, assets, anim, ui, nav, visbuffer)
            }
        },
    }
}

/// Resolve relative Sculta/GLB asset paths against the scene file directory first.
fn configure_assets(scene_path: &Path) {
    gera_sculta::registry::configure(scene_path.parent(), None, None);
}

/// Render a declarative scene headless (including audio) and report audio metrics / write WAV.
fn run_audio_cmd(path: &Path, ticks: u64, seed: u64, hz: u16, wav: Option<&Path>) -> ExitCode {
    let scene = match load_scene_file(path) {
        Ok(scene) => scene,
        Err(err) => {
            eprintln!("failed to load scene {}: {err}", path.display());
            return ExitCode::from(2);
        }
    };
    let report = validate_scene(&scene);
    if !report.valid {
        return emit_report(&report, false, false);
    }
    configure_assets(path);
    let (mut app, _loaded) = match spawn_scene_headless(&scene, hz, seed) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("failed to initialize scene: {err}");
            return ExitCode::from(2);
        }
    };
    app.step_ticks(ticks);
    if let Some(wav_path) = wav
        && let Err(err) = fs::write(wav_path, app.audio_wav())
    {
        eprintln!("failed to write WAV {}: {err}", wav_path.display());
        return ExitCode::from(2);
    }
    let inspection = serde_json::json!({
        "audio": app.audio_inspection(),
        "sculta_models": gera_sculta::registry::registered_models(),
        "wav": wav.map(|p| p.display().to_string()),
    });
    print_json(&inspection)
}

fn run_spec(topic: SpecTopic, json_schema: bool) -> ExitCode {
    if json_schema {
        let schema = match topic {
            SpecTopic::Test => test_json_schema(),
            SpecTopic::All
            | SpecTopic::Scene
            | SpecTopic::Mechanics
            | SpecTopic::Selectors
            | SpecTopic::Net
            | SpecTopic::Sculta => scene_json_schema(),
        };
        match serde_json::to_string_pretty(&schema) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("failed to serialize JSON schema: {err}");
                ExitCode::from(2)
            }
        }
    } else {
        println!("{}", render_topic(topic));
        ExitCode::SUCCESS
    }
}

fn detect_kind(path: &Path) -> SpecKind {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if file_name.contains("project") {
        SpecKind::Project
    } else if file_name.contains("test") {
        SpecKind::Test
    } else {
        SpecKind::Scene
    }
}

fn run_validate(path: &Path, kind: SpecKind, json: bool, quiet: bool) -> ExitCode {
    let resolved_kind = match kind {
        SpecKind::Auto => detect_kind(path),
        explicit => explicit,
    };

    let report_res = match resolved_kind {
        SpecKind::Scene | SpecKind::Auto => load_scene_file(path).map(|s| validate_scene(&s)),
        SpecKind::Project => load_project_file(path).map(|p| validate_project(&p)),
        SpecKind::Test => load_test_file(path).map(|t| validate_test(&t)),
    };

    match report_res {
        Ok(report) => emit_report(&report, json, quiet),
        Err(err) => {
            let parse_report = ValidationReport {
                valid: false,
                error_count: 1,
                warning_count: 0,
                diagnostics: vec![Diagnostic {
                    code: "E_PARSE_ERROR".to_owned(),
                    severity: Severity::Error,
                    path: path.display().to_string(),
                    message: err.to_string(),
                    hint: Some(
                        "Check JSON/RON syntax and run 'gera spec --json-schema' to verify field names."
                            .to_owned(),
                    ),
                }],
            };
            let _ = emit_report(&parse_report, json, false);
            ExitCode::from(2)
        }
    }
}

fn run_scene(path: &Path, ticks: u64, seed: u64, hz: u16, json: bool) -> ExitCode {
    let scene = match load_scene_file(path) {
        Ok(scene) => scene,
        Err(err) => {
            eprintln!("failed to load scene {}: {err}", path.display());
            return ExitCode::from(2);
        }
    };

    let report = validate_scene(&scene);
    if !report.valid {
        return emit_report(&report, json, false);
    }

    configure_assets(path);
    let (mut app, loaded) = match spawn_scene_headless(&scene, hz, seed) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("failed to initialize headless scene: {err}");
            return ExitCode::from(2);
        }
    };

    app.step_ticks(ticks);
    let snapshot = app.snapshot();

    if json {
        match serde_json::to_string_pretty(&snapshot) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("failed to serialize WorldSnapshot: {err}");
                return ExitCode::from(2);
            }
        }
    } else {
        println!(
            "Scene '{}' simulated {} tick(s) @ {} Hz (elapsed {:.4}s, seed={})",
            loaded.name,
            snapshot.clock.tick,
            snapshot.clock.fixed_hz,
            snapshot.clock.elapsed_secs,
            snapshot.seed
        );
        println!(
            "Entities: {} | Cameras: {} | Lights: {}",
            snapshot.entities.len(),
            snapshot.cameras.len(),
            snapshot.lights.len()
        );
        for e in &snapshot.entities {
            println!(
                "  @{} (id={}) pos=[{:.3}, {:.3}, {:.3}] aabb_y=[{:.3}, {:.3}] tags=[{}]",
                e.name,
                e.id.0,
                e.world_position[0],
                e.world_position[1],
                e.world_position[2],
                e.world_aabb.min[1],
                e.world_aabb.max[1],
                e.tags.join(", ")
            );
        }
    }

    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn run_inspect(
    path: &Path,
    selector: Option<&str>,
    since_tick: Option<u64>,
    ticks: u64,
    lint_spatial_flag: bool,
    audio_flag: bool,
    serve_addr: Option<&str>,
    seed: u64,
    hz: u16,
    json: bool,
) -> ExitCode {
    let scene = match load_scene_file(path) {
        Ok(scene) => scene,
        Err(err) => {
            eprintln!("failed to load scene {}: {err}", path.display());
            return ExitCode::from(2);
        }
    };

    let report = validate_scene(&scene);
    if !report.valid {
        return emit_report(&report, json, false);
    }

    configure_assets(path);
    let (app, _loaded) = match spawn_scene_headless(&scene, hz, seed) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("failed to initialize scene: {err}");
            return ExitCode::from(2);
        }
    };

    let mut inspector = GeraInspector::new(app);
    if ticks > 0 {
        let _ = inspector.step(ticks);
    }

    if let Some(addr) = serve_addr {
        eprintln!("Serving Gera JSON-RPC 2.0 (BRP-compatible) on http://{addr}");
        return match serve_http(inspector, addr) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("HTTP server error: {err}");
                ExitCode::from(2)
            }
        };
    }

    if audio_flag {
        return print_json(&serde_json::json!({
            "tick": inspector.app().clock().tick,
            "audio": inspector.audio(),
            "sculta_models": gera_sculta::registry::registered_models(),
        }));
    }

    if lint_spatial_flag {
        return match inspector.lint_spatial(selector) {
            Ok(spatial) => {
                if json {
                    print_json(&spatial)
                } else {
                    println!(
                        "Spatial lint: {} entities, {} pairs | intersecting={} contacts={} near_gaps={}",
                        spatial.entity_count,
                        spatial.pair_count,
                        spatial.intersecting.len(),
                        spatial.contacts.len(),
                        spatial.near_gaps.len()
                    );
                    for c in &spatial.intersecting {
                        println!(
                            "  [INTERSECTING] @{} <-> @{} depth={:.4}m",
                            c.a, c.b, c.penetration_depth
                        );
                    }
                    for c in &spatial.contacts {
                        println!("  [CONTACT] @{} <-> @{} dist={:.4}m", c.a, c.b, c.distance);
                    }
                    for c in &spatial.near_gaps {
                        println!("  [NEAR_GAP] @{} <-> @{} dist={:.4}m", c.a, c.b, c.distance);
                    }
                    ExitCode::SUCCESS
                }
            }
            Err(err) => {
                eprintln!("spatial lint failed: {err}");
                ExitCode::from(2)
            }
        };
    }

    if let Some(since) = since_tick {
        return match inspector.observe(since, selector) {
            Ok(delta) => {
                if json {
                    print_json(&delta)
                } else {
                    println!(
                        "Delta ticks {} -> {} ({:.4}s): spawned={} despawned={} changed={}",
                        delta.from_tick,
                        delta.to_tick,
                        delta.elapsed_secs,
                        delta.spawned.len(),
                        delta.despawned.len(),
                        delta.changed.len()
                    );
                    for c in &delta.changed {
                        println!("  [CHANGED] @{} (id={})", c.name, c.id.0);
                    }
                    ExitCode::SUCCESS
                }
            }
            Err(err) => {
                eprintln!("observe failed: {err}");
                ExitCode::from(2)
            }
        };
    }

    let sel = selector.unwrap_or("*");
    match inspector.query(sel, None) {
        Ok(res) => {
            if json {
                print_json(&res)
            } else {
                println!(
                    "Query '{}' @ tick {}: {} entity(ies)",
                    res.selector, res.tick, res.count
                );
                for e in &res.entities {
                    println!("  @{} (id={})", e.name, e.id.0);
                }
                ExitCode::SUCCESS
            }
        }
        Err(err) => {
            eprintln!("query failed: {err}");
            ExitCode::from(2)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_render(
    path: &Path,
    camera: Option<String>,
    view: RenderViewArg,
    focus: Option<String>,
    width: u32,
    height: u32,
    ticks: u64,
    out: &Path,
    manifest_path: Option<&Path>,
    seed: u64,
    hz: u16,
) -> ExitCode {
    let scene = match load_scene_file(path) {
        Ok(scene) => scene,
        Err(err) => {
            eprintln!("failed to load scene {}: {err}", path.display());
            return ExitCode::from(2);
        }
    };

    let report = validate_scene(&scene);
    if !report.valid {
        return emit_report(&report, false, false);
    }

    configure_assets(path);
    let (mut app, _loaded) = match spawn_scene_headless(&scene, hz, seed) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("failed to initialize scene: {err}");
            return ExitCode::from(2);
        }
    };

    if ticks > 0 {
        app.step_ticks(ticks);
    }

    let renderer = match HeadlessRenderer::new() {
        Ok(r) => r,
        Err(err) => {
            eprintln!("failed to initialize headless wgpu renderer: {err}");
            return ExitCode::from(2);
        }
    };

    let render_view = match view {
        RenderViewArg::Single => RenderView::Single { camera },
        RenderViewArg::Quad => RenderView::Quad,
    };

    let frame = match renderer.render_snapshot(
        &app.snapshot(),
        &RenderOptions {
            view: render_view,
            width,
            height,
            focus,
            ..Default::default()
        },
    ) {
        Ok(f) => f,
        Err(err) => {
            eprintln!("render failed: {err}");
            return ExitCode::from(2);
        }
    };

    if let Err(err) = write_png(out, frame.width, frame.height, &frame.rgba) {
        eprintln!("failed to write PNG {}: {err}", out.display());
        return ExitCode::from(2);
    }

    if let Some(mpath) = manifest_path {
        match serde_json::to_string_pretty(&frame.manifest) {
            Ok(text) => {
                if let Err(err) = fs::write(mpath, format!("{text}\n")) {
                    eprintln!("failed to write manifest {}: {err}", mpath.display());
                    return ExitCode::from(2);
                }
            }
            Err(err) => {
                eprintln!("failed to serialize manifest: {err}");
                return ExitCode::from(2);
            }
        }
    }

    println!(
        "Rendered {}x{} ({}) -> {} via {} ({})",
        frame.width,
        frame.height,
        frame.manifest.view_mode,
        out.display(),
        frame.manifest.adapter_name,
        frame.manifest.backend
    );
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn run_test_cmd(
    path: &Path,
    randomize_schedule: bool,
    schedule_seeds: usize,
    net_clients: usize,
    net_latency_ticks: u32,
    net_loss_pct: f32,
    net_budget_ticks: u64,
    json: bool,
) -> ExitCode {
    let options = TestRunOptions {
        randomize_schedule,
        schedule_seeds,
        net_clients,
        net_latency_ticks,
        net_loss_pct,
        net_budget_ticks,
        ..Default::default()
    };

    match run_test_file(path, &options) {
        Ok(report) => {
            if json {
                let code = print_json(&report);
                if code != ExitCode::SUCCESS {
                    return code;
                }
            } else {
                let status = if report.passed { "PASS" } else { "FAIL" };
                println!(
                    "[{status}] {} (scene={}, ticks={}, runs={}, determinism={})",
                    report.name,
                    report.scene,
                    report.ticks_simulated,
                    report.runs.len(),
                    report.determinism_verified
                );
                if let Some(first) = report.runs.first() {
                    for a in &first.asserts {
                        let mark = if a.passed { "ok" } else { "FAIL" };
                        println!("  [{mark}] #{}: {} — {}", a.index, a.kind, a.message);
                    }
                }
                if let Some(net) = &report.net_report {
                    let net_mark = if net.converged { "ok" } else { "FAIL" };
                    println!(
                        "  [{net_mark}] net_sync: clients={}, converged={}, ticks_to_converge={:?}, rollbacks={}, compression={:.2}x, bytes={}, server_hash={}",
                        net.clients,
                        net.converged,
                        net.ticks_to_converge,
                        net.rollback_count,
                        net.delta_compression_ratio,
                        net.bytes_sent,
                        net.server_hash
                    );
                }
            }
            if report.passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(err) => {
            eprintln!("test execution error: {err}");
            ExitCode::from(2)
        }
    }
}

/// Compile a scene into .gpk or inspect an existing .gpk pack.
fn run_pack_cmd(path: &Path, out: Option<&Path>, inspect: bool) -> ExitCode {
    use std::time::Instant;
    if inspect {
        let t0 = Instant::now();
        let archive = match gera_assets::GpkArchive::from_file(path) {
            Ok(a) => a,
            Err(err) => {
                eprintln!("failed to load .gpk {}: {err}", path.display());
                return ExitCode::from(2);
            }
        };
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let report = archive.inspect_report();
        return print_json(&serde_json::json!({
            "input": path.display().to_string(),
            "load_ms": load_ms,
            "integrity_ok": report.integrity_ok,
            "entries": report.entries,
            "bytes": report.bytes,
            "sha256": report.sha256,
            "aligned_64": report.aligned_64,
            "manifest": report.manifest,
        }));
    }
    let t0 = Instant::now();
    let bytes = match gera_assets::compile_scene_file_to_gpk(path) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("failed to compile {}: {err}", path.display());
            return ExitCode::from(2);
        }
    };
    let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let out_path = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.with_extension("gpk"));
    if let Err(err) = fs::write(&out_path, &bytes) {
        eprintln!("failed to write {}: {err}", out_path.display());
        return ExitCode::from(2);
    }
    let archive = match gera_assets::GpkArchive::from_bytes(&bytes) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("internal .gpk validation failed: {err}");
            return ExitCode::from(2);
        }
    };
    let m = archive.manifest();
    print_json(&serde_json::json!({
        "output": out_path.display().to_string(),
        "bytes": bytes.len(),
        "sha256": archive.content_sha256_hex(),
        "asset_count": m.asset_count,
        "mesh_count": m.mesh_count,
        "total_meshlets": m.total_meshlets,
        "compile_ms": compile_ms,
    }))
}

fn print_json<T: serde::Serialize>(val: &T) -> ExitCode {
    match serde_json::to_string_pretty(val) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("failed to serialize JSON: {err}");
            ExitCode::from(2)
        }
    }
}

fn emit_report(report: &ValidationReport, json: bool, quiet: bool) -> ExitCode {
    if report.valid {
        if json {
            if let Ok(text) = serde_json::to_string(report) {
                println!("{text}");
            }
        } else if !quiet {
            if report.warning_count == 0 {
                println!("OK");
            } else {
                println!("OK ({} warning(s))", report.warning_count);
                for diag in &report.diagnostics {
                    print_text_diag(diag);
                }
            }
        }
        ExitCode::SUCCESS
    } else {
        if json {
            if let Ok(text) = serde_json::to_string_pretty(report) {
                println!("{text}");
            }
        } else {
            for diag in &report.diagnostics {
                print_text_diag(diag);
            }
        }
        ExitCode::from(1)
    }
}

fn print_text_diag(diag: &Diagnostic) {
    let sev = match diag.severity {
        Severity::Error => "ERROR",
        Severity::Warning => "WARN",
    };
    eprintln!("[{sev}] {} @ {}: {}", diag.code, diag.path, diag.message);
    if let Some(hint) = &diag.hint {
        eprintln!("  hint: {hint}");
    }
}

fn run_schema_export(out_dir: &Path) -> ExitCode {
    if let Err(err) = fs::create_dir_all(out_dir) {
        eprintln!("failed to create {}: {err}", out_dir.display());
        return ExitCode::from(2);
    }

    let entries = [
        (
            "project.schema.json",
            serde_json::to_string_pretty(&project_json_schema()),
        ),
        (
            "scene.schema.json",
            serde_json::to_string_pretty(&scene_json_schema()),
        ),
        (
            "test.schema.json",
            serde_json::to_string_pretty(&test_json_schema()),
        ),
        (
            "script.schema.json",
            serde_json::to_string_pretty(&gera_script::spec::ScriptSchema::script()),
        ),
        (
            "reload.schema.json",
            serde_json::to_string_pretty(&gera_script::spec::ScriptSchema::reload()),
        ),

        ("unified.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_test::unified::UnifiedScenario>())),
        ("unified-save.schema.json", serde_json::to_string_pretty(&phase14::save_schema())),
        ("live.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_test::live::LiveArgs>())),
        ("rollback.schema.json", serde_json::to_string_pretty(&phase14::rollback_schema())),
        ("cluster-dag.schema.json", serde_json::to_string_pretty(&phase14::cluster_dag_schema())),
        ("character.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_character::CharacterScenario>())),
        ("character-report.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_character::CharacterRunReport>())),
        ("anim-graph.schema.json", serde_json::to_string_pretty(&gera_anim::AnimGraphSpec::json_schema())),
        ("gpu-frame.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_test::phase15::GpuFrameArgs>())),
        ("late-join.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_net::session::LateJoinReport>())),
        ("gpu-lod.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_test::phase16::GpuLodArgs>())),
        ("open-world.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_test::phase16::OpenWorldArgs>())),
        ("net-character.schema.json", serde_json::to_string_pretty(&phase14::schema::<gera_net::net_character::NetCharacterReport>())),
    ];

    let count = entries.len();
    for (filename, schema) in entries {
        let dest = out_dir.join(filename);
        match schema {
            Ok(text) => {
                if let Err(err) = fs::write(&dest, format!("{text}\n")) {
                    eprintln!("failed to write {}: {err}", dest.display());
                    return ExitCode::from(2);
                }
            }
            Err(err) => {
                eprintln!("failed to serialize {filename}: {err}");
                return ExitCode::from(2);
            }
        }
    }

    println!("Exported {count} JSON schemas to {}", out_dir.display());
    ExitCode::SUCCESS
}

fn run_bench13(report: serde_json::Value) -> ExitCode {
    let failed = report.get("error").is_some();
    let code = print_json(&report);
    if failed {
        ExitCode::from(1)
    } else {
        code
    }
}

fn run_mcp_cmd() -> ExitCode {
    let mut server = gera_mcp::McpServer::new();
    let stdin = io::stdin();
    let stdout = io::stdout();
    if let Err(err) = server.run_stdio(stdin.lock(), stdout.lock()) {
        eprintln!("gera mcp stdio error: {err}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_arguments)]
fn run_bench_cmd(
    entities: usize,
    ticks: usize,
    net_only: bool,
    assets_only: bool,
    anim_only: bool,
    ui_only: bool,
    nav_only: bool,
    visbuffer_only: bool,
) -> ExitCode {
    if nav_only {
        return print_json(&bench::run_nav_bench());
    }
    if visbuffer_only {
        return print_json(&bench::run_visbuffer_bench());
    }
    if anim_only {
        return print_json(&bench::run_anim_bench());
    }
    if ui_only {
        return print_json(&bench::run_ui_bench());
    }
    if assets_only {
        let report = bench::run_assets_bench();
        return print_json(&serde_json::json!({ "assets_gpk": report }));
    }
    if net_only {
        let report = bench::run_net_bench();
        return print_json(&report);
    }
    let report = bench::run_benchmark(entities, ticks);
    let mut value = serde_json::to_value(&report).unwrap_or(serde_json::Value::Null);
    let unified = crate::bench14::run();
    let failed = unified.get("error").is_some();
    if let Some(o) = value.as_object_mut() {
        o.insert("unified".to_owned(), unified);
    }
    match serde_json::to_string_pretty(&value) {
        Ok(json) => {
            println!("{json}");
            if failed {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(err) => {
            eprintln!("failed to serialize benchmark report: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_anim_cmd(
    joints: usize,
    tick: u64,
    hz: u16,
    blend_weight: f32,
    additive: bool,
    gpk_out: Option<&Path>,
    schema: bool,
) -> ExitCode {
    if schema {
        return print_json(&serde_json::json!({
            "skeleton_schema": gera_anim::skeleton_json_schema(),
            "clip_schema": gera_anim::clip_json_schema(),
        }));
    }
    let skel = if joints == 16 {
        gera_anim::procedural_humanoid()
    } else {
        gera_anim::procedural_chain(joints.max(1))
    };
    let primary = if joints == 16 {
        gera_anim::procedural_walk_clip(&skel)
    } else {
        gera_anim::procedural_chain_clip(&skel, "primary", 0.0)
    };
    let secondary = if blend_weight > 0.0 || gpk_out.is_some() {
        Some(if joints == 16 {
            gera_anim::procedural_wave_clip(&skel)
        } else {
            gera_anim::procedural_chain_clip(&skel, "secondary", 1.57)
        })
    } else {
        None
    };

    if let Some(out_path) = gpk_out {
        let mut clips: Vec<&gera_anim::AnimClip> = vec![&primary];
        if let Some(ref s) = secondary {
            clips.push(s);
        }
        match gera_anim::pack_anim_gpk(&skel, &clips) {
            Ok(bytes) => {
                if let Err(err) = fs::write(out_path, &bytes) {
                    eprintln!("failed to write {}: {err}", out_path.display());
                    return ExitCode::from(2);
                }
            }
            Err(err) => {
                eprintln!("failed to pack animation .gpk: {err}");
                return ExitCode::from(2);
            }
        }
    }

    let blend_ref = if blend_weight > 0.0 {
        secondary.as_ref()
    } else {
        None
    };
    match gera_anim::inspect_animation(&skel, &primary, blend_ref, blend_weight, additive, tick, hz.max(1)) {
        Ok(insp) => print_json(&insp),
        Err(err) => {
            eprintln!("animation inspect failed: {err}");
            ExitCode::from(2)
        }
    }
}

fn run_ui_cmd(
    path: Option<&Path>,
    _snapshot: bool,
    png_out: Option<&Path>,
    width: Option<f32>,
    height: Option<f32>,
    schema: bool,
) -> ExitCode {
    if schema {
        return print_json(&gera_ui::ui_json_schema());
    }
    let mut spec = if let Some(p) = path {
        let text = match fs::read_to_string(p) {
            Ok(t) => t,
            Err(err) => {
                eprintln!("failed to read UI spec {}: {err}", p.display());
                return ExitCode::from(2);
            }
        };
        match serde_json::from_str::<gera_ui::UiTreeSpec>(&text) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("invalid UI spec {}: {err}", p.display());
                return ExitCode::from(2);
            }
        }
    } else {
        gera_ui::demo_hud_spec()
    };
    if let Some(w) = width {
        spec.viewport[0] = w;
    }
    if let Some(h) = height {
        spec.viewport[1] = h;
    }
    let mut tree = match gera_ui::UiTree::from_spec(&spec) {
        Ok(t) => t,
        Err(err) => {
            eprintln!("failed to build UI tree: {err}");
            return ExitCode::from(2);
        }
    };
    if let Some(out_p) = png_out
        && let Err(err) = gera_ui::write_ui_png(&mut tree, out_p)
    {
        eprintln!("failed to write UI PNG {}: {err}", out_p.display());
        return ExitCode::from(2);
    }
    let snap = tree.snapshot();
    print_json(&snap)
}


fn parse_vec3_csv(s: &str) -> Result<[f32; 3], String> {
    let parts: Vec<f32> = s
        .split(',')
        .map(|p| p.trim().parse::<f32>().map_err(|e| format!("invalid float '{p}': {e}")))
        .collect::<Result<Vec<_>, _>>()?;
    if parts.len() != 3 {
        return Err(format!("expected 3 comma-separated floats, got '{s}'"));
    }
    Ok([parts[0], parts[1], parts[2]])
}

#[allow(clippy::too_many_arguments)]
fn run_nav_cmd(
    gpk: Option<&Path>,
    gpk_out: Option<&Path>,
    do_path: bool,
    start_str: &str,
    goal_str: &str,
    smooth: bool,
    crowd_agents: usize,
    crowd_ticks: usize,
    schema: bool,
) -> ExitCode {
    if schema {
        return print_json(&serde_json::json!({
            "nav_query_schema": gera_nav::nav_query_json_schema(),
            "agent_config_schema": gera_nav::agent_config_json_schema(),
        }));
    }
    let cfg = gera_nav::AgentConfig::default();
    let nav = if let Some(gpk_path) = gpk {
        let archive = match gera_assets::GpkArchive::from_file(gpk_path) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("failed to open gpk {}: {e}", gpk_path.display());
                return ExitCode::from(2);
            }
        };
        match gera_nav::NavMesh::build_from_gpk(&archive, &cfg) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("failed to build navmesh from gpk: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        let tris = gera_nav::procedural_arena_triangles();
        match gera_nav::NavMesh::build_from_triangles(&tris, &cfg) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("failed to build procedural navmesh: {e}");
                return ExitCode::from(2);
            }
        }
    };

    let mut gpk_baked_bytes = None;
    if let Some(out_path) = gpk_out {
        let mut builder = gera_assets::GpkBuilder::new();
        if let Err(e) = gera_nav::add_navmesh_to_gpk(&mut builder, "navmesh", &nav) {
            eprintln!("failed to add navmesh to gpk: {e}");
            return ExitCode::from(2);
        }
        match builder.build() {
            Ok(bytes) => {
                if let Err(e) = fs::write(out_path, &bytes) {
                    eprintln!("failed to write {}: {e}", out_path.display());
                    return ExitCode::from(2);
                }
                gpk_baked_bytes = Some(bytes.len());
            }
            Err(e) => {
                eprintln!("failed to build gpk: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let path_res = if do_path {
        let start = match parse_vec3_csv(start_str) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("invalid --start: {e}");
                return ExitCode::from(2);
            }
        };
        let goal = match parse_vec3_csv(goal_str) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("invalid --goal: {e}");
                return ExitCode::from(2);
            }
        };
        Some(gera_nav::find_path(
            &nav,
            &gera_nav::NavPathQuery {
                start,
                goal,
                smooth,
            },
        ))
    } else {
        None
    };

    let crowd_res = if crowd_agents > 0 {
        let mut sim = gera_nav::CrowdSim::new(gera_nav::CrowdConfig::default());
        for i in 0..crowd_agents {
            let angle = (i as f32) * std::f32::consts::TAU / (crowd_agents as f32);
            let r = 5.5 + ((i % 3) as f32) * 0.5;
            let x = angle.cos() * r;
            let z = angle.sin() * r;
            sim.add_agent([x, z], [-x, -z], 0.35, 3.0);
        }
        for _ in 0..crowd_ticks {
            sim.step(None);
        }
        Some(sim.report())
    } else {
        None
    };

    print_json(&serde_json::json!({
        "navmesh": nav.summary(),
        "gpk_baked_bytes": gpk_baked_bytes,
        "path": path_res,
        "crowd": crowd_res,
    }))
}

fn run_render_visbuffer(
    width: u32,
    height: u32,
    ddgi: bool,
    vis_mode: &str,
    out: &Path,
    reference: Option<&Path>,
) -> ExitCode {
    use gera_math::{Mat4, Vec3};
    use gera_render::{
        CameraSpec, DdgiConfig, GeraRenderOptions, GeraRenderer, ImageTolerances, PrimitiveMesh,
        RenderInstance, RenderLight, RenderMaterial, RenderSceneInput, VisBufferMode,
        VisBufferOptions, compare_rgba8, decode_png_rgba, encode_png_rgba, fnv1a64_hex,
    };
    let mode = match vis_mode {
        "pbr_ddgi" => VisBufferMode::PbrDdgi,
        "meshlet_id" => VisBufferMode::MeshletId,
        "triangle_id" => VisBufferMode::TriangleId,
        "ddgi_only" => VisBufferMode::DdgiOnly,
        other => {
            eprintln!("invalid --vis-mode '{other}' (expected pbr_ddgi|meshlet_id|triangle_id|ddgi_only)");
            return ExitCode::from(2);
        }
    };
    let mut renderer = match GeraRenderer::new() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("failed to initialize GeraRenderer: {e}");
            return ExitCode::from(2);
        }
    };
    let materials = vec![
        RenderMaterial { base_color: [0.78, 0.78, 0.76, 1.0], roughness: 0.85, metallic: 0.0, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.85, 0.18, 0.15, 1.0], roughness: 0.8, metallic: 0.0, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.18, 0.45, 0.88, 1.0], roughness: 0.35, metallic: 0.1, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.95, 0.78, 0.35, 1.0], roughness: 0.25, metallic: 0.85, ao: 1.0, ..Default::default() },
    ];
    let instances = vec![
        RenderInstance { model: Mat4::from_scale(Vec3::new(14.0, 1.0, 14.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Plane, mesh_id: None, material_id: 0, entity_id: 1, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(-4.5, 2.0, 0.0)) * Mat4::from_scale(Vec3::new(0.4, 4.0, 8.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Cube, mesh_id: None, material_id: 1, entity_id: 2, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(2.0, 1.5, -1.0)) * Mat4::from_scale(Vec3::new(1.2, 3.0, 1.2)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Cylinder, mesh_id: None, material_id: 2, entity_id: 3, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(-0.8, 1.0, 1.0)) * Mat4::from_scale(Vec3::splat(1.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Sphere, mesh_id: None, material_id: 3, entity_id: 4, flags: 0 },
    ];
    let lights = vec![
        RenderLight { pos_or_dir: [-0.45, -0.82, -0.35, 0.0], color: [1.0, 0.96, 0.90], intensity: 3.2 },
        RenderLight { pos_or_dir: [-2.0, 3.5, 2.5, 1.0], color: [0.9, 0.95, 1.0], intensity: 14.0 },
    ];
    let scene = RenderSceneInput {
        instances,
        materials,
        lights,
        camera: CameraSpec {
            position: Vec3::new(5.5, 4.5, 8.5),
            target: Vec3::new(-0.5, 1.2, 0.0),
            up: Vec3::Y,
            fov_deg: 48.0,
            near: 0.1,
            far: 150.0,
        },
        clear_color: [0.12, 0.16, 0.24, 1.0],
    };
    let opts = VisBufferOptions {
        render: GeraRenderOptions {
            width,
            height,
            enable_shadows: true,
            enable_frustum_culling: true,
            enable_hiz: false,
            shadow_map_size: 256,
            csm_cascades: 3,
        },
        ddgi: DdgiConfig {
            origin: [-4.5, 0.5, -4.5],
            spacing: [3.0, 1.8, 3.0],
            dims: [4, 3, 4],
            rays_per_probe: 48,
            hysteresis: 0.0,
            intensity: 0.9,
            max_ray_distance: 18.0,
            enabled: ddgi,
        },
        mode,
    };
    let frame = match renderer.render_scene_visbuffer(&scene, opts, &[]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("visbuffer render failed: {e}");
            return ExitCode::from(2);
        }
    };
    let png_bytes = match encode_png_rgba(frame.width, frame.height, &frame.rgba) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("PNG encode failed: {e}");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = fs::write(out, &png_bytes) {
        eprintln!("failed to write {}: {e}", out.display());
        return ExitCode::from(2);
    }
    let diff = if let Some(ref_path) = reference {
        let ref_bytes = match fs::read(ref_path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("failed to read reference {}: {e}", ref_path.display());
                return ExitCode::from(2);
            }
        };
        let (rw, rh, ref_rgba) = match decode_png_rgba(&ref_bytes) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("failed to decode reference PNG: {e}");
                return ExitCode::from(2);
            }
        };
        if rw != frame.width || rh != frame.height {
            eprintln!("reference PNG {rw}x{rh} != rendered {}x{}", frame.width, frame.height);
            return ExitCode::from(2);
        }
        match compare_rgba8(&ref_rgba, &frame.rgba, frame.width, frame.height, &ImageTolerances::default()) {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("compare failed: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        None
    };

    let code = print_json(&serde_json::json!({
        "out": out.display().to_string(),
        "png_bytes": png_bytes.len(),
        "png_hash": fnv1a64_hex(&png_bytes),
        "stats": frame.stats,
        "reference_diff": diff,
    }));
    if let Some(ref d) = diff
        && !d.passed
    {
        return ExitCode::FAILURE;
    }
    code
}
