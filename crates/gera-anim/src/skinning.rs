//! CPU reference LBS & DQS skinning and WGSL GPU compute skinning (`wgpu 30`).

use bytemuck::{Pod, Zeroable};
use gera_math::{Mat4, Quat, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::error::AnimError;
use crate::sampler::DualQuat;
use crate::skeleton::Skeleton;

/// Embedded WGSL compute skinning shader source.
pub const SKINNING_WGSL: &str = include_str!("shaders/skinning.wgsl");

/// Input vertex for skeletal skinning (64 bytes, 16-byte aligned for WGSL storage buffers).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct SkinnedVertex {
    pub position: [f32; 4],
    pub normal: [f32; 4],
    pub joints: [u32; 4],
    pub weights: [f32; 4],
}

/// Output deformed vertex (32 bytes, 16-byte aligned).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct SkinnedOutputVertex {
    pub position: [f32; 4],
    pub normal: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct SkinParams {
    vertex_count: u32,
    joint_count: u32,
    _pad0: u32,
    _pad1: u32,
}

const _: () = assert!(std::mem::size_of::<SkinnedVertex>() == 64);
const _: () = assert!(std::mem::size_of::<SkinnedOutputVertex>() == 32);
const _: () = assert!(std::mem::size_of::<SkinParams>() == 16);

/// Deterministic CPU reference Linear Blend Skinning (LBS).
pub fn skin_vertices_cpu(vertices: &[SkinnedVertex], palette: &[Mat4]) -> Vec<SkinnedOutputVertex> {
    if palette.is_empty() {
        return Vec::new();
    }
    let max_j = palette.len() - 1;
    let mut out = Vec::with_capacity(vertices.len());
    for v in vertices {
        let p = Vec4::new(v.position[0], v.position[1], v.position[2], 1.0);
        let n = Vec4::new(v.normal[0], v.normal[1], v.normal[2], 0.0);
        let mut sp = Vec4::ZERO;
        let mut sn = Vec4::ZERO;
        for k in 0..4 {
            let w = v.weights[k];
            if w > 0.0 {
                let m = palette[(v.joints[k] as usize).min(max_j)];
                sp += (m * p) * w;
                sn += (m * n) * w;
            }
        }
        let n3 = Vec3::new(sn.x, sn.y, sn.z);
        let len = n3.length();
        let final_n = if len > 1e-8 { n3 / len } else { Vec3::Y };
        out.push(SkinnedOutputVertex {
            position: [sp.x, sp.y, sp.z, 1.0],
            normal: [final_n.x, final_n.y, final_n.z, 0.0],
        });
    }
    out
}

/// Deterministic CPU Dual Quaternion Skinning (DQS) — preserves volume under large twists.
pub fn skin_vertices_dqs_cpu(
    vertices: &[SkinnedVertex],
    dq_palette: &[DualQuat],
) -> Vec<SkinnedOutputVertex> {
    if dq_palette.is_empty() {
        return Vec::new();
    }
    let max_j = dq_palette.len() - 1;
    let mut out = Vec::with_capacity(vertices.len());
    for v in vertices {
        let p = Vec3::new(v.position[0], v.position[1], v.position[2]);
        let n = Vec3::new(v.normal[0], v.normal[1], v.normal[2]);
        let mut real = Vec4::ZERO;
        let mut dual = Vec4::ZERO;
        let mut ref_real: Option<Quat> = None;

        for k in 0..4 {
            let w = v.weights[k];
            if w <= 0.0 {
                continue;
            }
            let dq = dq_palette[(v.joints[k] as usize).min(max_j)];
            let sign = if let Some(rr) = ref_real {
                if rr.dot(dq.real) < 0.0 { -1.0 } else { 1.0 }
            } else {
                ref_real = Some(dq.real);
                1.0
            };
            let sw = w * sign;
            real += Vec4::new(dq.real.x, dq.real.y, dq.real.z, dq.real.w) * sw;
            dual += Vec4::new(dq.dual.x, dq.dual.y, dq.dual.z, dq.dual.w) * sw;
        }

        let blended = DualQuat {
            real: Quat::from_xyzw(real.x, real.y, real.z, real.w),
            dual: Quat::from_xyzw(dual.x, dual.y, dual.z, dual.w),
        }
        .normalize();
        let sp = blended.transform_point(p);
        let sn = blended.transform_vector(n).normalize_or_zero();
        let final_n = if sn.length_squared() > 1e-8 { sn } else { Vec3::Y };
        out.push(SkinnedOutputVertex {
            position: [sp.x, sp.y, sp.z, 1.0],
            normal: [final_n.x, final_n.y, final_n.z, 0.0],
        });
    }
    out
}

/// Generate a deterministic procedural skinned mesh bound to `skeleton` (e.g. for benchmarks/tests).
pub fn procedural_skinned_mesh(skeleton: &Skeleton, vertex_count: usize) -> Vec<SkinnedVertex> {
    let n_joints = skeleton.joint_count().max(1);
    let mut verts = Vec::with_capacity(vertex_count);
    for i in 0..vertex_count {
        let j0 = i % n_joints;
        let parent = skeleton.parents[j0];
        let j1 = if parent >= 0 { parent as usize } else { j0 };
        let angle = (i as f32) * 0.37;
        let r = 0.08;
        let p = skeleton.bind_translations[j0] + Vec3::new(angle.cos() * r, 0.05, angle.sin() * r);
        let n = Vec3::new(angle.cos(), 0.0, angle.sin()).normalize_or_zero();
        verts.push(SkinnedVertex {
            position: [p.x, p.y, p.z, 1.0],
            normal: [n.x, n.y, n.z, 0.0],
            joints: [j0 as u32, j1 as u32, 0, 0],
            weights: [0.7, 0.3, 0.0, 0.0],
        });
    }
    verts
}

/// Headless `wgpu 30` GPU compute skinner executing `shaders/skinning.wgsl`.
pub struct GpuSkinner {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    adapter_name: String,
}

impl GpuSkinner {
    /// Initialize a headless `wgpu` device and compile `shaders/skinning.wgsl`.
    pub fn new_headless() -> Result<Self, AnimError> {
        pollster::block_on(Self::new_headless_async())
    }

    async fn new_headless_async() -> Result<Self, AnimError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| AnimError::Gpu(format!("request_adapter failed: {e}")))?;

        let adapter_name = adapter.get_info().name;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("gera-anim-gpu-skinner"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_defaults(),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|e| AnimError::Gpu(format!("request_device failed: {e}")))?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-anim-skinning-wgsl"),
            source: wgpu::ShaderSource::Wgsl(SKINNING_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-anim-skin-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-anim-skin-pl"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("gera-anim-skin-pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("cs_skin"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        Ok(Self {
            device,
            queue,
            pipeline,
            bind_group_layout,
            adapter_name,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    /// Run GPU compute LBS on `vertices` using `palette` and read back the deformed vertices.
    pub fn skin_vertices(
        &self,
        vertices: &[SkinnedVertex],
        palette: &[Mat4],
    ) -> Result<Vec<SkinnedOutputVertex>, AnimError> {
        if vertices.is_empty() || palette.is_empty() {
            return Ok(Vec::new());
        }
        let params = SkinParams {
            vertex_count: vertices.len() as u32,
            joint_count: palette.len() as u32,
            _pad0: 0,
            _pad1: 0,
        };
        let raw_mats: Vec<[[f32; 4]; 4]> = palette.iter().map(Mat4::to_cols_array_2d).collect();
        let out_bytes = (vertices.len() * std::mem::size_of::<SkinnedOutputVertex>()) as u64;

        let params_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("skin-params"),
                contents: bytemuck::bytes_of(&params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let src_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("skin-src"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let mat_buf = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("skin-palette"),
                contents: bytemuck::cast_slice(&raw_mats),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let dst_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("skin-dst"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("skin-readback"),
            size: out_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("skin-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: src_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: mat_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: dst_buf.as_entire_binding(),
                },
            ],
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("skin-encoder"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("skin-compute-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            let groups = (vertices.len() as u32).div_ceil(64);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&dst_buf, 0, &readback_buf, 0, out_bytes);
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = readback_buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let map_res = rx
            .recv()
            .map_err(|e| AnimError::Gpu(format!("map channel error: {e}")))?;
        map_res.map_err(|e| AnimError::Gpu(format!("buffer map failed: {e}")))?;

        let data = slice
            .get_mapped_range()
            .map_err(|e| AnimError::Gpu(format!("get_mapped_range failed: {e}")))?;
        let result: Vec<SkinnedOutputVertex> = bytemuck::cast_slice(&data).to_vec();
        drop(data);
        readback_buf.unmap();
        Ok(result)
    }
}
