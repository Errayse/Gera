pub mod http;
pub mod inspector;
pub mod rpc;
pub mod spatial;

use thiserror::Error;

pub use http::{serve_http, serve_http_n};
pub use inspector::{
    DespawnedEntity, EntityDelta, GeraInspector, Mutation, MutationResult, ObservationDelta,
    QueryEntityRow, QueryResult, StepResult,
};
pub use rpc::{JsonRpcError, JsonRpcRequest, JsonRpcResponse, handle_json_rpc};
pub use spatial::{
    ContactKind, SpatialContact, SpatialLintConfig, SpatialLintReport, classify_aabb_pair,
    lint_spatial, lint_spatial_with_physics, snapshot_matches_selector,
};

/// Errors produced by `gera-inspect`.
#[derive(Debug, Error)]
pub enum InspectError {
    #[error("core runtime error: {0}")]
    Core(#[from] gera_core::GeraError),
    #[error("invalid selector: {0}")]
    Selector(#[from] gera_schema::SelectorError),
    #[error("checkpoint id {0} not found")]
    CheckpointNotFound(u64),
    #[error("entity not found: {0}")]
    EntityNotFound(String),
    #[error("invalid field name '{0}'")]
    InvalidField(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
