//! Общий протокол live-инспекции для CLI и MCP.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gera_script::app::{UnifiedOptions, UnifiedSave};
use gera_script::scenario::ScenarioChange;
use gera_script::trace::TraceMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::unified::{
    Breakpoint, LiveSession, TraceQuery, UnifiedInput, UnifiedScenario, demo_scenario, hash_hex,
    inspect, live_from_directory, load_scenario, run_verified, start,
};

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct UnifiedRunArgs {
    /// Путь к сценарию единой симуляции.
    pub path: Option<String>,
    /// Встроенный сценарий; если не задан ни path, ни scenario — демонстрация.
    pub scenario: Option<UnifiedScenario>,
    pub ticks: Option<u64>,
}

pub fn resolve(a: &UnifiedRunArgs) -> Result<(UnifiedScenario, PathBuf), String> {
    if a.path.is_some() && a.scenario.is_some() {
        return Err("укажите только один из параметров path или scenario".to_owned());
    }
    let (mut s, base) = if let Some(p) = &a.path {
        load_scenario(Path::new(p))?
    } else {
        (
            a.scenario.clone().unwrap_or_else(demo_scenario),
            PathBuf::from("."),
        )
    };
    if let Some(t) = a.ticks {
        s.ticks = t;
    }
    s.validate()?;
    Ok((s, base))
}

pub fn run(a: &UnifiedRunArgs) -> Result<Value, String> {
    let (s, base) = resolve(a)?;
    let r = run_verified(&s, &base)?;
    let mut v = serde_json::to_value(&r).map_err(e)?;
    v["ok"] = json!(r.matched && r.script_errors == 0 && r.network.desyncs == 0);
    Ok(v)
}

/// Исключить измеряемые времена из отчёта отсечения для проверки детерминизма.
pub fn deterministic_cluster_report(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        o.remove("timings_ms");
        o.remove("load_ms");
        o.remove("bake_ms");
        o.remove("out");
        o.remove("png");
    }
    v
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LiveArgs {
    /// start, status, inspect, pause, resume, step, breakpoints, configure_trace,
    /// trace, assets, reload, input, poll, checkpoint, restore, save, load, close.
    pub action: Option<String>,
    pub session_id: Option<String>,
    /// Сценарий для start.
    pub path: Option<String>,
    pub scenario: Option<UnifiedScenario>,
    /// Каталог scene.json и *.script.json для start с наблюдением за файлами.
    pub directory: Option<String>,
    /// Файл контрольной точки: start восстанавливает его, save/load записывают/читают.
    pub file: Option<String>,
    pub ticks: Option<u64>,
    pub tick: Option<u64>,
    /// Имя контрольной точки или ассета.
    pub name: Option<String>,
    pub changes: Vec<ScenarioChange>,
    /// Оптимистичная проверка поколений ассетов при reload.
    pub expected_generations: BTreeMap<String, u64>,
    pub input: Option<UnifiedInput>,
    pub breakpoints: Vec<Breakpoint>,
    pub trace_mode: Option<TraceMode>,
    pub capacity: Option<usize>,
    pub trace: Option<TraceQuery>,
    pub include_content: bool,
    /// Включать полное состояние с результатом управления.
    pub include_state: bool,
}

#[derive(Default)]
pub struct LiveSessions {
    map: BTreeMap<String, LiveSession>,
    next: u64,
}

fn load_save(path: &str) -> Result<gera_core::GeraApp, String> {
    let bytes = std::fs::read(path).map_err(|x| format!("{path}: {x}"))?;
    let s: UnifiedSave = serde_json::from_slice(&bytes).map_err(|x| format!("{path}: {x}"))?;
    s.restore()
}

impl LiveSessions {
    pub fn call(&mut self, a: LiveArgs) -> Result<Value, String> {
        let action = a.action.as_deref().unwrap_or("status");
        if action == "start" {
            if self.map.len() >= 16 {
                return Err("достигнут лимит 16 живых сессий".to_owned());
            }
            let sources = usize::from(a.path.is_some() || a.scenario.is_some())
                + usize::from(a.directory.is_some())
                + usize::from(a.file.is_some());
            if sources > 1 {
                return Err(
                    "для start задайте один источник: path/scenario, directory или file".to_owned(),
                );
            }
            let mut session = if let Some(dir) = &a.directory {
                live_from_directory(Path::new(dir), UnifiedOptions::default(), 42)?
            } else if let Some(file) = &a.file {
                let base = Path::new(file)
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."))
                    .to_path_buf();
                LiveSession::new(load_save(file)?, base)
            } else {
                let (s, base) = resolve(&UnifiedRunArgs {
                    path: a.path.clone(),
                    scenario: a.scenario.clone(),
                    ticks: None,
                })?;
                let app = start(&s, &base, true)?;
                LiveSession::new(app, base)
            };
            session.configure_trace(
                a.trace_mode.unwrap_or(TraceMode::Effects),
                a.capacity,
                None,
                None,
            )?;
            if !a.breakpoints.is_empty() {
                let mut bp = a.breakpoints.clone();
                if !bp.iter().any(|b| b.on_error) {
                    bp.push(Breakpoint {
                        on_error: true,
                        ..Default::default()
                    });
                }
                session.set_breakpoints(bp)?;
            }
            self.next += 1;
            let id = format!("live-{}", self.next);
            let mut out = status(&session);
            out["session_id"] = json!(id);
            self.map.insert(id, session);
            return Ok(out);
        }
        let id = match &a.session_id {
            Some(id) => id.clone(),
            None if self.map.len() == 1 => {
                self.map.keys().next().cloned().ok_or("нет живых сессий")?
            }
            None => return Err("требуется session_id".to_owned()),
        };
        if action == "close" {
            let s = self
                .map
                .remove(&id)
                .ok_or_else(|| format!("нет сессии '{id}'"))?;
            return Ok(
                json!({"ok": true, "session_id": id, "closed": true, "tick": s.app.clock().tick}),
            );
        }
        let s = self
            .map
            .get_mut(&id)
            .ok_or_else(|| format!("нет сессии '{id}'"))?;
        let need = |v: &Option<String>, field: &str| -> Result<String, String> {
            v.clone()
                .ok_or_else(|| format!("для {action} требуется {field}"))
        };
        let mut out = match action {
            "status" => status(s),
            "inspect" => {
                let mut v = inspect(&s.app)?;
                v["paused"] = json!(s.paused);
                v["stop_reason"] = json!(s.stop_reason);
                v
            }
            "pause" => {
                s.pause();
                status(s)
            }
            "step" => s.advance(a.ticks.unwrap_or(1), true)?,
            "resume" => {
                s.poll_watch()?;
                s.advance(a.ticks.unwrap_or(60), false)?
            }
            "breakpoints" => {
                s.set_breakpoints(a.breakpoints.clone())?;
                json!({"breakpoints": s.breakpoints})
            }
            "configure_trace" => {
                let q = a.trace.clone().unwrap_or_default();
                s.configure_trace(
                    a.trace_mode.unwrap_or(TraceMode::Effects),
                    a.capacity,
                    q.entity,
                    q.script,
                )?
            }
            "trace" => s.trace(&a.trace.clone().unwrap_or_default())?,
            "assets" => s.assets(a.name.as_deref(), a.include_content)?,
            "reload" => {
                if a.changes.is_empty() {
                    return Err("для reload требуется непустой changes".to_owned());
                }
                s.queue_changes(&a.changes, a.tick, a.expected_generations.clone())?
            }
            "input" => {
                let i = a.input.as_ref().ok_or("для input требуется input")?;
                s.input(i)?
            }
            "poll" => s.poll_watch()?,
            "checkpoint" => {
                s.save_named(&a.name.clone().unwrap_or_else(|| "default".to_owned()))?
            }
            "restore" => {
                s.restore_named(&a.name.clone().unwrap_or_else(|| "default".to_owned()))?
            }
            "save" => s.save_file(Path::new(&need(&a.file, "file")?))?,
            "load" => s.load_file(Path::new(&need(&a.file, "file")?))?,
            other => return Err(format!("неизвестное действие '{other}'")),
        };
        if a.include_state && action != "inspect" {
            out["state"] = inspect(&s.app)?;
        }
        out["session_id"] = json!(id);
        out["ok"] = json!(true);
        Ok(out)
    }
}

fn status(s: &LiveSession) -> Value {
    json!({
        "ok": true,
        "tick": s.app.clock().tick,
        "paused": s.paused,
        "stop_reason": s.stop_reason,
        "detail": s.stop_detail,
        "state_hash": hash_hex(&s.app),
        "breakpoints": s.breakpoints,
        "checkpoints": s.checkpoint_names(),
    })
}
