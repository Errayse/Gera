//! Бенчмарки Этапа 15 (`gera bench --phase15`).

use std::time::Instant;

use gera_character::{CharacterSpec, create_app, demo_scenario, run_scenario, scenario_inputs};
use gera_core::replay::{decode_replay, verify_replay};
use gera_render::gpu_driven::{LargeWorldConfig, run_large_world};
use serde_json::{Value, json};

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

fn gpu() -> Value {
    let cfg = LargeWorldConfig {
        grid: 24,
        timed_frames: 10,
        ..LargeWorldConfig::default()
    };
    let t = Instant::now();
    match run_large_world(&cfg) {
        Ok(r) => {
            let first = r.frames.first().map(|f| f.frame.gpu_frame_ms).unwrap_or(0.0);
            let cand: Vec<usize> = r.frames.iter().map(|f| f.frame.candidates).collect();
            let vis: Vec<Value> = r
                .frames
                .iter()
                .filter_map(|f| f.frame.validation.as_ref())
                .map(|v| json!({"early": v.early, "late": v.late, "occluded": v.occluded, "frustum": v.frustum_culled, "missing_on_gpu": v.comparison.missing_on_gpu}))
                .collect();
            json!({
                "ok": r.ok,
                "backend": r.backend,
                "grid": cfg.grid,
                "instances": r.instances,
                "resolution": [cfg.width, cfg.height],
                "dag_build_ms": r.dag_build_ms,
                "candidates_per_frame": cand,
                "passes": vis,
                "total_missing_on_gpu": r.total_missing_on_gpu,
                "all_hiz_exact": r.all_hiz_exact,
                "all_args_consistent": r.all_args_consistent,
                "first_frame_ms_incl_pipeline_warmup": first,
                "no_readback_frame_ms_median": r.no_readback_frame_ms,
                "no_readback_frames": r.no_readback_frames,
                "no_readback_bytes": r.no_readback_bytes,
                "pages_loaded": r.pages_loaded,
                "pages_evicted": r.pages_evicted,
                "multi_dag_batches": r.multi_dag_batches,
                "total_ms": ms(t),
            })
        }
        Err(err) => json!({"skipped": err.to_string()}),
    }
}

fn bench() -> Result<Value, String> {
    let s = demo_scenario();
    // Тик персонажей: демо (2 персонажа) и толпа из 32 персонажей.
    let mut tick_us = Vec::new();
    for _ in 0..3 {
        let mut app = create_app(&s).map_err(e)?;
        let t = Instant::now();
        for _ in 0..s.ticks {
            let tick = app.clock().tick;
            for i in scenario_inputs(&s, tick) {
                app.inject_input(i);
            }
            app.step_tick();
        }
        tick_us.push(ms(t) * 1000.0 / s.ticks as f64);
    }
    let mut crowd = s.clone();
    for k in 0..30 {
        let name = format!("walker{k}");
        crowd.spawns.push((name.clone(), [-6.0 + (k % 6) as f32 * 2.0, 0.9, 4.0 + (k / 6) as f32 * 2.0]));
        crowd.runtime.characters.push(CharacterSpec { entity: name.clone(), input_prefix: name.clone() });
        crowd.inputs.push(gera_character::ScenarioInput {
            tick: 5 + k,
            action: format!("{name}.move"),
            pressed: true,
            axis: Some([((k % 3) as f32 - 1.0) * 0.5, -0.5]),
        });
    }
    let mut crowd_us = Vec::new();
    for _ in 0..3 {
        let mut app = create_app(&crowd).map_err(e)?;
        let t = Instant::now();
        for _ in 0..crowd.ticks {
            let tick = app.clock().tick;
            for i in scenario_inputs(&crowd, tick) {
                app.inject_input(i);
            }
            app.step_tick();
        }
        crowd_us.push(ms(t) * 1000.0 / crowd.ticks as f64);
    }

    // Детерминизм (двойной прогон) и артефакты.
    let t = Instant::now();
    let (a, art) = run_scenario(&s).map_err(e)?;
    let run_ms = ms(t);
    let (b, _) = run_scenario(&s).map_err(e)?;

    // Бинарные точки: кодирование/декодирование против клонирования WorldCheckpoint.
    let mut app = create_app(&s).map_err(e)?;
    for _ in 0..240 {
        let tick = app.clock().tick;
        for i in scenario_inputs(&s, tick) {
            app.inject_input(i);
        }
        app.step_tick();
    }
    let (mut enc, mut dec, mut clone) = (Vec::new(), Vec::new(), Vec::new());
    let mut bytes = 0;
    for _ in 0..30 {
        let t = Instant::now();
        let cp = app.save_checkpoint();
        clone.push(ms(t) * 1000.0);
        let t = Instant::now();
        let b = app.encode_binary_checkpoint(&cp).map_err(e)?;
        enc.push(ms(t) * 1000.0);
        bytes = b.len();
        let t = Instant::now();
        let _ = app.decode_binary_checkpoint(&b).map_err(e)?;
        dec.push(ms(t) * 1000.0);
    }

    // Реплей: проверка в новом приложении.
    let r = decode_replay(&art.replay).map_err(e)?;
    let mut fresh = create_app(&s).map_err(e)?;
    let t = Instant::now();
    let vr = verify_replay(&mut fresh, &r).map_err(e)?;
    let verify_ms = ms(t);

    // Поздний вход по UDP loopback.
    let lj = gera_test::phase15::late_join(&gera_test::phase15::LateJoinArgs::default())?;

    Ok(json!({
        "phase15": {
            "character": {
                "characters": 2,
                "ticks": s.ticks,
                "tick_us_median": median(tick_us),
                "crowd_characters": crowd.runtime.characters.len(),
                "crowd_tick_us_median": median(crowd_us),
                "double_run_identical": a == b,
                "state_sha256": a.state_sha256,
                "hash_chain_sha256": a.hash_chain_sha256,
                "final_hash": a.final_hash,
                "jumps": a.jumps,
                "landings": a.landings,
                "ragdoll_ticks": a.ragdoll_ticks,
                "anim_states_visited": a.anim_states_visited,
                "scenario_run_ms": run_ms,
            },
            "checkpoint": {
                "gcp1_bytes": bytes,
                "encode_us_median": median(enc),
                "decode_us_median": median(dec),
                "clone_world_checkpoint_us_median": median(clone),
                "has_audio": a.checkpoint_has_audio,
                "mid_resume_matched": a.mid_resume_matched,
            },
            "replay": {
                "grp1_bytes": art.replay.len(),
                "bytes_per_tick": art.replay.len() as f64 / s.ticks as f64,
                "verify_ms": verify_ms,
                "matched": vr.matched,
            },
            "late_join_udp": lj["report"].clone(),
            "gpu_driven": gpu(),
        }
    }))
}
