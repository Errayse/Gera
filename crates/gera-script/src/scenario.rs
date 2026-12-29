//! Декларативный сценарий hot-reload для CLI, MCP, тестов и бенчмарков.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gera_assets::{
    AssetKind, AssetVfs, GpkArchive, GpkBuilder, ReloadChange, ReloadKind, ReloadRecord,
    ReloadTransaction,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::runtime::{HotRuntime, ReloadPolicy, RuntimeBindings, RuntimeSnapshot};
use crate::spec::Fixed;

fn default_ticks() -> u64 {
    20
}

/// Начальный ассет или изменение.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScenarioChange {
    /// set, delete, reset или remove_overlay.
    #[serde(default = "default_action")]
    pub action: String,
    pub name: String,
    /// scene, ui, script, raw или gpk. Если не задано, определяется по имени.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Встроенное JSON-содержимое.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
    /// Путь к файлу относительно базового каталога сценария.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Собрать .gpk-оверлей из встроенных ассетов: имя внутри архива -> JSON.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pack: BTreeMap<String, Value>,
}

fn default_action() -> String {
    "set".to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduledReload {
    pub tick: u64,
    #[serde(default)]
    pub order: u64,
    #[serde(default)]
    pub label: String,
    pub changes: Vec<ScenarioChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduledInput {
    pub tick: u64,
    pub event: String,
    #[serde(default)]
    pub value: f64,
}

/// Полный сценарий симуляции с hot-reload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReloadScenario {
    #[serde(default = "default_ticks")]
    pub ticks: u64,
    #[serde(default)]
    pub seed: u64,
    #[serde(default)]
    pub policy: ReloadPolicy,
    #[serde(default)]
    pub bindings: RuntimeBindings,
    pub initial: Vec<ScenarioChange>,
    #[serde(default)]
    pub reloads: Vec<ScheduledReload>,
    #[serde(default)]
    pub events: Vec<ScheduledInput>,
}

fn kind_of(c: &ScenarioChange) -> Result<ReloadKind, String> {
    match c.kind.as_deref() {
        None => Ok(ReloadKind::infer(&c.name)),
        Some("scene") => Ok(ReloadKind::Scene),
        Some("ui") => Ok(ReloadKind::Ui),
        Some("script") => Ok(ReloadKind::Script),
        Some("raw") => Ok(ReloadKind::Raw),
        Some(other) => Err(format!("неизвестный тип ассета '{other}'")),
    }
}

fn asset_kind(name: &str) -> AssetKind {
    match ReloadKind::infer(name) {
        ReloadKind::Scene => AssetKind::Scene,
        _ => AssetKind::RawBlob,
    }
}

fn content(c: &ScenarioChange, base: &Path) -> Result<Vec<u8>, String> {
    let count = usize::from(c.json.is_some())
        + usize::from(c.file.is_some())
        + usize::from(!c.pack.is_empty());
    if count != 1 {
        return Err(format!(
            "'{}': требуется ровно одно поле из json, file или pack",
            c.name
        ));
    }
    if let Some(v) = &c.json {
        return serde_json::to_vec(v).map_err(|e| e.to_string());
    }
    if let Some(f) = &c.file {
        let p = base.join(f);
        return std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()));
    }
    let mut b = GpkBuilder::new();
    for (name, value) in &c.pack {
        let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
        b.add_raw(name.clone(), asset_kind(name), bytes, None)
            .map_err(|e| e.to_string())?;
    }
    b.build().map_err(|e| e.to_string())
}

fn is_overlay(c: &ScenarioChange) -> bool {
    c.kind.as_deref() == Some("gpk") || !c.pack.is_empty()
}

pub fn convert_change(c: &ScenarioChange, base: &Path) -> Result<ReloadChange, String> {
    match c.action.as_str() {
        "set" => {
            let bytes = content(c, base)?;
            if is_overlay(c) {
                Ok(ReloadChange::SetOverlay {
                    label: c.name.clone(),
                    bytes,
                })
            } else {
                Ok(ReloadChange::Set {
                    name: c.name.clone(),
                    kind: kind_of(c)?,
                    bytes,
                })
            }
        }
        "delete" => Ok(ReloadChange::Delete {
            name: c.name.clone(),
        }),
        "reset" => Ok(ReloadChange::Reset {
            name: c.name.clone(),
        }),
        "remove_overlay" => Ok(ReloadChange::RemoveOverlay {
            label: c.name.clone(),
        }),
        other => Err(format!("неизвестное действие '{other}'")),
    }
}

/// Вспомогательная сборка VFS из начальных ассетов сценария.
pub fn initial_vfs(scenario: &ReloadScenario, base: &Path) -> Result<AssetVfs, String> {
    let mut builder = GpkBuilder::new();
    let mut overlays = Vec::new();
    for c in &scenario.initial {
        if c.action != "set" {
            return Err(format!(
                "начальный ассет '{}': допустимо только action=set",
                c.name
            ));
        }
        match convert_change(c, base)? {
            ReloadChange::Set { name, kind, bytes } => {
                let k = match kind {
                    ReloadKind::Scene => AssetKind::Scene,
                    _ => AssetKind::RawBlob,
                };
                builder
                    .add_raw(name, k, bytes, None)
                    .map_err(|e| e.to_string())?;
            }
            ReloadChange::SetOverlay { label, bytes } => overlays.push((label, bytes)),
            _ => {}
        }
    }
    let bytes = builder.build().map_err(|e| e.to_string())?;
    let mut vfs = AssetVfs::new();
    vfs.mount_archive(
        "base",
        GpkArchive::from_bytes(&bytes).map_err(|e| e.to_string())?,
        0,
    );
    for (label, bytes) in overlays {
        vfs.mount_archive(
            label,
            GpkArchive::from_bytes(&bytes).map_err(|e| e.to_string())?,
            10,
        );
    }
    Ok(vfs)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReloadScenarioReport {
    pub ticks: u64,
    pub policy: ReloadPolicy,
    pub journal: Vec<ReloadRecord>,
    pub reload_hash: String,
    pub content_hash: String,
    pub vfs_generation: u64,
    pub snapshot: RuntimeSnapshot,
    pub rejected: usize,
}

pub fn start_scenario(scenario: &ReloadScenario, base: &Path) -> Result<HotRuntime, String> {
    if scenario.ticks == 0 || scenario.ticks > 100_000 {
        return Err("ticks должен быть в диапазоне 1..=100000".to_owned());
    }
    let mut vfs = initial_vfs(scenario, base)?;
    vfs.enable_hot_reload().map_err(|e| e.to_string())?;
    for r in &scenario.reloads {
        if r.tick >= scenario.ticks {
            return Err(format!(
                "изменение на тике {} не входит в симуляцию из {} тиков",
                r.tick, scenario.ticks
            ));
        }
        let changes = r
            .changes
            .iter()
            .map(|c| convert_change(c, base))
            .collect::<Result<Vec<_>, _>>()?;
        vfs.queue_transaction(ReloadTransaction {
            tick: r.tick,
            order: r.order,
            label: r.label.clone(),
            expected_generations: BTreeMap::new(),
            changes,
        })
        .map_err(|e| e.to_string())?;
    }
    HotRuntime::new(
        vfs,
        scenario.bindings.clone(),
        scenario.policy,
        scenario.seed,
    )
}

pub fn run_runtime(
    mut rt: HotRuntime,
    ticks: u64,
    events: &[ScheduledInput],
) -> Result<ReloadScenarioReport, String> {
    let end = rt.tick() + ticks;
    while rt.tick() < end {
        let tick = rt.tick();
        for e in events.iter().filter(|e| e.tick == tick) {
            let v = Fixed::from_f64(e.value)
                .ok_or_else(|| format!("событие '{}': значение вне диапазона", e.event))?;
            rt.send_event(e.event.clone(), v);
        }
        rt.step()?;
    }
    report_runtime(&mut rt)
}

pub fn report_runtime(rt: &mut HotRuntime) -> Result<ReloadScenarioReport, String> {
    let snapshot = rt.snapshot();
    let journal = rt.vfs().reload_journal().to_vec();
    Ok(ReloadScenarioReport {
        ticks: rt.tick(),
        policy: rt_policy(rt),
        rejected: journal
            .iter()
            .filter(|r| r.status == gera_assets::ReloadStatus::Rejected)
            .count(),
        journal,
        reload_hash: rt.vfs().reload_hash(),
        content_hash: rt.vfs().content_hash(),
        vfs_generation: rt.vfs().generation(),
        snapshot,
    })
}

fn rt_policy(rt: &HotRuntime) -> ReloadPolicy {
    rt.policy()
}

pub fn run_scenario(
    scenario: &ReloadScenario,
    base: &Path,
) -> Result<ReloadScenarioReport, String> {
    let rt = start_scenario(scenario, base)?;
    run_runtime(rt, scenario.ticks, &scenario.events)
}

pub fn load_scenario(path: &Path) -> Result<(ReloadScenario, PathBuf), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    Ok((s, base))
}

impl HotRuntime {
    pub fn policy(&self) -> ReloadPolicy {
        self.current_policy()
    }
}

/// Демонстрационный скрипт движения игрока.
pub fn demo_script(speed_factor: f64) -> Value {
    json!({
        "schema_version": "1",
        "name": "player_controller",
        "description": "Детерминированное движение, сбор очков и события",
        "target": "actor",
        "fuel_per_entity": 1000,
        "fuel_per_tick": 100000,
        "state": {"steps": 0},
        "capabilities": {
            "read": ["position.x", "speed", "score"],
            "write": ["position.x", "score"],
            "emit": ["checkpoint"],
            "listen": ["bonus"],
            "count_tags": ["actor"]
        },
        "nodes": {
            "x": {"op": "read", "field": "position.x"},
            "speed": {"op": "read", "field": "speed", "default": 1},
            "delta": {"op": "binary", "kind": "mul", "a": "speed", "b": speed_factor},
            "next_x": {"op": "binary", "kind": "add", "a": "x", "b": "delta"},
            "steps": {"op": "get_state", "name": "steps"},
            "next_steps": {"op": "binary", "kind": "add", "a": "steps", "b": 1},
            "mod": {"op": "binary", "kind": "rem", "a": "next_steps", "b": 5},
            "reached": {"op": "binary", "kind": "eq", "a": "mod", "b": 0},
            "score": {"op": "read", "field": "score", "default": 0},
            "bonus": {"op": "event_sum", "event": "bonus"},
            "score_bonus": {"op": "binary", "kind": "add", "a": "score", "b": "bonus"},
            "reward": {"op": "binary", "kind": "add", "a": "score_bonus", "b": 10},
            "random": {"op": "random"},
            "actors": {"op": "count_tag", "tag": "actor"},
            "jitter": {"op": "binary", "kind": "div", "a": "random", "b": "actors"},
            "final_score": {"op": "binary", "kind": "add", "a": "reward", "b": "jitter"}
        },
        "body": [
            {"id": "move", "op": "write", "field": "position.x", "value": "next_x"},
            {"id": "count", "op": "set_state", "name": "steps", "value": "next_steps"},
            {"id": "apply_bonus", "op": "write", "field": "score", "value": "score_bonus"},
            {"id": "check_checkpoint", "op": "if", "condition": "reached",
             "then": [
                {"id": "reward_score", "op": "write", "field": "score", "value": "final_score"},
                {"id": "notify", "op": "emit", "event": "checkpoint", "value": "next_x"}
             ]}
        ]
    })
}

pub fn demo_scene(speed: f64, extra: bool) -> Value {
    let mut entities = vec![json!({
        "name": "player",
        "tags": ["actor"],
        "transform": {"position": [0.0, 0.0, 0.0]},
        "components": {"speed": speed, "score": 0}
    })];
    if extra {
        entities.push(json!({
            "name": "companion",
            "tags": ["actor"],
            "transform": {"position": [2.0, 0.0, 0.0]},
            "components": {"speed": 1.0, "score": 0}
        }));
    }
    json!({
        "schema_version": "0.1",
        "name": "hot_reload_demo",
        "entities": entities
    })
}

pub fn demo_ui(title: &str) -> Value {
    json!({
        "schema_version": 1,
        "viewport": [640, 360],
        "root": {
            "id": "hud_root",
            "role": "container",
            "children": [
                {"id": "title", "role": "text", "text": title},
                {"id": "score", "role": "text", "text": "Score: {player:score}"},
                {"id": "position", "role": "text", "text": "X: {player:position.x}"}
            ]
        }
    })
}

fn set(name: &str, kind: &str, json: Value) -> ScenarioChange {
    ScenarioChange {
        action: "set".to_owned(),
        name: name.to_owned(),
        kind: Some(kind.to_owned()),
        json: Some(json),
        file: None,
        pack: BTreeMap::new(),
    }
}

/// Встроенный сценарий: тик 5 — сцена и UI, тик 10 — .gpk-оверлей, тик 12 — отклонённые данные.
pub fn demo_scenario() -> ReloadScenario {
    let mut pack = BTreeMap::new();
    pack.insert("player.script.json".to_owned(), demo_script(2.0));
    ReloadScenario {
        ticks: 20,
        seed: 42,
        policy: ReloadPolicy::Preserve,
        bindings: RuntimeBindings::default(),
        initial: vec![
            set("scene.json", "scene", demo_scene(0.5, false)),
            set("hud.ui.json", "ui", demo_ui("Gera")),
            set("player.script.json", "script", demo_script(1.0)),
        ],
        reloads: vec![
            ScheduledReload {
                tick: 5,
                order: 0,
                label: "scene-and-ui".to_owned(),
                changes: vec![
                    set("scene.json", "scene", demo_scene(1.0, true)),
                    set("hud.ui.json", "ui", demo_ui("Gera — обновлено")),
                ],
            },
            ScheduledReload {
                tick: 10,
                order: 0,
                label: "gpk-overlay".to_owned(),
                changes: vec![ScenarioChange {
                    action: "set".to_owned(),
                    name: "patch".to_owned(),
                    kind: Some("gpk".to_owned()),
                    json: None,
                    file: None,
                    pack,
                }],
            },
            ScheduledReload {
                tick: 12,
                order: 0,
                label: "invalid-scene".to_owned(),
                changes: vec![set("scene.json", "scene", json!({"name": 123}))],
            },
        ],
        events: vec![ScheduledInput {
            tick: 3,
            event: "bonus".to_owned(),
            value: 5.0,
        }],
    }
}

pub fn reload_json_schema() -> Value {
    serde_json::to_value(schemars::schema_for!(ReloadScenario)).unwrap_or(Value::Null)
}
