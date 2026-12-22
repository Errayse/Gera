pub mod mesh;
pub mod renderer;

use thiserror::Error;

pub use renderer::{
    HeadlessRenderer, PanelManifest, RenderManifest, RenderOptions, RenderView, RenderedFrame,
    VisibleEntityBox, write_png,
};

/// Errors produced by `gera-headless`.
#[derive(Debug, Error)]
pub enum HeadlessError {
    #[error("no suitable Vulkan/wgpu adapter found: {0}")]
    AdapterNotFound(String),
    #[error("failed to request wgpu device: {0}")]
    DeviceRequest(String),
    #[error("failed to read back offscreen render target: {0}")]
    Readback(String),
    #[error("camera '{0}' not found in scene snapshot")]
    CameraNotFound(String),
    #[error("invalid focus selector: {0}")]
    Selector(#[from] gera_schema::SelectorError),
    #[error("PNG encoding error: {0}")]
    PngEncode(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
