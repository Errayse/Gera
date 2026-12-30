pub mod golden;
pub mod phase13;
pub mod runner;
pub mod virtual_scene;

use thiserror::Error;

pub use golden::{
    GoldenDiffOptions, GoldenDiffReport, compare_png_files, compare_rgba_images, decode_png_rgba,
};
pub use runner::{
    AssertOutcome, SeedRunReport, TestReport, TestRunOptions, run_test_file, run_test_spec,
};

/// Errors produced by `gera-test`.
#[derive(Debug, Error)]
pub enum TestError {
    #[error("schema/file load error: {0}")]
    Schema(#[from] gera_schema::LoadError),
    #[error("scene runtime error: {0}")]
    Scene(#[from] gera_scene::SceneError),
    #[error("multiplayer network error: {0}")]
    Net(#[from] gera_net::NetError),
    #[error("invalid selector: {0}")]
    Selector(#[from] gera_schema::SelectorError),
    #[error("validation failed for {kind}: {details}")]
    ValidationFailed { kind: String, details: String },
    #[error("image dimension mismatch: expected {exp_w}x{exp_h}, got {act_w}x{act_h}")]
    ImageDimensionMismatch {
        exp_w: u32,
        exp_h: u32,
        act_w: u32,
        act_h: u32,
    },
    #[error("invalid RGBA buffer length: expected {expected}, got {actual}")]
    InvalidRgbaLength { expected: usize, actual: usize },
    #[error("PNG error: {0}")]
    Png(String),
    #[error("assertion execution error: {0}")]
    Execution(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub mod clusters;
pub mod live;
pub mod phase14;
pub mod phase15;
pub mod phase16;
pub mod unified;
