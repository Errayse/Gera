use std::collections::BTreeSet;

use gera_core::{EntityId, EntitySpawn, InputEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::inspector::{GeraInspector, Mutation};

/// Incoming JSON-RPC 2.0 request.
#[derive(Debug, Clone, Deserialize)]
pub struct JsonRpcRequest {
    pub jsonrpc: String,
    #[serde(default)]
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: String,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    fn ok(id: Value, result: Value) -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            id,
            result: Some(result),
            error: None,
        }
    }

    fn err(id: Value, code: i32, message: impl Into<String>) -> Self {
        Self {
            jsonrpc: "2.0".to_owned(),
            id,
            result: None,
            error: Some(JsonRpcError {
                code,
                message: message.into(),
                data: None,
            }),
        }
    }
}

/// Dispatch a single JSON-RPC 2.0 request string against `GeraInspector` and return a JSON response string.
/// Supports both Gera native methods (`gera.*`) and Bevy Remote Protocol aliases (`world.*`, `rpc.discover`).
pub fn handle_json_rpc(inspector: &mut GeraInspector, req_str: &str) -> String {
    let req: JsonRpcRequest = match serde_json::from_str(req_str) {
        Ok(r) => r,
        Err(err) => {
            let resp = JsonRpcResponse::err(Value::Null, -32700, format!("Parse error: {err}"));
            return serialize_response(&resp);
        }
    };

    if req.jsonrpc != "2.0" {
        let resp = JsonRpcResponse::err(req.id, -32600, "Invalid Request: jsonrpc must be '2.0'");
        return serialize_response(&resp);
    }

    let resp = dispatch_method(inspector, req);
    serialize_response(&resp)
}

fn serialize_response(resp: &JsonRpcResponse) -> String {
    serde_json::to_string(resp).unwrap_or_else(|_| {
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"Internal serialization error"}}"#
            .to_owned()
    })
}

fn dispatch_method(inspector: &mut GeraInspector, req: JsonRpcRequest) -> JsonRpcResponse {
    let id = req.id;
    let params = req.params;

    match req.method.as_str() {
        "gera.query" => {
            let selector = params
                .get("selector")
                .and_then(Value::as_str)
                .unwrap_or("*");
            let fields: Option<Vec<String>> = params
                .get("fields")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            match inspector.query(selector, fields.as_deref()) {
                Ok(res) => to_ok(id, res),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            }
        }
        "gera.observe" => {
            let since_tick = params
                .get("since_tick")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let selector = params.get("selector").and_then(Value::as_str);
            match inspector.observe(since_tick, selector) {
                Ok(delta) => to_ok(id, delta),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            }
        }
        "gera.mutate" => match serde_json::from_value::<Mutation>(params) {
            Ok(mutation) => match inspector.mutate(mutation) {
                Ok(res) => to_ok(id, res),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            },
            Err(err) => JsonRpcResponse::err(id, -32602, format!("Invalid mutation params: {err}")),
        },
        "gera.inject_input" => match serde_json::from_value::<InputEvent>(params) {
            Ok(event) => {
                inspector.inject_input(event);
                JsonRpcResponse::ok(
                    id,
                    json!({ "ok": true, "tick": inspector.app().clock().tick }),
                )
            }
            Err(err) => {
                JsonRpcResponse::err(id, -32602, format!("Invalid InputEvent params: {err}"))
            }
        },
        "gera.step" => {
            let ticks = params.get("ticks").and_then(Value::as_u64).unwrap_or(1);
            let res = inspector.step(ticks);
            to_ok(id, res)
        }
        "gera.snapshot" => {
            let cp_id = inspector.snapshot();
            JsonRpcResponse::ok(
                id,
                json!({ "snapshot_id": cp_id, "tick": inspector.app().clock().tick }),
            )
        }
        "gera.restore" => {
            let Some(cp_id) = params.get("snapshot_id").and_then(Value::as_u64) else {
                return JsonRpcResponse::err(id, -32602, "Missing required u64 param 'snapshot_id'");
            };
            match inspector.restore(cp_id) {
                Ok(()) => JsonRpcResponse::ok(
                    id,
                    json!({ "restored": cp_id, "tick": inspector.app().clock().tick }),
                ),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            }
        }
        "gera.lint_spatial" => {
            let selector = params.get("selector").and_then(Value::as_str);
            match inspector.lint_spatial(selector) {
                Ok(report) => to_ok(id, report),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            }
        }

        // --- BRP-compatible aliases ---
        "world.query" => {
            let selector = params
                .get("selector")
                .and_then(Value::as_str)
                .unwrap_or("*");
            let fields: Option<Vec<String>> = params
                .get("data")
                .and_then(|d| d.get("components"))
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            match inspector.query(selector, fields.as_deref()) {
                Ok(res) => to_ok(id, res),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            }
        }
        "world.get_components" => {
            let Some(entity_raw) = params.get("entity").and_then(Value::as_u64) else {
                return JsonRpcResponse::err(id, -32602, "Missing required u64 param 'entity'");
            };
            match inspector.app().entity_snapshot(EntityId(entity_raw)) {
                Some(snap) => {
                    let requested: Option<Vec<String>> = params
                        .get("components")
                        .and_then(|v| serde_json::from_value(v.clone()).ok());
                    let mut comps = serde_json::Map::new();
                    if let Some(req_list) = requested {
                        for key in req_list {
                            if let Some(val) = snap.components.get(&key) {
                                comps.insert(key, val.clone());
                            }
                        }
                    } else {
                        for (k, v) in snap.components {
                            comps.insert(k, v);
                        }
                    }
                    JsonRpcResponse::ok(
                        id,
                        json!({
                            "entity": entity_raw,
                            "name": snap.name,
                            "components": comps,
                        }),
                    )
                }
                None => JsonRpcResponse::err(id, -32000, format!("Entity {entity_raw} not found")),
            }
        }
        "world.spawn_entity" => {
            let spawn_val = params.get("entity").cloned().unwrap_or(params);
            match serde_json::from_value::<EntitySpawn>(spawn_val) {
                Ok(entity) => match inspector.mutate(Mutation::Spawn {
                    entity: Box::new(entity),
                }) {
                    Ok(res) => JsonRpcResponse::ok(
                        id,
                        json!({ "entity": res.affected_ids.first().map(|e| e.0) }),
                    ),
                    Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
                },
                Err(err) => JsonRpcResponse::err(id, -32602, format!("Invalid EntitySpawn: {err}")),
            }
        }
        "world.despawn_entity" => {
            let target = if let Some(num) = params.get("entity").and_then(Value::as_u64) {
                num.to_string()
            } else if let Some(s) = params.get("entity").and_then(Value::as_str) {
                s.to_owned()
            } else {
                return JsonRpcResponse::err(id, -32602, "Missing required param 'entity'");
            };
            match inspector.mutate(Mutation::Despawn { target }) {
                Ok(res) => to_ok(id, res),
                Err(err) => JsonRpcResponse::err(id, -32000, err.to_string()),
            }
        }
        "world.list_components" => {
            let snap = inspector.app().snapshot();
            let mut keys: BTreeSet<String> = BTreeSet::new();
            for built_in in ["transform", "velocity", "aabb", "tags", "mesh", "material"] {
                keys.insert(built_in.to_owned());
            }
            for e in &snap.entities {
                for k in e.components.keys() {
                    keys.insert(k.clone());
                }
            }
            let list: Vec<String> = keys.into_iter().collect();
            JsonRpcResponse::ok(id, json!({ "components": list }))
        }
        "rpc.discover" => JsonRpcResponse::ok(
            id,
            json!({
                "openrpc": "1.2.6",
                "info": {
                    "title": "Gera Inspect JSON-RPC 2.0 (BRP-compatible)",
                    "version": "0.1.0"
                },
                "methods": [
                    "gera.query",
                    "gera.observe",
                    "gera.mutate",
                    "gera.inject_input",
                    "gera.step",
                    "gera.snapshot",
                    "gera.restore",
                    "gera.lint_spatial",
                    "world.query",
                    "world.get_components",
                    "world.spawn_entity",
                    "world.despawn_entity",
                    "world.list_components",
                    "rpc.discover"
                ]
            }),
        ),
        other => JsonRpcResponse::err(id, -32601, format!("Method not found: {other}")),
    }
}

fn to_ok<T: Serialize>(id: Value, val: T) -> JsonRpcResponse {
    match serde_json::to_value(val) {
        Ok(v) => JsonRpcResponse::ok(id, v),
        Err(err) => JsonRpcResponse::err(id, -32603, format!("Serialization error: {err}")),
    }
}
