//! MCP-инструменты Этапа 14.

use gera_test::clusters::ClusterArgs;
use gera_test::live::{LiveArgs, LiveSessions, UnifiedRunArgs};
use gera_test::unified::TraceQuery;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::McpError;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AssetsArgs {
    pub session_id: Option<String>,
    /// Имя ассета; возвращает историю его поколений.
    pub name: Option<String>,
    /// Включить JSON-содержимое версий.
    pub include_content: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TraceArgs {
    pub session_id: Option<String>,
    pub trace: Option<TraceQuery>,
}

fn parse<T: serde::de::DeserializeOwned>(v: Value, name: &str) -> Result<T, McpError> {
    let v = if v.is_null() { json!({}) } else { v };
    serde_json::from_value(v)
        .map_err(|e| McpError::InvalidParams(format!("invalid {name} args: {e}")))
}

pub fn call(sessions: &mut LiveSessions, name: &str, v: Value) -> Result<Value, McpError> {
    let exec = McpError::Execution;
    match name {
        "gera_unified" => gera_test::live::run(&parse::<UnifiedRunArgs>(v, name)?).map_err(exec),
        "gera_clusters" => gera_test::clusters::call(&parse::<ClusterArgs>(v, name)?).map_err(exec),
        "gera_live" => sessions.call(parse::<LiveArgs>(v, name)?).map_err(exec),
        "gera_live_assets" => {
            let a: AssetsArgs = parse(v, name)?;
            sessions
                .call(LiveArgs {
                    action: Some("assets".to_owned()),
                    session_id: a.session_id,
                    name: a.name,
                    include_content: a.include_content,
                    ..Default::default()
                })
                .map_err(exec)
        }
        "gera_live_trace" => {
            let a: TraceArgs = parse(v, name)?;
            sessions
                .call(LiveArgs {
                    action: Some("trace".to_owned()),
                    session_id: a.session_id,
                    trace: a.trace,
                    ..Default::default()
                })
                .map_err(exec)
        }
        other => Err(McpError::InvalidParams(format!("unknown tool '{other}'"))),
    }
}
