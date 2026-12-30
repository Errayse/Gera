//! MCP-инструменты Этапа 15.

use gera_test::phase15::{CharacterArgs, GpuFrameArgs, LateJoinArgs, ReplayArgs};
use serde_json::{Value, json};

use crate::McpError;

fn parse<T: serde::de::DeserializeOwned>(v: Value, name: &str) -> Result<T, McpError> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v).map_err(|e| McpError::InvalidParams(format!("invalid {name} args: {e}")))
}

pub fn call(name: &str, v: Value) -> Result<Value, McpError> {
    let exec = McpError::Execution;
    match name {
        "gera_gpu_frame" => gera_test::phase15::gpu_frame(&parse::<GpuFrameArgs>(v, name)?).map_err(exec),
        "gera_character" => gera_test::phase15::character(&parse::<CharacterArgs>(v, name)?).map_err(exec),
        "gera_replay" => gera_test::phase15::replay(&parse::<ReplayArgs>(v, name)?).map_err(exec),
        "gera_late_join" => gera_test::phase15::late_join(&parse::<LateJoinArgs>(v, name)?).map_err(exec),
        other => Err(McpError::InvalidParams(format!("unknown phase 15 tool {other}"))),
    }
}
