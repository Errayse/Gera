pub mod phase14;
pub mod phase15;
pub mod phase16;
pub mod phase13;
pub mod protocol;
pub mod server;
pub mod tools;

use thiserror::Error;

pub use protocol::{
    ERR_INTERNAL, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE,
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, MCP_PROTOCOL_LATEST, MCP_PROTOCOL_PREV,
};
pub use server::McpServer;
pub use tools::{McpToolDescriptor, list_tool_descriptors};

/// Errors produced inside `gera-mcp` tool execution.
#[derive(Debug, Error)]
pub enum McpError {
    #[error("invalid params: {0}")]
    InvalidParams(String),
    #[error("session not found: '{0}'")]
    SessionNotFound(String),
    #[error("execution error: {0}")]
    Execution(String),
    #[error("schema load error: {0}")]
    Schema(#[from] gera_schema::LoadError),
    #[error("selector error: {0}")]
    Selector(#[from] gera_schema::SelectorError),
    #[error("scene error: {0}")]
    Scene(#[from] gera_scene::SceneError),
    #[error("test error: {0}")]
    Test(#[from] gera_test::TestError),
    #[error("net error: {0}")]
    Net(#[from] gera_net::NetError),
    #[error("headless render error: {0}")]
    Headless(#[from] gera_headless::HeadlessError),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}
