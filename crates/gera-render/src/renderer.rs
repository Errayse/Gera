use std::sync::{Mutex, mpsc};

/// Serializes Vulkan/Lavapipe device & shader JIT initialization across threads in the same process.
static DEVICE_INIT_LOCK: Mutex<()> = Mutex::new(());
use std::time::Instant;

use bytemuck::Zeroable;
use gera_math::{Frustum, Mat4, Vec3};
use serde::{Deserialize, Serialize};
use wgpu::util::DeviceExt;

use crate::csm::{CsmConfig, compute_csm, look_at_rh_mat4, perspective_rh_z01};
use crate::error::RenderError;
use crate::gpu_types::{
    DrawIndexedIndirectArgs, GpuCullUniforms, GpuHizUniforms, GpuInstance, GpuLight, GpuMaterial,
    GpuMeshMeta, GpuSceneUniforms, GpuShadowPassUniforms,
};
use crate::graph::{RenderGraph, RenderGraphSummary};
use crate::meshlet::{
    DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES, MeshData, PbrVertex,
    PrimitiveMesh, build_meshlets, build_primitive,
};

const CULL_WGSL: &str = include_str!("shaders/cull.wgsl");
const HIZ_WGSL: &str = include_str!("shaders/hiz.wgsl");
const SHADOW_WGSL: &str = include_str!("shaders/shadow.wgsl");
const PBR_WGSL: &str = include_str!("shaders/pbr.wgsl");

/// Camera definition for a rendered frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraSpec {
    pub position: Vec3,
    pub target: Vec3,
    pub up: Vec3,
    pub fov_deg: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for CameraSpec {
    fn default() -> Self {
        Self {
            position: Vec3::new(0.0, 6.0, 14.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
            fov_deg: 50.0,
            near: 0.05,
            far: 500.0,
        }
    }
}

/// CPU-side PBR material input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderMaterial {
    pub base_color: [f32; 4],
    pub emissive: [f32; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub ao: f32,
    pub normal_strength: f32,
}

impl Default for RenderMaterial {
    fn default() -> Self {
        Self {
            base_color: [0.75, 0.78, 0.82, 1.0],
            emissive: [0.0, 0.0, 0.0],
            roughness: 0.5,
            metallic: 0.0,
            ao: 1.0,
            normal_strength: 0.0,
        }
    }
}

/// CPU-side light input (directional when `pos_or_dir[3] == 0.0`, point when `1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderLight {
    pub pos_or_dir: [f32; 4],
    pub color: [f32; 3],
    pub intensity: f32,
}

/// CPU-side renderable instance referencing a `PrimitiveMesh` and a material index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderInstance {
    pub model: Mat4,
    /// Optional explicit world-space bounding sphere `[cx, cy, cz, radius]`.
    /// If `radius <= 0.0`, it is automatically derived from the primitive's bounding sphere and `model`.
    pub bounds_sphere: [f32; 4],
    pub mesh: PrimitiveMesh,
    /// Dynamic mesh id returned by GeraRenderer::register_mesh (Sculta/GLB submesh).
    /// When set, it overrides the primitive in the mesh field.
    pub mesh_id: Option<u32>,
    pub material_id: u32,
    pub entity_id: u32,
    pub flags: u32,
}

/// Complete scene input for one `GeraRenderer::render_scene` call.
#[derive(Debug, Clone)]
pub struct RenderSceneInput {
    pub instances: Vec<RenderInstance>,
    pub materials: Vec<RenderMaterial>,
    pub lights: Vec<RenderLight>,
    pub camera: CameraSpec,
    pub clear_color: [f64; 4],
}

/// Options controlling `GeraRenderer::render_scene`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeraRenderOptions {
    pub width: u32,
    pub height: u32,
    pub enable_shadows: bool,
    pub enable_frustum_culling: bool,
    pub enable_hiz: bool,
    pub shadow_map_size: u32,
    pub csm_cascades: u32,
}

impl Default for GeraRenderOptions {
    fn default() -> Self {
        Self {
            width: 800,
            height: 600,
            enable_shadows: true,
            enable_frustum_culling: true,
            enable_hiz: true,
            shadow_map_size: 512,
            csm_cascades: 3,
        }
    }
}

/// Structured GPU-driven frame telemetry serialized into manifests and benchmarks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderStats {
    pub total_instances: u32,
    pub visible_instances: u32,
    pub culled_instances: u32,
    pub indirect_draw_calls: u32,
    pub meshlet_count: u32,
    pub csm_cascades: u32,
    pub hiz_mips: u32,
    pub frame_time_ms: f64,
    pub adapter_name: String,
    pub backend: String,
    pub render_graph: RenderGraphSummary,
}

/// Output of `GeraRenderer::render_scene`: RGBA8 image + GPU telemetry.
#[derive(Debug, Clone)]
pub struct RenderedTarget {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub stats: RenderStats,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PrimitiveInfo {
    pub(crate) first_index: u32,
    pub(crate) index_count: u32,
    pub(crate) base_vertex: i32,
    pub(crate) local_bounds: [f32; 4],
    pub(crate) meshlet_count: u32,
}

/// Отметка состояния динамических мешей рендерера.
#[derive(Debug, Clone, Copy)]
pub struct DynamicMeshMark {
    meshes: usize,
    vertices: usize,
    indices: usize,
    meshlets: u32,
}

struct DynamicGpuBuffers {
    instance_buf: wgpu::Buffer,
    instance_cap: usize,
    material_buf: wgpu::Buffer,
    material_cap: usize,
    visible_indices_buf: wgpu::Buffer,
    visible_cap: usize,
    indirect_buf: wgpu::Buffer,
    indirect_readback_buf: wgpu::Buffer,
    mesh_meta_buf: wgpu::Buffer,
    mesh_cap: usize,
}

/// GPU-driven AAA renderer over `wgpu 30` (hardware Vulkan & headless Lavapipe parity).
pub struct GeraRenderer {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) adapter_name: String,
    pub(crate) backend: String,

    pub(crate) mega_vertex_buf: wgpu::Buffer,
    pub(crate) mega_index_buf: wgpu::Buffer,
    pub(crate) primitives: Vec<PrimitiveInfo>,
    cpu_vertices: Vec<PbrVertex>,
    cpu_indices: Vec<u32>,
    pub(crate) total_meshlets: u32,

    cull_pipeline: wgpu::ComputePipeline,
    cull_bgl: wgpu::BindGroupLayout,
    hiz_copy_pipeline: wgpu::ComputePipeline,
    hiz_copy_bgl: wgpu::BindGroupLayout,
    hiz_down_pipeline: wgpu::ComputePipeline,
    hiz_down_bgl: wgpu::BindGroupLayout,
    pub(crate) shadow_pipeline: wgpu::RenderPipeline,
    pub(crate) shadow_bgl: wgpu::BindGroupLayout,
    pbr_pipeline: wgpu::RenderPipeline,
    pbr_bgl: wgpu::BindGroupLayout,
    pub(crate) shadow_sampler: wgpu::Sampler,
    pub(crate) vis_pipelines: crate::visbuffer::VisBufferPipelines,

    buffers: DynamicGpuBuffers,
}

impl GeraRenderer {
    /// Initialize the GPU-driven renderer, preferring hardware Vulkan with Lavapipe fallback.
    pub fn new() -> Result<Self, RenderError> {
        let _init_guard = DEVICE_INIT_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let adapter = pollster::block_on(async {
            let primary = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: None,
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await;
            match primary {
                Ok(a) => Ok(a),
                Err(_) => {
                    instance
                        .request_adapter(&wgpu::RequestAdapterOptions {
                            power_preference: wgpu::PowerPreference::LowPower,
                            compatible_surface: None,
                            force_fallback_adapter: true,
                            apply_limit_buckets: false,
                        })
                        .await
                }
            }
        })
        .map_err(|e| RenderError::AdapterNotFound(e.to_string()))?;

        let info = adapter.get_info();
        let adapter_name = info.name;
        let backend = format!("{:?}", info.backend);

        let limits = wgpu::Limits::default().using_resolution(adapter.limits());
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("gera-render-device"),
            required_features: adapter.features() & wgpu::Features::INDIRECT_FIRST_INSTANCE,
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| RenderError::DeviceRequest(e.to_string()))?;

        // Build unified mega-buffer of all 5 procedural primitives + meshlet cluster metadata.
        let mut mega_verts: Vec<PbrVertex> = Vec::new();
        let mut mega_indices: Vec<u32> = Vec::new();
        let mut primitives = vec![
            PrimitiveInfo {
                first_index: 0,
                index_count: 0,
                base_vertex: 0,
                local_bounds: [0.0; 4],
                meshlet_count: 0,
            };
            PrimitiveMesh::COUNT
        ];
        let mut total_meshlets = 0u32;

        for kind in PrimitiveMesh::ALL {
            let mesh = build_primitive(kind);
            let ml = build_meshlets(
                &mesh.vertices,
                &mesh.indices,
                DEFAULT_MAX_MESHLET_VERTICES,
                DEFAULT_MAX_MESHLET_TRIANGLES,
            );
            let base_vertex = mega_verts.len() as i32;
            let first_index = mega_indices.len() as u32;
            let index_count = mesh.indices.len() as u32;
            let meshlet_count = ml.meshlets.len() as u32;
            total_meshlets += meshlet_count;

            mega_verts.extend_from_slice(&mesh.vertices);
            mega_indices.extend_from_slice(&mesh.indices);
            primitives[kind.as_usize()] = PrimitiveInfo {
                first_index,
                index_count,
                base_vertex,
                local_bounds: mesh.bounding_sphere,
                meshlet_count,
            };
        }

        let mega_vertex_buf = create_mega_buffer(
            &device,
            "gera-mega-vb",
            bytemuck::cast_slice(&mega_verts),
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
        );
        let mega_index_buf = create_mega_buffer(
            &device,
            "gera-mega-ib",
            bytemuck::cast_slice(&mega_indices),
            wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE,
        );

        // Compile WGSL shader modules
        let cull_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-cull-wgsl"),
            source: wgpu::ShaderSource::Wgsl(CULL_WGSL.into()),
        });
        let hiz_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-hiz-wgsl"),
            source: wgpu::ShaderSource::Wgsl(HIZ_WGSL.into()),
        });
        let shadow_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-shadow-wgsl"),
            source: wgpu::ShaderSource::Wgsl(SHADOW_WGSL.into()),
        });
        let pbr_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-pbr-wgsl"),
            source: wgpu::ShaderSource::Wgsl(PBR_WGSL.into()),
        });

        // 1. Cull compute pipeline
        let cull_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-cull-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::COMPUTE),
                storage_entry(1, wgpu::ShaderStages::COMPUTE, true),
                storage_entry(2, wgpu::ShaderStages::COMPUTE, true),
                storage_entry(3, wgpu::ShaderStages::COMPUTE, false),
                storage_entry(4, wgpu::ShaderStages::COMPUTE, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let cull_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-cull-pl"),
            bind_group_layouts: &[Some(&cull_bgl)],
            immediate_size: 0,
        });
        let cull_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gera-cull-pipeline"),
            layout: Some(&cull_pl),
            module: &cull_shader,
            entry_point: Some("cs_cull"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        // 2. Hi-Z pipelines (depth copy to mip 0 + 2x2 max downsample)
        let hiz_copy_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-hiz-copy-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::COMPUTE),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let hiz_copy_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-hiz-copy-pl"),
            bind_group_layouts: &[Some(&hiz_copy_bgl)],
            immediate_size: 0,
        });
        let hiz_copy_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gera-hiz-copy-pipeline"),
            layout: Some(&hiz_copy_pl),
            module: &hiz_shader,
            entry_point: Some("cs_copy_depth"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let hiz_down_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-hiz-down-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::COMPUTE),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::R32Float,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let hiz_down_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-hiz-down-pl"),
            bind_group_layouts: &[Some(&hiz_down_bgl)],
            immediate_size: 0,
        });
        let hiz_down_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gera-hiz-down-pipeline"),
            layout: Some(&hiz_down_pl),
            module: &hiz_shader,
            entry_point: Some("cs_downsample"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        // Vertex layout shared by Shadow and PBR passes
        let vertex_attributes = [
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 32,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32x4,
            },
        ];

        // 3. CSM Shadow pipeline
        let shadow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-shadow-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX),
                storage_entry(1, wgpu::ShaderStages::VERTEX, true),
            ],
        });
        let shadow_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-shadow-pl"),
            bind_group_layouts: &[Some(&shadow_bgl)],
            immediate_size: 0,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gera-shadow-pipeline"),
            layout: Some(&shadow_pl),
            vertex: wgpu::VertexState {
                module: &shadow_shader,
                entry_point: Some("vs_shadow"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<PbrVertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attributes,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 2.0,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        // 4. Main Cook-Torrance PBR Indirect pipeline
        let pbr_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-pbr-bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT),
                storage_entry(1, wgpu::ShaderStages::VERTEX, true),
                storage_entry(2, wgpu::ShaderStages::FRAGMENT, true),
                storage_entry(3, wgpu::ShaderStages::VERTEX, true),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let pbr_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-pbr-pl"),
            bind_group_layouts: &[Some(&pbr_bgl)],
            immediate_size: 0,
        });
        let pbr_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gera-pbr-pipeline"),
            layout: Some(&pbr_pl),
            vertex: wgpu::VertexState {
                module: &pbr_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<PbrVertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attributes,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &pbr_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("gera-shadow-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        let buffers = DynamicGpuBuffers::new(&device, 1024, 256);

        let vis_pipelines = crate::visbuffer::VisBufferPipelines::new(&device);
        Ok(Self {
            device,
            queue,
            adapter_name,
            backend,
            mega_vertex_buf,
            mega_index_buf,
            primitives,
            cpu_vertices: mega_verts,
            cpu_indices: mega_indices,
            total_meshlets,
            cull_pipeline,
            cull_bgl,
            hiz_copy_pipeline,
            hiz_copy_bgl,
            hiz_down_pipeline,
            hiz_down_bgl,
            shadow_pipeline,
            shadow_bgl,
            pbr_pipeline,
            pbr_bgl,
            shadow_sampler,
            vis_pipelines,
            buffers,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn backend(&self) -> &str {
        &self.backend
    }

    pub fn total_meshlets(&self) -> u32 {
        self.total_meshlets
    }

    /// Number of mesh slots (built-in primitives + registered dynamic meshes).
    pub fn mesh_count(&self) -> u32 {
        self.primitives.len() as u32
    }

    /// Number of registered dynamic (Sculta/GLB) meshes.
    pub fn dynamic_mesh_count(&self) -> u32 {
        self.primitives.len().saturating_sub(PrimitiveMesh::COUNT) as u32
    }

    /// Meshlet count of a mesh slot.
    pub fn mesh_meshlet_count(&self, mesh_id: u32) -> Option<u32> {
        self.primitives
            .get(mesh_id as usize)
            .map(|p| p.meshlet_count)
    }

    /// Append an arbitrary indexed triangle mesh (e.g. decoded from a Sculta GLB) to the
    /// mega-buffers, splitting it into 64v/126t meshlets. Returns its dynamic mesh id.
    pub fn register_mesh(&mut self, mesh: &MeshData) -> u32 {
        let ml = build_meshlets(
            &mesh.vertices,
            &mesh.indices,
            DEFAULT_MAX_MESHLET_VERTICES,
            DEFAULT_MAX_MESHLET_TRIANGLES,
        );
        let base_vertex = self.cpu_vertices.len() as i32;
        let first_index = self.cpu_indices.len() as u32;
        self.cpu_vertices.extend_from_slice(&mesh.vertices);
        let max_index = mesh.vertices.len().saturating_sub(1) as u32;
        self.cpu_indices
            .extend(mesh.indices.iter().map(|&i| i.min(max_index)));
        let meshlet_count = ml.meshlets.len() as u32;
        self.total_meshlets += meshlet_count;
        self.primitives.push(PrimitiveInfo {
            first_index,
            index_count: mesh.indices.len() as u32,
            base_vertex,
            local_bounds: mesh.bounding_sphere,
            meshlet_count,
        });
        let vert_bytes: &[u8] = bytemuck::cast_slice(&self.cpu_vertices);
        let idx_bytes: &[u8] = bytemuck::cast_slice(&self.cpu_indices);
        if vert_bytes.len() as u64 > self.mega_vertex_buf.size() {
            self.mega_vertex_buf = create_mega_buffer(
                &self.device,
                "gera-mega-vb",
                vert_bytes,
                wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::STORAGE,
            );
        } else {
            self.queue
                .write_buffer(&self.mega_vertex_buf, 0, vert_bytes);
        }
        if idx_bytes.len() as u64 > self.mega_index_buf.size() {
            self.mega_index_buf = create_mega_buffer(
                &self.device,
                "gera-mega-ib",
                idx_bytes,
                wgpu::BufferUsages::INDEX | wgpu::BufferUsages::STORAGE,
            );
        } else {
            self.queue.write_buffer(&self.mega_index_buf, 0, idx_bytes);
        }
        (self.primitives.len() - 1) as u32
    }

    /// Запомнить границу динамических мешей для временной загрузки.
    pub fn dynamic_mesh_mark(&self) -> DynamicMeshMark {
        DynamicMeshMark {
            meshes: self.primitives.len(),
            vertices: self.cpu_vertices.len(),
            indices: self.cpu_indices.len(),
            meshlets: self.total_meshlets,
        }
    }

    /// Удалить динамические меши, зарегистрированные после отметки.
    pub fn restore_dynamic_meshes(&mut self, mark: DynamicMeshMark) {
        if mark.meshes >= PrimitiveMesh::COUNT
            && mark.meshes <= self.primitives.len()
            && mark.vertices <= self.cpu_vertices.len()
            && mark.indices <= self.cpu_indices.len()
        {
            self.primitives.truncate(mark.meshes);
            self.cpu_vertices.truncate(mark.vertices);
            self.cpu_indices.truncate(mark.indices);
            self.total_meshlets = mark.meshlets;
        }
    }

    pub fn primitive_meshlet_count(&self, kind: PrimitiveMesh) -> u32 {
        self.primitives[kind.as_usize()].meshlet_count
    }

    /// Execute a full GPU-driven AAA frame (CSM shadows + compute culling + indirect PBR + Hi-Z pyramid)
    /// and read back the RGBA8 image plus exact `RenderStats`.
    pub fn render_scene(
        &mut self,
        scene: &RenderSceneInput,
        options: &GeraRenderOptions,
    ) -> Result<RenderedTarget, RenderError> {
        let t_start = Instant::now();
        if options.width < 16 || options.height < 16 {
            return Err(RenderError::InvalidDimensions {
                width: options.width,
                height: options.height,
            });
        }
        let width = options.width;
        let height = options.height;
        let csm_cascades = if options.enable_shadows {
            options.csm_cascades.clamp(1, 3)
        } else {
            0
        };
        let shadow_map_size = options.shadow_map_size.clamp(64, 2048);

        let graph_summary = RenderGraph::standard_aaa_graph(
            options.enable_shadows,
            options.enable_frustum_culling,
            options.enable_hiz,
        )
        .compile()?;

        // 1. Counting-sort instances by mesh_id so each mesh gets a contiguous, disjoint slice.
        let total_instances = scene.instances.len();
        let mesh_slots = self.primitives.len();
        let slot_of = |inst: &RenderInstance| -> usize {
            match inst.mesh_id {
                Some(id) if (id as usize) < mesh_slots => id as usize,
                _ => inst.mesh.as_usize(),
            }
        };
        let mut counts = vec![0u32; mesh_slots];
        for inst in &scene.instances {
            counts[slot_of(inst)] += 1;
        }
        let mut offsets = vec![0u32; mesh_slots];
        let mut running = 0u32;
        for m in 0..mesh_slots {
            offsets[m] = running;
            running += counts[m];
        }

        let mut cursors = offsets.clone();
        let mut gpu_instances = vec![GpuInstance::zeroed(); total_instances.max(1)];
        let mat_count = scene.materials.len().max(1) as u32;

        for inst in &scene.instances {
            let mesh_idx = slot_of(inst);
            let slot = cursors[mesh_idx] as usize;
            cursors[mesh_idx] += 1;

            let normal_mat = inst.model.inverse().transpose();
            let bounds_sphere = if inst.bounds_sphere[3] > 0.0 {
                inst.bounds_sphere
            } else {
                transform_bounding_sphere(self.primitives[mesh_idx].local_bounds, inst.model)
            };

            gpu_instances[slot] = GpuInstance {
                model: inst.model.to_cols_array_2d(),
                normal_mat: normal_mat.to_cols_array_2d(),
                bounds_sphere,
                material_id: inst.material_id.min(mat_count - 1),
                mesh_id: mesh_idx as u32,
                flags: inst.flags,
                entity_id: inst.entity_id,
            };
        }

        let mut gpu_materials = Vec::with_capacity(scene.materials.len().max(1));
        if scene.materials.is_empty() {
            let d = RenderMaterial::default();
            gpu_materials.push(pack_material(&d));
        } else {
            for m in &scene.materials {
                gpu_materials.push(pack_material(m));
            }
        }

        let mut mesh_meta = vec![GpuMeshMeta::zeroed(); mesh_slots];
        let mut init_indirect = vec![DrawIndexedIndirectArgs::zeroed(); mesh_slots];
        let mut active_mesh_count = 0u32;
        for m in 0..mesh_slots {
            let p = self.primitives[m];
            mesh_meta[m] = GpuMeshMeta {
                index_count: p.index_count,
                first_index: p.first_index,
                base_vertex: p.base_vertex,
                base_instance_offset: offsets[m],
            };
            init_indirect[m] = DrawIndexedIndirectArgs {
                index_count: p.index_count,
                instance_count: 0,
                first_index: p.first_index,
                base_vertex: p.base_vertex,
                first_instance: offsets[m],
            };
            if counts[m] > 0 {
                active_mesh_count += 1;
            }
        }

        self.buffers.ensure_capacity(
            &self.device,
            total_instances.max(1),
            gpu_materials.len().max(1),
        );
        self.buffers.ensure_mesh_capacity(&self.device, mesh_slots);

        self.queue.write_buffer(
            &self.buffers.instance_buf,
            0,
            bytemuck::cast_slice(&gpu_instances),
        );
        self.queue.write_buffer(
            &self.buffers.material_buf,
            0,
            bytemuck::cast_slice(&gpu_materials),
        );
        self.queue.write_buffer(
            &self.buffers.mesh_meta_buf,
            0,
            bytemuck::cast_slice(&mesh_meta),
        );
        self.queue.write_buffer(
            &self.buffers.indirect_buf,
            0,
            bytemuck::cast_slice(&init_indirect),
        );

        // 2. Camera, Frustum & CSM calculations
        let aspect = (width as f32 / height.max(1) as f32).max(0.01);
        let cam = scene.camera;
        let view = look_at_rh_mat4(cam.position, cam.target, cam.up);
        let proj = perspective_rh_z01(cam.fov_deg.to_radians(), aspect, cam.near, cam.far);
        let view_proj = proj * view;
        let frustum = Frustum::from_view_proj(view_proj);

        let (light_count, gpu_lights, primary_dir) = pack_lights(&scene.lights);

        let csm_cfg = CsmConfig {
            cascade_count: csm_cascades.max(1) as usize,
            lambda: 0.75,
            shadow_map_size,
            max_shadow_distance: cam.far.min(160.0),
        };
        let csm = compute_csm(
            view,
            cam.fov_deg.to_radians(),
            aspect,
            cam.near,
            cam.far,
            primary_dir,
            &csm_cfg,
        )?;

        // 3. Allocate frame textures: color, depth, shadow array (3 layers), Hi-Z pyramid
        let color_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-render-color"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let depth_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-render-depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let shadow_layers = 3u32;
        let shadow_tex_size = if options.enable_shadows {
            shadow_map_size
        } else {
            16
        };
        let shadow_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-csm-shadow-array"),
            size: wgpu::Extent3d {
                width: shadow_tex_size,
                height: shadow_tex_size,
                depth_or_array_layers: shadow_layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_array_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("gera-csm-shadow-array-view"),
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            base_array_layer: 0,
            array_layer_count: Some(shadow_layers),
            ..Default::default()
        });

        let hiz_mips = if options.enable_hiz {
            ((width.max(height) as f32).log2().floor() as u32 + 1).max(1)
        } else {
            1
        };
        let hiz_w = if options.enable_hiz { width } else { 1 };
        let hiz_h = if options.enable_hiz { height } else { 1 };
        let hiz_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-hiz-pyramid"),
            size: wgpu::Extent3d {
                width: hiz_w,
                height: hiz_h,
                depth_or_array_layers: 1,
            },
            mip_level_count: hiz_mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
            view_formats: &[],
        });
        let hiz_full_view = hiz_tex.create_view(&wgpu::TextureViewDescriptor {
            label: Some("gera-hiz-full-view"),
            base_mip_level: 0,
            mip_level_count: Some(hiz_mips),
            ..Default::default()
        });

        // 4. Encode all GPU-driven passes
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gera-render-encoder"),
            });

        // Pass A: CSM Shadow Pass (up to 3 cascades)
        if options.enable_shadows && total_instances > 0 {
            for cascade in 0..csm_cascades {
                let layer_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
                    label: Some("gera-csm-layer-view"),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: cascade,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                let shadow_u = GpuShadowPassUniforms {
                    light_view_proj: csm.light_view_proj[cascade as usize].to_cols_array_2d(),
                    cascade_info: [cascade, csm_cascades, shadow_map_size, 0],
                };
                let shadow_ub = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("gera-shadow-ub"),
                        contents: bytemuck::bytes_of(&shadow_u),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                let shadow_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gera-shadow-bg"),
                    layout: &self.shadow_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: shadow_ub.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: self.buffers.instance_buf.as_entire_binding(),
                        },
                    ],
                });

                let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("gera-shadow-pass"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &layer_view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                spass.set_pipeline(&self.shadow_pipeline);
                spass.set_bind_group(0, &shadow_bg, &[]);
                spass.set_vertex_buffer(0, self.mega_vertex_buf.slice(..));
                spass.set_index_buffer(self.mega_index_buf.slice(..), wgpu::IndexFormat::Uint32);

                for m in 0..mesh_slots {
                    if counts[m] > 0 {
                        let p = self.primitives[m];
                        spass.draw_indexed(
                            p.first_index..(p.first_index + p.index_count),
                            p.base_vertex,
                            offsets[m]..(offsets[m] + counts[m]),
                        );
                    }
                }
            }
        }

        // Pass B: GPU Compute Frustum (+ optional Hi-Z) Culling Pass
        if total_instances > 0 {
            let mut frustum_planes = [[0.0_f32; 4]; 6];
            for (i, plane) in frustum.planes.iter().enumerate() {
                frustum_planes[i] = plane.to_array();
            }
            let cull_u = GpuCullUniforms {
                frustum_planes,
                view_proj: view_proj.to_cols_array_2d(),
                camera_pos: [cam.position.x, cam.position.y, cam.position.z, 1.0],
                counts: [
                    total_instances as u32,
                    mesh_slots as u32,
                    u32::from(options.enable_frustum_culling),
                    u32::from(options.enable_hiz),
                ],
                // hiz_valid = 0.0 on single-shot deterministic frame (Hi-Z pyramid is built after Main PBR)
                hiz_params: [hiz_w as f32, hiz_h as f32, hiz_mips as f32, 0.0],
            };
            let cull_ub = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gera-cull-ub"),
                    contents: bytemuck::bytes_of(&cull_u),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let cull_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gera-cull-bg"),
                layout: &self.cull_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: cull_ub.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: self.buffers.instance_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: self.buffers.mesh_meta_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: self.buffers.indirect_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: self.buffers.visible_indices_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::TextureView(&hiz_full_view),
                    },
                ],
            });

            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gera-gpu-cull-pass"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&self.cull_pipeline);
            cpass.set_bind_group(0, &cull_bg, &[]);
            let groups = (total_instances as u32).div_ceil(64);
            cpass.dispatch_workgroups(groups, 1, 1);
        }

        // Pass C: Main Cook-Torrance PBR Indirect Pass
        let scene_u = GpuSceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            view: view.to_cols_array_2d(),
            camera_pos: [cam.position.x, cam.position.y, cam.position.z, 1.0],
            light_count: [
                light_count,
                u32::from(options.enable_shadows),
                csm_cascades,
                0,
            ],
            lights: gpu_lights,
            csm_matrices: [
                csm.light_view_proj[0].to_cols_array_2d(),
                csm.light_view_proj[1].to_cols_array_2d(),
                csm.light_view_proj[2].to_cols_array_2d(),
            ],
            csm_splits: csm.split_depths,
            shadow_params: [shadow_map_size as f32, 0.0015, 0.025, 1.25],
        };
        let scene_ub = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("gera-scene-ub"),
                contents: bytemuck::bytes_of(&scene_u),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let pbr_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gera-pbr-bg"),
            layout: &self.pbr_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene_ub.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.buffers.instance_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.buffers.material_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.buffers.visible_indices_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::TextureView(&shadow_array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
                },
            ],
        });

        let mut indirect_draw_calls = 0u32;
        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gera-main-pbr-indirect-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: scene.clear_color[0],
                            g: scene.clear_color[1],
                            b: scene.clear_color[2],
                            a: scene.clear_color[3],
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rpass.set_pipeline(&self.pbr_pipeline);
            rpass.set_bind_group(0, &pbr_bg, &[]);
            rpass.set_vertex_buffer(0, self.mega_vertex_buf.slice(..));
            rpass.set_index_buffer(self.mega_index_buf.slice(..), wgpu::IndexFormat::Uint32);

            let cmd_stride = std::mem::size_of::<DrawIndexedIndirectArgs>() as u64;
            for (m, &count) in counts.iter().enumerate() {
                if count > 0 {
                    rpass
                        .draw_indexed_indirect(&self.buffers.indirect_buf, (m as u64) * cmd_stride);
                    indirect_draw_calls += 1;
                }
            }
        }
        debug_assert_eq!(indirect_draw_calls, active_mesh_count);

        // Pass D: Hi-Z Pyramid Build Pass (depth -> mip 0 -> mip 1..N)
        if options.enable_hiz {
            let mip_views: Vec<wgpu::TextureView> = (0..hiz_mips)
                .map(|mip| {
                    hiz_tex.create_view(&wgpu::TextureViewDescriptor {
                        label: Some("gera-hiz-mip-view"),
                        base_mip_level: mip,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();

            // Mip 0: copy from Depth32Float
            {
                let hiz_u0 = GpuHizUniforms {
                    src_size: [width, height],
                    dst_size: [width, height],
                };
                let hiz_ub0 = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("gera-hiz-ub0"),
                        contents: bytemuck::bytes_of(&hiz_u0),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                let bg0 = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gera-hiz-copy-bg"),
                    layout: &self.hiz_copy_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: hiz_ub0.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&depth_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&mip_views[0]),
                        },
                    ],
                });
                let mut hpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("gera-hiz-copy-pass"),
                    timestamp_writes: None,
                });
                hpass.set_pipeline(&self.hiz_copy_pipeline);
                hpass.set_bind_group(0, &bg0, &[]);
                hpass.dispatch_workgroups(width.div_ceil(8), height.div_ceil(8), 1);
            }

            // Mips 1..hiz_mips: 2x2 max reduction
            let mut src_w = width;
            let mut src_h = height;
            for mip in 1..hiz_mips {
                let dst_w = (src_w / 2).max(1);
                let dst_h = (src_h / 2).max(1);
                let hiz_u = GpuHizUniforms {
                    src_size: [src_w, src_h],
                    dst_size: [dst_w, dst_h],
                };
                let hiz_ub = self
                    .device
                    .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                        label: Some("gera-hiz-ub"),
                        contents: bytemuck::bytes_of(&hiz_u),
                        usage: wgpu::BufferUsages::UNIFORM,
                    });
                let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gera-hiz-down-bg"),
                    layout: &self.hiz_down_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: hiz_ub.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::TextureView(&mip_views[mip as usize]),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                &mip_views[(mip - 1) as usize],
                            ),
                        },
                    ],
                });
                let mut hpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("gera-hiz-down-pass"),
                    timestamp_writes: None,
                });
                hpass.set_pipeline(&self.hiz_down_pipeline);
                hpass.set_bind_group(0, &bg, &[]);
                hpass.dispatch_workgroups(dst_w.div_ceil(8), dst_h.div_ceil(8), 1);

                src_w = dst_w;
                src_h = dst_h;
            }
        }

        // 5. Copy color texture and indirect counters to CPU readback buffers
        let unpadded_bpr = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let color_buf_size = u64::from(padded_bpr) * u64::from(height);

        let color_staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-color-staging"),
            size: color_buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &color_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &color_staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let indirect_bytes = (mesh_slots * std::mem::size_of::<DrawIndexedIndirectArgs>()) as u64;
        encoder.copy_buffer_to_buffer(
            &self.buffers.indirect_buf,
            0,
            &self.buffers.indirect_readback_buf,
            0,
            indirect_bytes,
        );

        self.queue.submit(Some(encoder.finish()));

        // Map both staging buffers and poll once.
        let color_slice = color_staging.slice(..);
        let indirect_slice = self.buffers.indirect_readback_buf.slice(..indirect_bytes);

        let (tx_c, rx_c) = mpsc::channel();
        let (tx_i, rx_i) = mpsc::channel();
        color_slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx_c.send(res);
        });
        indirect_slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx_i.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());

        rx_c.recv()
            .map_err(|e| RenderError::Readback(e.to_string()))?
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        rx_i.recv()
            .map_err(|e| RenderError::Readback(e.to_string()))?
            .map_err(|e| RenderError::Readback(e.to_string()))?;

        let rgba = {
            let mapped = color_slice
                .get_mapped_range()
                .map_err(|e| RenderError::Readback(e.to_string()))?;
            let mut out = vec![0u8; (width * height * 4) as usize];
            for y in 0..height as usize {
                let src_off = y * padded_bpr as usize;
                let dst_off = y * unpadded_bpr as usize;
                out[dst_off..dst_off + unpadded_bpr as usize]
                    .copy_from_slice(&mapped[src_off..src_off + unpadded_bpr as usize]);
            }
            out
        };
        color_staging.unmap();

        let visible_instances: u32 = {
            let mapped = indirect_slice
                .get_mapped_range()
                .map_err(|e| RenderError::Readback(e.to_string()))?;
            let args: &[DrawIndexedIndirectArgs] = bytemuck::cast_slice(&mapped);
            args.iter().map(|a| a.instance_count).sum()
        };
        self.buffers.indirect_readback_buf.unmap();

        let total_u32 = total_instances as u32;
        let culled_instances = total_u32.saturating_sub(visible_instances);
        let frame_time_ms = t_start.elapsed().as_secs_f64() * 1000.0;

        Ok(RenderedTarget {
            width,
            height,
            rgba,
            stats: RenderStats {
                total_instances: total_u32,
                visible_instances,
                culled_instances,
                indirect_draw_calls,
                meshlet_count: self.total_meshlets,
                csm_cascades,
                hiz_mips: if options.enable_hiz { hiz_mips } else { 0 },
                frame_time_ms,
                adapter_name: self.adapter_name.clone(),
                backend: self.backend.clone(),
                render_graph: graph_summary,
            },
        })
    }
}

impl DynamicGpuBuffers {
    fn new(device: &wgpu::Device, instance_cap: usize, material_cap: usize) -> Self {
        let instance_buf = create_storage_buf(
            device,
            "gera-instances-sb",
            instance_cap * std::mem::size_of::<GpuInstance>(),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let material_buf = create_storage_buf(
            device,
            "gera-materials-sb",
            material_cap * std::mem::size_of::<GpuMaterial>(),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let visible_indices_buf = create_storage_buf(
            device,
            "gera-visible-indices-sb",
            instance_cap * std::mem::size_of::<u32>(),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let indirect_size = PrimitiveMesh::COUNT * std::mem::size_of::<DrawIndexedIndirectArgs>();
        let indirect_buf = create_storage_buf(
            device,
            "gera-indirect-args-sb",
            indirect_size,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
        );
        let indirect_readback_buf = create_storage_buf(
            device,
            "gera-indirect-readback",
            indirect_size,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        let mesh_meta_buf = create_storage_buf(
            device,
            "gera-mesh-meta-sb",
            PrimitiveMesh::COUNT * std::mem::size_of::<GpuMeshMeta>(),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );

        Self {
            instance_buf,
            instance_cap,
            material_buf,
            material_cap,
            visible_indices_buf,
            visible_cap: instance_cap,
            indirect_buf,
            indirect_readback_buf,
            mesh_meta_buf,
            mesh_cap: PrimitiveMesh::COUNT,
        }
    }

    fn ensure_mesh_capacity(&mut self, device: &wgpu::Device, needed_meshes: usize) {
        if needed_meshes <= self.mesh_cap {
            return;
        }
        let new_cap = needed_meshes.next_power_of_two();
        let indirect_size = new_cap * std::mem::size_of::<DrawIndexedIndirectArgs>();
        self.indirect_buf = create_storage_buf(
            device,
            "gera-indirect-args-sb",
            indirect_size,
            wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
        );
        self.indirect_readback_buf = create_storage_buf(
            device,
            "gera-indirect-readback",
            indirect_size,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );
        self.mesh_meta_buf = create_storage_buf(
            device,
            "gera-mesh-meta-sb",
            new_cap * std::mem::size_of::<GpuMeshMeta>(),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        self.mesh_cap = new_cap;
    }

    fn ensure_capacity(
        &mut self,
        device: &wgpu::Device,
        needed_instances: usize,
        needed_materials: usize,
    ) {
        if needed_instances > self.instance_cap {
            let new_cap = needed_instances.next_power_of_two();
            self.instance_buf = create_storage_buf(
                device,
                "gera-instances-sb",
                new_cap * std::mem::size_of::<GpuInstance>(),
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            );
            self.instance_cap = new_cap;
        }
        if needed_instances > self.visible_cap {
            let new_cap = needed_instances.next_power_of_two();
            self.visible_indices_buf = create_storage_buf(
                device,
                "gera-visible-indices-sb",
                new_cap * std::mem::size_of::<u32>(),
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            );
            self.visible_cap = new_cap;
        }
        if needed_materials > self.material_cap {
            let new_cap = needed_materials.next_power_of_two();
            self.material_buf = create_storage_buf(
                device,
                "gera-materials-sb",
                new_cap * std::mem::size_of::<GpuMaterial>(),
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            );
            self.material_cap = new_cap;
        }
    }
}

fn create_mega_buffer(
    device: &wgpu::Device,
    label: &str,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let padded;
    let contents = if contents.len() < 4 {
        padded = vec![0u8; 4];
        &padded[..]
    } else {
        contents
    };
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some(label),
        contents,
        usage: usage | wgpu::BufferUsages::COPY_DST,
    })
}

fn create_storage_buf(
    device: &wgpu::Device,
    label: &str,
    size_bytes: usize,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: (size_bytes.max(16)) as u64,
        usage,
        mapped_at_creation: false,
    })
}

fn uniform_entry(binding: u32, visibility: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn storage_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    read_only: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn pack_material(m: &RenderMaterial) -> GpuMaterial {
    GpuMaterial {
        base_color: m.base_color,
        emissive_roughness: [
            m.emissive[0],
            m.emissive[1],
            m.emissive[2],
            m.roughness.clamp(0.04, 1.0),
        ],
        metallic_ao_normal_flags: [
            m.metallic.clamp(0.0, 1.0),
            m.ao.clamp(0.0, 1.0),
            m.normal_strength.max(0.0),
            0.0,
        ],
    }
}

fn pack_lights(lights: &[RenderLight]) -> (u32, [GpuLight; 4], Vec3) {
    let mut arr = [GpuLight::zeroed(); 4];
    let mut count = 0usize;
    let mut primary_dir = Vec3::new(-0.4, -1.0, -0.3).normalize();
    let mut found_dir = false;

    for light in lights.iter().take(4) {
        if light.pos_or_dir[3] < 0.5 && !found_dir {
            let d = Vec3::new(
                light.pos_or_dir[0],
                light.pos_or_dir[1],
                light.pos_or_dir[2],
            );
            if d.length_squared() > 1e-6 {
                primary_dir = d.normalize();
                found_dir = true;
            }
        }
        arr[count] = GpuLight {
            pos_or_dir: light.pos_or_dir,
            color_intensity: [
                light.color[0],
                light.color[1],
                light.color[2],
                light.intensity,
            ],
        };
        count += 1;
    }

    if count == 0 {
        arr[0] = GpuLight {
            pos_or_dir: [primary_dir.x, primary_dir.y, primary_dir.z, 0.0],
            color_intensity: [1.0, 0.98, 0.94, 1.6],
        };
        count = 1;
    }

    (count as u32, arr, primary_dir)
}

fn transform_bounding_sphere(local_bounds: [f32; 4], model: Mat4) -> [f32; 4] {
    let local_c = Vec3::new(local_bounds[0], local_bounds[1], local_bounds[2]);
    let world_c = model.transform_point3(local_c);
    let sx = model.x_axis.truncate().length();
    let sy = model.y_axis.truncate().length();
    let sz = model.z_axis.truncate().length();
    let max_scale = sx.max(sy).max(sz);
    [world_c.x, world_c.y, world_c.z, local_bounds[3] * max_scale]
}
