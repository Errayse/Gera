use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::mpsc;

use gera_math::{EulerRot, Mat4, Quat, Vec3, Vec4};
use bytemuck::{Pod, Zeroable};
use gera_core::{Aabb3d, EntityId, EntitySnapshot, Transform3d, WorldSnapshot};
use gera_inspect::snapshot_matches_selector;
use gera_schema::{LightKind, Selector};
use serde::{Deserialize, Serialize};
use wgpu::util::DeviceExt;

use crate::HeadlessError;
use crate::mesh::{Vertex, build_entity_mesh};

const SHADER_WGSL: &str = include_str!("shader.wgsl");

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LightUniform {
    pos_or_dir: [f32; 4],
    color_intensity: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct SceneUniforms {
    view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    light_count: [u32; 4],
    lights: [LightUniform; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct ModelUniforms {
    model: [[f32; 4]; 4],
    normal_mat: [[f32; 4]; 4],
    base_color: [f32; 4],
    emissive_roughness: [f32; 4],
    metallic_pad: [f32; 4],
}

/// Camera layout for offscreen rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RenderView {
    /// Single view using a named scene camera, the active scene camera, or auto-framed iso camera.
    Single { camera: Option<String> },
    /// 4-view studio contact sheet (2x2: Front / Right / Top / Iso).
    Quad,
}

/// Options controlling `HeadlessRenderer::render_snapshot`.
#[derive(Debug, Clone)]
pub struct RenderOptions {
    pub view: RenderView,
    pub width: u32,
    pub height: u32,
    /// Optional semantic selector to auto-frame the camera(s) around.
    pub focus: Option<String>,
    pub clear_color: [f64; 4],
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            view: RenderView::Single { camera: None },
            width: 800,
            height: 600,
            focus: None,
            clear_color: [0.08, 0.10, 0.13, 1.0],
        }
    }
}

/// Screen-space 2D bounding box of a visible entity inside a rendered panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisibleEntityBox {
    pub id: EntityId,
    pub name: String,
    /// `[x_min, y_min, x_max, y_max]` in pixel coordinates of the output image.
    pub screen_bbox: [f32; 4],
    /// Normalized clip-space depth of entity AABB center in `[0.0, 1.0]`.
    pub center_depth: f32,
}

/// Metadata for one rendered viewport panel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelManifest {
    pub label: String,
    /// `[x, y, width, height]` in pixels.
    pub viewport: [u32; 4],
    pub camera_position: [f32; 3],
    pub camera_target: [f32; 3],
    pub fov_deg: f32,
    pub visible_entities: Vec<VisibleEntityBox>,
}

/// Structured JSON manifest describing an offscreen render.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RenderManifest {
    pub adapter_name: String,
    pub backend: String,
    pub width: u32,
    pub height: u32,
    pub view_mode: String,
    pub tick: u64,
    pub panels: Vec<PanelManifest>,
}

/// Result of an offscreen render: raw RGBA8 pixels + structured manifest.
#[derive(Debug, Clone)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub manifest: RenderManifest,
}

struct PanelSpec {
    label: String,
    viewport: [u32; 4],
    cam_pos: Vec3,
    cam_target: Vec3,
    cam_up: Vec3,
    fov_deg: f32,
}

struct GpuMesh {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    model_bind_group: wgpu::BindGroup,
}

/// Standalone offscreen `wgpu 30` renderer targeting Vulkan (including Mesa Lavapipe CPU) with 0 X11/Winit deps.
pub struct HeadlessRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    scene_bgl: wgpu::BindGroupLayout,
    model_bgl: wgpu::BindGroupLayout,
    adapter_name: String,
    backend: String,
}

impl HeadlessRenderer {
    pub fn new() -> Result<Self, HeadlessError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let adapter = pollster::block_on(async {
            let primary = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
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
        .map_err(|e| HeadlessError::AdapterNotFound(e.to_string()))?;

        let info = adapter.get_info();
        let adapter_name = info.name;
        let backend = format!("{:?}", info.backend);

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("gera-headless-device"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| HeadlessError::DeviceRequest(e.to_string()))?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-headless-shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
        });

        let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-scene-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let model_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-model-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-headless-pipeline-layout"),
            bind_group_layouts: &[Some(&scene_bgl), Some(&model_bgl)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gera-headless-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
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
                    ],
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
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

        Ok(Self {
            device,
            queue,
            pipeline,
            scene_bgl,
            model_bgl,
            adapter_name,
            backend,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn backend(&self) -> &str {
        &self.backend
    }

    /// Render a `WorldSnapshot` offscreen into an RGBA8 pixel buffer and `RenderManifest`.
    pub fn render_snapshot(
        &self,
        snapshot: &WorldSnapshot,
        options: &RenderOptions,
    ) -> Result<RenderedFrame, HeadlessError> {
        let width = options.width.max(16);
        let height = options.height.max(16);

        let focus_aabb = compute_focus_aabb(snapshot, options.focus.as_deref())?;
        let panels = build_panels(snapshot, options, width, height, &focus_aabb)?;
        let lights = build_lights(snapshot);
        let gpu_meshes = self.upload_meshes(&snapshot.entities);

        let color_tex = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("gera-headless-color"),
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
            label: Some("gera-headless-depth"),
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

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("gera-headless-encoder"),
            });

        // Initial clear pass for the whole color texture
        {
            let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("gera-headless-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: options.clear_color[0],
                            g: options.clear_color[1],
                            b: options.clear_color[2],
                            a: options.clear_color[3],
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
        }

        let mut panel_manifests = Vec::with_capacity(panels.len());

        for panel in &panels {
            let [vx, vy, vw, vh] = panel.viewport;
            let aspect = (vw as f32 / vh.max(1) as f32).max(0.01);
            let view = look_at_rh_mat4(panel.cam_pos, panel.cam_target, panel.cam_up);
            let proj = perspective_rh_mat4(panel.fov_deg.to_radians(), aspect, 0.05, 500.0);
            let view_proj = proj * view;

            let scene_u = SceneUniforms {
                view_proj: view_proj.to_cols_array_2d(),
                camera_pos: [panel.cam_pos.x, panel.cam_pos.y, panel.cam_pos.z, 1.0],
                light_count: [lights.0, 0, 0, 0],
                lights: lights.1,
            };

            let scene_buf = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gera-scene-uniforms"),
                    contents: bytemuck::bytes_of(&scene_u),
                    usage: wgpu::BufferUsages::UNIFORM,
                });

            let scene_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gera-scene-bg"),
                layout: &self.scene_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene_buf.as_entire_binding(),
                }],
            });

            {
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("gera-headless-panel-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &color_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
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

                rpass.set_viewport(vx as f32, vy as f32, vw as f32, vh as f32, 0.0, 1.0);
                rpass.set_scissor_rect(vx, vy, vw, vh);
                rpass.set_pipeline(&self.pipeline);
                rpass.set_bind_group(0, &scene_bg, &[]);

                for mesh in &gpu_meshes {
                    rpass.set_bind_group(1, &mesh.model_bind_group, &[]);
                    rpass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
                    rpass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                    rpass.draw_indexed(0..mesh.index_count, 0, 0..1);
                }
            }

            let visible_entities =
                compute_visible_entities(&snapshot.entities, view_proj, panel.viewport);

            panel_manifests.push(PanelManifest {
                label: panel.label.clone(),
                viewport: panel.viewport,
                camera_position: panel.cam_pos.to_array(),
                camera_target: panel.cam_target.to_array(),
                fov_deg: panel.fov_deg,
                visible_entities,
            });
        }

        // Read back RGBA8 pixels via aligned staging buffer
        let unpadded_bytes_per_row = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded_bytes_per_row.div_ceil(align) * align;
        let buffer_size = u64::from(padded_bytes_per_row) * u64::from(height);

        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-headless-staging"),
            size: buffer_size,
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
                    bytes_per_row: Some(padded_bytes_per_row),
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
            .map_err(|e| HeadlessError::Readback(e.to_string()))?
            .map_err(|e| HeadlessError::Readback(e.to_string()))?;

        let mapped = slice.get_mapped_range().map_err(|e| HeadlessError::Readback(e.to_string()))?;
        let mut rgba = vec![0u8; (unpadded_bytes_per_row * height) as usize];
        for row in 0..height as usize {
            let src_start = row * padded_bytes_per_row as usize;
            let dst_start = row * unpadded_bytes_per_row as usize;
            rgba[dst_start..dst_start + unpadded_bytes_per_row as usize]
                .copy_from_slice(&mapped[src_start..src_start + unpadded_bytes_per_row as usize]);
        }
        drop(mapped);
        staging.unmap();

        if matches!(options.view, RenderView::Quad) {
            draw_quad_dividers(&mut rgba, width, height);
        }

        let view_mode = match &options.view {
            RenderView::Single { .. } => "single".to_owned(),
            RenderView::Quad => "quad".to_owned(),
        };

        Ok(RenderedFrame {
            width,
            height,
            rgba,
            manifest: RenderManifest {
                adapter_name: self.adapter_name.clone(),
                backend: self.backend.clone(),
                width,
                height,
                view_mode,
                tick: snapshot.clock.tick,
                panels: panel_manifests,
            },
        })
    }

    fn upload_meshes(&self, entities: &[EntitySnapshot]) -> Vec<GpuMesh> {
        let mut out = Vec::with_capacity(entities.len());
        for (idx, entity) in entities.iter().enumerate() {
            let mesh_data = build_entity_mesh(entity.mesh.as_ref(), &entity.local_aabb);
            if mesh_data.indices.is_empty() {
                continue;
            }

            let model_mat = transform_to_mat4(&entity.transform);
            let normal_mat = model_mat.inverse().transpose();

            let (base_color, roughness, metallic, emissive) = match &entity.material {
                Some(mat) => (
                    mat.base_color,
                    mat.roughness,
                    mat.metallic,
                    mat.emissive.unwrap_or([0.0, 0.0, 0.0]),
                ),
                None => (default_palette_color(idx), 0.55, 0.05, [0.0, 0.0, 0.0]),
            };

            let model_u = ModelUniforms {
                model: model_mat.to_cols_array_2d(),
                normal_mat: normal_mat.to_cols_array_2d(),
                base_color,
                emissive_roughness: [emissive[0], emissive[1], emissive[2], roughness],
                metallic_pad: [metallic, 0.0, 0.0, 0.0],
            };

            let vertex_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gera-entity-vb"),
                    contents: bytemuck::cast_slice(&mesh_data.vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
            let index_buffer = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gera-entity-ib"),
                    contents: bytemuck::cast_slice(&mesh_data.indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
            let model_buf = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("gera-entity-ub"),
                    contents: bytemuck::bytes_of(&model_u),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let model_bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gera-entity-bg"),
                layout: &self.model_bgl,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: model_buf.as_entire_binding(),
                }],
            });

            out.push(GpuMesh {
                vertex_buffer,
                index_buffer,
                index_count: mesh_data.indices.len() as u32,
                model_bind_group,
            });
        }
        out
    }
}

/// Write an RGBA8 image buffer to a PNG file on disk.
pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), HeadlessError> {
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder
        .write_header()
        .map_err(|e| HeadlessError::PngEncode(e.to_string()))?;
    png_writer
        .write_image_data(rgba)
        .map_err(|e| HeadlessError::PngEncode(e.to_string()))?;
    Ok(())
}

fn transform_to_mat4(tf: &Transform3d) -> Mat4 {
    let rot = Quat::from_euler(
        EulerRot::XYZ,
        tf.rotation_deg[0].to_radians(),
        tf.rotation_deg[1].to_radians(),
        tf.rotation_deg[2].to_radians(),
    );
    Mat4::from_scale_rotation_translation(
        Vec3::from_array(tf.scale),
        rot,
        Vec3::from_array(tf.position),
    )
}

fn default_palette_color(index: usize) -> [f32; 4] {
    const PALETTE: [[f32; 4]; 6] = [
        [0.82, 0.36, 0.24, 1.0],
        [0.24, 0.68, 0.85, 1.0],
        [0.35, 0.78, 0.45, 1.0],
        [0.92, 0.74, 0.25, 1.0],
        [0.72, 0.42, 0.85, 1.0],
        [0.88, 0.52, 0.32, 1.0],
    ];
    PALETTE[index % PALETTE.len()]
}

fn compute_focus_aabb(
    snapshot: &WorldSnapshot,
    focus_selector: Option<&str>,
) -> Result<Aabb3d, HeadlessError> {
    let selected_ids = match focus_selector {
        Some(s) => {
            let sel = Selector::parse(s)?;
            Some(snapshot_matches_selector(snapshot, &sel))
        }
        None => None,
    };

    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut found = false;

    for e in &snapshot.entities {
        if let Some(ids) = &selected_ids
            && !ids.contains(&e.id)
        {
            continue;
        }
        found = true;
        for axis in 0..3 {
            min[axis] = min[axis].min(e.world_aabb.min[axis]);
            max[axis] = max[axis].max(e.world_aabb.max[axis]);
        }
    }

    if !found {
        Ok(Aabb3d::new([-2.0, 0.0, -2.0], [2.0, 2.0, 2.0]))
    } else {
        Ok(Aabb3d::new(min, max))
    }
}

fn build_panels(
    snapshot: &WorldSnapshot,
    options: &RenderOptions,
    width: u32,
    height: u32,
    focus: &Aabb3d,
) -> Result<Vec<PanelSpec>, HeadlessError> {
    let center = Vec3::from_array(focus.center());
    let size = Vec3::from_array(focus.size());
    let radius = (size.length() * 0.5).max(1.5);
    let dist = radius * 2.1;

    match &options.view {
        RenderView::Single { camera } => {
            let chosen = if let Some(name) = camera {
                let cam = snapshot
                    .cameras
                    .iter()
                    .find(|c| c.name == *name)
                    .ok_or_else(|| HeadlessError::CameraNotFound(name.clone()))?;
                Some(cam)
            } else if options.focus.is_none() {
                snapshot
                    .cameras
                    .iter()
                    .find(|c| c.active)
                    .or_else(|| snapshot.cameras.first())
            } else {
                None
            };

            let (cam_pos, cam_target, fov_deg, label) = if let Some(c) = chosen {
                (
                    Vec3::from_array(c.position),
                    Vec3::from_array(c.look_at),
                    c.fov_deg,
                    c.name.clone(),
                )
            } else {
                (
                    center + Vec3::new(dist * 0.72, dist * 0.58, dist * 0.72),
                    center,
                    50.0,
                    "auto_iso".to_owned(),
                )
            };

            Ok(vec![PanelSpec {
                label,
                viewport: [0, 0, width, height],
                cam_pos,
                cam_target,
                cam_up: Vec3::Y,
                fov_deg,
            }])
        }
        RenderView::Quad => {
            let hw = width / 2;
            let hh = height / 2;
            let rw = width - hw;
            let bh = height - hh;

            Ok(vec![
                PanelSpec {
                    label: "front".to_owned(),
                    viewport: [0, 0, hw, hh],
                    cam_pos: center + Vec3::new(0.0, size.y * 0.15, dist),
                    cam_target: center,
                    cam_up: Vec3::Y,
                    fov_deg: 50.0,
                },
                PanelSpec {
                    label: "right".to_owned(),
                    viewport: [hw, 0, rw, hh],
                    cam_pos: center + Vec3::new(dist, size.y * 0.15, 0.0),
                    cam_target: center,
                    cam_up: Vec3::Y,
                    fov_deg: 50.0,
                },
                PanelSpec {
                    label: "top".to_owned(),
                    viewport: [0, hh, hw, bh],
                    cam_pos: center + Vec3::new(0.0, dist * 1.15, 0.001),
                    cam_target: center,
                    cam_up: Vec3::NEG_Z,
                    fov_deg: 50.0,
                },
                PanelSpec {
                    label: "iso".to_owned(),
                    viewport: [hw, hh, rw, bh],
                    cam_pos: center + Vec3::new(dist * 0.72, dist * 0.58, dist * 0.72),
                    cam_target: center,
                    cam_up: Vec3::Y,
                    fov_deg: 50.0,
                },
            ])
        }
    }
}

fn build_lights(snapshot: &WorldSnapshot) -> (u32, [LightUniform; 4]) {
    let mut arr = [LightUniform::zeroed(); 4];
    let mut count = 0usize;

    for light in snapshot.lights.iter().take(4) {
        let (pos_or_dir, norm_intensity) = match light.kind {
            LightKind::Directional => {
                let d = light.direction.unwrap_or([-0.4, -1.0, -0.3]);
                // Normalize Bevy-style lux (e.g. 12000) to ~1.5 linear radiance
                let intensity = if light.intensity > 50.0 {
                    (light.intensity / 8000.0).clamp(0.4, 3.0)
                } else {
                    light.intensity.clamp(0.1, 5.0)
                };
                ([d[0], d[1], d[2], 0.0], intensity)
            }
            LightKind::Point | LightKind::Spot => {
                let p = light.position.unwrap_or([0.0, 5.0, 0.0]);
                let intensity = if light.intensity > 50.0 {
                    (light.intensity / 500.0).clamp(0.5, 5.0)
                } else {
                    light.intensity.clamp(0.1, 5.0)
                };
                ([p[0], p[1], p[2], 1.0], intensity)
            }
        };

        arr[count] = LightUniform {
            pos_or_dir,
            color_intensity: [light.color[0], light.color[1], light.color[2], norm_intensity],
        };
        count += 1;
    }

    if count == 0 {
        arr[0] = LightUniform {
            pos_or_dir: [-0.4, -1.0, -0.3, 0.0],
            color_intensity: [1.0, 0.98, 0.94, 1.4],
        };
        count = 1;
    }

    (count as u32, arr)
}

fn compute_visible_entities(
    entities: &[EntitySnapshot],
    view_proj: Mat4,
    viewport: [u32; 4],
) -> Vec<VisibleEntityBox> {
    let [vx, vy, vw, vh] = viewport;
    let vx_f = vx as f32;
    let vy_f = vy as f32;
    let vw_f = vw as f32;
    let vh_f = vh as f32;

    let mut visible = Vec::new();
    for e in entities {
        let aabb = &e.world_aabb;
        let xs = [aabb.min[0], aabb.max[0]];
        let ys = [aabb.min[1], aabb.max[1]];
        let zs = [aabb.min[2], aabb.max[2]];

        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        let mut any_in_front = false;

        for &x in &xs {
            for &y in &ys {
                for &z in &zs {
                    let clip = view_proj * Vec4::new(x, y, z, 1.0);
                    if clip.w > 1e-4 {
                        any_in_front = true;
                        let ndc = clip.truncate() / clip.w;
                        let sx = vx_f + (ndc.x * 0.5 + 0.5) * vw_f;
                        let sy = vy_f + (0.5 - ndc.y * 0.5) * vh_f;
                        min_x = min_x.min(sx);
                        min_y = min_y.min(sy);
                        max_x = max_x.max(sx);
                        max_y = max_y.max(sy);
                    }
                }
            }
        }

        if !any_in_front {
            continue;
        }

        // Frustum intersection check against viewport rectangle
        if max_x < vx_f || min_x > vx_f + vw_f || max_y < vy_f || min_y > vy_f + vh_f {
            continue;
        }

        let c = aabb.center();
        let center_clip = view_proj * Vec4::new(c[0], c[1], c[2], 1.0);
        let center_depth = if center_clip.w > 1e-4 {
            (center_clip.z / center_clip.w).clamp(0.0, 1.0)
        } else {
            0.0
        };

        visible.push(VisibleEntityBox {
            id: e.id,
            name: e.name.clone(),
            screen_bbox: [
                min_x.clamp(vx_f, vx_f + vw_f),
                min_y.clamp(vy_f, vy_f + vh_f),
                max_x.clamp(vx_f, vx_f + vw_f),
                max_y.clamp(vy_f, vy_f + vh_f),
            ],
            center_depth,
        });
    }

    visible
}

fn draw_quad_dividers(rgba: &mut [u8], width: u32, height: u32) {
    let mid_x = width / 2;
    let mid_y = height / 2;
    let divider_color = [48u8, 56, 68, 255];

    for y in 0..height {
        for dx in 0..2u32 {
            let x = mid_x.saturating_sub(1) + dx;
            if x < width {
                let idx = ((y * width + x) * 4) as usize;
                if idx + 4 <= rgba.len() {
                    rgba[idx..idx + 4].copy_from_slice(&divider_color);
                }
            }
        }
    }

    for x in 0..width {
        for dy in 0..2u32 {
            let y = mid_y.saturating_sub(1) + dy;
            if y < height {
                let idx = ((y * width + x) * 4) as usize;
                if idx + 4 <= rgba.len() {
                    rgba[idx..idx + 4].copy_from_slice(&divider_color);
                }
            }
        }
    }
}

fn look_at_rh_mat4(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize_or_zero();
    let s = f.cross(up).normalize_or_zero();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

fn perspective_rh_mat4(fov_y_radians: f32, aspect_ratio: f32, z_near: f32, z_far: f32) -> Mat4 {
    let f = 1.0 / (0.5 * fov_y_radians).tan();
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(f / aspect_ratio, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}
