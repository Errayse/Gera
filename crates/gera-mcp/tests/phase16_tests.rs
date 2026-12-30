#![allow(clippy::expect_used)]
//! MCP-инструменты Этапа 16.

use gera_mcp::McpServer;
use serde_json::{Value, json};

fn call(server: &mut McpServer, name: &str, args: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let reply: Value = serde_json::from_str(&server.handle_line(&req.to_string()).expect("response")).expect("json");
    assert_eq!(reply["result"]["isError"], false, "{name}: {reply}");
    reply["result"]["structuredContent"].clone()
}

#[test]
fn phase16_tools_listed_and_work() {
    let mut s = McpServer::new();
    let list: Value = serde_json::from_str(
        &s.handle_line(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string())
            .expect("list"),
    )
    .expect("json");
    let tools = list["result"]["tools"].as_array().expect("tools");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for n in ["gera_gpu_lod", "gera_open_world", "gera_ragdoll", "gera_net_character"] {
        assert!(names.contains(&n), "{n}");
    }
    let r = call(&mut s, "gera_ragdoll", json!({}));
    assert_eq!(r["ok"], true, "{r}");
    let n = call(&mut s, "gera_net_character", json!({"ticks": 160}));
    assert_eq!(n["ok"], true, "{n}");
    let g = call(&mut s, "gera_gpu_lod", json!({"grid": 3, "detail": 12, "width": 128, "height": 96, "frames": 2, "timed_frames": 1, "gpu_page_slots": 8}));
    assert_eq!(g["ok"], true, "{g}");
    assert_eq!(g["report"]["total_mismatched"], 0);
    let dir = std::env::temp_dir().join(format!("gera-mcp-ow-{}", std::process::id()));
    let o = call(&mut s, "gera_open_world", json!({"dir": dir.to_string_lossy(), "detail": 16, "frames": 6, "timed_frames": 1}));
    assert_eq!(o["ok"], true, "{o}");
    let _ = std::fs::remove_dir_all(&dir);
    let bad: Value = serde_json::from_str(
        &s.handle_line(&json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"gera_gpu_lod","arguments":{"nope":1}}}).to_string())
            .expect("resp"),
    )
    .expect("json");
    assert!(bad.get("error").is_some() || bad["result"]["isError"] == true, "{bad}");
}
