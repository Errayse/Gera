//! Декларативные проверки Этапа 13: скрипты, hot-reload, виртуальная геометрия.

use std::path::Path;

use gera_assets::ReloadStatus;
use gera_render::GeraRenderer;
use gera_render::virtual_geometry::{StreamConfig, select_lod};
use gera_schema::TestAssertSpec;
use gera_script::scenario::{ReloadScenario, demo_scenario, run_scenario, load_scenario};

/// Построить сценарий для одного скрипта без последующих перезагрузок.
pub fn script_scenario(
    script: Option<&str>,
    scene: Option<&str>,
    ticks: u64,
) -> Result<ReloadScenario, String> {
    let mut s = demo_scenario();
    s.ticks = ticks;
    s.reloads.clear();
    if let Some(path) = script {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let v: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
        for a in &mut s.initial {
            if a.kind.as_deref() == Some("script") {
                a.json = Some(v.clone());
            }
        }
    }
    if let Some(path) = scene {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let parsed = gera_assets::hot_reload::parse_reload_scene(path, text.as_bytes())?;
        let v = serde_json::to_value(parsed).map_err(|e| e.to_string())?;
        for a in &mut s.initial {
            if a.name == "scene.json" {
                a.json = Some(v.clone());
            }
        }
    }
    Ok(s)
}

pub fn evaluate(spec: &TestAssertSpec) -> Result<(&'static str, bool, String), String> {
    match spec {
        TestAssertSpec::ScriptDeterministic {
            script,
            scene,
            ticks,
            expected_state_hash,
            entity,
            field,
            expected,
        } => {
            let s = script_scenario(script.as_deref(), scene.as_deref(), *ticks)?;
            let a = run_scenario(&s, Path::new("."))?;
            let b = run_scenario(&s, Path::new("."))?;
            let hash = &a.snapshot.state_hash;
            let mut passed = hash == &b.snapshot.state_hash
                && expected_state_hash.as_ref().is_none_or(|e| e == hash);
            let mut detail = String::new();
            if let (Some(e), Some(f), Some(want)) = (entity, field, expected) {
                let got = a
                    .snapshot
                    .entities
                    .get(e)
                    .and_then(|x| x.fields.get(f))
                    .map(|v| v.to_f64());
                let ok = got.is_some_and(|v| (v - want).abs() <= 1e-6);
                passed &= ok;
                detail = format!(" {e}.{f}={got:?} expected={want}");
            }
            Ok((
                "script_deterministic",
                passed,
                format!(
                    "ticks={} state_hash={} deterministic={}{}",
                    ticks,
                    hash,
                    hash == &b.snapshot.state_hash,
                    detail
                ),
            ))
        }
        TestAssertSpec::HotReloadDeterministic {
            scenario,
            expected_applied,
            expected_rejected,
            expected_reload_hash,
        } => {
            let (s, base) = match scenario {
                Some(p) => load_scenario(Path::new(p))?,
                None => (demo_scenario(), Path::new(".").to_path_buf()),
            };
            let a = run_scenario(&s, &base)?;
            let b = run_scenario(&s, &base)?;
            let applied = a
                .journal
                .iter()
                .filter(|r| r.status == ReloadStatus::Applied)
                .count();
            let det =
                a.reload_hash == b.reload_hash && a.snapshot.state_hash == b.snapshot.state_hash;
            let passed = det
                && expected_applied.is_none_or(|n| n == applied)
                && expected_rejected.is_none_or(|n| n == a.rejected)
                && expected_reload_hash
                    .as_ref()
                    .is_none_or(|h| h == &a.reload_hash);
            Ok((
                "hot_reload_deterministic",
                passed,
                format!(
                    "applied={} rejected={} reload_hash={} state_hash={} deterministic={}",
                    applied, a.rejected, a.reload_hash, a.snapshot.state_hash, det
                ),
            ))
        }
        TestAssertSpec::VirtualGeometryBudget {
            scene,
            triangle_budget,
            error_threshold,
            min_levels,
            render,
        } => {
            let load = || {
                crate::virtual_scene::load_virtual_scene(
                    scene.as_deref().map(Path::new),
                    None,
                    None,
                    0,
                    0,
                    60,
                    StreamConfig::default(),
                )
            };
            let mut p = load()?;
            let req = crate::virtual_scene::VirtualRenderRequest {
                width: 160,
                height: 120,
                triangle_budget: *triangle_budget,
                error_threshold: *error_threshold,
                ..Default::default()
            };
            let view = crate::virtual_scene::view_for(&p, &req)?;
            let a = select_lod(&p.scene.assets, &p.scene.instances, &view, None)
                .map_err(|e| e.to_string())?;
            let b = select_lod(&p.scene.assets, &p.scene.instances, &view, None)
                .map_err(|e| e.to_string())?;
            let levels = p.scene.assets.iter().map(|d| d.levels).max().unwrap_or(0);
            let mut passed = a.triangles <= *triangle_budget
                && a.lod_hash == b.lod_hash
                && levels >= *min_levels;
            let mut image_note = String::new();
            if *render {
                let mut renderer = GeraRenderer::new().map_err(|e| e.to_string())?;
                let (f1, _) = crate::virtual_scene::render_prepared(&mut renderer, &mut p, &req)?;
                let (f2, _) = crate::virtual_scene::render_prepared(&mut renderer, &mut p, &req)?;
                let same = f1.image.rgba == f2.image.rgba;
                passed &= same && f1.stats.triangles <= *triangle_budget;
                image_note = format!(" rendered={} image_identical={}", f1.stats.triangles, same);
            }
            Ok((
                "virtual_geometry_budget",
                passed,
                format!(
                    "triangles={} budget={} levels={} lod_hash={}{}",
                    a.triangles, triangle_budget, levels, a.lod_hash, image_note
                ),
            ))
        }
        _ => Err("неподдерживаемая проверка Этапа 13".to_owned()),
    }
}
