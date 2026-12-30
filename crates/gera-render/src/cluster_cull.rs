//! Консервативное двухпроходное отсечение кластеров: WGSL compute и CPU-эталон.

use bytemuck::{Pod, Zeroable};
use gera_math::{Frustum, Mat4, Vec3, Vec4};
use serde::{Deserialize, Serialize};
use wgpu::util::DeviceExt;

use crate::error::RenderError;
use crate::virtual_geometry::{ClusterDag, GeometryStreamer, LodSelection, LodView, VgInstance};

pub(crate) const MAX_PYRAMID_LEVELS: usize = MAX_LEVELS;
pub const CLUSTER_CULL_WGSL: &str = include_str!("shaders/cluster_cull.wgsl");
const MAX_LEVELS: usize = 16;

fn invalid(s: impl Into<String>) -> RenderError {
    RenderError::InvalidScene(s.into())
}

/// Кандидат на отсечение.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable, Serialize, Deserialize)]
pub struct CullCandidate {
    pub bounds: [f32; 4],
    /// [экземпляр, треугольники, активность, исходный кластер]
    pub meta: [u32; 4],
}

#[derive(Debug, Clone, Default)]
pub struct CullInput {
    pub candidates: Vec<CullCandidate>,
    pub models: Vec<Mat4>,
}

impl CullInput {
    /// Собрать выбранный разрез. Нерезидентные страницы отмечаются как пропущенные.
    pub fn from_selection(
        assets: &[ClusterDag],
        instances: &[VgInstance],
        selection: &LodSelection,
        streamer: Option<&GeometryStreamer>,
    ) -> Result<Self, RenderError> {
        if selection.clusters.len() != instances.len() {
            return Err(invalid("число экземпляров разреза не совпадает"));
        }
        let mut out = Self::default();
        for (i, inst) in instances.iter().enumerate() {
            let dag = assets
                .get(inst.asset)
                .ok_or_else(|| invalid("ассет отсечения вне диапазона"))?;
            out.models.push(inst.model);
            for &c in &selection.clusters[i] {
                let cl = dag
                    .clusters
                    .get(c)
                    .ok_or_else(|| invalid("кластер отсечения вне диапазона"))?;
                let resident = streamer.is_none_or(|s| s.is_resident(inst.asset, cl.page));
                out.candidates.push(CullCandidate {
                    bounds: cl.bounds,
                    meta: [i as u32, cl.triangle_count, u32::from(resident), c as u32],
                });
            }
        }
        Ok(out)
    }
}

/// Консервативная пирамида максимальной глубины (0 — ближняя, 1 — дальняя).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DepthPyramid {
    data: Vec<f32>,
    levels: Vec<[u32; 4]>,
}

impl DepthPyramid {
    pub fn new(width: u32, height: u32, depths: &[f32]) -> Result<Self, RenderError> {
        if width == 0
            || height == 0
            || width > 16384
            || height > 16384
            || depths.len() as u64 != u64::from(width) * u64::from(height)
        {
            return Err(invalid("некорректный буфер глубины"));
        }
        let mut data: Vec<f32> = depths
            .iter()
            .map(|&d| {
                if d.is_finite() {
                    d.clamp(0.0, 1.0)
                } else {
                    1.0
                }
            })
            .collect();
        let mut levels = vec![[0, width, height, 0]];
        while levels.len() < MAX_LEVELS {
            let prev = levels[levels.len() - 1];
            if prev[1] == 1 && prev[2] == 1 {
                break;
            }
            let w = prev[1].div_ceil(2);
            let h = prev[2].div_ceil(2);
            let offset = data.len() as u32;
            data.resize(data.len() + (w * h) as usize, 0.0);
            for y in 0..h {
                for x in 0..w {
                    let mut m = 0.0_f32;
                    for yy in y * 2..(y * 2 + 2).min(prev[2]) {
                        for xx in x * 2..(x * 2 + 2).min(prev[1]) {
                            m = m.max(data[(prev[0] + yy * prev[1] + xx) as usize]);
                        }
                    }
                    data[(offset + y * w + x) as usize] = m;
                }
            }
            levels.push([offset, w, h, 0]);
        }
        Ok(Self { data, levels })
    }

    pub fn filled(width: u32, height: u32, depth: f32) -> Result<Self, RenderError> {
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(invalid("некорректный буфер глубины"));
        }
        Self::new(
            width,
            height,
            &vec![depth; width as usize * height as usize],
        )
    }

    pub fn levels(&self) -> usize {
        self.levels.len()
    }
    /// Все уровни подряд (уровень 0 первым).
    pub fn data(&self) -> &[f32] {
        &self.data
    }
    /// Таблица уровней `[смещение, ширина, высота, 0]`.
    pub fn level_table(&self) -> &[[u32; 4]] {
        &self.levels
    }
    /// Собрать пирамиду из данных, построенных на GPU, с проверкой раскладки.
    pub fn from_gpu(width: u32, height: u32, data: Vec<f32>) -> Result<Self, RenderError> {
        let levels = pyramid_layout(width, height);
        let total = levels
            .last()
            .map_or(0, |l| (l[0] + l[1] * l[2]) as usize);
        if data.len() != total {
            return Err(invalid("размер GPU-пирамиды не совпадает с раскладкой"));
        }
        Ok(Self { data, levels })
    }
    pub fn dimensions(&self) -> [u32; 2] {
        [self.levels[0][1], self.levels[0][2]]
    }

    /// Растеризовать экранный прямоугольный перекрывающий объект (для тестов и CPU-превью).
    /// Глубина задаётся в координатах NDC [0, 1].
    pub fn fill_rect(&mut self, rect: [u32; 4], depth: f32) -> Result<(), RenderError> {
        let [w, h] = self.dimensions();
        let mut base = self.data[..(w * h) as usize].to_vec();
        for y in rect[1].min(h)..rect[3].min(h) {
            for x in rect[0].min(w)..rect[2].min(w) {
                let i = (y * w + x) as usize;
                base[i] = base[i].min(depth);
            }
        }
        *self = Self::new(w, h, &base)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CullState {
    VisibleEarly,
    VisibleLate,
    FrustumCulled,
    Occluded,
    Skipped,
}

impl CullState {
    pub fn visible(self) -> bool {
        matches!(self, Self::VisibleEarly | Self::VisibleLate)
    }
    fn code(self) -> u32 {
        match self {
            Self::VisibleEarly => 0,
            Self::VisibleLate => 1,
            Self::FrustumCulled => 2,
            Self::Occluded => 3,
            Self::Skipped => 4,
        }
    }
    pub(crate) fn from_code(c: u32) -> Result<Self, RenderError> {
        match c {
            0 => Ok(Self::VisibleEarly),
            1 => Ok(Self::VisibleLate),
            2 => Ok(Self::FrustumCulled),
            3 => Ok(Self::Occluded),
            4 => Ok(Self::Skipped),
            _ => Err(invalid(format!("GPU вернул неизвестный код отсечения {c}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CullResult {
    pub backend: String,
    pub states: Vec<CullState>,
    /// Индексы видимых кандидатов в детерминированном порядке.
    pub visible: Vec<usize>,
    /// Аргументы DrawIndexedIndirect для каждого видимого кандидата.
    pub indirect: Vec<[u32; 5]>,
    pub early: usize,
    pub late: usize,
    pub frustum_culled: usize,
    pub occluded: usize,
    pub skipped: usize,
    pub visible_triangles: u64,
    pub visibility_hash: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CullComparison {
    pub cpu_visible: usize,
    pub gpu_visible: usize,
    /// Кластеры, которые CPU сохранил, а GPU удалил. Должно быть 0.
    pub missing_on_gpu: usize,
    /// Дополнительные кластеры, консервативно сохранённые GPU.
    pub extra_on_gpu: usize,
    pub exact: bool,
}

impl CullResult {
    pub(crate) fn build(backend: String, states: Vec<CullState>, input: &CullInput) -> Self {
        let mut visible = Vec::new();
        let mut indirect = Vec::new();
        let mut counts = [0usize; 5];
        let mut triangles = 0u64;
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for (i, s) in states.iter().enumerate() {
            counts[s.code() as usize] += 1;
            hash ^= u64::from(u8::from(s.visible()));
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            if s.visible() {
                visible.push(i);
                let t = input.candidates[i].meta[1];
                triangles += u64::from(t);
                indirect.push([t * 3, 1, 0, 0, i as u32]);
            }
        }
        Self {
            backend,
            states,
            visible,
            indirect,
            early: counts[0],
            late: counts[1],
            frustum_culled: counts[2],
            occluded: counts[3],
            skipped: counts[4],
            visible_triangles: triangles,
            visibility_hash: format!("{hash:016x}"),
        }
    }

    /// Сравнить CPU-эталон (self) с результатом GPU.
    pub fn compare(&self, gpu: &CullResult) -> Result<CullComparison, RenderError> {
        if self.states.len() != gpu.states.len() {
            return Err(invalid("CPU и GPU вернули разное число кластеров"));
        }
        let mut c = CullComparison {
            cpu_visible: self.visible.len(),
            gpu_visible: gpu.visible.len(),
            ..CullComparison::default()
        };
        for (a, b) in self.states.iter().zip(&gpu.states) {
            match (a.visible(), b.visible()) {
                (true, false) => c.missing_on_gpu += 1,
                (false, true) => c.extra_on_gpu += 1,
                _ => {}
            }
        }
        c.exact = c.missing_on_gpu == 0 && c.extra_on_gpu == 0;
        Ok(c)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Params {
    view_proj: [[f32; 4]; 4],
    planes: [[f32; 4]; 6],
    counts: [u32; 4],
    hiz: [u32; 4],
    levels: [[u32; 4]; 32],
}

struct Prepared {
    params: Params,
    depth: Vec<f32>,
}

fn prepare(
    input: &CullInput,
    view: &LodView,
    previous: Option<&DepthPyramid>,
    current: Option<&DepthPyramid>,
) -> Result<Prepared, RenderError> {
    let vp = cull_view_proj(view)?;
    if input.models.iter().any(|m| !m.is_finite()) {
        return Err(invalid("некорректная матрица экземпляра"));
    }
    if input.candidates.len() > u32::MAX as usize / 8 {
        return Err(invalid("слишком много кластеров для отсечения"));
    }
    for c in &input.candidates {
        if c.meta[0] as usize >= input.models.len()
            || !c.bounds.iter().all(|v| v.is_finite())
            || c.bounds[3] < 0.0
        {
            return Err(invalid("некорректные данные кластера для отсечения"));
        }
    }
    let frustum = Frustum::from_view_proj(vp);
    let mut p = Params::zeroed();
    p.view_proj = vp.to_cols_array_2d();
    p.planes = frustum.planes.map(|v| v.to_array());
    let mut flags = u32::from(view.frustum_culling);
    // Единственный актуальный буфер используется в первом проходе.
    let (first, second) = match (previous, current) {
        (None, Some(c)) => (Some(c), None),
        other => other,
    };
    let mut depth = Vec::new();
    if let Some(a) = first {
        flags |= 2;
        p.hiz[0] = 0;
        p.hiz[1] = a.levels.len() as u32;
        for (i, l) in a.levels.iter().enumerate() {
            p.levels[i] = *l;
        }
        depth.extend_from_slice(&a.data);
    }
    if let Some(b) = second {
        flags |= 4;
        let base = depth.len() as u32;
        p.hiz[2] = 16;
        p.hiz[3] = b.levels.len() as u32;
        for (i, l) in b.levels.iter().enumerate() {
            p.levels[16 + i] = [l[0] + base, l[1], l[2], 0];
        }
        depth.extend_from_slice(&b.data);
    }
    p.counts = [input.candidates.len() as u32, flags, 0, 0];
    Ok(Prepared { params: p, depth })
}

/// Матрица вида-проекции, общая для CPU-эталона, GPU-отсечения и растеризации.
pub fn cull_view_proj(view: &LodView) -> Result<Mat4, RenderError> {
    view.validate_for_culling()?;
    let camera = view.camera();
    let proj = crate::csm::perspective_rh_z01(
        camera.fov_deg.to_radians(),
        view.width as f32 / view.height as f32,
        camera.near,
        camera.far,
    );
    let vp = proj * crate::csm::look_at_rh_mat4(camera.position, camera.target, camera.up);
    if !vp.is_finite() {
        return Err(invalid("некорректная матрица камеры"));
    }
    Ok(vp)
}

/// Раскладка уровней пирамиды `[смещение, ширина, высота, 0]`, идентичная `DepthPyramid`.
pub fn pyramid_layout(width: u32, height: u32) -> Vec<[u32; 4]> {
    let mut levels = vec![[0, width, height, 0]];
    let mut offset = width * height;
    while levels.len() < MAX_LEVELS {
        let prev = levels[levels.len() - 1];
        if prev[1] == 1 && prev[2] == 1 {
            break;
        }
        let w = prev[1].div_ceil(2);
        let h = prev[2].div_ceil(2);
        levels.push([offset, w, h, 0]);
        offset += w * h;
    }
    levels
}

pub(crate) fn world_sphere(c: &CullCandidate, m: Mat4) -> Vec4 {
    let center = m.transform_point3(Vec3::new(c.bounds[0], c.bounds[1], c.bounds[2]));
    let x = m.x_axis.truncate();
    let y = m.y_axis.truncate();
    let z = m.z_axis.truncate();
    let xx = x.dot(x);
    let yy = y.dot(y);
    let zz = z.dot(z);
    let xy = x.dot(y).abs();
    let xz = x.dot(z).abs();
    let yz = y.dot(z).abs();
    let bound = (xx + xy + xz).max((yy + xy + yz).max(zz + xz + yz));
    center.extend(c.bounds[3] * bound.sqrt())
}

fn margin(s: Vec4) -> f32 {
    s.w * 0.00002 + (1.0 + s.x.abs() + s.y.abs() + s.z.abs()) * 0.000002
}

fn outside(p: &Params, s: Vec4) -> bool {
    let r = s.w + margin(s);
    p.planes
        .iter()
        .any(|pl| pl[0] * s.x + pl[1] * s.y + pl[2] * s.z + pl[3] < -r)
}

fn occluded(d: &Prepared, s: Vec4, first: usize, count: usize) -> bool {
    if count == 0 {
        return false;
    }
    let r = s.w + margin(s);
    let vp = Mat4::from_cols_array_2d(&d.params.view_proj);
    let mut lo = [f32::MAX; 2];
    let mut hi = [-f32::MAX; 2];
    let mut nearest = f32::MAX;
    for i in 0..8 {
        let sign = |bit: usize| if i & (1 << bit) != 0 { 1.0 } else { -1.0 };
        let point = Vec3::new(s.x + sign(0) * r, s.y + sign(1) * r, s.z + sign(2) * r);
        let clip = vp * point.extend(1.0);
        if clip.w <= 0.00001 || clip.z <= 0.0 {
            return false;
        }
        let n = clip.truncate() / clip.w;
        lo[0] = lo[0].min(n.x);
        lo[1] = lo[1].min(n.y);
        hi[0] = hi[0].max(n.x);
        hi[1] = hi[1].max(n.y);
        nearest = nearest.min(n.z);
    }
    let base = d.params.levels[first];
    let w = base[1] as f32;
    let h = base[2] as f32;
    let x0 = (lo[0] * 0.5 + 0.5) * w;
    let x1 = (hi[0] * 0.5 + 0.5) * w;
    let y0 = (0.5 - hi[1] * 0.5) * h;
    let y1 = (0.5 - lo[1] * 0.5) * h;
    let ax = (x0.floor() - 1.0).clamp(0.0, w - 1.0) as u32;
    let bx = (x1.floor() + 1.0).clamp(0.0, w - 1.0) as u32;
    let ay = (y0.floor() - 1.0).clamp(0.0, h - 1.0) as u32;
    let by = (y1.floor() + 1.0).clamp(0.0, h - 1.0) as u32;
    let mut level = 0u32;
    let mut span = (bx - ax).max(by - ay) + 1;
    while span > 1 && (level as usize) + 1 < count {
        span = span.div_ceil(2);
        level += 1;
    }
    let l = d.params.levels[first + level as usize];
    let (lx0, lx1, ly0, ly1) = (ax >> level, bx >> level, ay >> level, by >> level);
    if lx1 < lx0 || ly1 < ly0 || lx1 - lx0 > 4 || ly1 - ly0 > 4 {
        return false;
    }
    let mut farthest = 0.0_f32;
    for y in ly0..=ly1 {
        for x in lx0..=lx1 {
            let xx = x.min(l[1] - 1);
            let yy = y.min(l[2] - 1);
            farthest = farthest.max(d.depth[(l[0] + yy * l[1] + xx) as usize]);
        }
    }
    nearest > farthest + 0.0001
}

/// Детерминированный CPU-эталон двухпроходного отсечения.
pub fn cull_clusters_cpu(
    input: &CullInput,
    view: &LodView,
    previous: Option<&DepthPyramid>,
    current: Option<&DepthPyramid>,
) -> Result<CullResult, RenderError> {
    let d = prepare(input, view, previous, current)?;
    let p = &d.params;
    let flags = p.counts[1];
    let mut states = Vec::with_capacity(input.candidates.len());
    for c in &input.candidates {
        if c.meta[2] == 0 {
            states.push(CullState::Skipped);
            continue;
        }
        let s = world_sphere(c, input.models[c.meta[0] as usize]);
        if flags & 1 != 0 && outside(p, s) {
            states.push(CullState::FrustumCulled);
        } else if flags & 2 != 0 && occluded(&d, s, p.hiz[0] as usize, p.hiz[1] as usize) {
            if flags & 4 != 0 && occluded(&d, s, p.hiz[2] as usize, p.hiz[3] as usize) {
                states.push(CullState::Occluded);
            } else {
                states.push(CullState::VisibleLate);
            }
        } else {
            states.push(CullState::VisibleEarly);
        }
    }
    Ok(CullResult::build("cpu".to_owned(), states, input))
}

/// Переиспользуемый GPU-конвейер отсечения.
pub struct GpuClusterCuller {
    device: wgpu::Device,
    queue: wgpu::Queue,
    early: wgpu::ComputePipeline,
    late: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    adapter_name: String,
}

fn buffer_entry(binding: u32, ty: wgpu::BufferBindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl GpuClusterCuller {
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
        let supported = adapter.limits();
        let mut limits = wgpu::Limits::downlevel_defaults();
        limits.max_storage_buffer_binding_size = limits
            .max_storage_buffer_binding_size
            .max(supported.max_storage_buffer_binding_size);
        limits.max_buffer_size = limits.max_buffer_size.max(supported.max_buffer_size);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("gera-cluster-cull"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        }))
        .map_err(|e| RenderError::DeviceRequest(e.to_string()))?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-cluster-cull-wgsl"),
            source: wgpu::ShaderSource::Wgsl(CLUSTER_CULL_WGSL.into()),
        });
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-cluster-cull-layout"),
            entries: &[
                buffer_entry(0, wgpu::BufferBindingType::Uniform),
                buffer_entry(1, ro),
                buffer_entry(2, ro),
                buffer_entry(3, ro),
                buffer_entry(4, wgpu::BufferBindingType::Storage { read_only: false }),
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-cluster-cull-pipeline-layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let early = pipeline("cs_early");
        let late = pipeline("cs_late");
        Ok(Self {
            device,
            queue,
            early,
            late,
            layout,
            adapter_name,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    fn storage(&self, label: &str, bytes: &[u8]) -> Result<wgpu::Buffer, RenderError> {
        let zero = [0u8; 64];
        let contents = if bytes.is_empty() { &zero[..] } else { bytes };
        let limit = self.device.limits().max_storage_buffer_binding_size;
        if contents.len() as u64 > limit {
            return Err(invalid(format!(
                "буфер {label}: {} байт превышает лимит GPU {limit}",
                contents.len()
            )));
        }
        Ok(self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents,
                usage: wgpu::BufferUsages::STORAGE,
            }))
    }

    /// Выполнить два прохода WGSL и прочитать результат.
    pub fn cull(
        &self,
        input: &CullInput,
        view: &LodView,
        previous: Option<&DepthPyramid>,
        current: Option<&DepthPyramid>,
    ) -> Result<CullResult, RenderError> {
        let d = prepare(input, view, previous, current)?;
        let backend = format!("gpu:{}", self.adapter_name);
        let n = input.candidates.len();
        if n == 0 {
            return Ok(CullResult::build(backend, Vec::new(), input));
        }
        let out_words = 4 + n * 7;
        let out_bytes = (out_words * 4) as u64;
        let limits = self.device.limits();
        if out_bytes > limits.max_storage_buffer_binding_size || out_bytes > limits.max_buffer_size
        {
            return Err(invalid("выходной буфер отсечения превышает лимит GPU"));
        }
        let params = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("cluster-cull-params"),
                contents: bytemuck::bytes_of(&d.params),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let candidates = self.storage(
            "cluster-cull-candidates",
            bytemuck::cast_slice(&input.candidates),
        )?;
        let models: Vec<[[f32; 4]; 4]> = input.models.iter().map(Mat4::to_cols_array_2d).collect();
        let instances = self.storage("cluster-cull-instances", bytemuck::cast_slice(&models))?;
        let depth = self.storage("cluster-cull-depth", bytemuck::cast_slice(&d.depth))?;
        let output = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cluster-cull-output"),
            size: out_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("cluster-cull-readback"),
            size: out_bytes,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let buffers = [&params, &candidates, &instances, &depth, &output];
        let entries: Vec<wgpu::BindGroupEntry<'_>> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cluster-cull-bind"),
            layout: &self.layout,
            entries: &entries,
        });
        let groups = (n as u32)
            .div_ceil(64)
            .min(limits.max_compute_workgroups_per_dimension.max(1));
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("cluster-cull-encoder"),
            });
        for pipeline in [&self.early, &self.late] {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("cluster-cull-pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, out_bytes);
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        rx.recv()
            .map_err(|e| RenderError::Readback(e.to_string()))?
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        let data = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        let words: Vec<u32> = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        drop(data);
        readback.unmap();

        let mut states = Vec::with_capacity(n);
        for i in 0..n {
            states.push(CullState::from_code(words[4 + i])?);
        }
        let result = CullResult::build(backend, states, input);
        // Проверяем целостность компактного списка и косвенных аргументов GPU.
        if words[0] as usize != result.visible.len() {
            return Err(RenderError::Readback(
                "число видимых кластеров GPU не совпадает".to_owned(),
            ));
        }
        let mut compact = words[4 + n..4 + 2 * n].to_vec();
        compact.truncate(result.visible.len());
        compact.sort_unstable();
        if compact
            .iter()
            .zip(&result.visible)
            .any(|(&a, &b)| a as usize != b)
        {
            return Err(RenderError::Readback(
                "компактный список GPU повреждён".to_owned(),
            ));
        }
        for (k, &i) in result.visible.iter().enumerate() {
            let o = 4 + 2 * n + i * 5;
            if words[o..o + 5] != result.indirect[k] {
                return Err(RenderError::Readback(
                    "косвенные аргументы отрисовки GPU повреждены".to_owned(),
                ));
            }
        }
        Ok(result)
    }
}
