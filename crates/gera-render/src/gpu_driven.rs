//! Полностью GPU-driven кадр виртуальной геометрии (Этап 15).
//!
//! Конвейер одного кадра без обязательного чтения на CPU:
//! 1. `cs_reset` обнуляет счётчики и косвенные аргументы;
//! 2. `cs_early` отсекает кластеры по пирамиде видимости и Hi-Z прошлого кадра,
//!    дописывает видимые в ранний список и увеличивает `instance_count` в `draw_indirect`;
//! 3. ранняя растеризация Visibility Buffer (`ClusterVisRaster`, один `draw_indirect`);
//! 4. построение Hi-Z на GPU из буфера глубины (`hiz_build.wgsl`);
//! 5. `cs_prepare_late` вычисляет размер позднего прохода, `cs_late` запускается через
//!    `dispatch_workgroups_indirect` только по отложенным кластерам;
//! 6. поздняя растеризация и построение Hi-Z для следующего кадра.
//!
//! Режим проверки читает состояния, глубину, Hi-Z, Visibility Buffer и обратную связь
//! и сравнивает их с CPU-эталоном `cull_clusters_cpu` и `DepthPyramid`.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::sync::mpsc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use gera_math::{Frustum, Mat4, Vec3};
use serde::{Deserialize, Serialize};
use wgpu::util::DeviceExt;

use crate::cluster_cull::{
    CullCandidate, CullComparison, CullInput, CullResult, CullState, DepthPyramid, MAX_PYRAMID_LEVELS,
    cull_clusters_cpu, cull_view_proj, pyramid_layout,
};
use crate::error::RenderError;
use crate::virtual_geometry::feedback::{
    FeedbackStreamConfig, FeedbackStreamStats, NO_PAGE_SLOT, PageRequest, PageSlots,
    decode_feedback,
};
use crate::virtual_geometry::{
    ClusterDag, DagBuildOptions, GeometryStreamer, LodSelection, LodView, StreamConfig,
    VgInstance, select_lod,
};
use crate::visbuffer::{ClusterVisRaster, unpack_cluster_vis_id};

pub mod lod;

pub use lod::{GpuLodCheck, GpuLodData, LodHierarchy, LodReference};

pub const GPU_CULL_WGSL: &str = include_str!("shaders/gpu_cull.wgsl");
pub const HIZ_BUILD_WGSL: &str = include_str!("shaders/hiz_build.wgsl");
/// Максимум треугольников кластера: фиксированный `vertex_count` косвенной отрисовки.
pub const MAX_CLUSTER_TRIANGLES: u32 = 128;
const HEADER: usize = 16;
const ARGS_WORDS: usize = 12;
const STEP_STRIDE: u64 = 256;

fn invalid(s: impl Into<String>) -> RenderError {
    RenderError::InvalidScene(s.into())
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct DrivenParams {
    view_proj: [[f32; 4]; 4],
    planes: [[f32; 4]; 6],
    camera: [f32; 4],
    counts: [u32; 4],
    hiz: [u32; 4],
    levels: [[u32; 4]; MAX_PYRAMID_LEVELS],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct RasterParams {
    view_proj: [[f32; 4]; 4],
    list: [u32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct HizStep {
    src: [u32; 4],
    dst: [u32; 4],
    pad: [[u32; 4]; 14],
}

/// Запрос уточнения кластера: сфера и ошибка группы-источника более детальной страницы.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable, Serialize, Deserialize)]
pub struct FeedbackCandidate {
    pub bounds: [f32; 4],
    /// [слот страницы или `NO_PAGE_SLOT`, биты ошибки, биты масштаба, 0]
    pub info: [u32; 4],
}

/// Геометрия кандидата в общем GPU-пуле кластеров.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable, Serialize, Deserialize)]
pub struct ClusterDraw {
    pub vertex_offset: u32,
    pub index_offset: u32,
    pub triangle_count: u32,
    pub instance: u32,
}

/// Все данные кадра: кандидаты отсечения, пул геометрии и запросы страниц.
#[derive(Debug, Clone, Default)]
pub struct GpuDrivenInput {
    pub cull: CullInput,
    pub draws: Vec<ClusterDraw>,
    pub positions: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub feedback: Vec<FeedbackCandidate>,
    pub slots: PageSlots,
    /// Уникальные кластеры в пуле (экземпляры разделяют геометрию).
    pub unique_clusters: usize,
}

fn model_scale(m: Mat4) -> f32 {
    m.x_axis
        .truncate()
        .length()
        .max(m.y_axis.truncate().length())
        .max(m.z_axis.truncate().length())
}

fn focal_px(view: &LodView) -> f32 {
    view.height as f32 / (2.0 * (view.fov_deg.to_radians() * 0.5).tan())
}

impl GpuDrivenInput {
    /// Собрать кадр из разреза DAG и резидентных страниц стримера.
    pub fn from_selection(
        assets: &[ClusterDag],
        instances: &[VgInstance],
        selection: &LodSelection,
        streamer: &GeometryStreamer,
    ) -> Result<Self, RenderError> {
        let cull = CullInput::from_selection(assets, instances, selection, Some(streamer))?;
        if cull.candidates.len() >= (1 << 25) {
            return Err(invalid("слишком много кластеров для 32-битного идентификатора видимости"));
        }
        let slots = PageSlots::new(assets);
        let mut out = Self {
            slots,
            ..Self::default()
        };
        let mut pool: BTreeMap<(usize, usize), (u32, u32, u32)> = BTreeMap::new();
        for c in &cull.candidates {
            let inst = instances
                .get(c.meta[0] as usize)
                .ok_or_else(|| invalid("экземпляр кандидата вне диапазона"))?;
            let a = inst.asset;
            let cl = c.meta[3] as usize;
            let dag = assets
                .get(a)
                .ok_or_else(|| invalid("ассет кандидата вне диапазона"))?;
            let entry = if c.meta[2] == 0 {
                (0, 0, 0)
            } else if let Some(e) = pool.get(&(a, cl)) {
                *e
            } else {
                let g = streamer
                    .cluster(dag, a, cl)
                    .ok_or_else(|| invalid("резидентный кластер не найден в стримере"))?;
                let tris = (g.indices.len() / 3) as u32;
                if tris > MAX_CLUSTER_TRIANGLES {
                    return Err(invalid(format!(
                        "кластер {cl} содержит {tris} треугольников (максимум {MAX_CLUSTER_TRIANGLES})"
                    )));
                }
                let e = (
                    out.positions.len() as u32,
                    out.indices.len() as u32,
                    tris,
                );
                out.positions.extend(g.vertices.iter().map(|v| {
                    [v.position[0], v.position[1], v.position[2], 1.0]
                }));
                out.indices.extend_from_slice(&g.indices);
                pool.insert((a, cl), e);
                e
            };
            out.draws.push(ClusterDraw {
                vertex_offset: entry.0,
                index_offset: entry.1,
                triangle_count: entry.2,
                instance: c.meta[0],
            });
            let lc = dag
                .clusters
                .get(cl)
                .ok_or_else(|| invalid("кластер кандидата вне диапазона"))?;
            let fbc = match lc.producer.and_then(|g| dag.groups.get(g)) {
                Some(grp) => {
                    let slot = if streamer.is_resident(a, grp.page) {
                        NO_PAGE_SLOT
                    } else {
                        out.slots.slot(a, grp.page).unwrap_or(NO_PAGE_SLOT)
                    };
                    FeedbackCandidate {
                        bounds: grp.bounds,
                        info: [slot, grp.error.to_bits(), model_scale(inst.model).to_bits(), 0],
                    }
                }
                None => FeedbackCandidate {
                    bounds: [0.0; 4],
                    info: [NO_PAGE_SLOT, 0, 0, 0],
                },
            };
            out.feedback.push(fbc);
        }
        out.unique_clusters = pool.len();
        out.cull = cull;
        Ok(out)
    }

    pub fn candidates(&self) -> usize {
        self.cull.candidates.len()
    }

    /// Байты пула геометрии и метаданных на GPU.
    pub fn gpu_bytes(&self) -> usize {
        self.positions.len() * 16
            + self.indices.len() * 4
            + self.draws.len() * 16
            + self.feedback.len() * 32
            + self.cull.candidates.len() * 32
            + self.cull.models.len() * 64
    }
}

/// CPU-эталон буфера обратной связи для заданных состояний отсечения.
pub fn feedback_cpu(input: &GpuDrivenInput, view: &LodView, states: &[CullState]) -> Vec<u32> {
    let mut words = vec![0u32; input.slots.len()];
    let focal = focal_px(view);
    let cam = Vec3::from_array(view.camera_position);
    for (i, s) in states.iter().enumerate() {
        if !s.visible() {
            continue;
        }
        let (Some(f), Some(c)) = (input.feedback.get(i), input.cull.candidates.get(i)) else {
            continue;
        };
        let slot = f.info[0];
        if slot == NO_PAGE_SLOT || slot as usize >= words.len() {
            continue;
        }
        let Some(m) = input.cull.models.get(c.meta[0] as usize) else {
            continue;
        };
        let scale = f32::from_bits(f.info[2]);
        let center = m.transform_point3(Vec3::new(f.bounds[0], f.bounds[1], f.bounds[2]));
        let d = (center.distance(cam) - f.bounds[3] * scale).max(view.near);
        let p = f32::from_bits(f.info[1]) * scale * focal / d;
        if p > view.error_threshold {
            let w = &mut words[slot as usize];
            *w = (*w).max(p.to_bits());
        }
    }
    words
}

/// Параметры кадра.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GpuFrameOptions {
    /// Прочитать все промежуточные буферы и сравнить с CPU-эталоном.
    pub validate: bool,
    /// Асинхронно (без ожидания в кадре) прочитать буфер обратной связи стриминга.
    pub feedback_readback: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FeedbackCheck {
    pub gpu_requests: usize,
    pub cpu_requests: usize,
    pub missing_on_gpu: usize,
    pub extra_on_gpu: usize,
    pub max_relative_priority_error: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuFrameValidation {
    pub early: usize,
    pub late: usize,
    pub frustum_culled: usize,
    pub occluded: usize,
    pub skipped: usize,
    pub visible_triangles: u64,
    pub cpu_visible: usize,
    pub comparison: CullComparison,
    /// Совпадение состояний раннего и позднего проходов с CPU.
    pub pass_split_exact: bool,
    /// Hi-Z после раннего прохода совпадает с CPU побитово.
    pub hiz_mid_exact: bool,
    /// Hi-Z для следующего кадра совпадает с CPU побитово.
    pub hiz_final_exact: bool,
    pub hiz_max_abs_diff: f32,
    /// `instance_count` и размер позднего dispatch согласованы со списками.
    pub indirect_args_consistent: bool,
    pub early_instances: u32,
    pub late_instances: u32,
    pub late_dispatch_groups: u32,
    pub vis_pixels: u64,
    pub vis_clusters: usize,
    /// Пиксели с кластером, который GPU не отметил видимым. Должно быть 0.
    pub vis_invalid_pixels: u64,
    pub vis_hash: String,
    pub feedback: FeedbackCheck,
    pub readback_bytes: u64,
}

impl GpuFrameValidation {
    pub fn ok(&self) -> bool {
        self.comparison.missing_on_gpu == 0
            && self.hiz_mid_exact
            && self.hiz_final_exact
            && self.indirect_args_consistent
            && self.vis_invalid_pixels == 0
            && self.feedback.missing_on_gpu == 0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuFrameReport {
    pub frame: u64,
    pub backend: String,
    pub width: u32,
    pub height: u32,
    pub candidates: usize,
    pub unique_clusters: usize,
    pub hiz_levels: usize,
    pub used_previous_hiz: bool,
    /// Кадр не требует чтения GPU-данных на CPU.
    pub readback_required: bool,
    /// Байты, прочитанные с GPU в этом кадре (0 без проверки и обратной связи).
    pub readback_bytes: u64,
    pub passes: Vec<String>,
    pub encode_ms: f64,
    pub gpu_frame_ms: f64,
    /// Запросы страниц, полученные асинхронно (из предыдущего кадра) или при проверке.
    pub feedback_requests: Vec<PageRequest>,
    pub validation: Option<GpuFrameValidation>,
    /// Проверка GPU-выбора LOD (Этап 16), если он включён и кадр проверяется.
    #[serde(default)]
    pub lod: Option<GpuLodCheck>,
}

/// Устройство и конвейеры GPU-driven кадра.
pub struct GpuDrivenRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    adapter_name: String,
    cull_layout: wgpu::BindGroupLayout,
    reset: wgpu::ComputePipeline,
    early: wgpu::ComputePipeline,
    prepare_late: wgpu::ComputePipeline,
    late: wgpu::ComputePipeline,
    hiz_layout: wgpu::BindGroupLayout,
    hiz_copy: wgpu::ComputePipeline,
    hiz_reduce: wgpu::ComputePipeline,
    raster: ClusterVisRaster,
}

fn layout_entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}

fn buf_ty(ty: wgpu::BufferBindingType, dynamic: bool) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: dynamic,
        min_binding_size: None,
    }
}

impl GpuDrivenRenderer {
    pub fn new_headless() -> Result<Self, RenderError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .map_err(|e| RenderError::AdapterNotFound(e.to_string()))?;
        let adapter_name = adapter.get_info().name;
        let down = adapter.get_downlevel_capabilities();
        let needed = wgpu::DownlevelFlags::INDIRECT_EXECUTION
            | wgpu::DownlevelFlags::VERTEX_STORAGE
            | wgpu::DownlevelFlags::COMPUTE_SHADERS;
        if !down.flags.contains(needed) {
            return Err(RenderError::AdapterNotFound(
                "адаптер не поддерживает косвенное выполнение и storage-буферы в вершинах".into(),
            ));
        }
        let supported = adapter.limits();
        if supported.max_storage_buffers_per_shader_stage < 7 {
            return Err(RenderError::AdapterNotFound(
                "нужно минимум 7 storage-буферов на стадию".into(),
            ));
        }
        let mut limits = wgpu::Limits::downlevel_defaults();
        limits.max_storage_buffers_per_shader_stage = 8.min(supported.max_storage_buffers_per_shader_stage);
        limits.max_storage_buffer_binding_size = limits
            .max_storage_buffer_binding_size
            .max(supported.max_storage_buffer_binding_size);
        limits.max_buffer_size = limits.max_buffer_size.max(supported.max_buffer_size);
        limits.max_texture_dimension_2d = limits
            .max_texture_dimension_2d
            .max(supported.max_texture_dimension_2d.min(8192));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("gera-gpu-driven"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| RenderError::DeviceRequest(e.to_string()))?;

        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let cull_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-gpu-cull-bgl"),
            entries: &[
                layout_entry(0, buf_ty(wgpu::BufferBindingType::Uniform, false)),
                layout_entry(1, buf_ty(ro, false)),
                layout_entry(2, buf_ty(ro, false)),
                layout_entry(3, buf_ty(ro, false)),
                layout_entry(4, buf_ty(ro, false)),
                layout_entry(5, buf_ty(rw, false)),
                layout_entry(6, buf_ty(rw, false)),
                layout_entry(7, buf_ty(rw, false)),
            ],
        });
        let hiz_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-hiz-bgl"),
            entries: &[
                layout_entry(0, buf_ty(wgpu::BufferBindingType::Uniform, true)),
                layout_entry(
                    1,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                layout_entry(2, buf_ty(rw, false)),
            ],
        });
        let make = |layout: &wgpu::BindGroupLayout, src: &str, label: &str, entries: &[&str]| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(src.into()),
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(layout)],
                immediate_size: 0,
            });
            entries
                .iter()
                .map(|e| {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some(e),
                        layout: Some(&pl),
                        module: &module,
                        entry_point: Some(e),
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                        cache: None,
                    })
                })
                .collect::<Vec<_>>()
        };
        let mut cull = make(
            &cull_layout,
            GPU_CULL_WGSL,
            "gera-gpu-cull",
            &["cs_reset", "cs_early", "cs_prepare_late", "cs_late"],
        )
        .into_iter();
        let mut hiz = make(&hiz_layout, HIZ_BUILD_WGSL, "gera-hiz", &["cs_copy", "cs_reduce"]).into_iter();
        let missing = || RenderError::DeviceRequest("не удалось создать конвейер".into());
        let reset = cull.next().ok_or_else(missing)?;
        let early = cull.next().ok_or_else(missing)?;
        let prepare_late = cull.next().ok_or_else(missing)?;
        let late = cull.next().ok_or_else(missing)?;
        let hiz_copy = hiz.next().ok_or_else(missing)?;
        let hiz_reduce = hiz.next().ok_or_else(missing)?;
        let raster = ClusterVisRaster::new(&device);
        Ok(Self {
            device,
            queue,
            adapter_name,
            cull_layout,
            reset,
            early,
            prepare_late,
            late,
            hiz_layout,
            hiz_copy,
            hiz_reduce,
            raster,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    fn storage(&self, label: &str, bytes: &[u8], extra: wgpu::BufferUsages) -> Result<wgpu::Buffer, RenderError> {
        let zero = [0u8; 64];
        let contents = if bytes.is_empty() { &zero[..] } else { bytes };
        let limit = self.device.limits().max_storage_buffer_binding_size;
        if contents.len() as u64 > limit {
            return Err(invalid(format!(
                "буфер {label}: {} байт превышает лимит GPU {limit}",
                contents.len()
            )));
        }
        Ok(self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents,
            usage: wgpu::BufferUsages::STORAGE | extra,
        }))
    }

    fn read(&self, buffer: &wgpu::Buffer) -> Result<Vec<u8>, RenderError> {
        let slice = buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        rx.recv()
            .map_err(|e| RenderError::Readback(e.to_string()))?
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Readback(e.to_string()))?
            .to_vec();
        buffer.unmap();
        Ok(data)
    }
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect()
}

struct InputBuffers {
    n: usize,
    candidates: wgpu::Buffer,
    draws: wgpu::Buffer,
    fb_cands: wgpu::Buffer,
    positions: wgpu::Buffer,
    indices: wgpu::Buffer,
    work: wgpu::Buffer,
    feedback: wgpu::Buffer,
    feedback_staging: wgpu::Buffer,
    cull_bind: wgpu::BindGroup,
    raster_early: wgpu::BindGroup,
    raster_late: wgpu::BindGroup,
    raster_early_buf: wgpu::Buffer,
    raster_late_buf: wgpu::Buffer,
}

/// Постоянные ресурсы кадра: цели растеризации, Hi-Z и косвенные аргументы.
pub struct GpuDrivenScene {
    width: u32,
    height: u32,
    levels: Vec<[u32; 4]>,
    pyramid_len: usize,
    params: wgpu::Buffer,
    args: wgpu::Buffer,
    dispatch_args: wgpu::Buffer,
    hiz: wgpu::Buffer,
    _steps: wgpu::Buffer,
    vis_tex: wgpu::Texture,
    vis_view: wgpu::TextureView,
    depth_tex: wgpu::Texture,
    depth_view: wgpu::TextureView,
    hiz_bind: wgpu::BindGroup,
    input: Option<(GpuDrivenInput, InputBuffers)>,
    frame: u64,
    prev_valid: bool,
    pending_feedback: Option<mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    last_vis: Option<Vec<u32>>,
    lod: Option<lod::GpuLodStage>,
}

impl GpuDrivenScene {
    pub fn new(r: &GpuDrivenRenderer, width: u32, height: u32) -> Result<Self, RenderError> {
        let max = r.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max || height > max {
            return Err(RenderError::InvalidDimensions { width, height });
        }
        let levels = pyramid_layout(width, height);
        let pyramid_len = levels.last().map_or(0, |l| (l[0] + l[1] * l[2]) as usize);
        let params = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-gpu-driven-params"),
            size: std::mem::size_of::<DrivenParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let args = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-gpu-driven-indirect-args"),
            size: (ARGS_WORDS * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::INDIRECT
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let dispatch_args = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-gpu-driven-dispatch-args"),
            size: 16,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let hiz = r.storage(
            "gera-gpu-hiz",
            bytemuck::cast_slice(&vec![1.0_f32; pyramid_len * 2]),
            wgpu::BufferUsages::COPY_SRC,
        )?;
        // Шаги построения: [половина 0 — прошлый/следующий кадр, половина 1 — текущий] × уровни.
        let mut steps = vec![HizStep::zeroed(); 2 * MAX_PYRAMID_LEVELS];
        for half in 0..2 {
            let base = (half * pyramid_len) as u32;
            for (k, l) in levels.iter().enumerate() {
                let s = &mut steps[half * MAX_PYRAMID_LEVELS + k];
                s.dst = [base + l[0], l[1], l[2], 0];
                if k > 0 {
                    let p = levels[k - 1];
                    s.src = [base + p[0], p[1], p[2], 0];
                }
            }
        }
        let steps = r.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-hiz-steps"),
            contents: bytemuck::cast_slice(&steps),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let tex = |label: &str, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            r.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let vis_tex = tex(
            "gera-gpu-driven-visbuffer",
            wgpu::TextureFormat::R32Uint,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let depth_tex = tex(
            "gera-gpu-driven-depth",
            wgpu::TextureFormat::Depth32Float,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let vis_view = vis_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let hiz_bind = r.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gera-hiz-bind"),
            layout: &r.hiz_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &steps,
                        offset: 0,
                        size: NonZeroU64::new(STEP_STRIDE),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&depth_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: hiz.as_entire_binding(),
                },
            ],
        });
        Ok(Self {
            width,
            height,
            levels,
            pyramid_len,
            params,
            args,
            dispatch_args,
            hiz,
            _steps: steps,
            vis_tex,
            vis_view,
            depth_tex,
            depth_view,
            hiz_bind,
            input: None,
            frame: 0,
            prev_valid: false,
            pending_feedback: None,
            last_vis: None,
            lod: None,
        })
    }

    pub fn dimensions(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    /// Последний Visibility Buffer, прочитанный в режиме проверки.
    pub fn last_visbuffer(&self) -> Option<&[u32]> {
        self.last_vis.as_deref()
    }

    /// Заменить кандидатов кадра. Hi-Z прошлого кадра сохраняется.
    pub fn set_input(&mut self, r: &GpuDrivenRenderer, input: GpuDrivenInput) -> Result<(), RenderError> {
        self.lod = None;
        let n = input.candidates();
        if input.draws.len() != n || input.feedback.len() != n {
            return Err(invalid("размеры буферов кадра не совпадают"));
        }
        let models: Vec<[[f32; 4]; 4]> = input.cull.models.iter().map(Mat4::to_cols_array_2d).collect();
        let none = wgpu::BufferUsages::empty();
        let candidates = r.storage("gera-gd-candidates", bytemuck::cast_slice(&input.cull.candidates), wgpu::BufferUsages::COPY_SRC)?;
        let instances = r.storage("gera-gd-instances", bytemuck::cast_slice(&models), none)?;
        let fb_cands = r.storage("gera-gd-feedback-candidates", bytemuck::cast_slice(&input.feedback), wgpu::BufferUsages::COPY_SRC)?;
        let draws = r.storage("gera-gd-draws", bytemuck::cast_slice(&input.draws), wgpu::BufferUsages::COPY_SRC)?;
        let positions = r.storage("gera-gd-positions", bytemuck::cast_slice(&input.positions), wgpu::BufferUsages::COPY_DST)?;
        let indices = r.storage("gera-gd-indices", bytemuck::cast_slice(&input.indices), wgpu::BufferUsages::COPY_DST)?;
        let work = r.storage(
            "gera-gd-work",
            bytemuck::cast_slice(&vec![0u32; HEADER + 4 * n.max(1)]),
            wgpu::BufferUsages::COPY_SRC,
        )?;
        let slots = input.slots.len().max(1);
        let feedback = r.storage(
            "gera-gd-feedback",
            bytemuck::cast_slice(&vec![0u32; slots]),
            wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        )?;
        let feedback_staging = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-gd-feedback-staging"),
            size: (slots * 4) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cull_bind = r.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gera-gd-cull-bind"),
            layout: &r.cull_layout,
            entries: &[
                (0, &self.params),
                (1, &candidates),
                (2, &instances),
                (3, &fb_cands),
                (4, &self.hiz),
                (5, &work),
                (6, &self.args),
                (7, &feedback),
            ]
            .map(|(binding, b)| wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }),
        });
        let raster_buf = |label: &str| {
            r.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: std::mem::size_of::<RasterParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let raster_early_buf = raster_buf("gera-gd-raster-early");
        let raster_late_buf = raster_buf("gera-gd-raster-late");
        let raster_bind = |u: &wgpu::Buffer| {
            r.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("gera-gd-raster-bind"),
                layout: &r.raster.layout,
                entries: &[
                    (0, u),
                    (1, &work),
                    (2, &draws),
                    (3, &instances),
                    (4, &positions),
                    (5, &indices),
                ]
                .map(|(binding, b)| wgpu::BindGroupEntry {
                    binding,
                    resource: b.as_entire_binding(),
                }),
            })
        };
        let raster_early = raster_bind(&raster_early_buf);
        let raster_late = raster_bind(&raster_late_buf);
        self.pending_feedback = None;
        self.input = Some((
            input,
            InputBuffers {
                n,
                candidates: candidates.clone(),
                draws: draws.clone(),
                fb_cands: fb_cands.clone(),
                positions: positions.clone(),
                indices: indices.clone(),
                work,
                feedback,
                feedback_staging,
                cull_bind,
                raster_early,
                raster_late,
                raster_early_buf,
                raster_late_buf,
            },
        ));
        Ok(())
    }

    /// Включить GPU-выбор LOD-разреза (Этап 16): кандидаты больше не готовит CPU.
    ///
    /// Пул геометрии на GPU: закреплённые страницы (корни) + gpu_page_slots слотов фиксированного
    /// размера для потоковых страниц. Страницы попадают в слоты через [Self::sync_gpu_lod_pages].
    pub fn set_gpu_lod(
        &mut self,
        r: &GpuDrivenRenderer,
        assets: &[ClusterDag],
        instances: &[VgInstance],
        gpu_page_slots: usize,
    ) -> Result<(), RenderError> {
        let mut pool = lod::PagePool::new(assets, gpu_page_slots)?;
        let mut positions = Vec::new();
        let mut indices = Vec::new();
        let mut table: Vec<Vec<(u32, u32)>> = assets.iter().map(|d| vec![(0u32, 0u32); d.clusters.len()]).collect();
        let mut unique = 0usize;
        for (a, dag) in assets.iter().enumerate() {
            for (p, info) in dag.pages.iter().enumerate() {
                if !info.pinned {
                    continue;
                }
                for g in dag.load_page(p)? {
                    let e = table[a]
                        .get_mut(g.cluster)
                        .ok_or_else(|| invalid("кластер страницы вне диапазона"))?;
                    *e = (positions.len() as u32, indices.len() as u32);
                    positions.extend(g.vertices.iter().map(|v| [v.position[0], v.position[1], v.position[2], 1.0]));
                    indices.extend_from_slice(&g.indices);
                    unique += 1;
                }
            }
        }
        pool.pinned_vertices = positions.len();
        pool.pinned_indices = indices.len();
        positions.resize(pool.pinned_vertices + pool.slots * pool.vertex_cap, [0.0; 4]);
        indices.resize(pool.pinned_indices + pool.slots * pool.index_cap, 0);
        let slots = PageSlots::new(assets);
        let mut data = GpuLodData::build(assets, instances, &table, &slots)?;
        data.pool = pool;
        data.set_residency(&|_, _| false);
        let cap = data.capacity;
        let input = GpuDrivenInput {
            cull: CullInput {
                candidates: vec![CullCandidate { bounds: [0.0; 4], meta: [0; 4] }; cap],
                models: data.models.clone(),
            },
            draws: vec![ClusterDraw { vertex_offset: 0, index_offset: 0, triangle_count: 0, instance: 0 }; cap],
            positions,
            indices,
            feedback: vec![FeedbackCandidate { bounds: [0.0; 4], info: [NO_PAGE_SLOT, 0, 0, 0] }; cap],
            slots,
            unique_clusters: unique,
        };
        self.set_input(r, input)?;
        let Some((_, bufs)) = &self.input else {
            return Err(invalid("GPU-LOD: вход кадра не создан"));
        };
        let stage = lod::GpuLodStage::new(r, data, &bufs.candidates, &bufs.draws, &bufs.fb_cands)?;
        self.lod = Some(stage);
        Ok(())
    }

    /// Синхронизировать слоты GPU-пула с резидентными страницами CPU-стримера:
    /// выгруженные страницы освобождают слоты, новые загружаются (fetch) в свободные слоты.
    /// Затем пересчитываются флаги групп. Кандидаты по-прежнему выбирает GPU.
    pub fn sync_gpu_lod_pages(
        &mut self,
        r: &GpuDrivenRenderer,
        resident: &dyn Fn(usize, usize) -> bool,
        fetch: &mut dyn FnMut(usize, usize) -> Result<Vec<crate::virtual_geometry::ClusterGeometry>, RenderError>,
    ) -> Result<lod::PageSyncStats, RenderError> {
        let (Some(lod), Some((_, bufs))) = (&mut self.lod, &self.input) else {
            return Err(invalid("GPU-LOD не включён"));
        };
        let st = lod.sync_pages(r, &bufs.positions, &bufs.indices, resident, fetch)?;
        Ok(st)
    }
    /// Обновить резидентность страниц для GPU-LOD (только флаги групп, без кандидатов).
    pub fn update_gpu_lod_residency(
        &mut self,
        r: &GpuDrivenRenderer,
        page_resident: &dyn Fn(usize, usize) -> bool,
    ) -> Result<usize, RenderError> {
        let Some(lod) = &mut self.lod else {
            return Err(invalid("GPU-LOD не включён"));
        };
        let pool = lod.data.pool.clone();
        lod.data.set_residency(&|a, p| page_resident(a, p) && pool.has_slot(a, p));
        lod.upload_residency(r);
        Ok(lod.data.resident_groups())
    }

    pub fn gpu_lod(&self) -> Option<&GpuLodData> {
        self.lod.as_ref().map(|l| &l.data)
    }

    /// Забыть Hi-Z прошлого кадра (например, после резкой смены камеры).
    pub fn invalidate_history(&mut self) {
        self.prev_valid = false;
    }

    fn copy_depth(&self, r: &GpuDrivenRenderer, encoder: &mut wgpu::CommandEncoder, label: &str) -> (wgpu::Buffer, u32) {
        self.copy_texture(r, encoder, &self.depth_tex, wgpu::TextureAspect::DepthOnly, label)
    }

    fn copy_texture(
        &self,
        r: &GpuDrivenRenderer,
        encoder: &mut wgpu::CommandEncoder,
        tex: &wgpu::Texture,
        aspect: wgpu::TextureAspect,
        label: &str,
    ) -> (wgpu::Buffer, u32) {
        let bpr = (self.width * 4).div_ceil(256) * 256;
        let buf = r.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: u64::from(bpr) * u64::from(self.height),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        (buf, bpr)
    }

    fn unpad(&self, bytes: &[u8], bpr: u32) -> Vec<u32> {
        let mut out = Vec::with_capacity((self.width * self.height) as usize);
        for y in 0..self.height as usize {
            let row = &bytes[y * bpr as usize..y * bpr as usize + self.width as usize * 4];
            out.extend(words(row));
        }
        out
    }

    fn encode_hiz(&self, r: &GpuDrivenRenderer, encoder: &mut wgpu::CommandEncoder, half: usize) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("gera-hiz-build"),
            timestamp_writes: None,
        });
        for (k, l) in self.levels.iter().enumerate() {
            pass.set_pipeline(if k == 0 { &r.hiz_copy } else { &r.hiz_reduce });
            let offset = ((half * MAX_PYRAMID_LEVELS + k) as u64 * STEP_STRIDE) as u32;
            pass.set_bind_group(0, &self.hiz_bind, &[offset]);
            pass.dispatch_workgroups(l[1].div_ceil(8), l[2].div_ceil(8), 1);
        }
    }

    /// Выполнить кадр. Без `validate` и `feedback_readback` CPU ничего не читает с GPU.
    pub fn frame(
        &mut self,
        r: &GpuDrivenRenderer,
        view: &LodView,
        options: GpuFrameOptions,
    ) -> Result<GpuFrameReport, RenderError> {
        if view.width != self.width || view.height != self.height {
            return Err(invalid("разрешение вида не совпадает с целями кадра"));
        }
        let vp = cull_view_proj(view)?;
        // CPU-эталон GPU-LOD нужен только в режиме проверки: в рабочем кадре CPU не готовит кандидатов.
        let mut lod_ref = None;
        if options.validate
            && let (Some(lod), Some((input, _))) = (&self.lod, &mut self.input)
        {
            let rf = lod.data.reference(view);
            input.cull.candidates.clone_from(&rf.candidates);
            input.draws.clone_from(&rf.draws);
            input.feedback.clone_from(&rf.feedback);
            lod_ref = Some(rf);
        }
        let Some((input, bufs)) = &self.input else {
            return Err(invalid("кадр не содержит кандидатов: вызовите set_input"));
        };
        let t0 = Instant::now();
        let n = bufs.n;
        // Асинхронная обратная связь предыдущего кадра: забираем, только если уже готова.
        let mut report = GpuFrameReport {
            frame: self.frame,
            backend: format!("gpu:{}", r.adapter_name),
            width: self.width,
            height: self.height,
            candidates: n,
            unique_clusters: input.unique_clusters,
            hiz_levels: self.levels.len(),
            used_previous_hiz: self.prev_valid,
            ..GpuFrameReport::default()
        };
        if let Some(rx) = &self.pending_feedback {
            let _ = r.device.poll(wgpu::PollType::Poll);
            if let Ok(res) = rx.try_recv() {
                res.map_err(|e| RenderError::Readback(e.to_string()))?;
                let slice = bufs.feedback_staging.slice(..);
                let data = slice
                    .get_mapped_range()
                    .map_err(|e| RenderError::Readback(e.to_string()))?
                    .to_vec();
                bufs.feedback_staging.unmap();
                report.readback_bytes += data.len() as u64;
                report.feedback_requests = decode_feedback(&input.slots, &words(&data))?;
                self.pending_feedback = None;
            }
        }

        let mut p = DrivenParams::zeroed();
        p.view_proj = vp.to_cols_array_2d();
        p.planes = Frustum::from_view_proj(vp).planes.map(|v| v.to_array());
        let cam = view.camera_position;
        p.camera = [cam[0], cam[1], cam[2], focal_px(view)];
        let flags = u32::from(view.frustum_culling) | if self.prev_valid { 2 } else { 0 };
        p.counts = [
            n as u32,
            flags,
            input.slots.len() as u32,
            view.error_threshold.to_bits(),
        ];
        p.hiz = [
            self.levels.len() as u32,
            self.pyramid_len as u32,
            view.near.to_bits(),
            0,
        ];
        for (i, l) in self.levels.iter().enumerate() {
            p.levels[i] = *l;
        }
        r.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let raster = |base: usize| RasterParams {
            view_proj: vp.to_cols_array_2d(),
            list: [base as u32, MAX_CLUSTER_TRIANGLES, 0, 0],
        };
        r.queue.write_buffer(&bufs.raster_early_buf, 0, bytemuck::bytes_of(&raster(HEADER + n)));
        r.queue.write_buffer(&bufs.raster_late_buf, 0, bytemuck::bytes_of(&raster(HEADER + 2 * n)));

        let mut encoder = r.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("gera-gpu-driven-frame"),
        });
        let staging = |label: &str, size: u64| {
            r.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let hiz_bytes = (self.pyramid_len * 4) as u64;
        let prev_snapshot = options.validate.then(|| {
            let b = staging("gera-gd-prev-hiz", hiz_bytes);
            encoder.copy_buffer_to_buffer(&self.hiz, 0, &b, 0, hiz_bytes);
            b
        });
        if let Some(lod) = &self.lod {
            lod.encode(r, &mut encoder, view);
        }
        encoder.clear_buffer(&bufs.feedback, 0, None);
        let groups = (n as u32).div_ceil(64).clamp(1, 65535);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gera-gpu-cull-early"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &bufs.cull_bind, &[]);
            pass.set_pipeline(&r.reset);
            pass.dispatch_workgroups(1, 1, 1);
            pass.set_pipeline(&r.early);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        r.raster.encode(&mut encoder, &bufs.raster_early, &self.args, 0, &self.vis_view, &self.depth_view, true);
        let mid_depth = options.validate.then(|| self.copy_depth(r, &mut encoder, "gera-gd-mid-depth"));
        self.encode_hiz(r, &mut encoder, 1);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gera-gpu-cull-prepare-late"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &bufs.cull_bind, &[]);
            pass.set_pipeline(&r.prepare_late);
            pass.dispatch_workgroups(1, 1, 1);
        }
        // Аргументы dispatch копируются на GPU: буфер не может быть одновременно
        // storage (read_write) и indirect в одном диспетчере.
        encoder.copy_buffer_to_buffer(&self.args, 32, &self.dispatch_args, 0, 12);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gera-gpu-cull-late"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &bufs.cull_bind, &[]);
            pass.set_pipeline(&r.late);
            pass.dispatch_workgroups_indirect(&self.dispatch_args, 0);
        }
        r.raster.encode(&mut encoder, &bufs.raster_late, &self.args, 16, &self.vis_view, &self.depth_view, false);
        self.encode_hiz(r, &mut encoder, 0);
        report.passes = [
            "cs_reset",
            "cs_early",
            "raster_early(draw_indirect)",
            "hiz_build(current)",
            "cs_prepare_late",
            "copy_dispatch_args(gpu)",
            "cs_late(dispatch_indirect)",
            "raster_late(draw_indirect)",
            "hiz_build(next)",
        ]
        .map(str::to_owned)
        .to_vec();
        if let Some(lod) = &self.lod {
            let mut v = lod.pass_names();
            v.append(&mut report.passes);
            report.passes = v;
        }

        let mut lod_checks = None;
        if options.validate
            && let Some(lod) = &self.lod
        {
            let cap = lod.data.capacity.max(1) as u64;
            let cb = staging("gera-gd-lod-cands", cap * 32);
            encoder.copy_buffer_to_buffer(&bufs.candidates, 0, &cb, 0, cap * 32);
            let db = staging("gera-gd-lod-draws", cap * 16);
            encoder.copy_buffer_to_buffer(&bufs.draws, 0, &db, 0, cap * 16);
            let fbb = staging("gera-gd-lod-fb", cap * 32);
            encoder.copy_buffer_to_buffer(&bufs.fb_cands, 0, &fbb, 0, cap * 32);
            let wb = staging("gera-gd-lod-work", 64);
            encoder.copy_buffer_to_buffer(&lod.work, 0, &wb, 0, 64);
            lod_checks = Some((cb, db, fbb, wb));
        }
        let mut checks = None;
        if options.validate {
            let final_depth = self.copy_depth(r, &mut encoder, "gera-gd-final-depth");
            let vis = self.copy_texture(r, &mut encoder, &self.vis_tex, wgpu::TextureAspect::All, "gera-gd-vis");
            let hiz_all = staging("gera-gd-hiz", hiz_bytes * 2);
            encoder.copy_buffer_to_buffer(&self.hiz, 0, &hiz_all, 0, hiz_bytes * 2);
            let work_bytes = ((HEADER + 4 * n.max(1)) * 4) as u64;
            let work = staging("gera-gd-work-read", work_bytes);
            encoder.copy_buffer_to_buffer(&bufs.work, 0, &work, 0, work_bytes);
            let args = staging("gera-gd-args-read", (ARGS_WORDS * 4) as u64);
            encoder.copy_buffer_to_buffer(&self.args, 0, &args, 0, (ARGS_WORDS * 4) as u64);
            let fb_bytes = (input.slots.len().max(1) * 4) as u64;
            let fb = staging("gera-gd-feedback-read", fb_bytes);
            encoder.copy_buffer_to_buffer(&bufs.feedback, 0, &fb, 0, fb_bytes);
            checks = Some((final_depth, vis, hiz_all, work, args, fb));
        } else if options.feedback_readback && self.pending_feedback.is_none() {
            let fb_bytes = (input.slots.len().max(1) * 4) as u64;
            encoder.copy_buffer_to_buffer(&bufs.feedback, 0, &bufs.feedback_staging, 0, fb_bytes);
        }
        report.encode_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        r.queue.submit(std::iter::once(encoder.finish()));
        if !options.validate && options.feedback_readback && self.pending_feedback.is_none() {
            let (tx, rx) = mpsc::channel();
            bufs.feedback_staging
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx.send(res);
                });
            self.pending_feedback = Some(rx);
        }
        r.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        report.gpu_frame_ms = t1.elapsed().as_secs_f64() * 1000.0;
        report.readback_required = false;

        if let (Some((final_depth, vis, hiz_all, work, args, fb)), Some(prev_buf), Some(mid)) =
            (checks, prev_snapshot, mid_depth)
        {
            let mut bytes = 0u64;
            let mut rd = |b: &wgpu::Buffer| -> Result<Vec<u8>, RenderError> {
                let v = r.read(b)?;
                bytes += v.len() as u64;
                Ok(v)
            };
            let prev_words: Vec<f32> = words(&rd(&prev_buf)?).into_iter().map(f32::from_bits).collect();
            let mid_d: Vec<f32> = self.unpad(&rd(&mid.0)?, mid.1).into_iter().map(f32::from_bits).collect();
            let fin_d: Vec<f32> = self.unpad(&rd(&final_depth.0)?, final_depth.1).into_iter().map(f32::from_bits).collect();
            let vis_ids = self.unpad(&rd(&vis.0)?, vis.1);
            let hiz_w: Vec<f32> = words(&rd(&hiz_all)?).into_iter().map(f32::from_bits).collect();
            let work_w = words(&rd(&work)?);
            let args_w = words(&rd(&args)?);
            let fb_w = words(&rd(&fb)?);
            let (w, h) = (self.width, self.height);
            let cpu_mid = DepthPyramid::new(w, h, &mid_d)?;
            let cpu_fin = DepthPyramid::new(w, h, &fin_d)?;
            let gpu_cur = &hiz_w[self.pyramid_len..2 * self.pyramid_len];
            let gpu_next = &hiz_w[..self.pyramid_len];
            let diff = |a: &[f32], b: &[f32]| {
                a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0_f32, f32::max)
            };
            let exact = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
            let prev_cpu = if self.prev_valid {
                Some(DepthPyramid::from_gpu(w, h, prev_words)?)
            } else {
                None
            };
            let cpu = if prev_cpu.is_some() {
                cull_clusters_cpu(&input.cull, view, prev_cpu.as_ref(), Some(&cpu_mid))?
            } else {
                cull_clusters_cpu(&input.cull, view, None, None)?
            };
            let mut states = Vec::with_capacity(n);
            for i in 0..n {
                states.push(CullState::from_code(work_w[HEADER + i])?);
            }
            let gpu = CullResult::build(report.backend.clone(), states, &input.cull);
            let comparison = cpu.compare(&gpu)?;
            let early_n = args_w[1] as usize;
            let late_n = args_w[5] as usize;
            let deferred = work_w[0] as usize;
            let list = |base: usize, len: usize| -> BTreeSet<usize> {
                work_w[base..base + len.min(n)].iter().map(|&v| v as usize).collect()
            };
            let early_set = list(HEADER + n, early_n);
            let late_set = list(HEADER + 2 * n, late_n);
            let want_early: BTreeSet<usize> = gpu.states.iter().enumerate().filter(|(_, s)| **s == CullState::VisibleEarly).map(|(i, _)| i).collect();
            let want_late: BTreeSet<usize> = gpu.states.iter().enumerate().filter(|(_, s)| **s == CullState::VisibleLate).map(|(i, _)| i).collect();
            let consistent = early_set == want_early
                && late_set == want_late
                && early_n == gpu.early
                && late_n == gpu.late
                && deferred == gpu.late + gpu.occluded
                && args_w[0] == MAX_CLUSTER_TRIANGLES * 3
                && args_w[4] == MAX_CLUSTER_TRIANGLES * 3
                && args_w[8] as usize == deferred.div_ceil(64).min(65535);
            let mut vis_pixels = 0u64;
            let mut invalid_px = 0u64;
            let mut seen = BTreeSet::new();
            let mut hash = 0xcbf2_9ce4_8422_2325_u64;
            for &id in &vis_ids {
                for b in id.to_le_bytes() {
                    hash ^= u64::from(b);
                    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
                }
                if let Some((c, _)) = unpack_cluster_vis_id(id) {
                    vis_pixels += 1;
                    if gpu.states.get(c as usize).is_some_and(|s| s.visible()) {
                        seen.insert(c);
                    } else {
                        invalid_px += 1;
                    }
                }
            }
            let cpu_fb = feedback_cpu(input, view, &gpu.states);
            let mut fbc = FeedbackCheck::default();
            for (a, b) in fb_w.iter().zip(&cpu_fb) {
                fbc.gpu_requests += usize::from(*a != 0);
                fbc.cpu_requests += usize::from(*b != 0);
                match (*a != 0, *b != 0) {
                    (false, true) => fbc.missing_on_gpu += 1,
                    (true, false) => fbc.extra_on_gpu += 1,
                    (true, true) => {
                        let (x, y) = (f32::from_bits(*a), f32::from_bits(*b));
                        fbc.max_relative_priority_error =
                            fbc.max_relative_priority_error.max((x - y).abs() / y.abs().max(1e-6));
                    }
                    _ => {}
                }
            }
            report.feedback_requests = decode_feedback(&input.slots, &fb_w)?;
            checks_done(
                &mut report,
                GpuFrameValidation {
                    early: gpu.early,
                    late: gpu.late,
                    frustum_culled: gpu.frustum_culled,
                    occluded: gpu.occluded,
                    skipped: gpu.skipped,
                    visible_triangles: gpu.visible_triangles,
                    cpu_visible: cpu.visible.len(),
                    pass_split_exact: cpu.states == gpu.states,
                    comparison,
                    hiz_mid_exact: exact(gpu_cur, cpu_mid.data()),
                    hiz_final_exact: exact(gpu_next, cpu_fin.data()),
                    hiz_max_abs_diff: diff(gpu_cur, cpu_mid.data()).max(diff(gpu_next, cpu_fin.data())),
                    indirect_args_consistent: consistent,
                    early_instances: args_w[1],
                    late_instances: args_w[5],
                    late_dispatch_groups: args_w[8],
                    vis_pixels,
                    vis_clusters: seen.len(),
                    vis_invalid_pixels: invalid_px,
                    vis_hash: format!("{hash:016x}"),
                    feedback: fbc,
                    readback_bytes: bytes,
                },
            );
            report.readback_bytes += bytes;
            self.last_vis = Some(vis_ids);
        }
        if let (Some((cb, db, fbb, wb)), Some(rf), Some(lod)) = (lod_checks, lod_ref, &self.lod) {
            let mut bytes = 0u64;
            let mut rd = |b: &wgpu::Buffer| -> Result<Vec<u32>, RenderError> {
                let v = r.read(b)?;
                bytes += v.len() as u64;
                Ok(words(&v))
            };
            let (c, d, f, w) = (rd(&cb)?, rd(&db)?, rd(&fbb)?, rd(&wb)?);
            report.lod = Some(lod.data.compare(&rf, &c, &d, &f, &w));
            report.readback_bytes += bytes;
        }
        self.prev_valid = true;
        self.frame += 1;
        Ok(report)
    }
}

fn checks_done(report: &mut GpuFrameReport, v: GpuFrameValidation) {
    report.readback_required = false;
    report.validation = Some(v);
}

/// Цвет Visibility Buffer для отладки: хэш кандидата, фон — тёмно-синий.
pub fn visbuffer_debug_rgba(ids: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ids.len() * 4);
    for &id in ids {
        match unpack_cluster_vis_id(id) {
            None => out.extend_from_slice(&[18, 22, 40, 255]),
            Some((c, t)) => {
                let mut h = (c.wrapping_mul(0x9E37_79B1)) ^ (t.wrapping_mul(0x85EB_CA6B) >> 3);
                h ^= h >> 15;
                out.extend_from_slice(&[
                    64 + (h & 0x7f) as u8 + (h >> 24 & 0x3f) as u8,
                    64 + (h >> 8 & 0x7f) as u8,
                    64 + (h >> 16 & 0x7f) as u8,
                    255,
                ]);
            }
        }
    }
    out
}

/// Конфигурация демонстрационного «большого мира».
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LargeWorldConfig {
    /// Сторона сетки экземпляров (grid × grid).
    pub grid: u32,
    pub spacing: f32,
    /// Детализация сферы (сегменты); второй DAG — капсула.
    pub detail: u32,
    pub width: u32,
    pub height: u32,
    pub triangle_budget: u32,
    pub error_threshold: f32,
    /// Кадры со стримингом по обратной связи.
    pub frames: u32,
    /// Единый бюджет резидентных страниц всех DAG, байт.
    pub memory_bytes: usize,
    pub batch_bytes: usize,
    pub max_batches_per_frame: usize,
    /// Проверять каждый кадр против CPU.
    pub validate: bool,
    /// Дополнительные кадры без чтения GPU для замера.
    pub timed_frames: u32,
    /// Сдвиг камеры по X за кадр: открывает новые кластеры для позднего прохода.
    pub camera_step: f32,
}

impl Default for LargeWorldConfig {
    fn default() -> Self {
        Self {
            grid: 12,
            spacing: 3.0,
            detail: 48,
            width: 320,
            height: 240,
            triangle_budget: 300_000,
            error_threshold: 1.0,
            frames: 4,
            memory_bytes: 48 * 1024 * 1024,
            batch_bytes: 256 * 1024,
            max_batches_per_frame: 4,
            validate: true,
            timed_frames: 3,
            camera_step: 0.35,
        }
    }
}

/// Отчёт о прогоне большого мира.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LargeWorldReport {
    pub ok: bool,
    pub backend: String,
    pub assets: usize,
    pub instances: usize,
    pub dag_build_ms: f64,
    pub frames: Vec<LargeWorldFrame>,
    pub total_missing_on_gpu: usize,
    pub all_hiz_exact: bool,
    pub all_args_consistent: bool,
    pub multi_dag_batches: usize,
    pub pages_loaded: usize,
    pub pages_evicted: usize,
    /// Медиана GPU-времени кадров без какого-либо чтения GPU.
    pub no_readback_frame_ms: f64,
    pub no_readback_frames: u32,
    pub no_readback_bytes: u64,
    pub final_lod_hash: String,
    /// Отладочная раскраска VisBuffer последнего проверенного кадра (RGBA8, width×height).
    #[serde(skip)]
    pub visbuffer_rgba: Vec<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LargeWorldFrame {
    pub frame: GpuFrameReport,
    pub selection_triangles: u32,
    pub missing_pages: usize,
    pub lod_hash: String,
    pub stream: FeedbackStreamStats,
}

/// Построить два DAG (сфера и капсула) и сетку экземпляров с низкой камерой.
pub fn build_large_world(
    cfg: &LargeWorldConfig,
) -> Result<(Vec<ClusterDag>, Vec<VgInstance>, LodView), RenderError> {
    if cfg.grid == 0 || cfg.grid > 256 || !cfg.spacing.is_finite() || cfg.spacing <= 0.0 {
        return Err(invalid("некорректная сетка большого мира"));
    }
    let detail = cfg.detail.clamp(8, 256);
    let sphere = ClusterDag::build(&crate::meshlet::unit_sphere(detail, detail / 2), DagBuildOptions::default())?;
    let capsule = ClusterDag::build(
        &crate::meshlet::unit_capsule(detail, (detail / 4).max(2)),
        DagBuildOptions::default(),
    )?;
    let assets = vec![sphere, capsule];
    let mut instances = Vec::new();
    let half = (cfg.grid as f32 - 1.0) * cfg.spacing * 0.5;
    for z in 0..cfg.grid {
        for x in 0..cfg.grid {
            let a = ((x + z) % 2) as usize;
            let b = assets[a].bounds;
            let s = (cfg.spacing * 0.42) / b[3].max(1e-4);
            let pos = Vec3::new(x as f32 * cfg.spacing - half, 0.0, -(z as f32) * cfg.spacing);
            instances.push(VgInstance {
                asset: a,
                model: Mat4::from_translation(pos)
                    * Mat4::from_scale(Vec3::splat(s))
                    * Mat4::from_translation(-Vec3::new(b[0], b[1], b[2])),
                material_id: a as u32,
                entity_id: instances.len() as u32 + 1,
            });
        }
    }
    let depth = cfg.grid as f32 * cfg.spacing;
    let view = LodView {
        camera_position: [0.0, cfg.spacing * 0.35, cfg.spacing * 2.0],
        camera_target: [0.0, 0.0, -depth],
        camera_up: [0.0, 1.0, 0.0],
        fov_deg: 60.0,
        near: 0.05,
        far: depth * 2.0 + 50.0,
        width: cfg.width,
        height: cfg.height,
        error_threshold: cfg.error_threshold,
        triangle_budget: cfg.triangle_budget,
        frustum_culling: true,
    };
    Ok((assets, instances, view))
}

/// Прогнать большой мир: разрез DAG → GPU-кадр → обратная связь → стриминг.
pub fn run_large_world(cfg: &LargeWorldConfig) -> Result<LargeWorldReport, RenderError> {
    let t = Instant::now();
    let (assets, instances, mut view) = build_large_world(cfg)?;
    let dag_build_ms = t.elapsed().as_secs_f64() * 1000.0;
    let r = GpuDrivenRenderer::new_headless()?;
    let mut streamer = GeometryStreamer::new(
        &assets,
        StreamConfig {
            memory_bytes: cfg.memory_bytes,
            ..StreamConfig::default()
        },
    )?;
    let fcfg = FeedbackStreamConfig {
        batch_bytes: cfg.batch_bytes,
        max_batches_per_frame: cfg.max_batches_per_frame,
    };
    let mut scene = GpuDrivenScene::new(&r, view.width, view.height)?;
    let mut report = LargeWorldReport {
        backend: format!("gpu:{}", r.adapter_name()),
        assets: assets.len(),
        instances: instances.len(),
        dag_build_ms,
        all_hiz_exact: true,
        all_args_consistent: true,
        ..LargeWorldReport::default()
    };
    let mut last_hash = String::new();
    for f in 0..cfg.frames.max(1) {
        view.camera_position[0] = cfg.camera_step * f as f32;
        view.camera_target[0] = cfg.camera_step * f as f32;
        let selection = select_lod(&assets, &instances, &view, Some(&streamer))?;
        if selection.lod_hash != last_hash {
            scene.set_input(&r, GpuDrivenInput::from_selection(&assets, &instances, &selection, &streamer)?)?;
            last_hash = selection.lod_hash.clone();
        }
        let frame = scene.frame(
            &r,
            &view,
            GpuFrameOptions {
                validate: cfg.validate,
                feedback_readback: !cfg.validate,
            },
        )?;
        if let Some(v) = &frame.validation {
            report.total_missing_on_gpu += v.comparison.missing_on_gpu;
            report.all_hiz_exact &= v.hiz_mid_exact && v.hiz_final_exact;
            report.all_args_consistent &= v.indirect_args_consistent && v.vis_invalid_pixels == 0;
        }
        let stream = streamer.stream_feedback(&assets, &frame.feedback_requests, &fcfg)?;
        report.multi_dag_batches += stream.multi_dag_batches;
        report.pages_loaded += stream.loaded_pages;
        report.pages_evicted += stream.evicted_pages;
        report.frames.push(LargeWorldFrame {
            selection_triangles: selection.triangles,
            missing_pages: selection.missing_pages,
            lod_hash: selection.lod_hash.clone(),
            frame,
            stream,
        });
    }
    let selection = select_lod(&assets, &instances, &view, Some(&streamer))?;
    if selection.lod_hash != last_hash {
        scene.set_input(&r, GpuDrivenInput::from_selection(&assets, &instances, &selection, &streamer)?)?;
    }
    report.final_lod_hash = selection.lod_hash;
    let mut times = Vec::new();
    for _ in 0..cfg.timed_frames {
        let f = scene.frame(&r, &view, GpuFrameOptions::default())?;
        report.no_readback_bytes += f.readback_bytes;
        times.push(f.gpu_frame_ms);
    }
    times.sort_by(f64::total_cmp);
    if let Some(ids) = scene.last_visbuffer() {
        report.visbuffer_rgba = visbuffer_debug_rgba(ids);
    }
    report.no_readback_frames = cfg.timed_frames;
    report.no_readback_frame_ms = times.get(times.len() / 2).copied().unwrap_or(0.0);
    report.ok = report.total_missing_on_gpu == 0
        && report.all_hiz_exact
        && report.all_args_consistent
        && report.no_readback_bytes == 0;
    Ok(report)
}
