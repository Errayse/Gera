use thiserror::Error;

/// Errors returned by `gera-nav` build, pathfinding, avoidance, and `.gpk` operations.
#[derive(Debug, Error)]
pub enum NavError {
    #[error("invalid navigation config: {0}")]
    InvalidConfig(String),
    #[error("empty geometry: no triangles supplied to build navmesh")]
    EmptyGeometry,
    #[error("navmesh grid too large: {width}x{depth} exceeds limit {limit}")]
    GridTooLarge {
        width: usize,
        depth: usize,
        limit: usize,
    },
    #[error("corrupt navmesh binary data: {0}")]
    CorruptData(String),
    #[error("asset error: {0}")]
    Asset(#[from] gera_assets::AssetError),
}
