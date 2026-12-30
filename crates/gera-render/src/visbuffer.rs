//! Visibility Buffer (`R32Uint` PVP geometry pass + deferred resolve pass with DDGI).

use std::sync::mpsc;
use std::time::Instant;

use gera_math::{Frustum, Vec3};
use serde::{Deserialize, Serialize};
use wgpu::util::DeviceExt;

use crate::csm::{CsmConfig, compute_csm, look_at_rh_mat4, perspective_rh_z01};
use crate::ddgi::{DdgiConfig, DdgiVolume};
use crate::error::RenderError;
use crate::gpu_types::{
    GpuInstance, GpuLight, GpuMaterial, GpuMeshMeta, GpuResolveParams, GpuSceneUniforms,
    GpuShadowPassUniforms,
};
use crate::graph::{PassKind, RenderGraph, RenderGraphSummary, RenderPassNode};
use crate::meshlet::MeshData;
use crate::renderer::{GeraRenderOptions, GeraRenderer, RenderSceneInput};

const VISBUFFER_WGSL: &str = include_str!("shaders/visbuffer.wgsl");
const VIS_RESOLVE_WGSL: &str = include_str!("shaders/vis_resolve.wgsl");

/// Visualization / shading mode for the Visibility Buffer resolve pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisBufferMode {
    #[default]
    PbrDdgi,
    MeshletId,
    TriangleId,
    DdgiOnly,
}

impl VisBufferMode {
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::PbrDdgi => 0,
            Self::MeshletId => 1,
            Self::TriangleId => 2,
            Self::DdgiOnly => 3,
        }
    }
}

/// Options for `GeraRenderer::render_scene_visbuffer`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisBufferOptions {
    pub render: GeraRenderOptions,
    pub ddgi: DdgiConfig,
    pub mode: VisBufferMode,
}

impl Default for VisBufferOptions {
    fn default() -> Self {
        Self {
            render: GeraRenderOptions::default(),
            ddgi: DdgiConfig::default(),
            mode: VisBufferMode::PbrDdgi,
        }
    }
}

/// Structured telemetry for one Visibility Buffer + DDGI frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisBufferStats {
    pub width: u32,
    pub height: u32,
    pub total_instances: u32,
    pub visible_instances: u32,
    pub draw_calls: u32,
    pub meshlet_count: u32,
    pub ddgi_enabled: bool,
    pub ddgi_total_probes: u32,
    pub ddgi_active_probes: u32,
    pub ddgi_inactive_probes: u32,
    pub ddgi_rays_per_probe: u32,
    pub ddgi_update_ms: f64,
    pub gpu_frame_ms: f64,
    pub total_frame_ms: f64,
    pub ddgi_hash: String,
    pub mode: VisBufferMode,
    pub adapter_name: String,
    pub backend: String,
    pub render_graph: RenderGraphSummary,
}

/// Output of `GeraRenderer::render_scene_visbuffer`: RGBA8 image + VisBuffer/DDGI telemetry.
#[derive(Debug, Clone)]
pub struct VisBufferRenderedTarget {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub stats: VisBufferStats,
}

pub(crate) struct VisBufferPipelines {
    pub vis_pipeline: wgpu::RenderPipeline,
    pub vis_bgl: wgpu::BindGroupLayout,
    pub resolve_pipeline: wgpu::RenderPipeline,
    pub resolve_bgl: wgpu::BindGroupLayout,
}

impl VisBufferPipelines {
    pub fn new(device: &wgpu::Device) -> Self {
        let vis_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-visbuffer-shader"),
            source: wgpu::ShaderSource::Wgsl(VISBUFFER_WGSL.into()),
        });
        let resolve_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-vis-resolve-shader"),
            source: wgpu::ShaderSource::Wgsl(VIS_RESOLVE_WGSL.into()),
        });

        let ro_storage = |binding: u32, visibility: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let uniform = |binding: u32, visibility: wgpu::ShaderStages| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let vis_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-visbuffer-bgl"),
            entries: &[
                uniform(0, wgpu::ShaderStages::VERTEX),
                ro_storage(1, wgpu::ShaderStages::VERTEX),
                ro_storage(2, wgpu::ShaderStages::VERTEX),
                ro_storage(3, wgpu::ShaderStages::VERTEX),
                ro_storage(4, wgpu::ShaderStages::VERTEX),
                ro_storage(5, wgpu::ShaderStages::VERTEX),
            ],
        });
        let vis_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-visbuffer-pl"),
            bind_group_layouts: &[Some(&vis_bgl)],
            immediate_size: 0,
        });
        let vis_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gera-visbuffer-pipeline"),
            layout: Some(&vis_pl),
            vertex: wgpu::VertexState {
                module: &vis_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &vis_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R32Uint,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let resolve_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-vis-resolve-bgl"),
            entries: &[
                uniform(0, wgpu::ShaderStages::FRAGMENT),
                ro_storage(1, wgpu::ShaderStages::FRAGMENT),
                ro_storage(2, wgpu::ShaderStages::FRAGMENT),
                ro_storage(3, wgpu::ShaderStages::FRAGMENT),
                ro_storage(4, wgpu::ShaderStages::FRAGMENT),
                ro_storage(5, wgpu::ShaderStages::FRAGMENT),
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Uint,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                uniform(9, wgpu::ShaderStages::FRAGMENT),
                ro_storage(10, wgpu::ShaderStages::FRAGMENT),
                ro_storage(11, wgpu::ShaderStages::FRAGMENT),
                uniform(12, wgpu::ShaderStages::FRAGMENT),
            ],
        });
        let resolve_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-vis-resolve-pl"),
            bind_group_layouts: &[Some(&resolve_bgl)],
            immediate_size: 0,
        });
        let resolve_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gera-vis-resolve-pipeline"),
            layout: Some(&resolve_pl),
            vertex: wgpu::VertexState {
                module: &resolve_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &resolve_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8UnormSrgb,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            vis_pipeline,
            vis_bgl,
            resolve_pipeline,
            resolve_bgl,
        }
    }
}

impl GeraRenderer {
    /// Render a scene using the `R32Uint` Visibility Buffer + DDGI probe volume pipeline.
    pub fn render_scene_visbuffer(
        &mut self,
        scene: &RenderSceneInput,
        options: VisBufferOptions,
        dynamic_meshes: &[MeshData],
    ) -> Result<VisBufferRenderedTarget, RenderError> {
        let total_t0 = Instant::now();
        let width = options.render.width.max(1);
        let height = options.render.height.max(1);
        let shadow_size = options.render.shadow_map_size.max(64);
        let cascades = options.render.csm_cascades.clamp(1, 3);

        // 1. Build declarative RenderGraph summary for AI-agent inspection.
        let mut rg = RenderGraph::new();
        if options.ddgi.enabled {
            rg.add_pass(RenderPassNode::new(
                "ddgi_probe_update",
                PassKind::Ddgi,
                ["scene_geometry", "lights"],
                ["ddgi_irradiance", "ddgi_visibility"],
            ))?;
        }
        if options.render.enable_shadows {
            rg.add_pass(RenderPassNode::new(
                "csm_shadow_pass",
                PassKind::Shadow,
                ["instances", "mega_mesh"],
                ["csm_depth_array"],
            ))?;
        }
        rg.add_pass(RenderPassNode::new(
            "visbuffer_geometry_pass",
            PassKind::VisBuffer,
            ["instances", "visible_indices", "mega_mesh"],
            ["vis_r32uint", "main_depth"],
        ))?;
        let mut resolve_reads = vec!["vis_r32uint", "instances", "materials", "mega_mesh"];
        if options.render.enable_shadows {
            resolve_reads.push("csm_depth_array");
        }
        if options.ddgi.enabled {
            resolve_reads.push("ddgi_irradiance");
            resolve_reads.push("ddgi_visibility");
        }
        rg.add_pass(RenderPassNode::new(
            "visbuffer_resolve_pbr_ddgi",
            PassKind::VisResolve,
            resolve_reads,
            ["color_rgba8_srgb"],
        ))?;
        let graph_summary = rg.compile()?;

        // 2. Deterministic CPU DDGI probe update.
        let ddgi_t0 = Instant::now();
        let mut ddgi_vol = DdgiVolume::new(options.ddgi);
        let sky_rgb = [
            options.render.enable_shadows as u8 as f32 * 0.0 + scene.clear_color[0] as f32,
            scene.clear_color[1] as f32,
            scene.clear_color[2] as f32,
        ];
        if options.ddgi.enabled {
            ddgi_vol.update_cpu(
                &scene.instances,
                &scene.materials,
                &scene.lights,
                dynamic_meshes,
                sky_rgb,
            );
        }
        let ddgi_update_ms = ddgi_t0.elapsed().as_secs_f64() * 1000.0;

        // 3. Camera, frustum, and CSM matrices.
        let gpu_t0 = Instant::now();
        let aspect = (width as f32) / (height as f32);
        let view = look_at_rh_mat4(scene.camera.position, scene.camera.target, scene.camera.up);
        let proj = perspective_rh_z01(
            scene.camera.fov_deg.to_radians(),
            aspect,
            scene.camera.near,
            scene.camera.far,
        );
        let view_proj = proj * view;
        let frustum = Frustum::from_view_proj(view_proj);

        let sun_dir = scene
            .lights
            .iter()
            .find(|l| l.pos_or_dir[3] < 0.5)
            .map(|l| Vec3::new(l.pos_or_dir[0], l.pos_or_dir[1], l.pos_or_dir[2]).normalize_or_zero())
            .unwrap_or_else(|| Vec3::new(-0.4, -0.8, -0.35).normalize());
        let csm = compute_csm(
            view,
            scene.camera.fov_deg.to_radians(),
            aspect,
            scene.camera.near,
            scene.camera.far,
            sun_dir,
            &CsmConfig {
                cascade_count: cascades as usize,
                shadow_map_size: shadow_size,
                lambda: 0.65,
                max_shadow_distance: 80.0,
            },
        )?;

        // 4. Prepare instances, materials, and deterministic CPU frustum-culled per-mesh lists.
        let mesh_count = self.primitives.len();
        let mut gpu_instances = Vec::with_capacity(scene.instances.len().max(1));
        let mut per_mesh_visible: Vec<Vec<u32>> = vec![Vec::new(); mesh_count];

        for (i, inst) in scene.instances.iter().enumerate() {
            let mesh_id = inst
                .mesh_id
                .filter(|&id| (id as usize) < mesh_count)
                .unwrap_or(inst.mesh as u32);
            let prim = self.primitives[mesh_id as usize];
            let bounds = if inst.bounds_sphere[3] > 0.0 {
                inst.bounds_sphere
            } else {
                let s0 = inst.model.x_axis.truncate().length();
                let s1 = inst.model.y_axis.truncate().length();
                let s2 = inst.model.z_axis.truncate().length();
                let max_s = s0.max(s1).max(s2).max(1e-3);
                let c = inst.model.transform_point3(Vec3::new(
                    prim.local_bounds[0],
                    prim.local_bounds[1],
                    prim.local_bounds[2],
                ));
                [c.x, c.y, c.z, prim.local_bounds[3] * max_s]
            };

            let normal_mat = inst.model.inverse().transpose();
            gpu_instances.push(GpuInstance {
                model: inst.model.to_cols_array_2d(),
                normal_mat: normal_mat.to_cols_array_2d(),
                bounds_sphere: bounds,
                material_id: inst
                    .material_id
                    .min(scene.materials.len().saturating_sub(1) as u32),
                mesh_id,
                flags: inst.flags,
                entity_id: inst.entity_id,
            });

            let visible = !options.render.enable_frustum_culling
                || frustum.intersects_aabb(&gera_math::Aabb::from_center_half_extents(Vec3::new(bounds[0], bounds[1], bounds[2]), Vec3::splat(bounds[3])));
            if visible {
                per_mesh_visible[mesh_id as usize].push(i as u32);
            }
        }
        if gpu_instances.is_empty() {
            gpu_instances.push(bytemuck::Zeroable::zeroed());
        }

        let mut visible_indices: Vec<u32> = Vec::with_capacity(scene.instances.len().max(1));
        let mut mesh_ranges: Vec<(u32, u32, u32)> = Vec::new(); // (mesh_id, first_instance, count)
        for (m, list) in per_mesh_visible.iter().enumerate() {
            if !list.is_empty() {
                let first = visible_indices.len() as u32;
                visible_indices.extend_from_slice(list);
                mesh_ranges.push((m as u32, first, list.len() as u32));
            }
        }
        let visible_count = visible_indices.len() as u32;
        if visible_indices.is_empty() {
            visible_indices.push(0);
        }

        let mut gpu_materials: Vec<GpuMaterial> = scene
            .materials
            .iter()
            .map(|m| GpuMaterial {
                base_color: m.base_color,
                emissive_roughness: [m.emissive[0], m.emissive[1], m.emissive[2], m.roughness],
                metallic_ao_normal_flags: [m.metallic, m.ao, m.normal_strength, 0.0],
            })
            .collect();
        if gpu_materials.is_empty() {
            gpu_materials.push(GpuMaterial {
                base_color: [0.8, 0.8, 0.8, 1.0],
                emissive_roughness: [0.0, 0.0, 0.0, 0.5],
                metallic_ao_normal_flags: [0.0, 1.0, 0.0, 0.0],
            });
        }

        let mesh_metas: Vec<GpuMeshMeta> = self
            .primitives
            .iter()
            .map(|p| GpuMeshMeta {
                index_count: p.index_count,
                first_index: p.first_index,
                base_vertex: p.base_vertex,
                base_instance_offset: 0,
            })
            .collect();

        let mut gpu_lights = [bytemuck::Zeroable::zeroed(); 4];
        for (i, l) in scene.lights.iter().take(4).enumerate() {
            gpu_lights[i] = GpuLight {
                pos_or_dir: l.pos_or_dir,
                color_intensity: [l.color[0], l.color[1], l.color[2], l.intensity],
            };
        }
        let scene_uniforms = GpuSceneUniforms {
            view_proj: view_proj.to_cols_array_2d(),
            view: view.to_cols_array_2d(),
            camera_pos: [
                scene.camera.position.x,
                scene.camera.position.y,
                scene.camera.position.z,
                1.0,
            ],
            light_count: [
                scene.lights.len().min(4) as u32,
                u32::from(options.render.enable_shadows),
                cascades,
                0,
            ],
            lights: gpu_lights,
            csm_matrices: [
                csm.light_view_proj[0].to_cols_array_2d(),
                csm.light_view_proj[1].to_cols_array_2d(),
                csm.light_view_proj[2].to_cols_array_2d(),
            ],
            csm_splits: [csm.split_depths[0], csm.split_depths[1], csm.split_depths[2], 0.0],
            shadow_params: [shadow_size as f32, 0.0025, 0.03, 1.0],
        };

        // 5. Upload GPU buffers.
        let scene_ub = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-vis-scene-ub"),
            contents: bytemuck::bytes_of(&scene_uniforms),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let inst_sb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-vis-inst-sb"),
            contents: bytemuck::cast_slice(&gpu_instances),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let mat_sb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-vis-mat-sb"),
            contents: bytemuck::cast_slice(&gpu_materials),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let vis_idx_sb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-vis-idx-sb"),
            contents: bytemuck::cast_slice(&visible_indices),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let mesh_meta_sb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-vis-mesh-meta-sb"),
            contents: bytemuck::cast_slice(&mesh_metas),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let ddgi_ub = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-ddgi-ub"),
            contents: bytemuck::bytes_of(&ddgi_vol.gpu_uniforms()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let ddgi_irr_sb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-ddgi-irr-sb"),
            contents: bytemuck::cast_slice(&ddgi_vol.irradiance),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let ddgi_vis_sb = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-ddgi-vis-sb"),
            contents: bytemuck::cast_slice(&ddgi_vol.visibility),
            usage: wgpu::BufferUsages::STORAGE,
        });
        let resolve_params = GpuResolveParams {
            screen_size: [
                width as f32,
                height as f32,
                1.0 / (width as f32),
                1.0 / (height as f32),
            ],
            clear_color: [
                scene.clear_color[0] as f32,
                scene.clear_color[1] as f32,
                scene.clear_color[2] as f32,
                options.mode.as_u32() as f32,
            ],
        };
        let resolve_ub = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-vis-resolve-ub"),
            contents: bytemuck::bytes_of(&resolve_params),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        // 6. Create render targets: CSM shadow depth array, R32Uint VisBuffer, Depth32Float, Rgba8UnormSrgb color.
        let shadow_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-vis-csm"),
            size: wgpu::Extent3d {
                width: shadow_size,
                height: shadow_size,
                depth_or_array_layers: 3,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_array_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });

        let vis_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-vis-r32uint"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Uint,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let vis_view = vis_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let depth_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-vis-depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let color_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-vis-color"),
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

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gera-visbuffer-encoder"),
            });

        // Pass A: CSM Shadow Maps (reuse existing shadow_pipeline).
        if options.render.enable_shadows {
            for (c_idx, lvp) in csm.light_view_proj.iter().enumerate().take(cascades as usize) {
                let layer_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor {
                    base_array_layer: c_idx as u32,
                    array_layer_count: Some(1),
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    ..Default::default()
                });
                let su = GpuShadowPassUniforms {
                    light_view_proj: lvp.to_cols_array_2d(),
                    cascade_info: [c_idx as u32, 0, 0, 0],
                };
                let su_buf = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gera-vis-shadow-ub"),
                    contents: bytemuck::bytes_of(&su),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let s_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("gera-vis-shadow-bg"),
                    layout: &self.shadow_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: su_buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: inst_sb.as_entire_binding(),
                        },
                    ],
                });
                let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("gera-vis-shadow-pass"),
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
                spass.set_bind_group(0, &s_bg, &[]);
                spass.set_vertex_buffer(0, self.mega_vertex_buf.slice(..));
                spass.set_index_buffer(self.mega_index_buf.slice(..), wgpu::IndexFormat::Uint32);
                for (inst_i, inst) in scene.instances.iter().enumerate() {
                    let mid = inst
                        .mesh_id
                        .filter(|&id| (id as usize) < mesh_count)
                        .unwrap_or(inst.mesh as u32);
                    let p = self.primitives[mid as usize];
                    spass.draw_indexed(
                        p.first_index..(p.first_index + p.index_count),
                        p.base_vertex,
                        (inst_i as u32)..((inst_i as u32) + 1),
                    );
                }
            }
        }

        // Pass B: Visibility Buffer Geometry Pass (R32Uint PVP).
        let vis_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gera-visbuffer-bg"),
            layout: &self.vis_pipelines.vis_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene_ub.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: inst_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: vis_idx_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: mesh_meta_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.mega_vertex_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.mega_index_buf.as_entire_binding(),
                },
            ],
        });

        let mut draw_calls = 0u32;
        {
            let mut vpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gera-visbuffer-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &vis_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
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
            vpass.set_pipeline(&self.vis_pipelines.vis_pipeline);
            vpass.set_bind_group(0, &vis_bg, &[]);
            for &(mesh_id, first_inst, count) in &mesh_ranges {
                let p = self.primitives[mesh_id as usize];
                vpass.draw(0..p.index_count, first_inst..(first_inst + count));
                draw_calls += 1;
            }
        }

        // Pass C: Fullscreen Visibility Buffer Resolve + DDGI + PBR.
        let resolve_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gera-vis-resolve-bg"),
            layout: &self.vis_pipelines.resolve_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene_ub.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: inst_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: mat_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: mesh_meta_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.mega_vertex_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.mega_index_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::TextureView(&vis_view),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: wgpu::BindingResource::TextureView(&shadow_array_view),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: wgpu::BindingResource::Sampler(&self.shadow_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: ddgi_ub.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: ddgi_irr_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: ddgi_vis_sb.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: resolve_ub.as_entire_binding(),
                },
            ],
        });

        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gera-vis-resolve-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rpass.set_pipeline(&self.vis_pipelines.resolve_pipeline);
            rpass.set_bind_group(0, &resolve_bg, &[]);
            rpass.draw(0..3, 0..1);
        }

        // 7. Readback RGBA8 color target.
        let unpadded_bpr = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-vis-color-staging"),
            size: u64::from(padded_bpr) * u64::from(height),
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
                buffer: &staging,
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
        self.queue.submit(Some(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| RenderError::Readback(e.to_string()))?
            .map_err(|e| RenderError::Readback(format!("{e:?}")))?;

        let mapped = slice.get_mapped_range().map_err(|e| RenderError::Readback(format!("{e:?}")))?;
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..(height as usize) {
            let start = row * (padded_bpr as usize);
            rgba.extend_from_slice(&mapped[start..start + (unpadded_bpr as usize)]);
        }
        drop(mapped);
        staging.unmap();

        let gpu_frame_ms = gpu_t0.elapsed().as_secs_f64() * 1000.0;
        let total_frame_ms = total_t0.elapsed().as_secs_f64() * 1000.0;

        Ok(VisBufferRenderedTarget {
            width,
            height,
            rgba,
            stats: VisBufferStats {
                width,
                height,
                total_instances: scene.instances.len() as u32,
                visible_instances: visible_count,
                draw_calls,
                meshlet_count: self.total_meshlets,
                ddgi_enabled: options.ddgi.enabled,
                ddgi_total_probes: ddgi_vol.probe_count() as u32,
                ddgi_active_probes: ddgi_vol.active_probes,
                ddgi_inactive_probes: ddgi_vol.inactive_probes,
                ddgi_rays_per_probe: options.ddgi.rays_per_probe,
                ddgi_update_ms,
                gpu_frame_ms,
                total_frame_ms,
                ddgi_hash: ddgi_vol.ddgi_hash,
                mode: options.mode,
                adapter_name: self.adapter_name.clone(),
                backend: self.backend.clone(),
                render_graph: graph_summary,
            },
        })
    }
}

/// WGSL растеризации кластеров в Visibility Buffer по GPU-спискам (Этап 15).
pub const CLUSTER_RASTER_WGSL: &str = include_str!("shaders/cluster_raster.wgsl");

/// Упаковка идентификатора видимости кластера: `(кандидат + 1) << 7 | треугольник`.
pub const fn pack_cluster_vis_id(candidate: u32, triangle: u32) -> u32 {
    ((candidate + 1) << 7) | (triangle & 0x7f)
}

/// Распаковать идентификатор видимости: `None` для фона.
pub const fn unpack_cluster_vis_id(id: u32) -> Option<(u32, u32)> {
    if id == 0 {
        None
    } else {
        Some(((id >> 7) - 1, id & 0x7f))
    }
}

/// Конвейер растеризации Visibility Buffer, питаемый косвенными аргументами GPU-отсечения.
///
/// Один `draw_indirect` на проход: `vertex_count` = 128 × 3 (максимум кластера),
/// `instance_count` записывает compute-шейдер отсечения, без чтения на CPU.
pub struct ClusterVisRaster {
    pub pipeline: wgpu::RenderPipeline,
    pub layout: wgpu::BindGroupLayout,
}

impl ClusterVisRaster {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-cluster-raster-shader"),
            source: wgpu::ShaderSource::Wgsl(CLUSTER_RASTER_WGSL.into()),
        });
        let entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-cluster-raster-bgl"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                entry(1, ro),
                entry(2, ro),
                entry(3, ro),
                entry(4, ro),
                entry(5, ro),
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-cluster-raster-pl"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gera-cluster-raster-pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::R32Uint,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                front_face: wgpu::FrontFace::Ccw,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, layout }
    }

    /// Записать проход растеризации: `clear` очищает Visibility Buffer и глубину.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        bind: &wgpu::BindGroup,
        args: &wgpu::Buffer,
        args_offset: u64,
        vis_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        clear: bool,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(if clear {
                "gera-cluster-raster-early"
            } else {
                "gera-cluster-raster-late"
            }),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: vis_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if clear {
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: if clear {
                        wgpu::LoadOp::Clear(1.0)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind, &[]);
        pass.draw_indirect(args, args_offset);
    }
}
