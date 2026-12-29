//! MCP-инструменты Этапа 13.

use std::collections::BTreeMap;
use std::path::Path;

use gera_render::GeraRenderer;
use gera_render::virtual_geometry::{ClusterDag, StreamConfig, select_lod};
use gera_script::scenario::{
    ReloadScenario, ScenarioChange, convert_change, demo_scenario, load_scenario, report_runtime,
    run_scenario, start_scenario,
};
use gera_script::{HotRuntime, Program};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::McpError;

#[derive(Debug, Clone, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct ScriptArgs {
    /// Путь к файлу скрипта; если не заданы path и script, используется демо.
    pub path: Option<String>,
    /// Встроенный JSON скрипта.
    pub script: Option<Value>,
    /// Необязательная сцена JSON/RON.
    pub scene: Option<String>,
    pub ticks: Option<u64>,
    pub seed: Option<u64>,
    #[serde(default)]
    pub check_only: bool,
    #[serde(default)]
    pub disasm: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct HotReloadArgs {
    /// run (по умолчанию), start, queue, step, inspect или close.
    pub action: Option<String>,
    pub session_id: Option<String>,
    /// Путь к JSON-сценарию.
    pub path: Option<String>,
    /// Встроенный сценарий; отсутствует — встроенная демонстрация.
    pub scenario: Option<ReloadScenario>,
    /// Изменения для action=queue.
    #[serde(default)]
    pub changes: Vec<ScenarioChange>,
    /// Тик применения для action=queue; по умолчанию следующий тик.
    pub tick: Option<u64>,
    /// Число тиков для action=step.
    pub ticks: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct VirtualGeometryArgs {
    /// Сцена JSON/RON или .gpk; отсутствует — встроенная демо-сцена.
    pub path: Option<String>,
    pub mesh: Option<String>,
    pub camera: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub triangle_budget: Option<u32>,
    pub error_threshold: Option<f32>,
    pub distance_scale: Option<f32>,
    pub mode: Option<String>,
    pub out_png: Option<String>,
    /// Только построить DAG и выбрать разрез, без рендера.
    #[serde(default)]
    pub analyze_only: bool,
}

fn parse<T: serde::de::DeserializeOwned>(v: Value, name: &str) -> Result<T, McpError> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v)
        .map_err(|e| McpError::InvalidParams(format!("invalid {name} args: {e}")))
}

fn exec(e: impl std::fmt::Display) -> McpError {
    McpError::Execution(e.to_string())
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, McpError> {
    serde_json::to_value(v).map_err(McpError::from)
}

#[derive(Default)]
pub struct HotSessions {
    map: BTreeMap<String, HotRuntime>,
    next: u64,
}

pub fn script(v: Value) -> Result<Value, McpError> {
    let a: ScriptArgs = parse(v, "gera_script")?;
    if a.path.is_some() && a.script.is_some() {
        return Err(McpError::InvalidParams(
            "укажите только один из параметров path или script".to_owned(),
        ));
    }
    let mut s = gera_test::phase13::script_scenario(
        a.path.as_deref(),
        a.scene.as_deref(),
        a.ticks.unwrap_or(20),
    )
    .map_err(exec)?;
    if let Some(script) = a.script {
        for asset in &mut s.initial {
            if asset.kind.as_deref() == Some("script") {
                asset.json = Some(script.clone());
            }
        }
    }
    if let Some(seed) = a.seed {
        s.seed = seed;
    }
    let source = s
        .initial
        .iter()
        .find(|c| c.kind.as_deref() == Some("script"))
        .and_then(|c| c.json.as_ref())
        .ok_or_else(|| exec("нет скрипта"))?;
    let p = match Program::parse(&serde_json::to_vec(source)?) {
        Ok(p) => p,
        Err(e) => {
            return Ok(json!({"ok": false, "error": e}));
        }
    };
    let mut out = json!({
        "ok": true,
        "script": p.name(),
        "script_hash": p.script_hash(),
        "instructions": p.instruction_count(),
        "registers": p.register_count(),
    });
    if a.disasm {
        out["bytecode"] = json!(p.disassemble());
    }
    if !a.check_only {
        let r = run_scenario(&s, Path::new(".")).map_err(exec)?;
        out["snapshot"] = to_value(&r.snapshot)?;
    }
    Ok(out)
}

impl HotSessions {
    pub fn call(&mut self, v: Value) -> Result<Value, McpError> {
        let a: HotReloadArgs = parse(v, "gera_hot_reload")?;
        let action = a.action.as_deref().unwrap_or("run");
        match action {
            "run" | "start" => {
                if a.path.is_some() && a.scenario.is_some() {
                    return Err(McpError::InvalidParams(
                        "укажите только один из параметров path или scenario".to_owned(),
                    ));
                }
                let (s, base) = if let Some(p) = &a.path {
                    load_scenario(Path::new(p)).map_err(exec)?
                } else {
                    (
                        a.scenario.clone().unwrap_or_else(demo_scenario),
                        Path::new(".").to_path_buf(),
                    )
                };
                if action == "run" {
                    return to_value(&run_scenario(&s, &base).map_err(exec)?);
                }
                if self.map.len() >= 64 {
                    return Err(exec("слишком много сессий hot-reload (максимум 64)"));
                }
                self.next += 1;
                let id = a
                    .session_id
                    .clone()
                    .unwrap_or_else(|| format!("reload-{}", self.next));
                if self.map.contains_key(&id) {
                    return Err(McpError::InvalidParams(format!(
                        "сессия '{id}' уже существует"
                    )));
                }
                let mut rt = start_scenario(&s, &base).map_err(exec)?;
                let report = report_runtime(&mut rt).map_err(exec)?;
                self.map.insert(id.clone(), rt);
                Ok(json!({"session_id": id, "report": report}))
            }
            "queue" | "step" | "inspect" | "close" => {
                let id = a
                    .session_id
                    .as_deref()
                    .ok_or_else(|| McpError::InvalidParams("требуется session_id".to_owned()))?;
                if action == "close" {
                    return if self.map.remove(id).is_some() {
                        Ok(json!({"closed": id}))
                    } else {
                        Err(McpError::SessionNotFound(id.to_owned()))
                    };
                }
                let rt = self
                    .map
                    .get_mut(id)
                    .ok_or_else(|| McpError::SessionNotFound(id.to_owned()))?;
                if action == "queue" {
                    let tick = a.tick.unwrap_or_else(|| rt.tick());
                    let changes = a
                        .changes
                        .iter()
                        .map(|c| convert_change(c, Path::new(".")))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(exec)?;
                    let seq = rt
                        .vfs_mut()
                        .queue_transaction(gera_assets::ReloadTransaction {
                            tick,
                            order: 0,
                            label: "mcp".to_owned(),
                            expected_generations: BTreeMap::new(),
                            changes,
                        })
                        .map_err(exec)?;
                    return Ok(json!({"queued": seq, "tick": tick}));
                }
                if action == "step" {
                    let n = a.ticks.unwrap_or(1);
                    if n > 100_000 {
                        return Err(McpError::InvalidParams(
                            "ticks должен быть <= 100000".to_owned(),
                        ));
                    }
                    for _ in 0..n {
                        rt.step().map_err(exec)?;
                    }
                }
                let report = report_runtime(rt).map_err(exec)?;
                Ok(json!({
                    "session_id": id,
                    "report": report,
                    "assets": rt.vfs().versioned_assets(),
                    "pending": rt.vfs().pending_reloads(),
                }))
            }
            other => Err(McpError::InvalidParams(format!(
                "неизвестное действие '{other}'"
            ))),
        }
    }
}

pub fn virtual_geometry(v: Value) -> Result<Value, McpError> {
    let a: VirtualGeometryArgs = parse(v, "gera_virtual_geometry")?;
    let t0 = std::time::Instant::now();
    let mut p = gera_test::virtual_scene::load_virtual_scene(
        a.path.as_deref().map(Path::new),
        a.mesh.as_deref(),
        a.camera.as_deref(),
        0,
        0,
        60,
        StreamConfig::default(),
    )
    .map_err(exec)?;
    let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut req = gera_test::virtual_scene::VirtualRenderRequest::default();
    if let Some(w) = a.width {
        req.width = w;
    }
    if let Some(h) = a.height {
        req.height = h;
    }
    if let Some(b) = a.triangle_budget {
        req.triangle_budget = b;
    }
    if let Some(e) = a.error_threshold {
        req.error_threshold = e;
    }
    if let Some(d) = a.distance_scale {
        req.distance_scale = d;
    }
    if let Some(m) = &a.mode {
        req.mode = gera_test::virtual_scene::parse_vis_mode(m).map_err(McpError::InvalidParams)?;
    }
    let assets: Vec<_> = p.scene.assets.iter().map(ClusterDag::summary).collect();
    if a.analyze_only {
        let view = gera_test::virtual_scene::view_for(&p, &req).map_err(exec)?;
        let cut = select_lod(&p.scene.assets, &p.scene.instances, &view, None).map_err(exec)?;
        return Ok(json!({
            "assets": assets,
            "triangles": cut.triangles,
            "triangle_budget": cut.triangle_budget,
            "budget_limited": cut.budget_limited,
            "lod_hash": cut.lod_hash,
            "build_ms": build_ms,
            "warnings": p.warnings,
        }));
    }
    let mut renderer = GeraRenderer::new().map_err(exec)?;
    let (f, preload) =
        gera_test::virtual_scene::render_prepared(&mut renderer, &mut p, &req).map_err(exec)?;
    let png =
        gera_render::encode_png_rgba(f.image.width, f.image.height, &f.image.rgba).map_err(exec)?;
    if let Some(out) = &a.out_png {
        std::fs::write(out, &png).map_err(exec)?;
    }
    Ok(json!({
        "assets": assets,
        "frame": f.stats,
        "build_ms": build_ms,
        "preload_stream_frames": preload,
        "png_sha256": gera_assets::sha256_hex(&png),
        "out_png": a.out_png,
        "warnings": p.warnings,
    }))
}
