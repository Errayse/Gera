//! Бенчмарки Этапа 13.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

use gera_assets::{AssetVfs, ReloadChange, ReloadKind};
use gera_ecs::World;
use gera_render::virtual_geometry::{
    ClusterDag, DagBuildOptions, LodView, StreamConfig, demo_from_dag, select_lod,
};
use gera_render::{DdgiConfig, GeraRenderOptions, GeraRenderer, VisBufferMode, VisBufferOptions};
use gera_script::scenario::{demo_scenario, demo_scene, demo_script, initial_vfs, run_scenario};
use gera_script::{ExecutionContext, Fixed, Program, spawn_script_entity};
use serde_json::{Value, json};

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

pub fn run_script_bench() -> Value {
    match script_bench() {
        Ok(v) => v,
        Err(e) => json!({"error": e}),
    }
}

fn script_bench() -> Result<Value, String> {
    let bytes = serde_json::to_vec(&demo_script(1.0)).map_err(|e| e.to_string())?;
    let mut compile = Vec::new();
    let mut program = Program::parse(&bytes).map_err(|e| e.to_string())?;
    for _ in 0..20 {
        let t = Instant::now();
        program = Program::parse(std::hint::black_box(&bytes)).map_err(|e| e.to_string())?;
        compile.push(t.elapsed().as_secs_f64() * 1e6);
    }
    let mut world = World::new();
    let entities = 1000;
    for i in 0..entities {
        let fields = BTreeMap::from([
            ("position.x".to_owned(), Fixed::ZERO),
            ("speed".to_owned(), Fixed::ONE),
            ("score".to_owned(), Fixed::ZERO),
        ]);
        spawn_script_entity(
            &mut world,
            format!("e{i:04}"),
            &["actor".to_owned()],
            fields,
        )
        .map_err(|e| e.to_string())?;
    }
    let ticks = 10;
    let mut fuel = 0;
    let t = Instant::now();
    for tick in 0..ticks {
        let ctx = ExecutionContext {
            tick,
            seed: 42,
            incoming: &[],
        };
        let mut out = Vec::new();
        fuel += program
            .execute(&mut world, &ctx, &mut out)
            .map_err(|e| e.to_string())?
            .fuel_used;
    }
    let sec = t.elapsed().as_secs_f64();
    Ok(json!({
        "instructions": program.instruction_count(),
        "compile_us_median": median(compile),
        "entities": entities,
        "ticks": ticks,
        "tick_ms": sec * 1000.0 / ticks as f64,
        "fuel_total": fuel,
        "instructions_per_sec": fuel as f64 / sec,
        "script_hash": program.script_hash(),
    }))
}

pub fn run_reload_bench() -> Value {
    match reload_bench() {
        Ok(v) => v,
        Err(e) => json!({"error": e}),
    }
}

fn reload_bench() -> Result<Value, String> {
    let scenario = demo_scenario();
    let base = Path::new(".");
    let mut vfs: AssetVfs = initial_vfs(&scenario, base)?;
    vfs.enable_hot_reload().map_err(|e| e.to_string())?;
    let mut times = Vec::new();
    let iterations = 100u64;
    for tick in 0..iterations {
        let bytes = serde_json::to_vec(&demo_scene(1.0 + (tick % 2) as f64, tick % 2 == 0))
            .map_err(|e| e.to_string())?;
        vfs.queue_reload(
            tick,
            "bench",
            ReloadChange::Set {
                name: "scene.json".to_owned(),
                kind: ReloadKind::Scene,
                bytes,
            },
        )
        .map_err(|e| e.to_string())?;
        let t = Instant::now();
        let r = vfs
            .apply_reloads(tick, |_, _| Ok(()))
            .map_err(|e| e.to_string())?;
        times.push(t.elapsed().as_secs_f64() * 1e6);
        if r.iter()
            .any(|x| x.status != gera_assets::ReloadStatus::Applied)
        {
            return Err("изменение не применено".to_owned());
        }
    }
    let t = Instant::now();
    let a = run_scenario(&scenario, base)?;
    let run_ms = t.elapsed().as_secs_f64() * 1000.0;
    let b = run_scenario(&scenario, base)?;
    Ok(json!({
        "vfs_reloads": iterations,
        "apply_us_median": median(times),
        "scenario_ticks": scenario.ticks,
        "scenario_ms": run_ms,
        "reload_hash": a.reload_hash,
        "state_hash": a.snapshot.state_hash,
        "deterministic": a.reload_hash == b.reload_hash && a.snapshot.state_hash == b.snapshot.state_hash,
    }))
}

pub fn run_virtual_geometry_bench() -> Value {
    match vg_bench() {
        Ok(v) => v,
        Err(e) => json!({"error": e}),
    }
}

fn vg_bench() -> Result<Value, String> {
    let mesh = gera_render::unit_sphere(128, 64);
    let t = Instant::now();
    let dag = ClusterDag::build(&mesh, DagBuildOptions::default()).map_err(|e| e.to_string())?;
    let build_ms = t.elapsed().as_secs_f64() * 1000.0;
    let summary = dag.summary();
    let mut scene = demo_from_dag(dag, StreamConfig::default()).map_err(|e| e.to_string())?;

    let base = LodView {
        camera_position: [0.0, 0.5, 7.0],
        width: 640,
        height: 360,
        error_threshold: 1.0,
        triangle_budget: 100_000,
        ..Default::default()
    };
    let mut distances = Vec::new();
    for distance in [4.0_f32, 7.0, 15.0, 40.0, 120.0] {
        let view = LodView {
            camera_position: [0.0, 0.5, distance],
            ..base
        };
        let mut samples = Vec::new();
        let mut last = None;
        for _ in 0..10 {
            let t = Instant::now();
            let s = select_lod(&scene.assets, &scene.instances, &view, None)
                .map_err(|e| e.to_string())?;
            samples.push(t.elapsed().as_secs_f64() * 1e6);
            last = Some((s.triangles, s.lod_hash));
        }
        let (triangles, hash) = last.unwrap_or_default();
        distances.push(json!({
            "camera_z": distance,
            "triangles": triangles,
            "select_us_median": median(samples),
            "lod_hash": hash,
        }));
    }

    let mut renderer = GeraRenderer::new().map_err(|e| e.to_string())?;
    let opts = VisBufferOptions {
        render: GeraRenderOptions {
            width: 640,
            height: 360,
            enable_shadows: true,
            enable_frustum_culling: true,
            enable_hiz: false,
            shadow_map_size: 256,
            csm_cascades: 3,
        },
        ddgi: DdgiConfig {
            enabled: false,
            ..Default::default()
        },
        mode: VisBufferMode::PbrDdgi,
    };
    let mut frames = Vec::new();
    for budget in [1000_u32, 4000, 12000, 60000] {
        let view = LodView {
            triangle_budget: budget,
            error_threshold: 0.0,
            ..base
        };
        let mut total = Vec::new();
        let mut stats = None;
        for _ in 0..3 {
            let f = scene
                .render(&mut renderer, &view, opts)
                .map_err(|e| e.to_string())?;
            total.push(f.stats.total_ms);
            stats = Some(f.stats);
        }
        if let Some(s) = stats {
            frames.push(json!({
                "triangle_budget": budget,
                "triangles": s.triangles,
                "clusters": s.clusters,
                "frame_ms_median": median(total),
                "select_ms": s.select_ms,
                "budget_limited": s.budget_limited,
                "resident_pages": s.stream.resident_pages,
                "resident_bytes": s.stream.resident_bytes,
                "lod_hash": s.lod_hash,
                "adapter_name": s.adapter_name,
            }));
        }
    }
    Ok(json!({
        "dag": summary,
        "build_ms": build_ms,
        "width": 640,
        "height": 360,
        "distance_sweep": distances,
        "budget_frames": frames,
    }))
}
