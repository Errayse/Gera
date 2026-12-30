//! Этап 15: GPU-driven кадр большого мира, детерминированный персонаж, бинарные
//! точки/реплеи и поздний вход по UDP. Общие функции для CLI, MCP и `gera test`.

use std::path::Path;

use gera_character::{CharacterScenario, create_app, demo_scenario, run_scenario, scenario_inputs};
use gera_core::replay::{decode_replay, verify_replay};
use gera_net::session::{LateJoinConfig, run_udp_late_join};
use gera_render::gpu_driven::{LargeWorldConfig, LargeWorldReport, run_large_world};
use gera_schema::TestAssertSpec;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// Аргументы `gera gpu-frame` / `gera_gpu_frame`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GpuFrameArgs {
    /// Сетка экземпляров N×N (по умолчанию 12).
    pub grid: Option<u32>,
    /// Детализация исходных мешей (по умолчанию 48).
    pub detail: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Кадры с проверкой против CPU-эталона.
    pub frames: Option<u32>,
    /// Замеряемые кадры без чтения GPU→CPU.
    pub timed_frames: Option<u32>,
    /// Бюджет GPU-памяти страниц, байт.
    pub memory_bytes: Option<usize>,
    pub triangle_budget: Option<u32>,
    /// Полный отчёт по каждому кадру (по умолчанию — сводка).
    pub full: bool,
    /// Записать PNG с раскраской VisBuffer последнего проверенного кадра.
    pub png: Option<String>,
}

pub fn large_world_config(a: &GpuFrameArgs) -> LargeWorldConfig {
    let mut c = LargeWorldConfig::default();
    if let Some(v) = a.grid {
        c.grid = v.clamp(1, 64);
    }
    if let Some(v) = a.detail {
        c.detail = v.clamp(4, 128);
    }
    if let Some(v) = a.width {
        c.width = v.clamp(16, 4096);
    }
    if let Some(v) = a.height {
        c.height = v.clamp(16, 4096);
    }
    if let Some(v) = a.frames {
        c.frames = v.clamp(1, 64);
    }
    if let Some(v) = a.timed_frames {
        c.timed_frames = v.min(256);
    }
    if let Some(v) = a.memory_bytes {
        c.memory_bytes = v.max(64 * 1024);
    }
    if let Some(v) = a.triangle_budget {
        c.triangle_budget = v.max(1024);
    }
    c
}

/// Сжатая сводка отчёта большого мира.
pub fn summarize_large_world(r: &LargeWorldReport) -> Value {
    let frames: Vec<Value> = r
        .frames
        .iter()
        .map(|f| {
            let v = f.frame.validation.as_ref();
            json!({
                "frame": f.frame.frame,
                "candidates": f.frame.candidates,
                "early": v.map(|v| v.early),
                "late": v.map(|v| v.late),
                "occluded": v.map(|v| v.occluded),
                "frustum_culled": v.map(|v| v.frustum_culled),
                "missing_on_gpu": v.map(|v| v.comparison.missing_on_gpu),
                "pass_split_exact": v.map(|v| v.pass_split_exact),
                "hiz_exact": v.map(|v| v.hiz_mid_exact && v.hiz_final_exact),
                "indirect_args_consistent": v.map(|v| v.indirect_args_consistent),
                "feedback_gpu_requests": v.map(|v| v.feedback.gpu_requests),
                "feedback_missing_on_gpu": v.map(|v| v.feedback.missing_on_gpu),
                "feedback_extra_on_gpu": v.map(|v| v.feedback.extra_on_gpu),
                "vis_clusters": v.map(|v| v.vis_clusters),
                "missing_pages": f.missing_pages,
                "pages_loaded": f.stream.loaded_pages,
                "pages_evicted": f.stream.evicted_pages,
                "batches": f.stream.batches.len(),
                "multi_dag_batches": f.stream.multi_dag_batches,
                "resident_bytes": f.stream.resident_bytes,
                "budget_bytes": f.stream.budget_bytes,
                "gpu_frame_ms": f.frame.gpu_frame_ms,
            })
        })
        .collect();
    json!({
        "ok": r.ok,
        "backend": r.backend,
        "assets": r.assets,
        "instances": r.instances,
        "dag_build_ms": r.dag_build_ms,
        "total_missing_on_gpu": r.total_missing_on_gpu,
        "all_hiz_exact": r.all_hiz_exact,
        "all_args_consistent": r.all_args_consistent,
        "multi_dag_batches": r.multi_dag_batches,
        "pages_loaded": r.pages_loaded,
        "pages_evicted": r.pages_evicted,
        "no_readback_frame_ms": r.no_readback_frame_ms,
        "no_readback_frames": r.no_readback_frames,
        "no_readback_bytes": r.no_readback_bytes,
        "final_lod_hash": r.final_lod_hash,
        "frames": frames,
    })
}

pub fn gpu_frame(a: &GpuFrameArgs) -> Result<Value, String> {
    let cfg = large_world_config(a);
    let r = run_large_world(&cfg).map_err(e)?;
    let mut v = if a.full {
        serde_json::to_value(&r).map_err(e)?
    } else {
        summarize_large_world(&r)
    };
    if let Some(p) = &a.png {
        if r.visbuffer_rgba.is_empty() {
            return Err("VisBuffer не получен".to_owned());
        }
        let png = gera_render::image_metrics::encode_png_rgba(cfg.width, cfg.height, &r.visbuffer_rgba).map_err(e)?;
        std::fs::write(p, &png).map_err(|x| format!("{p}: {x}"))?;
        v["png"] = json!({ "path": p, "bytes": png.len(), "width": cfg.width, "height": cfg.height });
    }
    Ok(v)
}

pub fn load_character_scenario(path: Option<&str>) -> Result<CharacterScenario, String> {
    match path {
        Some(p) => {
            let text = std::fs::read_to_string(Path::new(p)).map_err(|x| format!("{p}: {x}"))?;
            serde_json::from_str(&text).map_err(|x| format!("{p}: {x}"))
        }
        None => Ok(demo_scenario()),
    }
}

/// Аргументы `gera character` / `gera_character`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterArgs {
    /// JSON-сценарий персонажа; по умолчанию встроенный демо-сценарий.
    pub scenario: Option<String>,
    /// Количество прогонов для проверки детерминизма (по умолчанию 2).
    pub runs: Option<u32>,
    /// Куда записать итоговую бинарную точку GCP1.
    pub checkpoint_out: Option<String>,
    /// Куда записать реплей GRP1.
    pub replay_out: Option<String>,
}

pub fn character(a: &CharacterArgs) -> Result<Value, String> {
    let s = load_character_scenario(a.scenario.as_deref())?;
    let runs = a.runs.unwrap_or(2).clamp(1, 8);
    let (first, art) = run_scenario(&s).map_err(e)?;
    let mut identical = true;
    let mut shas = vec![first.state_sha256.clone()];
    for _ in 1..runs {
        let (r, a2) = run_scenario(&s).map_err(e)?;
        identical &= r == first && a2.checkpoint == art.checkpoint && a2.replay == art.replay;
        shas.push(r.state_sha256);
    }
    if let Some(p) = &a.checkpoint_out {
        std::fs::write(p, &art.checkpoint).map_err(|x| format!("{p}: {x}"))?;
    }
    if let Some(p) = &a.replay_out {
        std::fs::write(p, &art.replay).map_err(|x| format!("{p}: {x}"))?;
    }
    Ok(json!({
        "ok": identical && first.replay_matched && first.mid_resume_matched,
        "runs": runs,
        "identical": identical,
        "run_sha256": shas,
        "report": first,
    }))
}

/// Аргументы `gera replay` / `gera_replay`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ReplayArgs {
    /// Сценарий, которым был записан реплей (для сборки приложения с теми же расширениями).
    pub scenario: Option<String>,
    /// Файл GRP1; без него реплей записывается и проверяется заново.
    pub replay: Option<String>,
}

pub fn replay(a: &ReplayArgs) -> Result<Value, String> {
    let s = load_character_scenario(a.scenario.as_deref())?;
    let bytes = match &a.replay {
        Some(p) => std::fs::read(p).map_err(|x| format!("{p}: {x}"))?,
        None => run_scenario(&s).map_err(e)?.1.replay,
    };
    let r = decode_replay(&bytes).map_err(e)?;
    let mut app = create_app(&s).map_err(e)?;
    let rep = verify_replay(&mut app, &r).map_err(e)?;
    Ok(json!({
        "ok": rep.matched && rep.final_hash == rep.expected_final_hash,
        "frames": r.frames.len(),
        "inputs": r.frames.iter().map(|f| f.inputs.len()).sum::<usize>(),
        "report": rep,
    }))
}

/// Аргументы `gera late-join` / `gera_late_join`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LateJoinArgs {
    pub scenario: Option<String>,
    pub ticks: Option<u64>,
    pub join_tick: Option<u64>,
    /// Потерять фрагмент снимка с этим индексом при первой отправке (по умолчанию 1; -1 — не терять).
    pub drop_fragment: Option<i32>,
}

pub fn late_join(a: &LateJoinArgs) -> Result<Value, String> {
    let s = load_character_scenario(a.scenario.as_deref())?;
    let mut cfg = LateJoinConfig::default();
    if let Some(t) = a.ticks {
        cfg.ticks = t.clamp(2, 100_000);
    }
    cfg.join_tick = a.join_tick.unwrap_or(cfg.ticks / 2).clamp(1, cfg.ticks.saturating_sub(1).max(1));
    cfg.drop_snapshot_fragment = match a.drop_fragment {
        Some(v) if v < 0 => None,
        Some(v) => u16::try_from(v).ok(),
        None => Some(1),
    };
    let rep = run_udp_late_join(&cfg, &|| create_app(&s), &|t| scenario_inputs(&s, t)).map_err(e)?;
    Ok(json!({ "ok": rep.synced, "report": rep }))
}

pub fn evaluate(spec: &TestAssertSpec) -> Result<(&'static str, bool, String), String> {
    match spec {
        TestAssertSpec::GpuDrivenFrame { grid, detail, min_instances } => {
            let r = run_large_world(&large_world_config(&GpuFrameArgs {
                grid: *grid,
                detail: *detail,
                ..GpuFrameArgs::default()
            }))
            .map_err(e)?;
            let passed = r.ok && r.total_missing_on_gpu == 0 && r.no_readback_bytes == 0 && r.instances >= *min_instances;
            Ok((
                "gpu_driven_frame",
                passed,
                format!(
                    "ok={} instances={} missing_on_gpu={} hiz_exact={} args_consistent={} no_readback_bytes={} multi_dag_batches={}",
                    r.ok,
                    r.instances,
                    r.total_missing_on_gpu,
                    r.all_hiz_exact,
                    r.all_args_consistent,
                    r.no_readback_bytes,
                    r.multi_dag_batches
                ),
            ))
        }
        TestAssertSpec::CharacterDeterministic {
            scenario,
            expected_sha256,
            min_jumps,
            require_ragdoll,
        } => {
            let s = load_character_scenario(scenario.as_deref())?;
            let (a, aa) = run_scenario(&s).map_err(e)?;
            let (b, ba) = run_scenario(&s).map_err(e)?;
            let identical = a == b && aa.checkpoint == ba.checkpoint;
            let passed = identical
                && a.jumps >= *min_jumps
                && (!*require_ragdoll || a.ragdoll_ticks > 0)
                && expected_sha256.as_ref().is_none_or(|h| h == &a.state_sha256);
            Ok((
                "character_deterministic",
                passed,
                format!(
                    "identical={identical} sha256={} jumps={} landings={} ragdoll_ticks={} states={:?}",
                    a.state_sha256, a.jumps, a.landings, a.ragdoll_ticks, a.anim_states_visited
                ),
            ))
        }
        TestAssertSpec::ReplayVerified { scenario } => {
            let s = load_character_scenario(scenario.as_deref())?;
            let (r, _) = run_scenario(&s).map_err(e)?;
            let passed = r.replay_matched && r.mid_resume_matched && r.checkpoint_has_audio;
            Ok((
                "replay_verified",
                passed,
                format!(
                    "replay_matched={} mid_resume_matched={} replay_bytes={} checkpoint_bytes={} audio={}",
                    r.replay_matched, r.mid_resume_matched, r.replay_bytes, r.checkpoint_bytes, r.checkpoint_has_audio
                ),
            ))
        }
        TestAssertSpec::LateJoinSynced { scenario, ticks, join_tick } => {
            let v = late_join(&LateJoinArgs {
                scenario: scenario.clone(),
                ticks: *ticks,
                join_tick: *join_tick,
                drop_fragment: None,
            })?;
            let r = &v["report"];
            let passed = v["ok"] == true && r["desyncs"] == 0;
            Ok((
                "late_join_synced",
                passed,
                format!(
                    "synced={} server_hash={} snapshot_bytes={} fragments={} nacks={} desyncs={}",
                    r["synced"], r["server_hash"], r["snapshot_bytes"], r["snapshot_fragments"], r["nacks"], r["desyncs"]
                ),
            ))
        }
        _ => Err("неподдерживаемая проверка Этапа 15".to_owned()),
    }
}
