#![allow(clippy::expect_used)]
//! MCP-инструменты Этапа 15.

use gera_mcp::McpServer;
use serde_json::{Value, json};

fn call(server: &mut McpServer, name: &str, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let reply: Value = serde_json::from_str(&server.handle_line(&req.to_string()).expect("response")).expect("json");
    assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
    reply["result"]["structuredContent"].clone()
}

#[test]
fn phase15_tools_listed_and_work() {
    let mut s = McpServer::new();
    let list: Value = serde_json::from_str(
        &s.handle_line(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string())
            .expect("list"),
    )
    .expect("json");
    let tools = list["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for n in ["gera_gpu_frame", "gera_character", "gera_replay", "gera_late_join"] {
        assert!(names.contains(&n), "{n}");
    }
    println!("tools={}", names.len());

    let c = call(&mut s, "gera_character", json!({"runs": 2}));
    assert_eq!(c["ok"], true, "{c}");
    assert_eq!(c["run_sha256"][0], c["run_sha256"][1]);
    let r = call(&mut s, "gera_replay", json!({}));
    assert_eq!(r["ok"], true, "{r}");
    let l = call(&mut s, "gera_late_join", json!({"ticks": 120, "join_tick": 60}));
    assert_eq!(l["ok"], true, "{l}");
    let g = call(&mut s, "gera_gpu_frame", json!({"grid": 3, "detail": 12, "width": 128, "height": 96, "frames": 2, "timed_frames": 1}));
    assert_eq!(g["ok"], true, "{g}");
    assert_eq!(g["total_missing_on_gpu"], 0);

    let bad: Value = serde_json::from_str(
        &s.handle_line(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"gera_character","arguments":{"nope":1}}}).to_string())
            .expect("resp"),
    )
    .expect("json");
    assert!(bad.get("error").is_some() || bad["result"]["isError"] == true, "{bad}");
}
