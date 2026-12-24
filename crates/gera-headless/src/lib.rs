pub mod mesh;
pub mod renderer;

use thiserror::Error;

pub use renderer::{
    HeadlessRenderer, PanelManifest, RenderManifest, RenderOptions, RenderView, RenderedFrame,
    VisibleEntityBox, submesh_to_render_mesh, write_png,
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
    #[error("render backend error: {0}")]
    Render(String),
    #[error("camera '{0}' not found in scene snapshot")]
    CameraNotFound(String),
    #[error("invalid focus selector: {0}")]
    Selector(#[from] gera_schema::SelectorError),
    #[error("PNG encoding error: {0}")]
    PngEncode(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<gera_render::RenderError> for HeadlessError {
    fn from(err: gera_render::RenderError) -> Self {
        match err {
            gera_render::RenderError::AdapterNotFound(m) => Self::AdapterNotFound(m),
            gera_render::RenderError::DeviceRequest(m) => Self::DeviceRequest(m),
            gera_render::RenderError::Readback(m) => Self::Readback(m),
            other => Self::Render(other.to_string()),
        }
    }
}
