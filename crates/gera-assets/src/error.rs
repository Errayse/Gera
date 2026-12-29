//! Error types for the `".gpk`" asset pipeline.

use std::path::PathBuf;

use thiserror::Error;

/// Errors produced while compiling, loading, or validating `".gpk`" archives.
#[derive(Debug, Error)]
pub enum AssetError {
    #[error("i/o error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("file too small to be a .gpk archive: {0} bytes")]
    TooSmall(usize),
    #[error("bad magic: expected GPK1")]
    BadMagic,
    #[error("unsupported .gpk version {0} (expected 1)")]
    UnsupportedVersion(u32),
    #[error("{what} out of bounds: offset {offset}, len {len}")]
    OutOfBounds {
        what: &'static str,
        offset: u64,
        len: u64,
    },
    #[error("{what} at offset {offset} is not aligned to {align} bytes")]
    Misaligned {
        what: &'static str,
        offset: u64,
        align: u64,
    },
    #[error("zero-copy cast at offset {offset} failed: {reason}")]
    Cast { offset: u64, reason: String },
    #[error("sha-256 mismatch: stored {stored}, computed {computed}")]
    Integrity { stored: String, computed: String },
    #[error("corrupt archive: {0}")]
    Corrupt(String),
    #[error("manifest json error: {0}")]
    Manifest(String),
    #[error("scene load error: {0}")]
    Scene(String),
    #[error("sculta/glb error: {0}")]
    Model(String),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("asset id collision: '{a}' and '{b}' share id {id:#018x}")]
    IdCollision { a: String, b: String, id: u64 },
    #[error("hot-reload: {0}")]
    Reload(String),
    #[error("duplicate asset name '{0}'")]
    DuplicateName(String),
}
