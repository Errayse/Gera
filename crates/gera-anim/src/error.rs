//! Error types for `gera-anim`.

use thiserror::Error;

/// Errors produced by `gera-anim`.
#[derive(Debug, Error)]
pub enum AnimError {
    #[error("empty skeleton: at least one joint is required")]
    EmptySkeleton,
    #[error("joint {index} ('{name}') has invalid parent {parent} (must be -1 or < {index})")]
    InvalidParent {
        index: usize,
        name: String,
        parent: i32,
    },
    #[error("duplicate joint name '{0}'")]
    DuplicateJointName(String),
    #[error("pose joint count mismatch: expected {expected}, got {got}")]
    JointCountMismatch { expected: usize, got: usize },
    #[error("invalid clip duration or sample rate: {0}")]
    InvalidClip(String),
    #[error("invalid POD binary section: {0}")]
    InvalidPod(String),
    #[error("asset archive error: {0}")]
    Asset(#[from] gera_assets::AssetError),
    #[error("invalid GLB animation data: {0}")]
    InvalidGlb(String),
    #[error("invalid animation graph: {0}")]
    InvalidGraph(String),
    #[error("invalid IK chain: {0}")]
    InvalidIk(String),
    #[error("GPU skinning error: {0}")]
    Gpu(String),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}
