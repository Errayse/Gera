//! MCP-инструменты Этапа 16.

use gera_test::phase16::{GpuLodArgs, NetCharacterArgs, OpenWorldArgs, RagdollArgs};
use serde_json::{Value, json};

use crate::McpError;

fn parse<T: serde::de::DeserializeOwned>(v: Value, name: &str) -> Result<T, McpError> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v).map_err(|e| McpError::InvalidParams(format!("invalid {name} args: {e}")))
}

pub fn call(name: &str, v: Value) -> Result<Value, McpError> {
    let exec = McpError::Execution;
    match name {
        "gera_gpu_lod" => gera_test::phase16::gpu_lod(&parse::<GpuLodArgs>(v, name)?).map_err(exec),
        "gera_open_world" => gera_test::phase16::open_world(&parse::<OpenWorldArgs>(v, name)?).map_err(exec),
        "gera_ragdoll" => gera_test::phase16::ragdoll(&parse::<RagdollArgs>(v, name)?).map_err(exec),
        "gera_net_character" => gera_test::phase16::net_character(&parse::<NetCharacterArgs>(v, name)?).map_err(exec),
        other => Err(McpError::InvalidParams(format!("unknown phase 16 tool {other}"))),
    }
}
