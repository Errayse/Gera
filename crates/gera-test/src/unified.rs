//! Единый сценарий симуляции, сетевого rollback и live-инспекции (Этап 14).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gera_assets::{AssetVfs, ReloadKind, ReloadStatus, ReloadTransaction};
use gera_core::{GeraApp, GeraConfig, InputEvent, WorldCheckpoint};
use gera_net::rollback::{RollbackClient, RollbackServer, RollbackStats};
use gera_net::{NetworkProfile, PeerId, SERVER_PEER, SimulatedNetwork};
use gera_script::app::{UnifiedOptions, UnifiedSave, UnifiedScripts};
use gera_script::scenario::{
    ReloadScenario, ScenarioChange, ScheduledReload, convert_change, initial_vfs,
};
use gera_script::trace::{ScriptTracer, TraceEntry, TraceMode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Остановка на границе тика.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Breakpoint {
    /// Остановиться, когда выполнено указанное число тиков.
    pub tick: Option<u64>,
    /// Остановиться после тика, в котором скрипт отправил событие.
    pub event: Option<String>,
    /// Остановиться после тика, в котором выполнялся узел скрипта.
    pub node: Option<String>,
    /// Остановиться при ошибке скрипта.
    pub on_error: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnifiedInput {
    pub tick: u64,
    pub action: String,
    #[serde(default = "yes")]
    pub pressed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<u8>,
}

fn yes() -> bool {
    true
}
fn default_ticks() -> u64 {
    90
}
fn default_hz() -> u16 {
    60
}
fn default_latency() -> u32 {
    3
}

/// Декларативный сценарий единого рантайма.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnifiedScenario {
    #[serde(default = "default_ticks")]
    pub ticks: u64,
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "default_hz")]
    pub fixed_hz: u16,
    #[serde(default)]
    pub runtime: UnifiedOptions,
    pub initial: Vec<ScenarioChange>,
    #[serde(default)]
    pub reloads: Vec<ScheduledReload>,
    #[serde(default)]
    pub inputs: Vec<UnifiedInput>,
    /// Задержка доставки подтверждённых вводов клиенту, тики.
    #[serde(default = "default_latency")]
    pub network_latency: u32,
}

impl UnifiedInput {
    fn event(&self) -> InputEvent {
        InputEvent {
            tick: self.tick,
            action: self.action.clone(),
            pressed: self.pressed,
            axis: self.axis,
            client_id: self.client_id,
        }
    }
}

fn asset(name: &str, v: Value) -> ScenarioChange {
    ScenarioChange {
        action: "set".to_owned(),
        name: name.to_owned(),
        kind: None,
        json: Some(v),
        file: None,
        pack: BTreeMap::new(),
    }
}

fn demo_script(version: u32) -> Value {
    json!({
        "schema_version": "1",
        "name": "player_controller",
        "target": "player",
        "state": {"jumps": 0, "version": 0},
        "capabilities": {
            "read": ["score", "input.jump", "input.right", "input.left", "contacts", "velocity.x"],
            "write": ["velocity.x", "velocity.y", "score"],
            "emit": ["jumped", "landed"],
            "listen": ["physics.contact"],
            "count_tags": []
        },
        "nodes": {
            "want_jump": {"op": "read", "field": "input.jump", "default": 0},
            "right": {"op": "read", "field": "input.right", "default": 0},
            "left": {"op": "read", "field": "input.left", "default": 0},
            "grounded": {"op": "read", "field": "contacts", "default": 0},
            "can_jump": {"op": "binary", "kind": "and", "a": "want_jump", "b": "grounded"},
            "direction": {"op": "binary", "kind": "sub", "a": "right", "b": "left"},
            "speed": {"op": "binary", "kind": "mul", "a": "direction", "b": if version == 1 {1.5} else {3.0}},
            "moving": {"op": "binary", "kind": "ne", "a": "direction", "b": 0},
            "jumps": {"op": "get_state", "name": "jumps"},
            "jumps1": {"op": "binary", "kind": "add", "a": "jumps", "b": 1},
            "contacts": {"op": "event_count", "event": "physics.contact"},
            "score": {"op": "read", "field": "score", "default": 0},
            "score1": {"op": "binary", "kind": "add", "a": "score", "b": "contacts"}
        },
        "body": [
            {"id": "write_score", "op": "write", "field": "score", "value": "score1"},
            {"id": "set_version", "op": "set_state", "name": "version", "value": version},
            {"id": "move", "op": "if", "condition": "moving",
             "then": [{"id": "set_vx", "op": "write", "field": "velocity.x", "value": "speed"}]},
            {"id": "jump_branch", "op": "if", "condition": "can_jump",
             "then": [
                {"id": "jump_velocity", "op": "write", "field": "velocity.y", "value": if version == 1 {4.0} else {5.0}},
                {"id": "jump_count", "op": "set_state", "name": "jumps", "value": "jumps1"},
                {"id": "jump_event", "op": "emit", "event": "jumped", "value": "jumps1"}
             ]}
        ]
    })
}

/// Встроенная демонстрация: игрок, мяч, пол, ввод и hot-reload.
pub fn demo_scenario() -> UnifiedScenario {
    let scene = json!({
        "schema_version": "0.1",
        "name": "unified_demo",
        "gravity": [0, -9.81, 0],
        "entities": [
            {"name": "floor", "tags": ["floor"],
             "transform": {"position": [0, -0.5, 0], "scale": [30, 1, 30]}},
            {"name": "player", "tags": ["player"],
             "transform": {"position": [0, 2, 0]},
             "components": {"dynamic": true, "lock_rotation": true, "score": 0, "restitution": 0}},
            {"name": "ball", "tags": ["ball"],
             "transform": {"position": [3, 3, 4]},
             "components": {"dynamic": true, "collider_sphere_radius": 0.5, "restitution": 0.4}}
        ]
    });
    let input = |tick: u64, action: &str, pressed: bool| UnifiedInput {
        tick,
        action: action.to_owned(),
        pressed,
        axis: None,
        client_id: Some(1),
    };
    UnifiedScenario {
        ticks: 130,
        seed: 42,
        fixed_hz: 60,
        runtime: UnifiedOptions::default(),
        initial: vec![
            asset("scene.json", scene),
            asset("player.script.json", demo_script(1)),
        ],
        reloads: vec![
            ScheduledReload {
                tick: 50,
                order: 0,
                label: "player v2".to_owned(),
                changes: vec![asset("player.script.json", demo_script(2))],
            },
            ScheduledReload {
                tick: 60,
                order: 0,
                label: "invalid update".to_owned(),
                changes: vec![asset(
                    "player.script.json",
                    json!({"name": "broken", "body": "invalid"}),
                )],
            },
        ],
        inputs: vec![
            input(10, "right", true),
            input(48, "jump", true),
            input(49, "jump", false),
            input(110, "jump", true),
            input(111, "jump", false),
            input(80, "right", false),
        ],
        network_latency: 3,
    }
}

pub fn load_scenario(path: &Path) -> Result<(UnifiedScenario, PathBuf), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s: UnifiedScenario =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let base = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf();
    Ok((s, base))
}

impl UnifiedScenario {
    pub fn validate(&self) -> Result<(), String> {
        if self.ticks == 0 || self.ticks > 100_000 {
            return Err("ticks должен быть в диапазоне 1..=100000".to_owned());
        }
        if self.fixed_hz == 0 || self.fixed_hz > 1000 {
            return Err("fixed_hz должен быть в диапазоне 1..=1000".to_owned());
        }
        if self.network_latency > 120 {
            return Err("network_latency должен быть в диапазоне 0..=120".to_owned());
        }
        for r in &self.reloads {
            if r.tick >= self.ticks {
                return Err(format!(
                    "изменение на тике {} не входит в симуляцию из {} тиков",
                    r.tick, self.ticks
                ));
            }
        }
        for i in &self.inputs {
            if i.tick >= self.ticks {
                return Err(format!("ввод на тике {} вне диапазона", i.tick));
            }
        }
        Ok(())
    }
}

/// Создать приложение. with_reloads=false используется сетевым клиентом,
/// который получает изменения ассетов от сервера.
pub fn start(s: &UnifiedScenario, base: &Path, with_reloads: bool) -> Result<GeraApp, String> {
    start_inner(s, base, with_reloads, with_reloads)
}

fn start_inner(
    s: &UnifiedScenario,
    base: &Path,
    with_reloads: bool,
    with_inputs: bool,
) -> Result<GeraApp, String> {
    s.validate()?;
    let legacy = ReloadScenario {
        ticks: s.ticks,
        seed: s.seed,
        policy: s.runtime.policy,
        bindings: Default::default(),
        initial: s.initial.clone(),
        reloads: Vec::new(),
        events: Vec::new(),
    };
    let vfs = initial_vfs(&legacy, base)?;
    let mut app = UnifiedScripts::create_app(
        vfs,
        s.runtime.clone(),
        GeraConfig {
            fixed_hz: s.fixed_hz,
            seed: s.seed,
            ..GeraConfig::default()
        },
    )?;
    if with_reloads {
        let ext = UnifiedScripts::get_mut(&mut app)?;
        for r in &s.reloads {
            let changes = r
                .changes
                .iter()
                .map(|c| convert_change(c, base))
                .collect::<Result<Vec<_>, _>>()?;
            ext.queue(ReloadTransaction {
                tick: r.tick,
                order: r.order,
                label: r.label.clone(),
                expected_generations: BTreeMap::new(),
                changes,
            })?;
        }
    }
    if with_inputs {
        for i in &s.inputs {
            app.inject_input(i.event());
        }
    }
    Ok(app)
}

pub fn hash_hex(app: &GeraApp) -> String {
    format!("{:016x}", app.unified_state_hash())
}

/// Краткое JSON-состояние для агента.
pub fn inspect(app: &GeraApp) -> Result<Value, String> {
    let ext = UnifiedScripts::get(app)?;
    let entities: Vec<Value> = app
        .entity_states()
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id.0,
                "name": e.name,
                "position": e.transform.position,
                "rotation_deg": e.transform.rotation_deg,
                "velocity": e.velocity,
                "dynamic": e.dynamic,
                "components": e.components,
            })
        })
        .collect();
    let contacts: Vec<Value> = app
        .contacts()
        .into_iter()
        .map(|c| json!({"a": c.name_a, "b": c.name_b, "penetration": c.penetration}))
        .collect();
    Ok(json!({
        "tick": app.clock().tick,
        "state_hash": hash_hex(app),
        "physics": if ext.options().xpbd { "xpbd" } else { "kinematic" },
        "entities": entities,
        "contacts": contacts,
        "scripts": ext.programs(),
        "script_state": ext.script_states(),
        "last_scripts": ext.last_reports(),
        "last_events": ext.last_events(),
        "event_count": ext.event_count(),
        "error_count": ext.error_count(),
        "last_error": ext.last_error(),
        "asset_generation": ext.vfs().generation(),
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedReport {
    pub ticks: u64,
    pub state_hash: String,
    pub timeline_hash: String,
    pub reference_hash: String,
    pub matched: bool,
    pub reloads_applied: usize,
    pub reloads_rejected: usize,
    pub script_errors: u64,
    pub network: RollbackStats,
    pub state: Value,
}

/// Запустить сервер и клиент через симулированную сеть с потерями и перестановкой пакетов.
pub fn run_verified(s: &UnifiedScenario, base: &Path) -> Result<UnifiedReport, String> {
    let server_app = start_inner(s, base, true, false)?;
    let client_app = start(s, base, false)?;
    let profile = NetworkProfile {
        latency_ticks: s.network_latency,
        jitter_ticks: u32::from(s.network_latency > 0),
        packet_loss_pct: 10.0,
        duplicate_pct: 5.0,
        reorder_pct: 5.0,
        seed: s.seed,
    };
    let net = SimulatedNetwork::new(profile);
    let mut tx = net.endpoint(SERVER_PEER);
    let mut rx = net.endpoint(PeerId(1));
    let window = (s.network_latency as usize * 2 + 16).min(1024);
    let mut server = RollbackServer::new(server_app, window);
    server.add_peer(PeerId(1));
    let mut client = RollbackClient::new(client_app, window);
    let mut by_tick: BTreeMap<u64, Vec<InputEvent>> = BTreeMap::new();
    for i in &s.inputs {
        by_tick.entry(i.tick).or_default().push(i.event());
    }
    let mut timeline = gera_core::unified::StateHasher::default();
    for tick in 0..s.ticks {
        let inputs = by_tick.get(&tick).map(Vec::as_slice).unwrap_or(&[]);
        let f = server.step(inputs).map_err(|e| e.to_string())?;
        timeline.json(&f.state_hash);
        server
            .broadcast_from(&mut tx, client.confirmed_until())
            .map_err(|e| e.to_string())?;
        client.predict(&[]).map_err(|e| e.to_string())?;
        net.advance_tick();
        client.receive(&mut rx).map_err(|e| e.to_string())?;
    }

    // Доставить оставшиеся подтверждения. Новый надёжный транспорт не нужен:
    // кадры уже сохранены сервером.
    let mut guard = 0;
    while client.confirmed_until() < s.ticks {
        guard += 1;
        if guard > 200 {
            return Err("сеть не доставила последние подтверждения".to_owned());
        }
        server
            .broadcast_from(&mut tx, client.confirmed_until())
            .map_err(|e| e.to_string())?;
        net.advance_tick();
        client.receive(&mut rx).map_err(|e| e.to_string())?;
    }
    let server_app = server.app();
    let client_app = client.app();
    let ext = UnifiedScripts::get(server_app)?;
    let journal = ext.vfs().reload_journal();
    let matched = server_app.unified_state_hash() == client_app.unified_state_hash();
    Ok(UnifiedReport {
        ticks: s.ticks,
        state_hash: hash_hex(client_app),
        timeline_hash: format!("{:016x}", timeline.0),
        reference_hash: hash_hex(server_app),
        matched,
        reloads_applied: journal
            .iter()
            .filter(|r| r.status == ReloadStatus::Applied)
            .count(),
        reloads_rejected: journal
            .iter()
            .filter(|r| r.status == ReloadStatus::Rejected)
            .count(),
        script_errors: ext.error_count(),
        network: client.stats().clone(),
        state: inspect(client_app)?,
    })
}

/// Запрос трассировки.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TraceQuery {
    pub since: Option<u64>,
    pub script: Option<String>,
    pub entity: Option<String>,
    pub node: Option<String>,
    pub tick: Option<u64>,
    pub limit: Option<usize>,
}

/// Живая сессия: пауза, шаги, контрольные точки и наблюдение.
pub struct LiveSession {
    pub app: GeraApp,
    pub paused: bool,
    pub stop_reason: String,
    pub stop_detail: Value,
    pub breakpoints: Vec<Breakpoint>,
    checkpoints: BTreeMap<String, WorldCheckpoint>,
    pub base: PathBuf,
}

impl LiveSession {
    pub fn new(app: GeraApp, base: PathBuf) -> Self {
        Self {
            app,
            paused: true,
            stop_reason: "entry".to_owned(),
            stop_detail: Value::Null,
            breakpoints: vec![Breakpoint {
                on_error: true,
                ..Breakpoint::default()
            }],
            checkpoints: BTreeMap::new(),
            base,
        }
    }

    pub fn set_breakpoints(&mut self, bp: Vec<Breakpoint>) -> Result<(), String> {
        if bp.len() > 64 {
            return Err("допускается не более 64 точек останова".to_owned());
        }
        for b in &bp {
            if b.tick.is_none() && b.event.is_none() && b.node.is_none() && !b.on_error {
                return Err("пустая точка останова".to_owned());
            }
        }
        let ext = UnifiedScripts::get_mut(&mut self.app)?;
        ext.tracer_mut().watch_nodes = bp.iter().filter_map(|b| b.node.clone()).collect();
        ext.tracer_mut().node_hit = None;
        self.breakpoints = bp;
        Ok(())
    }

    pub fn configure_trace(
        &mut self,
        mode: TraceMode,
        capacity: Option<usize>,
        entity: Option<String>,
        script: Option<String>,
    ) -> Result<Value, String> {
        let cap = capacity.unwrap_or(2048);
        if cap == 0 || cap > 100_000 {
            return Err("capacity должен быть в диапазоне 1..=100000".to_owned());
        }
        let t = UnifiedScripts::get_mut(&mut self.app)?.tracer_mut();
        t.mode = mode;
        t.capacity = cap;
        t.entity = entity;
        t.script = script;
        while t.entries.len() > cap {
            t.entries.pop_front();
            t.dropped += 1;
        }
        Ok(json!({"mode": t.mode, "capacity": t.capacity, "entries": t.entries.len()}))
    }

    pub fn pause(&mut self) {
        self.paused = true;
        self.stop_reason = "pause".to_owned();
        self.stop_detail = Value::Null;
    }

    /// Выполнить до ticks тиков. Точки останова завершают тик и останавливают сессию.
    pub fn advance(&mut self, ticks: u64, stepping: bool) -> Result<Value, String> {
        if ticks == 0 || ticks > 10_000 {
            return Err("ticks должен быть в диапазоне 1..=10000".to_owned());
        }
        let mut done = 0;
        let mut stopped = false;
        for _ in 0..ticks {
            {
                let ext = UnifiedScripts::get_mut(&mut self.app)?;
                ext.tracer_mut().node_hit = None;
            }
            let errors_before = UnifiedScripts::get(&self.app)?.error_count();
            self.app.step_tick();
            done += 1;
            let tick = self.app.clock().tick;
            let ext = UnifiedScripts::get(&self.app)?;
            for (i, b) in self.breakpoints.iter().enumerate() {
                let event = b
                    .event
                    .as_ref()
                    .and_then(|name| ext.last_events().iter().find(|e| &e.name == name));
                let node = b.node.as_ref().and_then(|_| ext.tracer().node_hit.as_ref());
                let error = b.on_error && ext.error_count() > errors_before;
                if b.tick == Some(tick) || event.is_some() || node.is_some() || error {
                    self.stop_reason = if error { "exception" } else { "breakpoint" }.to_owned();
                    self.stop_detail = json!({
                        "breakpoint": i,
                        "tick": tick,
                        "event": event,
                        "node": node,
                        "error": if error { ext.last_error() } else { None },
                    });
                    stopped = true;
                    break;
                }
            }
            if stopped {
                break;
            }
        }
        if stopped {
            self.paused = true;
        } else if stepping {
            self.paused = true;
            self.stop_reason = "step".to_owned();
            self.stop_detail = Value::Null;
        } else {
            self.paused = false;
            self.stop_reason = "budget".to_owned();
            self.stop_detail = Value::Null;
        }
        Ok(json!({
            "advanced": done,
            "tick": self.app.clock().tick,
            "paused": self.paused,
            "stop_reason": self.stop_reason,
            "detail": self.stop_detail,
            "state_hash": hash_hex(&self.app),
        }))
    }

    pub fn save_named(&mut self, name: &str) -> Result<Value, String> {
        if !self.checkpoints.contains_key(name) && self.checkpoints.len() >= 16 {
            return Err("достигнут лимит 16 именованных контрольных точек".to_owned());
        }
        self.checkpoints
            .insert(name.to_owned(), self.app.save_checkpoint());
        Ok(json!({
            "checkpoint": name,
            "tick": self.app.clock().tick,
            "state_hash": hash_hex(&self.app),
        }))
    }

    pub fn restore_named(&mut self, name: &str) -> Result<Value, String> {
        let cp = self
            .checkpoints
            .get(name)
            .ok_or_else(|| format!("нет контрольной точки '{name}'"))?;
        self.app.restore_checkpoint(cp).map_err(|e| e.to_string())?;
        self.paused = true;
        self.stop_reason = "restore".to_owned();
        self.stop_detail = Value::Null;
        Ok(json!({
            "checkpoint": name,
            "tick": self.app.clock().tick,
            "state_hash": hash_hex(&self.app),
            "paused": true,
        }))
    }

    pub fn save_file(&self, path: &Path) -> Result<Value, String> {
        let save = UnifiedSave::capture(&self.app)?;
        let bytes = serde_json::to_vec(&save).map_err(|e| e.to_string())?;
        std::fs::write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(json!({"path": path, "bytes": bytes.len(), "tick": self.app.clock().tick}))
    }

    pub fn load_file(&mut self, path: &Path) -> Result<Value, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let save: UnifiedSave = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let app = save.restore()?;
        let tracer = UnifiedScripts::get(&self.app)?.tracer().clone();
        self.app = app;
        *UnifiedScripts::get_mut(&mut self.app)?.tracer_mut() = tracer;
        self.checkpoints.clear();
        self.paused = true;
        self.stop_reason = "restore".to_owned();
        Ok(json!({"path": path, "tick": self.app.clock().tick, "state_hash": hash_hex(&self.app)}))
    }

    pub fn checkpoint_names(&self) -> Vec<String> {
        self.checkpoints.keys().cloned().collect()
    }

    pub fn assets(&self, name: Option<&str>, include_content: bool) -> Result<Value, String> {
        let vfs = UnifiedScripts::get(&self.app)?.vfs();
        let selected: Vec<_> = vfs
            .versioned_assets()
            .into_iter()
            .filter(|a| name.is_none_or(|n| n == a.name))
            .collect();
        if name.is_some() && selected.is_empty() {
            return Err(format!("ассет '{}' не найден", name.unwrap_or_default()));
        }
        let mut assets = Vec::new();
        for a in selected {
            if name.is_some() {
                let history: Vec<Value> = vfs
                    .asset_history(&a.name)
                    .iter()
                    .map(|v| {
                        let mut h = json!({
                            "generation": v.generation,
                            "tick": v.tick,
                            "kind": v.kind,
                            "sha256": v.sha256,
                            "byte_len": v.bytes.as_ref().map_or(0, |b| b.len()),
                        });
                        if include_content && let Some(b) = &v.bytes {
                            if b.len() > 64 * 1024 {
                                h["content_truncated"] = json!(true);
                            } else {
                                match serde_json::from_slice::<Value>(b) {
                                    Ok(v) => h["content"] = v,
                                    Err(_) => h["binary_or_non_json"] = json!(true),
                                }
                            }
                        }
                        h
                    })
                    .collect();
                assets.push(json!({"current": a, "history": history}));
            } else {
                assets.push(json!(a));
            }
        }
        let journal = vfs.reload_journal();
        let from = journal.len().saturating_sub(100);
        Ok(json!({
            "generation": vfs.generation(),
            "reload_hash": vfs.reload_hash(),
            "content_hash": vfs.content_hash(),
            "pending_reloads": vfs.pending_reloads(),
            "assets": assets,
            "journal": &journal[from..],
        }))
    }

    pub fn trace(&self, q: &TraceQuery) -> Result<Value, String> {
        let t: &ScriptTracer = UnifiedScripts::get(&self.app)?.tracer();
        let limit = q.limit.unwrap_or(100);
        if limit == 0 || limit > 2000 {
            return Err("limit должен быть в диапазоне 1..=2000".to_owned());
        }
        let mut entries: Vec<&TraceEntry> = Vec::new();
        let mut more = false;
        for e in &t.entries {
            if q.since.is_some_and(|s| e.seq < s)
                || q.script.as_ref().is_some_and(|s| s != &e.script)
                || q.entity.as_ref().is_some_and(|s| s != &e.entity)
                || q.node.as_ref().is_some_and(|s| s != &e.node)
                || q.tick.is_some_and(|s| s != e.tick)
            {
                continue;
            }
            if entries.len() == limit {
                more = true;
                break;
            }
            entries.push(e);
        }
        let next = entries
            .last()
            .map_or(q.since.unwrap_or(t.next_seq), |e| e.seq + 1);
        Ok(json!({
            "mode": t.mode,
            "entries": entries,
            "has_more": more,
            "next_since": next,
            "dropped": t.dropped,
        }))
    }

    pub fn queue_changes(
        &mut self,
        changes: &[ScenarioChange],
        tick: Option<u64>,
        expected_generations: BTreeMap<String, u64>,
    ) -> Result<Value, String> {
        let now = self.app.clock().tick;
        let tick = tick.unwrap_or(now);
        if tick < now {
            return Err(format!("тик {tick} уже прошёл; текущий тик {now}"));
        }
        let converted = changes
            .iter()
            .map(|c| convert_change(c, &self.base))
            .collect::<Result<Vec<_>, _>>()?;
        let ext = UnifiedScripts::get_mut(&mut self.app)?;
        let order = ext.vfs().recorded_reload_count() as u64;
        let seq = ext.queue(ReloadTransaction {
            tick,
            order,
            label: "live".to_owned(),
            expected_generations,
            changes: converted,
        })?;
        Ok(json!({"queued": seq, "tick": tick}))
    }

    pub fn input(&mut self, input: &UnifiedInput) -> Result<Value, String> {
        let now = self.app.clock().tick;
        if input.tick < now {
            return Err(format!("ввод на тике {} уже прошёл", input.tick));
        }
        self.app.inject_input(input.event());
        Ok(json!({"input_tick": input.tick, "action": input.action}))
    }

    /// Начать наблюдение за каталогом, из которого загружены файлы сессии.
    pub fn watch_directory(&mut self, dir: &Path) -> Result<Value, String> {
        let ext = UnifiedScripts::get_mut(&mut self.app)?;
        let vfs = ext.vfs_mut();
        let names: Vec<(String, ReloadKind)> = vfs
            .versioned_assets()
            .into_iter()
            .map(|a| (a.name, a.kind))
            .collect();
        for (name, kind) in &names {
            vfs.watch_asset(name.clone(), dir.join(name), *kind, false)
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({"watched": names.iter().map(|n| &n.0).collect::<Vec<_>>()}))
    }

    pub fn poll_watch(&mut self) -> Result<Value, String> {
        let tick = self.app.clock().tick;
        let n = UnifiedScripts::get_mut(&mut self.app)?
            .vfs_mut()
            .poll_watched(tick)
            .map_err(|e| e.to_string())?;
        Ok(json!({"queued": n, "tick": tick}))
    }
}

/// Создать живую сессию из каталога с scene.json и *.script.json.
pub fn live_from_directory(
    dir: &Path,
    options: UnifiedOptions,
    seed: u64,
) -> Result<LiveSession, String> {
    let mut vfs = AssetVfs::new();
    vfs.mount_loose_dir(dir);
    let app = UnifiedScripts::create_app(
        vfs,
        options,
        GeraConfig {
            seed,
            ..GeraConfig::default()
        },
    )?;
    let mut s = LiveSession::new(app, dir.to_path_buf());
    s.watch_directory(dir)?;
    Ok(s)
}
