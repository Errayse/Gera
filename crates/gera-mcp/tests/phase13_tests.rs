#![allow(clippy::expect_used)]

use gera_mcp::McpServer;
use serde_json::{Value, json};

fn call(server: &mut McpServer, name: &str, args: Value) -> Value {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": name, "arguments": args}
    });
    let reply: Value = serde_json::from_str(
        &server
            .handle_line(&req.to_string())
            .expect("expected JSON-RPC response"),
    )
    .expect("valid JSON");
    assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
    reply["result"]["structuredContent"].clone()
}

#[test]
fn phase13_script_hot_reload_and_virtual_geometry() {
    let mut s = McpServer::new();
    let script = call(&mut s, "gera_script", json!({"ticks": 20, "disasm": true}));
    assert_eq!(script["ok"], true);
    assert_eq!(
        script["snapshot"]["entities"]["player"]["fields"]["position.x"],
        10.0
    );
    assert!(script["bytecode"].as_array().is_some_and(|a| !a.is_empty()));

    let bad = call(
        &mut s,
        "gera_script",
        json!({"script": {
            "name": "bad",
            "body": [{"id": "forbidden_write", "op": "write", "field": "score", "value": 1}]
        }}),
    );
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["error"]["node"], "forbidden_write");

    let run = call(&mut s, "gera_hot_reload", json!({}));
    assert_eq!(run["rejected"], 1);

    let started = call(&mut s, "gera_hot_reload", json!({"action": "start"}));
    let id = started["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let queued = call(
        &mut s,
        "gera_hot_reload",
        json!({
            "action": "queue",
            "session_id": id,
            "tick": 1,
            "changes": [{
                "name": "hud.ui.json",
                "kind": "ui",
                "json": {
                    "schema_version": 1,
                    "viewport": [640, 360],
                    "root": {"id": "title", "role": "text", "text": "MCP live"}
                }
            }]
        }),
    );
    assert_eq!(queued["tick"], 1);
    let first = call(
        &mut s,
        "gera_hot_reload",
        json!({"action": "step", "session_id": id, "ticks": 1}),
    );
    assert_eq!(first["report"]["snapshot"]["ui_texts"]["title"], "Gera");
    let second = call(
        &mut s,
        "gera_hot_reload",
        json!({"action": "step", "session_id": id, "ticks": 1}),
    );
    assert_eq!(
        second["report"]["snapshot"]["ui_texts"]["title"],
        "MCP live"
    );
    call(
        &mut s,
        "gera_hot_reload",
        json!({"action": "close", "session_id": id}),
    );

    let args = json!({
        "width": 160,
        "height": 120,
        "triangle_budget": 1500,
        "error_threshold": 0.0
    });
    let mut analyze = args.clone();
    analyze["analyze_only"] = json!(true);
    let cut = call(&mut s, "gera_virtual_geometry", analyze);
    let frame = call(&mut s, "gera_virtual_geometry", args);
    let tris = frame["frame"]["triangles"].as_u64().expect("triangles");
    assert!(tris > 0 && tris <= 1500);
    assert_eq!(cut["lod_hash"], frame["frame"]["lod_hash"]);
}
