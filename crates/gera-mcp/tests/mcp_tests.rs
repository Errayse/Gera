#![allow(clippy::expect_used)]

use std::io::Cursor;
use std::path::PathBuf;

use gera_mcp::{ERR_METHOD_NOT_FOUND, ERR_PARSE, McpServer};
use serde_json::{Value, json};

fn call(server: &mut McpServer, req: Value) -> Value {
    let line = req.to_string();
    let reply = server
        .handle_line(&line)
        .expect("expected JSON-RPC response");
    serde_json::from_str(&reply).expect("valid JSON-RPC reply")
}

#[test]
fn end_to_end_mcp_protocol_and_all_tools() {
    let mut server = McpServer::new();

    // 1. initialize
    let init = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-11-25" }
        }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(init["result"]["serverInfo"]["name"], "gera-mcp");

    // 2. notifications/initialized (must return None)
    assert!(
        server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );

    // 3. ping
    let ping = call(&mut server, json!({"jsonrpc":"2.0","id":2,"method":"ping"}));
    assert!(ping["result"].is_object());

    // 4. tools/list
    let tools = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    );
    let tool_arr = tools["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tool_arr.len(), 28);

    // 5. gera_load_scene (inline JSON)
    let scene_json = r#"{
        "schema_version": "0.1",
        "name": "mcp_test_scene",
        "gravity": [0, -9.81, 0],
        "entities": [
            { "name": "floor", "tags": ["ground"], "transform": { "position": [0, 0, 0] }, "mesh": { "kind": "plane", "size": [16, 16] }, "collider": { "shape": "auto" } },
            { "name": "hero", "tags": ["actor"], "place": { "on": "@floor", "align": "center" }, "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] }, "collider": { "shape": "auto" } }
        ],
        "cameras": [
            { "name": "cam", "position": [0, 4, 8], "look_at": "@hero", "fov_deg": 60, "active": true }
        ],
        "mechanics": [
            { "name": "walk", "trigger": { "kind": "on_input", "action": "forward", "selector": "@hero" }, "actions": [{ "kind": "move", "target": "@hero", "velocity": [0, 0, -5.0] }] }
        ]
    }"#;

    let loaded = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "gera_load_scene",
                "arguments": { "session_id": "s1", "scene_json": scene_json, "seed": 42 }
            }
        }),
    );
    assert_eq!(loaded["result"]["isError"], false);
    assert_eq!(loaded["result"]["structuredContent"]["entity_count"], 2);

    // 6. gera_step_observe_render (fused 1-turn)
    let stepped = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "gera_step_observe_render",
                "arguments": {
                    "session_id": "s1",
                    "ticks": 10,
                    "inputs": [{ "action": "forward", "pressed": true }],
                    "render": false
                }
            }
        }),
    );
    assert_eq!(stepped["result"]["isError"], false);
    assert_eq!(stepped["result"]["structuredContent"]["tick"], 10);
    assert!(
        stepped["result"]["structuredContent"]["observation"]["changed_count"]
            .as_u64()
            .expect("changed_count")
            >= 1
    );

    // 7. gera_inspect
    let inspected = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "gera_inspect",
                "arguments": { "session_id": "s1", "selector": "@hero", "lint_spatial": true }
            }
        }),
    );
    assert_eq!(inspected["result"]["isError"], false);
    assert_eq!(inspected["result"]["structuredContent"]["entity_count"], 1);

    // 8. gera_net_sim
    let netsim = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "gera_net_sim",
                "arguments": {
                    "session_id": "s1",
                    "clients": 2,
                    "ticks": 12,
                    "latency_ticks": 2,
                    "packet_loss_pct": 5.0,
                    "inputs": [{ "tick": 0, "action": "forward", "pressed": true, "client_id": 0 }]
                }
            }
        }),
    );
    assert_eq!(netsim["result"]["isError"], false);
    assert_eq!(netsim["result"]["structuredContent"]["converged"], true);

    // 9. gera_bench
    let bench = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "gera_bench",
                "arguments": { "entities": 1000, "ticks": 5, "net_clients": 2, "net_ticks": 8 }
            }
        }),
    );
    assert_eq!(bench["result"]["isError"], false);
    assert_eq!(bench["result"]["structuredContent"]["net"]["converged"], true);

    // 10. resources/list and resources/read
    let res_list = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":9,"method":"resources/list"}),
    );
    assert!(
        res_list["result"]["resources"]
            .as_array()
            .expect("resources")
            .len()
            >= 2
    );

    // 11. error handling: unknown method, parse error, missing session
    let bad_method = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":10,"method":"nope/unknown"}),
    );
    assert_eq!(bad_method["error"]["code"], ERR_METHOD_NOT_FOUND);

    let parse_err_str = server.handle_line("{not valid json").expect("parse err");
    let parse_err: Value = serde_json::from_str(&parse_err_str).expect("json");
    assert_eq!(parse_err["error"]["code"], ERR_PARSE);

    let missing_sess = call(
        &mut server,
        json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "gera_inspect",
                "arguments": { "session_id": "nonexistent" }
            }
        }),
    );
    assert_eq!(missing_sess["result"]["isError"], true);
}

#[test]
fn stdio_newline_delimited_loop_works() {
    let mut server = McpServer::new();
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        "
",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "
",
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
        "
"
    );
    let mut output = Vec::new();
    server
        .run_stdio(Cursor::new(input.as_bytes()), &mut output)
        .expect("run_stdio");
    let out_str = String::from_utf8(output).expect("utf8");
    let lines: Vec<&str> = out_str.lines().collect();
    assert_eq!(lines.len(), 2, "expected 2 replies (init + ping)");
    let r1: Value = serde_json::from_str(lines[0]).expect("r1");
    assert_eq!(r1["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn gera_pack_compile_and_inspect_modes() {
    let mut server = McpServer::new();
    let tools = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    );
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"gera_pack"), "{names:?}");

    let scene = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/sculta_audio_demo/scene.json");
    let out = std::env::temp_dir().join(format!("gera_mcp_pack_{}.gpk", std::process::id()));
    let compiled = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"gera_pack",
            "arguments": { "mode": "compile", "path": scene.display().to_string(), "output": out.display().to_string() }
        }}),
    );
    assert_eq!(compiled["result"]["isError"], false, "{compiled}");
    let c = &compiled["result"]["structuredContent"];
    assert_eq!(c["mode"], "compile");
    assert!(c["mesh_count"].as_u64().expect("mesh_count") >= 3);
    let sha = c["sha256"].as_str().expect("sha").to_owned();

    let inspected = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"gera_pack",
            "arguments": { "mode": "inspect", "path": out.display().to_string() }
        }}),
    );
    assert_eq!(inspected["result"]["isError"], false, "{inspected}");
    let i = &inspected["result"]["structuredContent"];
    assert_eq!(i["integrity_ok"], true);
    assert_eq!(i["sha256"].as_str(), Some(sha.as_str()));
    assert_eq!(i["manifest"]["scene"]["name"], "sculta_audio_demo");

    let bad = call(
        &mut server,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"gera_pack",
            "arguments": { "mode": "nope", "path": out.display().to_string() }
        }}),
    );
    assert!(bad.get("error").is_some(), "{bad}");
    let _ = std::fs::remove_file(&out);
}

#[test]
fn mcp_anim_inspect_and_ui_snapshot_tools_work() {
    let mut server = gera_mcp::McpServer::new();

    let anim_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 101,
        "method": "tools/call",
        "params": {
            "name": "gera_anim_inspect",
            "arguments": { "joints": 16, "tick": 23, "sim_hz": 60, "blend_weight": 0.35 }
        }
    });
    let Some(anim_reply) = server.handle_line(&anim_req.to_string()) else {
        panic!("no anim reply");
    };
    let Ok(anim_val) = serde_json::from_str::<serde_json::Value>(&anim_reply) else {
        panic!("invalid anim reply JSON");
    };
    assert_eq!(anim_val["result"]["isError"], false);
    assert_eq!(anim_val["result"]["structuredContent"]["joint_count"], 16);
    assert!(
        !anim_val["result"]["structuredContent"]["pose_hash"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );

    let ui_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 102,
        "method": "tools/call",
        "params": {
            "name": "gera_ui_snapshot",
            "arguments": { "viewport": [640.0, 360.0] }
        }
    });
    let Some(ui_reply) = server.handle_line(&ui_req.to_string()) else {
        panic!("no ui reply");
    };
    let Ok(ui_val) = serde_json::from_str::<serde_json::Value>(&ui_reply) else {
        panic!("invalid ui reply JSON");
    };
    assert_eq!(ui_val["result"]["isError"], false);
    assert_eq!(
        ui_val["result"]["structuredContent"]["snapshot"]["node_count"],
        7
    );
    assert!(
        ui_val["result"]["structuredContent"]["quad_count"]
            .as_u64()
            .unwrap_or(0)
            >= 6
    );
}
