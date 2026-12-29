#![allow(clippy::panic_in_result_fn)]
use std::path::Path;

use gera_script::app::UnifiedSave;
use gera_script::trace::TraceMode;
use gera_test::unified::{Breakpoint, LiveSession, TraceQuery, demo_scenario, run_verified, start};

#[test]
fn network_rollback_reproduces_scripts_physics_and_reloads() -> Result<(), String> {
    let s = demo_scenario();
    let r = run_verified(&s, Path::new("."))?;
    assert!(r.matched);
    assert_eq!(
        r.state["script_state"]["player"]["player_controller"]["jumps"],
        2.0
    );
    assert_eq!(player_z(&r.state), 0.0);
    assert_eq!(r.script_errors, 0);
    assert_eq!(r.reloads_applied, 1);
    assert_eq!(r.reloads_rejected, 1);
    assert!(r.network.rollbacks > 0);
    assert_eq!(r.network.desyncs, 0);
    let player = r.state["entities"]
        .as_array()
        .and_then(|a| a.iter().find(|e| e["name"] == "player"))
        .ok_or("no player")?;
    let y = player["position"][1].as_f64().ok_or("no y")?;
    assert!(y > 0.4 && y < 3.0, "player y = {y}");
    assert!(player["position"][0].as_f64().unwrap_or(0.0) > 0.1);
    let again = run_verified(&s, Path::new("."))?;
    assert_eq!(r.timeline_hash, again.timeline_hash);
    Ok(())
}

#[test]
fn checkpoints_and_file_saves_restore_unified_state() -> Result<(), String> {
    let s = demo_scenario();
    let app = start(&s, Path::new("."), true)?;
    let mut live = LiveSession::new(app, ".".into());
    live.configure_trace(TraceMode::Instructions, Some(4096), None, None)?;
    live.advance(40, true)?;
    let cp = live.app.save_checkpoint();
    let saved = UnifiedSave::capture(&live.app)?;
    let bytes = serde_json::to_vec(&saved).map_err(|e| e.to_string())?;
    let saved: UnifiedSave = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let mut restored = saved.restore()?;
    assert_eq!(restored.unified_state_hash(), live.app.unified_state_hash());

    let mut expected = Vec::new();
    for _ in 40..90 {
        live.app.step_tick();
        expected.push(live.app.unified_state_hash());
    }
    let mut file = Vec::new();
    for _ in 40..90 {
        restored.step_tick();
        file.push(restored.unified_state_hash());
    }
    assert_eq!(file, expected);
    live.app
        .restore_checkpoint(&cp)
        .map_err(|e| e.to_string())?;
    let mut replay = Vec::new();
    for _ in 40..90 {
        live.app.step_tick();
        replay.push(live.app.unified_state_hash());
    }
    assert_eq!(replay, expected);
    Ok(())
}

#[test]
fn live_session_pauses_traces_and_inspects_assets() -> Result<(), String> {
    let s = demo_scenario();
    let app = start(&s, Path::new("."), true)?;
    let mut live = LiveSession::new(app, ".".into());
    assert!(live.paused);
    live.configure_trace(
        TraceMode::Instructions,
        Some(64),
        Some("player".into()),
        None,
    )?;
    live.set_breakpoints(vec![Breakpoint {
        event: Some("jumped".into()),
        on_error: true,
        ..Default::default()
    }])?;
    let stop = live.advance(90, false)?;
    assert_eq!(stop["tick"], 49);
    assert_eq!(stop["stop_reason"], "breakpoint");
    assert!(live.paused);
    let trace = live.trace(&TraceQuery {
        limit: Some(10),
        ..Default::default()
    })?;
    assert_eq!(trace["entries"].as_array().map(Vec::len), Some(10));
    assert!(trace["dropped"].as_u64().unwrap_or(0) > 0);
    live.save_named("jump")?;
    let before = live.app.unified_state_hash();
    live.advance(20, true)?;
    let assets = live.assets(Some("player.script.json"), true)?;
    assert_eq!(
        assets["assets"][0]["history"].as_array().map(Vec::len),
        Some(2)
    );
    live.restore_named("jump")?;
    assert_eq!(before, live.app.unified_state_hash());
    Ok(())
}

fn player_z(state: &serde_json::Value) -> f64 {
    state["entities"][1]["position"][2]
        .as_f64()
        .unwrap_or(f64::NAN)
}
