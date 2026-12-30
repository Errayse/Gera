use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use gera_core::{GeraConfig, InputEvent, WorldSnapshot};
use gera_ecs::World;
use gera_headless::{HeadlessRenderer, RenderOptions, RenderView, write_png};
use gera_inspect::{
    GeraInspector, SpatialLintConfig, lint_spatial_with_physics, snapshot_matches_selector,
};
use gera_math::Vec3;
use gera_net::{
    NetSimConfig, NetworkProfile, run_net_simulation, world_state_hash,
};
use gera_scene::spawn_scene_headless_with_config;
use gera_schema::{
    ProjectSpec, SceneSpec, Selector, TestSpec, load_project_file, load_scene_file, load_test_file,
    validate_project, validate_scene, validate_test,
};
use gera_test::{TestRunOptions, run_test_file, run_test_spec};
use serde_json::{Value, json};

use crate::McpError;
use crate::protocol::{
    ERR_INTERNAL, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE,
    JsonRpcRequest, JsonRpcResponse, negotiate_protocol,
};
use crate::tools::{
    NavPathArgs, RenderVisBufferArgs,
    AnimInspectArgs, BenchArgs, InspectArgs, LoadSceneArgs, NetSimArgs, PackArgs,
    StepObserveRenderArgs, TestArgs, UiSnapshotArgs, ValidateArgs, list_tool_descriptors,
};

struct SceneSession {
    scene: SceneSpec,
    inspector: GeraInspector,
    last_observed_tick: u64,
    last_snapshot: WorldSnapshot,
}

/// Stateful AI-native MCP server managing named Gera world sessions over JSON-RPC 2.0 stdio.
pub struct McpServer {
    sessions: BTreeMap<String, SceneSession>,
    hot_sessions: crate::phase13::HotSessions,
    live_sessions: gera_test::live::LiveSessions,
}

impl Default for McpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl McpServer {
    pub fn new() -> Self {
        Self {
            sessions: BTreeMap::new(),
            hot_sessions: crate::phase13::HotSessions::default(),
            live_sessions: gera_test::live::LiveSessions::default(),
        }
    }

    /// Run a newline-delimited JSON-RPC 2.0 loop over any `BufRead` / `Write` pair (stdio).
    pub fn run_stdio<R: BufRead, W: Write>(&mut self, reader: R, mut writer: W) -> io::Result<()> {
        for line_res in reader.lines() {
            let line = line_res?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line(trimmed) {
                writeln!(writer, "{reply}")?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    /// Handle a single JSON-RPC line and return an optional serialized JSON-RPC response.
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let req: JsonRpcRequest = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(err) => {
                let resp = JsonRpcResponse::err(Value::Null, ERR_PARSE, format!("parse error: {err}"));
                return serde_json::to_string(&resp).ok();
            }
        };
        self.handle_request(req)
            .and_then(|resp| serde_json::to_string(&resp).ok())
    }

    /// Dispatch a parsed JSON-RPC request. Returns `None` for notifications without an `id`.
    pub fn handle_request(&mut self, req: JsonRpcRequest) -> Option<JsonRpcResponse> {
        if req.jsonrpc != "2.0" {
            let id = req.id.unwrap_or(Value::Null);
            return Some(JsonRpcResponse::err(
                id,
                ERR_INVALID_REQUEST,
                "jsonrpc must be '2.0'",
            ));
        }

        // Notifications have no id and expect no response.
        if req.method == "notifications/initialized" || req.id.is_none() {
            return None;
        }
        let id = req.id.unwrap_or(Value::Null);

        let response = match req.method.as_str() {
            "initialize" => {
                let requested = req
                    .params
                    .as_ref()
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(Value::as_str);
                let version = negotiate_protocol(requested);
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": {
                            "tools": { "listChanged": false },
                            "resources": { "subscribe": false, "listChanged": false }
                        },
                        "serverInfo": {
                            "name": "gera-mcp",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }),
                )
            }
            "ping" => JsonRpcResponse::ok(id, json!({})),
            "tools/list" => {
                let tools = list_tool_descriptors();
                JsonRpcResponse::ok(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tools_call(id, req.params),
            "resources/list" => self.handle_resources_list(id),
            "resources/read" => self.handle_resources_read(id, req.params),
            other => JsonRpcResponse::err(
                id,
                ERR_METHOD_NOT_FOUND,
                format!("unknown method '{other}'"),
            ),
        };
        Some(response)
    }

    fn handle_resources_list(&self, id: Value) -> JsonRpcResponse {
        let mut resources = vec![json!({
            "uri": "gera://sessions",
            "name": "Active Gera Sessions",
            "mimeType": "application/json",
            "description": "List of currently loaded world sessions."
        })];
        for (sid, sess) in &self.sessions {
            resources.push(json!({
                "uri": format!("gera://session/{sid}/snapshot"),
                "name": format!("Session '{sid}' Snapshot"),
                "mimeType": "application/json",
                "description": format!("Current world snapshot for scene '{}' at tick {}", sess.scene.name, sess.inspector.app().clock().tick)
            }));
        }
        JsonRpcResponse::ok(id, json!({ "resources": resources }))
    }

    fn handle_resources_read(&self, id: Value, params: Option<Value>) -> JsonRpcResponse {
        let uri = params
            .as_ref()
            .and_then(|p| p.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if uri == "gera://sessions" {
            let list: Vec<Value> = self
                .sessions
                .iter()
                .map(|(sid, s)| {
                    json!({
                        "session_id": sid,
                        "scene": s.scene.name,
                        "tick": s.inspector.app().clock().tick,
                        "entity_count": s.inspector.app().entity_count(),
                    })
                })
                .collect();
            let text = serde_json::to_string(&list).unwrap_or_else(|_| "[]".to_owned());
            return JsonRpcResponse::ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                }),
            );
        }
        if let Some(rest) = uri.strip_prefix("gera://session/")
            && let Some(sid) = rest.strip_suffix("/snapshot")
            && let Some(sess) = self.sessions.get(sid)
        {
            let snap = sess.inspector.app().snapshot();
            let text = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".to_owned());
            return JsonRpcResponse::ok(
                id,
                json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": text
                    }]
                }),
            );
        }
        JsonRpcResponse::err(id, ERR_INVALID_PARAMS, format!("resource not found: '{uri}'"))
    }

    fn handle_tools_call(&mut self, id: Value, params: Option<Value>) -> JsonRpcResponse {
        let Some(params_val) = params else {
            return JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "missing params for tools/call");
        };
        let Some(name) = params_val.get("name").and_then(Value::as_str) else {
            return JsonRpcResponse::err(id, ERR_INVALID_PARAMS, "missing tool 'name'");
        };
        let args = params_val
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let outcome: Result<Value, McpError> = match name {
            "gera_validate" => self.tool_validate(args),
            "gera_load_scene" => self.tool_load_scene(args),
            "gera_step_observe_render" => self.tool_step_observe_render(args),
            "gera_inspect" => self.tool_inspect(args),
            "gera_test" => self.tool_test(args),
            "gera_net_sim" => self.tool_net_sim(args),
            "gera_bench" => self.tool_bench(args),
            "gera_pack" => self.tool_pack(args),
            "gera_anim_inspect" => self.tool_anim_inspect(args),
            "gera_ui_snapshot" => self.tool_ui_snapshot(args),
            "gera_nav_path" => self.tool_nav_path(args),
            "gera_render_visbuffer" => self.tool_render_visbuffer(args),
            "gera_script" => crate::phase13::script(args),
            "gera_hot_reload" => self.hot_sessions.call(args),
            "gera_virtual_geometry" => crate::phase13::virtual_geometry(args),
            name @ ("gera_unified" | "gera_live" | "gera_live_assets" | "gera_live_trace"
            | "gera_clusters") => crate::phase14::call(&mut self.live_sessions, name, args),
            name @ ("gera_gpu_frame" | "gera_character" | "gera_replay" | "gera_late_join") => {
                crate::phase15::call(name, args)
            }
            name @ ("gera_gpu_lod" | "gera_open_world" | "gera_ragdoll" | "gera_net_character") => {
                crate::phase16::call(name, args)
            }
            other => {
                return JsonRpcResponse::err(
                    id,
                    ERR_METHOD_NOT_FOUND,
                    format!("unknown tool '{other}'"),
                );
            }
        };

        match outcome {
            Ok(payload) => {
                let text = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "structuredContent": payload,
                        "isError": false
                    }),
                )
            }
            Err(McpError::InvalidParams(msg)) => JsonRpcResponse::err(id, ERR_INVALID_PARAMS, msg),
            Err(err) => {
                let text = json!({ "error": err.to_string() }).to_string();
                JsonRpcResponse::ok(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": text }],
                        "isError": true
                    }),
                )
            }
        }
    }

    fn tool_validate(&self, args_val: Value) -> Result<Value, McpError> {
        let args: ValidateArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_validate args: {e}")))?;

        let report = if let Some(path_str) = args.path {
            let path = Path::new(&path_str);
            match args.kind.as_str() {
                "scene" => validate_scene(&load_scene_file(path)?),
                "project" => validate_project(&load_project_file(path)?),
                "test" => validate_test(&load_test_file(path)?),
                _ => {
                    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    if fname.contains(".test.") {
                        validate_test(&load_test_file(path)?)
                    } else if fname.contains("project") {
                        validate_project(&load_project_file(path)?)
                    } else {
                        validate_scene(&load_scene_file(path)?)
                    }
                }
            }
        } else if let Some(json_str) = args.json {
            match args.kind.as_str() {
                "project" => {
                    let spec: ProjectSpec = serde_json::from_str(&json_str)?;
                    validate_project(&spec)
                }
                "test" => {
                    let spec: TestSpec = serde_json::from_str(&json_str)?;
                    validate_test(&spec)
                }
                _ => {
                    let spec: SceneSpec = serde_json::from_str(&json_str)?;
                    validate_scene(&spec)
                }
            }
        } else {
            return Err(McpError::InvalidParams(
                "gera_validate requires either 'path' or 'json'".to_owned(),
            ));
        };

        serde_json::to_value(&report).map_err(McpError::from)
    }

    fn tool_load_scene(&mut self, args_val: Value) -> Result<Value, McpError> {
        let args: LoadSceneArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_load_scene args: {e}")))?;

        let scene = if let Some(path_str) = &args.path {
            let path = Path::new(path_str);
            gera_sculta::registry::configure(path.parent(), None, None);
            load_scene_file(path)?
        } else if let Some(json_str) = &args.scene_json {
            serde_json::from_str(json_str)?
        } else {
            return Err(McpError::InvalidParams(
                "gera_load_scene requires either 'path' or 'scene_json'".to_owned(),
            ));
        };

        let val = validate_scene(&scene);
        if !val.valid {
            return Err(McpError::Execution(format!(
                "scene validation failed with {} diagnostics",
                val.diagnostics.len()
            )));
        }

        let cfg = GeraConfig {
            fixed_hz: args.fixed_hz,
            seed: args.seed,
            gravity: scene.gravity.unwrap_or([0.0, -9.81, 0.0]),
            schedule_shuffle_seed: None,
        };
        let (app, _) = spawn_scene_headless_with_config(&scene, cfg)?;
        let snap = app.snapshot();
        let hash = world_state_hash(&snap);
        let inspector = GeraInspector::new(app);
        let entity_count = snap.entities.len();
        let scene_name = scene.name.clone();
        self.sessions.insert(
            args.session_id.clone(),
            SceneSession {
                scene,
                inspector,
                last_observed_tick: snap.clock.tick,
                last_snapshot: snap,
            },
        );

        Ok(json!({
            "session_id": args.session_id,
            "scene": scene_name,
            "tick": 0,
            "entity_count": entity_count,
            "state_hash": format!("{hash:#018x}"),
        }))
    }

    fn tool_step_observe_render(&mut self, args_val: Value) -> Result<Value, McpError> {
        let args: StepObserveRenderArgs = serde_json::from_value(args_val).map_err(|e| {
            McpError::InvalidParams(format!("invalid gera_step_observe_render args: {e}"))
        })?;

        let session = self
            .sessions
            .get_mut(&args.session_id)
            .ok_or_else(|| McpError::SessionNotFound(args.session_id.clone()))?;

        let base_tick = session.inspector.app().clock().tick;
        for inp in &args.inputs {
            session.inspector.inject_input(InputEvent {
                tick: inp.tick.unwrap_or(base_tick),
                action: inp.action.clone(),
                pressed: inp.pressed,
                axis: inp.axis,
                client_id: inp.client_id,
            });
        }

        session.inspector.step(args.ticks);

        let snap = session.inspector.app().snapshot();
        let hash = world_state_hash(&snap);
        let contacts = session.inspector.app().contacts();
        let audio = session.inspector.app().audio_inspection();

        let observation = if args.full_snapshot {
            json!({
                "mode": "full",
                "entities": snap.entities.iter().map(|e| json!({
                    "id": e.id.0,
                    "name": e.name,
                    "pos": e.transform.position,
                    "rot": e.transform.rotation_deg,
                    "vel": e.velocity,
                    "components": e.components,
                })).collect::<Vec<_>>(),
            })
        } else {
            let changed = compute_compact_diff(&session.last_snapshot, &snap);
            json!({
                "mode": "delta",
                "from_tick": session.last_observed_tick,
                "to_tick": snap.clock.tick,
                "changed_count": changed.len(),
                "changed": changed,
            })
        };

        let render_info = if args.render {
            let renderer = HeadlessRenderer::new()?;
            let view = if args.render_view.eq_ignore_ascii_case("quad") {
                RenderView::Quad
            } else {
                RenderView::Single { camera: None }
            };
            let frame = renderer.render_snapshot(
                &snap,
                &RenderOptions {
                    view,
                    width: args.render_width,
                    height: args.render_height,
                    ..RenderOptions::default()
                },
            )?;
            let out_path = args.render_out_path.map_or_else(
                || {
                    PathBuf::from(format!(
                        "/tmp/gera_mcp_{}_t{}.png",
                        args.session_id, snap.clock.tick
                    ))
                },
                PathBuf::from,
            );
            write_png(&out_path, frame.width, frame.height, &frame.rgba)?;
            let checksum = fnv1a_bytes(&frame.rgba);
            let base64_png = if args.include_base64 {
                fs::read(&out_path).ok().map(|b| encode_base64(&b))
            } else {
                None
            };
            Some(json!({
                "path": out_path.display().to_string(),
                "width": frame.width,
                "height": frame.height,
                "checksum_fnv1a": format!("{checksum:#018x}"),
                "base64": base64_png,
            }))
        } else {
            None
        };

        session.last_observed_tick = snap.clock.tick;
        session.last_snapshot = snap;

        Ok(json!({
            "session_id": args.session_id,
            "tick": session.last_observed_tick,
            "state_hash": format!("{hash:#018x}"),
            "observation": observation,
            "physics_contacts": contacts,
            "audio": {
                "active_voice_count": audio.active_voice_count,
                "total_events": audio.events.len(),
                "clipping_detected": audio.clipping_detected,
                "pcm_hash": audio.pcm_hash,
            },
            "render": render_info,
        }))
    }

    fn tool_inspect(&self, args_val: Value) -> Result<Value, McpError> {
        let args: InspectArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_inspect args: {e}")))?;

        let session = self
            .sessions
            .get(&args.session_id)
            .ok_or_else(|| McpError::SessionNotFound(args.session_id.clone()))?;

        let snap = session.inspector.app().snapshot();
        let entities = if let Some(sel_str) = &args.selector {
            let sel = Selector::parse(sel_str)?;
            let matched = snapshot_matches_selector(&snap, &sel);
            snap.entities
                .iter()
                .filter(|e| matched.contains(&e.id))
                .cloned()
                .collect::<Vec<_>>()
        } else {
            snap.entities.clone()
        };

        let delta = args
            .since_tick
            .and_then(|t| session.inspector.observe(t, args.selector.as_deref()).ok());
        let contacts = if args.include_contacts {
            Some(session.inspector.app().contacts())
        } else {
            None
        };
        let audio = if args.include_audio {
            Some(session.inspector.app().audio_inspection())
        } else {
            None
        };
        let spatial = if args.lint_spatial {
            Some(lint_spatial_with_physics(
                &snap,
                None,
                SpatialLintConfig::default(),
                session.inspector.app().contacts(),
            ))
        } else {
            None
        };

        Ok(json!({
            "session_id": args.session_id,
            "tick": snap.clock.tick,
            "state_hash": format!("{:#018x}", world_state_hash(&snap)),
            "entity_count": entities.len(),
            "entities": entities,
            "delta": delta,
            "contacts": contacts,
            "audio": audio,
            "spatial_report": spatial,
        }))
    }

    fn tool_test(&self, args_val: Value) -> Result<Value, McpError> {
        let args: TestArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_test args: {e}")))?;

        let opts = TestRunOptions {
            randomize_schedule: args.randomize_schedule,
            schedule_seeds: args.schedule_seeds,
            spatial_config: SpatialLintConfig::default(),
            net_clients: args.net_clients,
            net_latency_ticks: args.net_latency_ticks,
            net_loss_pct: args.net_loss_pct,
            net_budget_ticks: args.net_budget_ticks,
        };

        let report = if let Some(path_str) = &args.test_path {
            run_test_file(Path::new(path_str), &opts)?
        } else if let (Some(t_json), Some(s_json)) = (&args.test_json, &args.scene_json) {
            let test_spec: TestSpec = serde_json::from_str(t_json)?;
            let scene_spec: SceneSpec = serde_json::from_str(s_json)?;
            run_test_spec(&test_spec, &scene_spec, &opts)?
        } else {
            return Err(McpError::InvalidParams(
                "gera_test requires 'test_path' or both 'test_json' and 'scene_json'".to_owned(),
            ));
        };

        serde_json::to_value(&report).map_err(McpError::from)
    }

    fn tool_net_sim(&self, args_val: Value) -> Result<Value, McpError> {
        let args: NetSimArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_net_sim args: {e}")))?;

        let scene = if let Some(sid) = &args.session_id {
            self.sessions
                .get(sid)
                .ok_or_else(|| McpError::SessionNotFound(sid.clone()))?
                .scene
                .clone()
        } else if let Some(path_str) = &args.scene_path {
            let path = Path::new(path_str);
            gera_sculta::registry::configure(path.parent(), None, None);
            load_scene_file(path)?
        } else if let Some(json_str) = &args.scene_json {
            serde_json::from_str(json_str)?
        } else {
            return Err(McpError::InvalidParams(
                "gera_net_sim requires 'session_id', 'scene_path', or 'scene_json'".to_owned(),
            ));
        };

        let inputs: Vec<InputEvent> = args
            .inputs
            .iter()
            .map(|inp| InputEvent {
                tick: inp.tick.unwrap_or(0),
                action: inp.action.clone(),
                pressed: inp.pressed,
                axis: inp.axis,
                client_id: inp.client_id,
            })
            .collect();

        let cfg = NetSimConfig {
            clients: args.clients.max(1),
            ticks: args.ticks,
            budget_ticks: args.budget_ticks,
            fixed_hz: args.fixed_hz,
            seed: args.seed,
            network: NetworkProfile {
                latency_ticks: args.latency_ticks,
                jitter_ticks: args.jitter_ticks,
                packet_loss_pct: args.packet_loss_pct,
                duplicate_pct: 0.0,
                reorder_pct: 0.0,
                seed: args.seed ^ 0x9e37_79b9_7f4a_7c15,
            },
            ..NetSimConfig::default()
        };

        let report = run_net_simulation(&scene, &inputs, &cfg)?;
        serde_json::to_value(&report).map_err(McpError::from)
    }

    fn tool_bench(&self, args_val: Value) -> Result<Value, McpError> {
        let args: BenchArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_bench args: {e}")))?;

        #[derive(Clone, Copy)]
        struct Pos(Vec3);
        #[derive(Clone, Copy)]
        struct Vel(Vec3);

        let n = args.entities.max(1);
        let ticks = args.ticks.max(1);

        let mut world = World::new();
        let t0 = Instant::now();
        for i in 0..n {
            let e = world.spawn();
            world.insert(e, Pos(Vec3::new(i as f32 * 0.01, 0.0, 0.0)));
            world.insert(e, Vel(Vec3::new(0.1, 0.0, -0.1)));
        }
        let spawn_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        for _ in 0..ticks {
            world.for_each_mut_2::<Pos, Vel, _>(|_e, p, v| {
                p.0 += v.0 * (1.0 / 60.0);
            });
        }
        let iter_us_per_tick = (t1.elapsed().as_secs_f64() * 1_000_000.0) / ticks as f64;

        // Lightweight net delta + rollback benchmark.
        let bench_scene: SceneSpec = serde_json::from_str(
            r#"{
                "schema_version": "0.1",
                "name": "mcp_net_bench",
                "gravity": [0, -9.81, 0],
                "entities": [
                    { "name": "floor", "tags": ["ground"], "transform": { "position": [0, 0, 0] }, "mesh": { "kind": "plane", "size": [20, 20] }, "collider": { "shape": "auto" } },
                    { "name": "p1", "tags": ["actor"], "place": { "on": "@floor", "align": "center", "offset": [-2, 0, 0] }, "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] }, "collider": { "shape": "auto" } },
                    { "name": "p2", "tags": ["actor"], "place": { "on": "@floor", "align": "center", "offset": [2, 0, 0] }, "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] }, "collider": { "shape": "auto" } }
                ],
                "mechanics": [
                    { "name": "m1", "trigger": { "kind": "on_input", "action": "go", "selector": "@p1" }, "actions": [{ "kind": "move", "target": "@p1", "velocity": [0, 0, -4] }] }
                ]
            }"#,
        )?;
        let net_t0 = Instant::now();
        let net_rep = run_net_simulation(
            &bench_scene,
            &[InputEvent {
                tick: 0,
                action: "go".to_owned(),
                pressed: true,
                axis: None,
                client_id: Some(0),
            }],
            &NetSimConfig {
                clients: args.net_clients.max(1),
                ticks: args.net_ticks.max(1),
                budget_ticks: 20,
                network: NetworkProfile {
                    latency_ticks: 2,
                    jitter_ticks: 1,
                    packet_loss_pct: 5.0,
                    ..NetworkProfile::default()
                },
                ..NetSimConfig::default()
            },
        )?;
        let net_ms = net_t0.elapsed().as_secs_f64() * 1000.0;
        let bytes_per_tick_per_client = net_rep.bytes_sent as f64
            / (args.net_ticks.max(1) as f64 * args.net_clients.max(1) as f64);

        Ok(json!({
            "ecs": {
                "entities": n,
                "ticks": ticks,
                "spawn_ms": spawn_ms,
                "iter_us_per_tick": iter_us_per_tick,
            },
            "net": {
                "clients": net_rep.clients,
                "ticks": net_rep.ticks,
                "wall_ms": net_ms,
                "converged": net_rep.converged,
                "delta_compression_ratio": net_rep.delta_compression_ratio,
                "bytes_per_tick_per_client": bytes_per_tick_per_client,
                "rollback_count": net_rep.rollback_count,
            }
        }))
    }

    fn tool_pack(&self, args_val: Value) -> Result<Value, McpError> {
        let args: PackArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_pack args: {e}")))?;
        let path = PathBuf::from(&args.path);
        match args.mode.as_str() {
            "inspect" => {
                let t0 = Instant::now();
                let archive = gera_assets::GpkArchive::from_file(&path)
                    .map_err(|e| McpError::Execution(format!("failed to load .gpk: {e}")))?;
                let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let report = archive.inspect_report();
                Ok(json!({
                    "mode": "inspect",
                    "input": args.path,
                    "load_ms": load_ms,
                    "integrity_ok": report.integrity_ok,
                    "entries": report.entries,
                    "bytes": report.bytes,
                    "sha256": report.sha256,
                    "manifest": report.manifest,
                }))
            }
            "compile" => {
                let t0 = Instant::now();
                let bytes = gera_assets::compile_scene_file_to_gpk(&path)
                    .map_err(|e| McpError::Execution(format!("failed to compile scene: {e}")))?;
                let compile_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let out = args
                    .output
                    .as_ref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| path.with_extension("gpk"));
                fs::write(&out, &bytes).map_err(|e| {
                    McpError::Execution(format!("failed to write {}: {e}", out.display()))
                })?;
                let archive = gera_assets::GpkArchive::from_bytes(&bytes)
                    .map_err(|e| McpError::Execution(format!("internal .gpk validation: {e}")))?;
                let m = archive.manifest();
                Ok(json!({
                    "mode": "compile",
                    "output": out.display().to_string(),
                    "bytes": bytes.len(),
                    "sha256": archive.content_sha256_hex(),
                    "asset_count": m.asset_count,
                    "mesh_count": m.mesh_count,
                    "total_meshlets": m.total_meshlets,
                    "compile_ms": compile_ms,
                }))
            }
            other => Err(McpError::InvalidParams(format!(
                "gera_pack mode must be 'compile' or 'inspect', got '{other}'"
            ))),
        }
    }

}

fn compute_compact_diff(prev: &WorldSnapshot, curr: &WorldSnapshot) -> Vec<Value> {
    let prev_map: BTreeMap<u64, _> = prev.entities.iter().map(|e| (e.id.0, e)).collect();
    let mut changed = Vec::new();
    for e in &curr.entities {
        let is_changed = match prev_map.get(&e.id.0) {
            None => true,
            Some(old) => {
                old.transform.position != e.transform.position
                    || old.transform.rotation_deg != e.transform.rotation_deg
                    || old.velocity != e.velocity
                    || old.components != e.components
            }
        };
        if is_changed {
            changed.push(json!({
                "id": e.id.0,
                "name": e.name,
                "pos": e.transform.position,
                "rot": e.transform.rotation_deg,
                "vel": e.velocity,
            }));
        }
    }
    changed
}

impl McpServer {
    fn tool_anim_inspect(&self, args_val: Value) -> Result<Value, McpError> {
        let args: AnimInspectArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_anim_inspect args: {e}")))?;
        let skel = if args.joints == 16 {
            gera_anim::procedural_humanoid()
        } else {
            gera_anim::procedural_chain(args.joints.max(1))
        };
        let primary = if args.joints == 16 {
            gera_anim::procedural_walk_clip(&skel)
        } else {
            gera_anim::procedural_chain_clip(&skel, "primary", 0.0)
        };
        let secondary = if args.blend_weight > 0.0 {
            Some(if args.joints == 16 {
                gera_anim::procedural_wave_clip(&skel)
            } else {
                gera_anim::procedural_chain_clip(&skel, "secondary", 1.57)
            })
        } else {
            None
        };
        let insp = gera_anim::inspect_animation(
            &skel,
            &primary,
            secondary.as_ref(),
            args.blend_weight,
            args.additive,
            args.tick,
            args.sim_hz.max(1),
        )
        .map_err(|e| McpError::Execution(e.to_string()))?;
        serde_json::to_value(&insp).map_err(|e| McpError::Execution(e.to_string()))
    }

    fn tool_ui_snapshot(&self, args_val: Value) -> Result<Value, McpError> {
        let args: UiSnapshotArgs = serde_json::from_value(args_val)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_ui_snapshot args: {e}")))?;
        let mut spec = if let Some(ref path) = args.path {
            let text = fs::read_to_string(path)
                .map_err(|e| McpError::Execution(format!("failed to read UI spec '{path}': {e}")))?;
            serde_json::from_str::<gera_ui::UiTreeSpec>(&text)
                .map_err(|e| McpError::InvalidParams(format!("invalid UI JSON in '{path}': {e}")))?
        } else if let Some(ref inline) = args.ui_json {
            serde_json::from_str::<gera_ui::UiTreeSpec>(inline)
                .map_err(|e| McpError::InvalidParams(format!("invalid inline UI JSON: {e}")))?
        } else {
            gera_ui::demo_hud_spec()
        };
        if let Some(vp) = args.viewport {
            spec.viewport = vp;
        }
        let mut tree = gera_ui::UiTree::from_spec(&spec)
            .map_err(|e| McpError::Execution(e.to_string()))?;
        let snapshot = tree.snapshot();
        let quads = gera_ui::build_quads(&mut tree);
        let png_written = if let Some(ref out_p) = args.png_out {
            gera_ui::write_ui_png(&mut tree, out_p)
                .map_err(|e| McpError::Execution(e.to_string()))?;
            Some(out_p.clone())
        } else {
            None
        };
        Ok(json!({
            "snapshot": snapshot,
            "quad_count": quads.len(),
            "png_out": png_written,
        }))
    }
    fn tool_nav_path(&self, raw: Value) -> Result<Value, McpError> {
        let args: NavPathArgs = serde_json::from_value(raw)
            .map_err(|e| McpError::InvalidParams(format!("invalid gera_nav_path args: {e}")))?;
        let cfg = gera_nav::AgentConfig::default();
        let nav = if let Some(ref gpk_path) = args.gpk_path {
            let archive = gera_assets::GpkArchive::from_file(gpk_path)
                .map_err(|e| McpError::Execution(format!("failed to open gpk '{gpk_path}': {e}")))?;
            gera_nav::NavMesh::build_from_gpk(&archive, &cfg)
                .map_err(|e| McpError::Execution(e.to_string()))?
        } else {
            let tris = gera_nav::procedural_arena_triangles();
            gera_nav::NavMesh::build_from_triangles(&tris, &cfg)
                .map_err(|e| McpError::Execution(e.to_string()))?
        };
        let query = gera_nav::NavPathQuery {
            start: args.start,
            goal: args.goal,
            smooth: args.smooth,
        };
        let path = gera_nav::find_path(&nav, &query);
        let crowd = args.crowd_agents.filter(|&n| n > 0).map(|n| {
            let mut sim = gera_nav::CrowdSim::new(gera_nav::CrowdConfig::default());
            for i in 0..n {
                let angle = (i as f32) * std::f32::consts::TAU / (n as f32);
                let r = 5.5 + ((i % 3) as f32) * 0.5;
                let x = angle.cos() * r;
                let z = angle.sin() * r;
                sim.add_agent([x, z], [-x, -z], 0.35, 3.0);
            }
            for _ in 0..60 {
                sim.step(None);
            }
            sim.report()
        });
        Ok(json!({
            "navmesh": nav.summary(),
            "path": path,
            "crowd": crowd,
        }))
    }

    fn tool_render_visbuffer(&self, raw: Value) -> Result<Value, McpError> {
        let args: RenderVisBufferArgs = serde_json::from_value(raw).map_err(|e| {
            McpError::InvalidParams(format!("invalid gera_render_visbuffer args: {e}"))
        })?;
        let mode = match args.mode.as_str() {
            "pbr_ddgi" => gera_render::VisBufferMode::PbrDdgi,
            "meshlet_id" => gera_render::VisBufferMode::MeshletId,
            "triangle_id" => gera_render::VisBufferMode::TriangleId,
            "ddgi_only" => gera_render::VisBufferMode::DdgiOnly,
            other => {
                return Err(McpError::InvalidParams(format!(
                    "unknown visbuffer mode '{other}'"
                )));
            }
        };
        let mut renderer = gera_render::GeraRenderer::new()
            .map_err(|e| McpError::Execution(e.to_string()))?;
        let scene = build_mcp_visbuffer_scene();
        let opts = gera_render::VisBufferOptions {
            render: gera_render::GeraRenderOptions {
                width: args.width.max(16),
                height: args.height.max(16),
                enable_shadows: true,
                enable_frustum_culling: true,
                enable_hiz: false,
                shadow_map_size: 256,
                csm_cascades: 3,
            },
            ddgi: gera_render::DdgiConfig {
                origin: [-4.5, 0.5, -4.5],
                spacing: [3.0, 1.8, 3.0],
                dims: [4, 3, 4],
                rays_per_probe: 48,
                hysteresis: 0.0,
                intensity: 0.9,
                max_ray_distance: 18.0,
                enabled: args.ddgi,
            },
            mode,
        };
        let frame = renderer
            .render_scene_visbuffer(&scene, opts, &[])
            .map_err(|e| McpError::Execution(e.to_string()))?;
        let png_bytes = gera_render::encode_png_rgba(frame.width, frame.height, &frame.rgba)
            .map_err(|e| McpError::Execution(e.to_string()))?;
        let png_hash = gera_render::fnv1a64_hex(&png_bytes);
        if let Some(ref out_path) = args.out_png {
            std::fs::write(out_path, &png_bytes)
                .map_err(|e| McpError::Execution(format!("failed to write '{out_path}': {e}")))?;
        }
        let diff = if let Some(ref ref_path) = args.reference_png {
            let ref_bytes = std::fs::read(ref_path)
                .map_err(|e| McpError::Execution(format!("failed to read '{ref_path}': {e}")))?;
            let (rw, rh, ref_rgba) = gera_render::decode_png_rgba(&ref_bytes)
                .map_err(|e| McpError::Execution(e.to_string()))?;
            if rw != frame.width || rh != frame.height {
                return Err(McpError::Execution(format!(
                    "reference PNG {rw}x{rh} != rendered {}x{}",
                    frame.width, frame.height
                )));
            }
            Some(
                gera_render::compare_rgba8(
                    &ref_rgba,
                    &frame.rgba,
                    frame.width,
                    frame.height,
                    &gera_render::ImageTolerances::default(),
                )
                .map_err(|e| McpError::Execution(e.to_string()))?,
            )
        } else {
            None
        };
        Ok(json!({
            "width": frame.width,
            "height": frame.height,
            "png_bytes": png_bytes.len(),
            "png_hash": png_hash,
            "out_png": args.out_png,
            "stats": frame.stats,
            "diff": diff,
        }))
    }

}

fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Silence unused constant warning while keeping full JSON-RPC error code coverage exported.
pub const fn internal_error_code() -> i32 {
    ERR_INTERNAL
}


fn build_mcp_visbuffer_scene() -> gera_render::RenderSceneInput {
    use gera_math::{Mat4, Vec3};
    use gera_render::{CameraSpec, PrimitiveMesh, RenderInstance, RenderLight, RenderMaterial, RenderSceneInput};
    let materials = vec![
        RenderMaterial { base_color: [0.78, 0.78, 0.76, 1.0], roughness: 0.85, metallic: 0.0, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.85, 0.18, 0.15, 1.0], roughness: 0.8, metallic: 0.0, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.18, 0.45, 0.88, 1.0], roughness: 0.35, metallic: 0.1, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.95, 0.78, 0.35, 1.0], roughness: 0.25, metallic: 0.85, ao: 1.0, ..Default::default() },
    ];
    let instances = vec![
        RenderInstance { model: Mat4::from_scale(Vec3::new(14.0, 1.0, 14.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Plane, mesh_id: None, material_id: 0, entity_id: 1, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(-4.5, 2.0, 0.0)) * Mat4::from_scale(Vec3::new(0.4, 4.0, 8.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Cube, mesh_id: None, material_id: 1, entity_id: 2, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(2.0, 1.5, -1.0)) * Mat4::from_scale(Vec3::new(1.2, 3.0, 1.2)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Cylinder, mesh_id: None, material_id: 2, entity_id: 3, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(-0.8, 1.0, 1.0)) * Mat4::from_scale(Vec3::splat(1.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Sphere, mesh_id: None, material_id: 3, entity_id: 4, flags: 0 },
    ];
    let lights = vec![
        RenderLight { pos_or_dir: [-0.45, -0.82, -0.35, 0.0], color: [1.0, 0.96, 0.90], intensity: 3.2 },
        RenderLight { pos_or_dir: [-2.0, 3.5, 2.5, 1.0], color: [0.9, 0.95, 1.0], intensity: 14.0 },
    ];
    RenderSceneInput {
        instances,
        materials,
        lights,
        camera: CameraSpec {
            position: Vec3::new(5.5, 4.5, 8.5),
            target: Vec3::new(-0.5, 1.2, 0.0),
            up: Vec3::Y,
            fov_deg: 48.0,
            near: 0.1,
            far: 150.0,
        },
        clear_color: [0.12, 0.16, 0.24, 1.0],
    }
}
