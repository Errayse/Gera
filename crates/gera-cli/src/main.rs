mod bench;
mod spec_docs;

use std::fs;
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
        /// Emit structured JSON test report
        #[arg(long)]
        json: bool,
    },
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
        } => run_render(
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
        ),
        Command::Test {
            test_file,
            randomize_schedule,
            schedule_seeds,
            json,
        } => run_test_cmd(&test_file, randomize_schedule, schedule_seeds, json),
        Command::SchemaExport { out_dir } => run_schema_export(&out_dir),
        Command::Bench { entities, ticks } => run_bench_cmd(entities, ticks),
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

fn run_test_cmd(
    path: &Path,
    randomize_schedule: bool,
    schedule_seeds: usize,
    json: bool,
) -> ExitCode {
    let options = TestRunOptions {
        randomize_schedule,
        schedule_seeds,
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
        ("project.schema.json", project_json_schema()),
        ("scene.schema.json", scene_json_schema()),
        ("test.schema.json", test_json_schema()),
    ];

    for (filename, schema) in entries {
        let dest = out_dir.join(filename);
        match serde_json::to_string_pretty(&schema) {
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

    println!("Exported 3 JSON schemas to {}", out_dir.display());
    ExitCode::SUCCESS
}

fn run_bench_cmd(entities: usize, ticks: usize) -> ExitCode {
    let report = bench::run_benchmark(entities, ticks);
    match serde_json::to_string_pretty(&report) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("failed to serialize benchmark report: {err}");
            ExitCode::FAILURE
        }
    }
}
