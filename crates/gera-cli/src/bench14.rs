//! Бенчмарки Этапа 14.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gera_assets::cluster_dag::open_cluster_dag_file;
use gera_render::cluster_cull::{CullCandidate, CullInput, GpuClusterCuller, cull_clusters_cpu};
use gera_render::virtual_geometry::{
    ClusterDag, DagBuildOptions, LodView, StreamConfig, select_lod,
};
use gera_script::app::UnifiedScripts;
use gera_script::trace::TraceMode;
use serde_json::{Value, json};

struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}
fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

pub fn run() -> Value {
    match bench() {
        Ok(v) => v,
        Err(error) => json!({"error": error}),
    }
}

fn bench() -> Result<Value, String> {
    let s = gera_test::unified::demo_scenario();
    let base = Path::new(".");
    let mut modes = Vec::new();
    let mut hashes = Vec::new();
    for (name, mode) in [
        ("off", TraceMode::Off),
        ("effects", TraceMode::Effects),
        ("instructions", TraceMode::Instructions),
    ] {
        let mut samples = Vec::new();
        let mut hash = String::new();
        for _ in 0..3 {
            let mut app = gera_test::unified::start(&s, base, true)?;
            UnifiedScripts::get_mut(&mut app)?.tracer_mut().mode = mode;
            let t = Instant::now();
            app.step_ticks(s.ticks);
            samples.push(ms(t) * 1000.0 / s.ticks as f64);
            hash = gera_test::unified::hash_hex(&app);
        }
        hashes.push(hash.clone());
        modes.push(json!({
            "trace": name,
            "tick_us_median": median(samples),
            "state_hash": hash,
        }));
    }

    let mut app = gera_test::unified::start(&s, base, true)?;
    app.step_ticks(40);
    let mut save = Vec::new();
    let mut restore = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let cp = app.save_checkpoint();
        save.push(ms(t) * 1000.0);
        let t = Instant::now();
        app.restore_checkpoint(&cp).map_err(e)?;
        restore.push(ms(t) * 1000.0);
    }
    let t = Instant::now();
    let net = gera_test::unified::run_verified(&s, base)?;
    let net_ms = ms(t);

    let mesh = gera_render::meshlet::unit_sphere(128, 64);
    let t = Instant::now();
    let dag = ClusterDag::build(&mesh, DagBuildOptions::default()).map_err(e)?;
    let build_ms = ms(t);
    let mut builder = gera_assets::GpkBuilder::new();
    gera_assets::cluster_dag::add_cluster_dag(
        &mut builder,
        gera_assets::cluster_dag::DEFAULT_DAG_ASSET,
        &dag,
    )
    .map_err(e)?;
    let bytes = builder.build().map_err(e)?;
    let file =
        TempFile(std::env::temp_dir().join(format!("gera-bench14-{}.gpk", std::process::id())));
    std::fs::write(&file.0, &bytes).map_err(e)?;
    let mut opens = Vec::new();
    let mut loaded = None;
    for _ in 0..10 {
        let t = Instant::now();
        let d = open_cluster_dag_file(&file.0, None).map_err(e)?;
        opens.push(ms(t));
        loaded = Some(d);
    }
    let loaded = loaded.ok_or("DAG не загружен")?;
    if loaded.build_hash != dag.build_hash {
        return Err("загруженный DAG отличается от построенного".to_owned());
    }
    let summary = loaded.summary();
    let instances = gera_test::clusters::culling_instances(&loaded, 8);
    let assets = Arc::new(vec![loaded]);
    let view = LodView {
        triangle_budget: 2_000_000,
        error_threshold: 0.0,
        ..Default::default()
    };
    let all = LodView {
        frustum_culling: false,
        ..view
    };
    let t = Instant::now();
    let streamer = gera_test::clusters::stream_all(
        assets.clone(),
        &instances,
        &all,
        StreamConfig {
            max_pages_per_frame: 4096,
            max_bytes_per_frame: 64 * 1024 * 1024,
            ..Default::default()
        },
    )?;
    let stream_ms = ms(t);
    let sel = select_lod(&assets, &instances, &all, Some(streamer.streamer())).map_err(e)?;
    let input = CullInput::from_selection(&assets, &instances, &sel, Some(streamer.streamer()))
        .map_err(e)?;
    let (previous, current) = gera_test::clusters::demo_depth()?;

    // Синтетическая нагрузка для измерения масштабирования отсечения.
    let mut synthetic = CullInput {
        candidates: Vec::with_capacity(100_000),
        models: vec![gera_math::Mat4::IDENTITY],
    };
    for i in 0..100_000u32 {
        let x = (i % 400) as f32 / 400.0 * 24.0 - 12.0;
        let y = ((i / 400) % 250) as f32 / 250.0 * 12.0 - 6.0;
        synthetic.candidates.push(CullCandidate {
            bounds: [x, y, 0.0, 0.08],
            meta: [0, 64, 1, i],
        });
    }
    let gpu = match GpuClusterCuller::new_headless() {
        Ok(g) => Some(g),
        Err(gera_render::RenderError::AdapterNotFound(_)) => None,
        Err(x) => return Err(e(x)),
    };
    let mut culling = Vec::new();
    let mut missing_total = 0;
    for (name, data) in [("dag", &input), ("synthetic", &synthetic)] {
        let mut cpu_times = Vec::new();
        let mut gpu_times = Vec::new();
        let cpu = cull_clusters_cpu(data, &view, Some(&previous), Some(&current)).map_err(e)?;
        for _ in 0..7 {
            let t = Instant::now();
            std::hint::black_box(
                cull_clusters_cpu(data, &view, Some(&previous), Some(&current)).map_err(e)?,
            );
            cpu_times.push(ms(t) * 1000.0);
        }
        let mut comparison = Value::Null;
        if let Some(g) = &gpu {
            // Прогрев не входит в замер.
            g.cull(data, &view, Some(&previous), Some(&current))
                .map_err(e)?;
            for _ in 0..7 {
                let t = Instant::now();
                let r = g
                    .cull(data, &view, Some(&previous), Some(&current))
                    .map_err(e)?;
                gpu_times.push(ms(t) * 1000.0);
                let c = cpu.compare(&r).map_err(e)?;
                missing_total += c.missing_on_gpu;
                comparison = json!(c);
            }
        }
        culling.push(json!({
            "workload": name,
            "candidates": data.candidates.len(),
            "visible": cpu.visible.len(),
            "cpu_us_median": median(cpu_times),
            "gpu_us_median": if gpu.is_some() { json!(median(gpu_times)) } else { Value::Null },
            "comparison": comparison,
            "visibility_hash": cpu.visibility_hash,
        }));
    }
    let trace_independent = hashes.windows(2).all(|w| w[0] == w[1]);
    if missing_total > 0 || !net.matched || !trace_independent {
        return Err(format!(
            "нарушение проверки: missing_on_gpu={missing_total}, rollback={}, tracing={trace_independent}",
            net.matched
        ));
    }
    Ok(json!({
        "ok": true,
        "release": !cfg!(debug_assertions),
        "simulation": {
            "ticks": s.ticks,
            "entities": 3,
            "modes": modes,
            "trace_independent": trace_independent,
            "checkpoint_save_us_median": median(save),
            "checkpoint_restore_us_median": median(restore),
            "network_ms": net_ms,
            "network": net.network,
            "matched": net.matched,
        },
        "geometry": {
            "dag": summary,
            "gpk_bytes": bytes.len(),
            "build_ms": build_ms,
            "open_baked_ms_median": median(opens),
            "async_stream_ms": stream_ms,
            "streaming": streamer.stats(),
            "adapter": gpu.as_ref().map(|g| g.adapter_name().to_owned()),
            "gpu_timing_includes": "upload, dispatch, readback",
            "culling": culling,
        },
    }))
}
