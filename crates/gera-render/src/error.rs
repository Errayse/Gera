use thiserror::Error;

/// Errors produced by `gera-render`.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("no suitable Vulkan/wgpu adapter found: {0}")]
    AdapterNotFound(String),
    #[error("failed to request wgpu device: {0}")]
    DeviceRequest(String),
    #[error("failed to read back GPU buffer or texture: {0}")]
    Readback(String),
    #[error("invalid render target dimensions: {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("invalid render graph: {0}")]
    InvalidGraph(String),
    #[error("invalid CSM configuration: {0}")]
    InvalidCsmConfig(String),
    #[error("invalid scene or image data: {0}")]
    InvalidScene(String),
}
