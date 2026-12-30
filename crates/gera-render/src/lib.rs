//! `gera-render` — GPU-driven AAA renderer for the Gera engine over `wgpu 30`.
//!
//! Features:
//! - Declarative `RenderGraph` with topological validation and JSON `RenderGraphSummary`.
//! - Procedural PBR primitives and 64v/126t meshlet clustering (`build_meshlets`).
//! - Cascaded Shadow Maps (PSSM with texel snapping).
//! - GPU compute frustum + Hi-Z culling writing directly to `DrawIndexedIndirectArgs`.
//! - Cook-Torrance PBR + 3x3 PCF CSM shadows + ACES Filmic tone mapping.
//! - `R32Uint` Visibility Buffer (PVP) + deterministic DDGI octahedral irradiance probes.
//! - Pure-Rust image quality metrics (PSNR, 8x8 luminance SSIM, MAE, RMSE).
//! - Полностью GPU-driven кадр (Этап 15): Hi-Z на GPU, двухпроходное отсечение,
//!   `draw_indirect`/`dispatch_workgroups_indirect` без обязательного readback и обратная связь стриминга.
//! - 100% hardware Vulkan and Mesa Lavapipe CPU Vulkan parity.

pub mod cluster_cull;
pub mod csm;
pub mod ddgi;
pub mod gpu_driven;
pub mod error;
pub mod gpu_types;
pub mod graph;
pub mod image_metrics;
pub mod meshlet;
pub mod renderer;
pub mod virtual_geometry;
pub mod visbuffer;

pub use csm::{CsmConfig, CsmResult, MAX_CSM_CASCADES, compute_csm, compute_pssm_splits};
pub use ddgi::{
    DDGI_OCT_INNER, DDGI_OCT_TILE, DDGI_TEXELS_PER_PROBE, DdgiConfig, DdgiVolume, GpuDdgiUniforms,
};
pub use error::RenderError;
pub use gpu_types::{
    DrawIndexedIndirectArgs, GpuCullUniforms, GpuHizUniforms, GpuInstance, GpuLight, GpuMaterial,
    GpuMeshMeta, GpuResolveParams, GpuSceneUniforms, GpuShadowPassUniforms,
};
pub use graph::{PassKind, RenderGraph, RenderGraphSummary, RenderPassNode};
pub use image_metrics::{
    ImageDiffMetrics, ImageTolerances, compare_rgba8, decode_png_rgba, encode_png_rgba,
    fnv1a64_hex,
};
pub use meshlet::{
    DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES, MeshData, Meshlet,
    MeshletBuildResult, PbrVertex, PrimitiveMesh, build_meshlets, build_primitive,
    is_meshlet_backface_culled, is_meshlet_frustum_visible, unit_capsule, unit_cube,
    unit_cylinder, unit_plane, unit_sphere,
};
pub use renderer::{
    CameraSpec, GeraRenderOptions, GeraRenderer, RenderInstance, RenderLight, RenderMaterial,
    RenderSceneInput, RenderStats, RenderedTarget,
};
pub use visbuffer::{
    VisBufferMode, VisBufferOptions, VisBufferRenderedTarget, VisBufferStats,
};
