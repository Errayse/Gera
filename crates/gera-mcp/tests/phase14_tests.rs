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
fn phase14_unified_live_inspection_and_clusters() {
    let mut s = McpServer::new();
    let list: Value = serde_json::from_str(
        &s.handle_line(
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string(),
        )
        .expect("list response"),
    )
    .expect("valid JSON");
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for n in [
        "gera_unified",
        "gera_live",
        "gera_live_assets",
        "gera_live_trace",
        "gera_clusters",
    ] {
        assert!(names.contains(&n), "{n}");
    }

    let run = call(&mut s, "gera_unified", json!({}));
    assert_eq!(run["ok"], true);
    assert_eq!(run["state_hash"], run["reference_hash"]);

    let started = call(
        &mut s,
        "gera_live",
        json!({
            "action": "start",
            "trace_mode": "instructions",
            "capacity": 500,
            "breakpoints": [{"event": "jumped"}]
        }),
    );
    assert_eq!(started["paused"], true);
    let id = started["session_id"].as_str().expect("id").to_owned();
    let step = call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"step","ticks":2}),
    );
    assert_eq!(step["tick"], 2);
    call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"checkpoint","name":"two"}),
    );

    let original = call(
        &mut s,
        "gera_live_assets",
        json!({"session_id":id,"name":"player.script.json","include_content":true}),
    );
    let content = original["assets"][0]["history"][0]["content"].clone();
    assert!(content.is_object());
    let mut changed = content;
    changed["nodes"]["speed"]["b"] = json!(2.0);
    call(
        &mut s,
        "gera_live",
        json!({
            "session_id":id,
            "action":"reload",
            "expected_generations":{"player.script.json":1},
            "changes":[{"action":"set","name":"player.script.json","json":changed}]
        }),
    );
    let stopped = call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"resume","ticks":90}),
    );
    assert_eq!(stopped["stop_reason"], "breakpoint", "{stopped}");
    let trace = call(
        &mut s,
        "gera_live_trace",
        json!({"session_id":id,"trace":{"node":"jump_event"}}),
    );
    assert_eq!(trace["entries"].as_array().map(Vec::len), Some(1));
    let assets = call(
        &mut s,
        "gera_live_assets",
        json!({"session_id":id,"name":"player.script.json"}),
    );
    assert_eq!(assets["assets"][0]["current"]["generation"], 2);

    let file = std::env::temp_dir().join(format!("gera-p14-mcp-{}.json", std::process::id()));
    let file_s = file.to_string_lossy().into_owned();
    call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"save","file":file_s}),
    );
    let paused = call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"pause"}),
    );
    assert_eq!(paused["paused"], true);
    let restored = call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"restore","name":"two"}),
    );
    assert_eq!(restored["state_hash"], step["state_hash"]);
    let loaded = call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"load","file":file_s}),
    );
    assert_eq!(loaded["state_hash"], stopped["state_hash"]);
    let _ = std::fs::remove_file(file);
    call(
        &mut s,
        "gera_live",
        json!({"session_id":id,"action":"close"}),
    );

    let pack = std::env::temp_dir().join(format!("gera-p14-mcp-{}.gpk", std::process::id()));
    let pack_s = pack.to_string_lossy().into_owned();
    call(
        &mut s,
        "gera_clusters",
        json!({"action":"bake","out":pack_s}),
    );
    let info = call(
        &mut s,
        "gera_clusters",
        json!({"action":"inspect","path":pack_s}),
    );
    assert_eq!(info["rebuilt"], false);
    let cull = call(
        &mut s,
        "gera_clusters",
        json!({"action":"cull","path":pack_s,"triangle_budget":3000}),
    );
    assert_eq!(cull["ok"], true);
    assert_eq!(cull["loaded_from_gpk"], true);
    let _ = std::fs::remove_file(pack);
}
