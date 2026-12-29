//! Error types for `gera-ui`.

use thiserror::Error;

/// Errors produced by `gera-ui`.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("duplicate UI node id '{0}'")]
    DuplicateNodeId(String),
    #[error("UI node '{0}' not found")]
    NodeNotFound(String),
    #[error("invalid viewport dimensions: {0}x{1}")]
    InvalidViewport(f32, f32),
    #[error("JSON parse/serialize error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("PNG encoding error: {0}")]
    Png(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
