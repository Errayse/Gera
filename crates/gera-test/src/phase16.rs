//! Этап 16: GPU-выбор LOD-среза, открытый мир с потоковой загрузкой страниц с диска и
//! Floating Origin, ragdoll с пределами swing/twist и IK стоп, сетевой персонаж.
//! Общие функции для CLI, MCP и `gera test`.

use std::path::PathBuf;

use gera_assets::open_world::{OpenWorldConfig, run_open_world};
use gera_character::{CharacterScenario, create_app, run_scenario, scenario_inputs};
use gera_core::InputEvent;
use gera_net::net_character::{NetCharacterConfig, run_net_character};
use gera_render::gpu_driven::lod::run_gpu_lod_world;
use gera_schema::TestAssertSpec;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::phase15::{GpuFrameArgs, large_world_config, load_character_scenario};

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

/// Аргументы `gera gpu-lod` / gera_gpu_lod.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GpuLodArgs {
    /// Сетка экземпляров N×N (по умолчанию 12).
    pub grid: Option<u32>,
    pub detail: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Кадры со сверкой против CPU-эталона.
    pub frames: Option<u32>,
    /// Замеряемые кадры без чтения GPU→CPU.
    pub timed_frames: Option<u32>,
    /// Бюджет CPU-памяти страниц, байт.
    pub memory_bytes: Option<usize>,
    /// Слоты страниц в GPU-пуле (по умолчанию 64).
    pub gpu_page_slots: Option<usize>,
    /// Полный отчёт по кадрам.
    pub full: bool,
}

pub fn gpu_lod(a: &GpuLodArgs) -> Result<Value, String> {
    let cfg = large_world_config(&GpuFrameArgs {
        grid: a.grid,
        detail: a.detail,
        width: a.width,
        height: a.height,
        frames: a.frames,
        timed_frames: a.timed_frames,
        memory_bytes: a.memory_bytes,
        ..GpuFrameArgs::default()
    });
    let mut r = run_gpu_lod_world(&cfg, a.gpu_page_slots.unwrap_or(64).clamp(1, 1 << 16)).map_err(e)?;
    let frames = r.frames.len();
    if !a.full {
        r.frames.clear();
    }
    Ok(json!({ "ok": r.ok, "frames_checked": frames, "report": r }))
}

/// Аргументы `gera open-world` / gera_open_world.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct OpenWorldArgs {
    /// Каталог для .gpk (по умолчанию — временный каталог ОС).
    pub dir: Option<String>,
    pub detail: Option<u32>,
    /// Стартовая мировая координата [x, z], м (по умолчанию [1e7, -3e6]).
    pub start: Option<[f64; 2]>,
    /// Шаг камеры за кадр, м.
    pub step: Option<f64>,
    pub frames: Option<u32>,
    pub timed_frames: Option<u32>,
    /// Бюджет CPU-памяти страниц, байт.
    pub memory_bytes: Option<usize>,
    pub gpu_page_slots: Option<usize>,
    pub full: bool,
}

pub fn open_world_config(a: &OpenWorldArgs) -> OpenWorldConfig {
    let mut c = OpenWorldConfig::default();
    if let Some(v) = a.detail {
        c.detail = v.clamp(8, 128);
    }
    if let Some(v) = a.start {
        c.start = v;
    }
    if let Some(v) = a.step {
        c.step = v.clamp(0.0, 1000.0);
    }
    if let Some(v) = a.frames {
        c.frames = v.clamp(1, 256);
    }
    if let Some(v) = a.timed_frames {
        c.timed_frames = v.min(256);
    }
    if let Some(v) = a.memory_bytes {
        c.memory_bytes = v.max(16 * 1024);
    }
    if let Some(v) = a.gpu_page_slots {
        c.gpu_page_slots = v.clamp(1, 1 << 16);
    }
    c
}

pub fn open_world(a: &OpenWorldArgs) -> Result<Value, String> {
    let dir = a
        .dir
        .as_ref()
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("gera-open-world-{}", std::process::id())));
    let mut r = run_open_world(&open_world_config(a), &dir).map_err(e)?;
    let frames = r.frames.len();
    if !a.full {
        r.frames.clear();
    }
    Ok(json!({ "ok": r.ok, "frames": frames, "report": r }))
}

/// Аргументы `gera ragdoll` / gera_ragdoll.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RagdollArgs {
    /// Сценарий персонажа (JSON); по умолчанию — встроенное демо с ragdoll, IK и ящиком.
    pub scenario: Option<String>,
    /// Допуск расхождения шарниров ragdoll, м (по умолчанию 0.03).
    pub max_anchor_error: Option<f32>,
    /// Допуск превышения пределов swing/twist, рад (по умолчанию 0.06).
    pub max_limit_excess: Option<f32>,
}

pub fn ragdoll(a: &RagdollArgs) -> Result<Value, String> {
    let s: CharacterScenario = load_character_scenario(a.scenario.as_deref())?;
    let (r, _) = run_scenario(&s).map_err(e)?;
    let p = &r.phase16;
    let anchor = a.max_anchor_error.unwrap_or(0.03);
    let excess = a.max_limit_excess.unwrap_or(0.06);
    let ok = r.ragdoll_ticks > 0
        && p.writeback_frames > 0
        && p.ragdoll_max_anchor_error <= anchor
        && p.ragdoll_max_swing_excess <= excess
        && p.ragdoll_max_twist_excess <= excess
        && r.replay_matched;
    Ok(json!({
        "ok": ok,
        "ragdoll_ticks": r.ragdoll_ticks,
        "replay_matched": r.replay_matched,
        "mid_resume_matched": r.mid_resume_matched,
        "state_sha256": r.state_sha256,
        "phase16": p,
    }))
}

/// Аргументы `gera net-character` / gera_net_character.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NetCharacterArgs {
    pub scenario: Option<String>,
    pub ticks: Option<u64>,
    /// Потери пакетов, % (по умолчанию 10).
    pub loss_pct: Option<f32>,
    pub latency_ticks: Option<u32>,
    pub jitter_ticks: Option<u32>,
    /// Тик намеренной порчи состояния второго клиента (-1 — без порчи; по умолчанию ticks/2).
    pub corrupt_tick: Option<i64>,
    pub seed: Option<u64>,
}

pub fn net_character_config(a: &NetCharacterArgs) -> NetCharacterConfig {
    let mut c = NetCharacterConfig::default();
    if let Some(v) = a.ticks {
        c.ticks = v.clamp(16, 100_000);
    }
    if let Some(v) = a.loss_pct {
        c.packet_loss_pct = v.clamp(0.0, 50.0);
    }
    if let Some(v) = a.latency_ticks {
        c.latency_ticks = v.min(30);
    }
    if let Some(v) = a.jitter_ticks {
        c.jitter_ticks = v.min(10);
    }
    if let Some(v) = a.seed {
        c.seed = v;
    }
    c.corrupt_tick = match a.corrupt_tick {
        Some(v) if v < 0 => None,
        Some(v) => Some((v as u64).min(c.ticks.saturating_sub(8))),
        None => Some(c.ticks / 2),
    };
    c
}

fn split_inputs(s: &CharacterScenario, names: &[String], i: usize, t: u64) -> Vec<InputEvent> {
    let prefix = names.get(i).map(|n| format!("{n}.")).unwrap_or_default();
    scenario_inputs(s, t).into_iter().filter(|ev| ev.action.starts_with(&prefix)).collect()
}

pub fn net_character(a: &NetCharacterArgs) -> Result<Value, String> {
    let s = load_character_scenario(a.scenario.as_deref())?;
    let mut cfg = net_character_config(a);
    cfg.characters = s.runtime.characters.iter().map(|c| c.input_prefix.clone()).take(8).collect();
    if cfg.characters.is_empty() {
        cfg.characters = s.spawns.iter().map(|(n, _)| n.clone()).collect();
    }
    let names = cfg.characters.clone();
    let rep = run_net_character(&cfg, &|| create_app(&s), &|i, t| split_inputs(&s, &names, i, t)).map_err(e)?;
    Ok(json!({ "ok": rep.synced && rep.unexpected_desyncs == 0, "report": rep }))
}

pub fn evaluate(spec: &TestAssertSpec) -> Result<(&'static str, bool, String), String> {
    match spec {
        TestAssertSpec::GpuLodExact { grid, gpu_page_slots } => {
            let v = gpu_lod(&GpuLodArgs { grid: *grid, gpu_page_slots: *gpu_page_slots, ..GpuLodArgs::default() })?;
            let r = &v["report"];
            let passed = v["ok"] == true && r["total_mismatched"] == 0 && r["total_cut_violations"] == 0;
            Ok((
                "gpu_lod_exact",
                passed,
                format!(
                    "ok={} instances={} mismatched={} borderline={} cut_violations={} missing_on_gpu={} gpu_pages_uploaded={}",
                    r["ok"], r["instances"], r["total_mismatched"], r["total_borderline"], r["total_cut_violations"],
                    r["total_missing_on_gpu"], r["gpu_pages_uploaded"]
                ),
            ))
        }
        TestAssertSpec::OpenWorldStreamed { frames, memory_bytes } => {
            let v = open_world(&OpenWorldArgs { frames: *frames, memory_bytes: *memory_bytes, ..OpenWorldArgs::default() })?;
            let r = &v["report"];
            let passed = v["ok"] == true
                && r["disk_pages_loaded"].as_u64().unwrap_or(0) > 0
                && r["max_resident_bytes"].as_u64() <= r["memory_budget_bytes"].as_u64()
                && r["total_mismatched"] == 0;
            Ok((
                "open_world_streamed",
                passed,
                format!(
                    "ok={} disk_pages={} disk_bytes={} max_resident={} budget={} origin_shifts={} compression={} fo_error={}",
                    r["ok"], r["disk_pages_loaded"], r["disk_bytes_read"], r["max_resident_bytes"], r["memory_budget_bytes"],
                    r["origin_shifts"], r["compression_ratio"], r["precision"]["floating_origin_error_m"]
                ),
            ))
        }
        TestAssertSpec::RagdollWithinLimits { scenario, max_anchor_error } => {
            let v = ragdoll(&RagdollArgs { scenario: scenario.clone(), max_anchor_error: *max_anchor_error, ..RagdollArgs::default() })?;
            let p = &v["phase16"];
            Ok((
                "ragdoll_within_limits",
                v["ok"] == true,
                format!(
                    "ragdoll_ticks={} anchor_err={} swing_excess={} twist_excess={} writeback_err={} ik_solves={} pushes={}",
                    v["ragdoll_ticks"], p["ragdoll_max_anchor_error"], p["ragdoll_max_swing_excess"], p["ragdoll_max_twist_excess"],
                    p["writeback_max_error"], p["ik_solves"], p["pushes"]
                ),
            ))
        }
        TestAssertSpec::NetCharacterSynced { scenario, ticks, loss_pct } => {
            let v = net_character(&NetCharacterArgs { scenario: scenario.clone(), ticks: *ticks, loss_pct: *loss_pct, ..NetCharacterArgs::default() })?;
            let r = &v["report"];
            Ok((
                "net_character_synced",
                v["ok"] == true,
                format!(
                    "synced={} server_hash={} dropped={} unexpected_desyncs={} resyncs_b={} forged_rejected={}",
                    r["synced"], r["server_hash"], r["network_packets_dropped"], r["unexpected_desyncs"], r["clients"][1]["resyncs"],
                    r["forged_rejected"]
                ),
            ))
        }
        _ => Err("неподдерживаемая проверка Этапа 16".to_owned()),
    }
}
