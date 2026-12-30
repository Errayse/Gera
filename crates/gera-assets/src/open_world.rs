//! Открытый мир Этапа 16: страницы DAG сжаты GVGZ и лежат в .gpk на диске,
//! тайлы мира с Floating Origin (gera-stream) дают экземпляры, LOD-разрез выбирает GPU,
//! страницы подгружаются с диска по GPU-обратной связи в бюджете памяти.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gera_math::{Mat4, Vec3};
use gera_render::gpu_driven::{GpuDrivenRenderer, GpuDrivenScene, GpuFrameOptions};
use gera_render::meshlet::{unit_capsule, unit_sphere};
use gera_render::virtual_geometry::feedback::FeedbackStreamConfig;
use gera_render::virtual_geometry::{
    ClusterDag, ClusterGeometry, DagBuildOptions, GeometryStreamer, LodView, StreamConfig, VgInstance,
};
use gera_render::RenderError;
use gera_stream::tiles::world;
use gera_stream::{PrecisionReport, TileConfig, WorldTiles};
use serde::{Deserialize, Serialize};

use crate::cluster_dag::{add_cluster_dag, open_cluster_dag_file};
use crate::compiler::GpkBuilder;
use crate::error::AssetError;

pub const OPEN_WORLD_ASSETS: [&str; 2] = ["geometry:rock", "geometry:pillar"];

fn rerr(e: RenderError) -> AssetError {
    AssetError::Corrupt(e.to_string())
}

/// Параметры прогона открытого мира.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenWorldConfig {
    pub detail: u32,
    pub tiles: TileConfig,
    /// Начальная мировая X/Z камеры (далеко от нуля мира).
    pub start: [f64; 2],
    /// Шаг камеры по X за кадр, м.
    pub step: f64,
    pub frames: u32,
    pub timed_frames: u32,
    pub width: u32,
    pub height: u32,
    pub error_threshold: f32,
    /// Бюджет резидентных страниц CPU-стримера, байт.
    pub memory_bytes: usize,
    pub gpu_page_slots: usize,
    pub batch_bytes: usize,
    pub max_batches_per_frame: usize,
}

impl Default for OpenWorldConfig {
    fn default() -> Self {
        Self {
            detail: 32,
            tiles: TileConfig::default(),
            start: [10_000_000.0, -3_000_000.0],
            step: 6.0,
            frames: 24,
            timed_frames: 5,
            width: 320,
            height: 240,
            error_threshold: 1.0,
            memory_bytes: 512 * 1024,
            gpu_page_slots: 24,
            batch_bytes: 64 * 1024,
            max_batches_per_frame: 4,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenWorldFrame {
    pub camera_world_x: f64,
    pub instances: usize,
    pub rebuilt: bool,
    pub origin_shift: bool,
    pub gpu_selected: u32,
    pub mismatched_slots: usize,
    pub borderline_slots: usize,
    pub visible_triangles: u64,
    pub disk_pages: usize,
    pub disk_bytes: usize,
    pub resident_bytes: usize,
    pub gpu_slots_used: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OpenWorldReport {
    pub ok: bool,
    pub backend: String,
    pub gpk_path: String,
    pub gpk_bytes: u64,
    pub raw_page_bytes: usize,
    pub compressed_page_bytes: usize,
    pub compression_ratio: f64,
    /// Чтение + распаковка + декодирование всех страниц из .gpk, МБ/с исходных байт.
    pub page_decode_mb_s: f64,
    pub dag_build_ms: f64,
    pub frames: Vec<OpenWorldFrame>,
    pub tile_loads: usize,
    pub tile_unloads: usize,
    pub origin_shifts: u64,
    pub rebuilds: usize,
    pub rebuild_ms_median: f64,
    pub max_instances: usize,
    pub precision: PrecisionReport,
    pub disk_pages_loaded: usize,
    pub disk_bytes_read: usize,
    pub pages_evicted: usize,
    pub memory_budget_bytes: usize,
    pub max_resident_bytes: usize,
    pub gpu_slots: usize,
    pub max_gpu_slots_used: usize,
    pub gpu_pages_uploaded: usize,
    pub total_mismatched: usize,
    pub total_borderline: usize,
    pub total_cut_violations: usize,
    pub total_missing_on_gpu: usize,
    pub no_readback_frame_ms: f64,
    pub no_readback_bytes: u64,
    pub cpu_encode_ms: f64,
    /// Хэш последовательности GPU-разрезов всех кадров.
    pub run_hash: String,
}

/// Построить, сжать и записать DAG ассетов мира в .gpk.
pub fn bake_open_world_gpk(detail: u32, path: &Path) -> Result<(Vec<ClusterDag>, usize, usize, f64), AssetError> {
    let t = Instant::now();
    let d = detail.clamp(8, 256);
    let mut dags = vec![
        ClusterDag::build(&unit_sphere(d, d / 2), DagBuildOptions::default()).map_err(rerr)?,
        ClusterDag::build(&unit_capsule(d, (d / 4).max(2)), DagBuildOptions::default()).map_err(rerr)?,
    ];
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let (mut raw, mut comp) = (0, 0);
    let mut b = GpkBuilder::new();
    for (dag, name) in dags.iter_mut().zip(OPEN_WORLD_ASSETS) {
        let (r, c) = dag.compress_pages().map_err(rerr)?;
        raw += r;
        comp += c;
        add_cluster_dag(&mut b, name, dag)?;
    }
    let bytes = b.build()?;
    std::fs::write(path, &bytes).map_err(|e| AssetError::Corrupt(format!("{}: {e}", path.display())))?;
    Ok((dags, raw, comp, ms))
}

fn instance(tiles: &WorldTiles, inst: &gera_stream::TileInstance, assets: &[ClusterDag]) -> VgInstance {
    let a = (inst.asset as usize).min(assets.len() - 1);
    let b = assets[a].bounds;
    let l = tiles.local(inst);
    let s = inst.radius / b[3].max(1e-4);
    VgInstance {
        asset: a,
        model: Mat4::from_translation(Vec3::new(l[0], l[1] + inst.radius, l[2]))
            * Mat4::from_scale(Vec3::splat(s))
            * Mat4::from_translation(-Vec3::new(b[0], b[1], b[2])),
        material_id: a as u32,
        entity_id: inst.entity_id,
    }
}

/// Прогнать открытый мир. Файл .gpk создаётся в dir.
pub fn run_open_world(cfg: &OpenWorldConfig, dir: &Path) -> Result<OpenWorldReport, AssetError> {
    std::fs::create_dir_all(dir).map_err(|e| AssetError::Corrupt(e.to_string()))?;
    let path: PathBuf = dir.join("open_world_phase16.gpk");
    let (mem_dags, raw, comp, dag_build_ms) = bake_open_world_gpk(cfg.detail, &path)?;
    let gpk_bytes = std::fs::metadata(&path).map_err(|e| AssetError::Corrupt(e.to_string()))?.len();
    // Ассеты открываются с диска: в памяти только метаданные, страницы читаются по запросу.
    let assets: Vec<ClusterDag> = OPEN_WORLD_ASSETS
        .iter()
        .map(|n| open_cluster_dag_file(&path, Some(n)))
        .collect::<Result<_, _>>()?;
    let t = Instant::now();
    let mut decoded = 0usize;
    for (dag, mem) in assets.iter().zip(&mem_dags) {
        if !dag.is_file_backed() {
            return Err(AssetError::Corrupt("DAG не открыт с диска".into()));
        }
        for p in 0..dag.pages.len() {
            let g = dag.load_page(p).map_err(rerr)?;
            if g != mem.load_page(p).map_err(rerr)? {
                return Err(AssetError::Corrupt(format!("страница {p} с диска не совпала")));
            }
            decoded += dag.pages[p].decoded_bytes;
        }
    }
    let decode_s = t.elapsed().as_secs_f64() / 2.0; // половина времени — эталон из памяти
    let mut report = OpenWorldReport {
        gpk_path: path.display().to_string(),
        gpk_bytes,
        raw_page_bytes: raw,
        compressed_page_bytes: comp,
        compression_ratio: comp as f64 / raw.max(1) as f64,
        page_decode_mb_s: decoded as f64 / 1e6 / decode_s.max(1e-9),
        dag_build_ms,
        memory_budget_bytes: cfg.memory_bytes,
        gpu_slots: cfg.gpu_page_slots,
        ..OpenWorldReport::default()
    };
    let r = GpuDrivenRenderer::new_headless().map_err(rerr)?;
    report.backend = format!("gpu:{}", r.adapter_name());
    let mut streamer = GeometryStreamer::new(
        &assets,
        StreamConfig {
            memory_bytes: cfg.memory_bytes,
            ..StreamConfig::default()
        },
    )
    .map_err(rerr)?;
    let fcfg = FeedbackStreamConfig {
        batch_bytes: cfg.batch_bytes,
        max_batches_per_frame: cfg.max_batches_per_frame,
    };
    let mut scene = GpuDrivenScene::new(&r, cfg.width, cfg.height).map_err(rerr)?;
    let mut tiles = WorldTiles::new(cfg.tiles);
    let mut rebuild_ms = Vec::new();
    let mut run_hash = 0xcbf2_9ce4_8422_2325_u64;
    let sync = |scene: &mut GpuDrivenScene, streamer: &GeometryStreamer| -> Result<gera_render::gpu_driven::lod::PageSyncStats, RenderError> {
        let mut fetch = |a: usize, p: usize| -> Result<Vec<ClusterGeometry>, RenderError> {
            let dag = &assets[a];
            dag.pages[p]
                .clusters
                .iter()
                .map(|&c| {
                    streamer
                        .cluster(dag, a, c)
                        .cloned()
                        .ok_or_else(|| RenderError::InvalidScene("кластер не резидентен".into()))
                })
                .collect()
        };
        scene.sync_gpu_lod_pages(&r, &|a, p| streamer.is_resident(a, p), &mut fetch)
    };
    let mut view = LodView {
        fov_deg: 60.0,
        near: 0.05,
        far: 400.0,
        width: cfg.width,
        height: cfg.height,
        error_threshold: cfg.error_threshold,
        triangle_budget: u32::MAX,
        frustum_culling: true,
        ..LodView::default()
    };
    let total = cfg.frames.max(1) + 2 + cfg.timed_frames;
    let mut times = Vec::new();
    let mut enc = Vec::new();
    for f in 0..total {
        let fi = f.min(cfg.frames.max(1) - 1);
        let cam_w = world(cfg.start[0] + cfg.step * f64::from(fi), 3.0, cfg.start[1]);
        let tick = tiles.update(cam_w);
        report.tile_loads += tick.loaded;
        report.tile_unloads += tick.unloaded;
        let rebuilt = tick.changed || tick.origin_shift.is_some() || f == 0;
        if rebuilt {
            let t = Instant::now();
            let insts: Vec<VgInstance> = tiles.instances().iter().map(|i| instance(&tiles, i, &assets)).collect();
            report.max_instances = report.max_instances.max(insts.len());
            scene.set_gpu_lod(&r, &assets, &insts, cfg.gpu_page_slots).map_err(rerr)?;
            let st = sync(&mut scene, &streamer).map_err(rerr)?;
            report.gpu_pages_uploaded += st.uploaded_pages;
            rebuild_ms.push(t.elapsed().as_secs_f64() * 1000.0);
            report.rebuilds += 1;
        }
        let cl = tiles.to_local(cam_w);
        view.camera_position = cl;
        view.camera_target = [cl[0], cl[1] - 2.0, cl[2] - 30.0];
        let timed = f >= cfg.frames.max(1) + 2;
        if timed {
            let fr = scene.frame(&r, &view, GpuFrameOptions::default()).map_err(rerr)?;
            report.no_readback_bytes += fr.readback_bytes;
            times.push(fr.gpu_frame_ms);
            enc.push(fr.encode_ms);
            continue;
        }
        let fr = scene
            .frame(&r, &view, GpuFrameOptions { validate: true, feedback_readback: false })
            .map_err(rerr)?;
        let lod = fr.lod.clone().unwrap_or_default();
        let v = fr.validation.clone().unwrap_or_default();
        report.total_mismatched += lod.mismatched_slots;
        report.total_borderline += lod.borderline_slots;
        report.total_cut_violations += lod.cut_violations;
        report.total_missing_on_gpu += v.comparison.missing_on_gpu;
        for b in lod.gpu_lod_hash.bytes() {
            run_hash ^= u64::from(b);
            run_hash = run_hash.wrapping_mul(0x0100_0000_01b3);
        }
        let stream = streamer.stream_feedback(&assets, &fr.feedback_requests, &fcfg).map_err(rerr)?;
        report.disk_pages_loaded += stream.loaded_pages;
        report.disk_bytes_read += stream.loaded_bytes;
        report.pages_evicted += stream.evicted_pages;
        report.max_resident_bytes = report.max_resident_bytes.max(stream.resident_bytes);
        let st = sync(&mut scene, &streamer).map_err(rerr)?;
        report.gpu_pages_uploaded += st.uploaded_pages;
        report.max_gpu_slots_used = report.max_gpu_slots_used.max(st.slots_used);
        report.frames.push(OpenWorldFrame {
            camera_world_x: cam_w.0.x,
            instances: tick.instances,
            rebuilt,
            origin_shift: tick.origin_shift.is_some(),
            gpu_selected: lod.gpu_selected,
            mismatched_slots: lod.mismatched_slots,
            borderline_slots: lod.borderline_slots,
            visible_triangles: v.visible_triangles,
            disk_pages: stream.loaded_pages,
            disk_bytes: stream.loaded_bytes,
            resident_bytes: stream.resident_bytes,
            gpu_slots_used: st.slots_used,
        });
    }
    report.origin_shifts = tiles.origin_shifts;
    report.precision = tiles.precision();
    rebuild_ms.sort_by(f64::total_cmp);
    times.sort_by(f64::total_cmp);
    enc.sort_by(f64::total_cmp);
    report.rebuild_ms_median = rebuild_ms.get(rebuild_ms.len() / 2).copied().unwrap_or(0.0);
    report.no_readback_frame_ms = times.get(times.len() / 2).copied().unwrap_or(0.0);
    report.cpu_encode_ms = enc.get(enc.len() / 2).copied().unwrap_or(0.0);
    report.run_hash = format!("{run_hash:016x}");
    report.ok = report.total_mismatched == report.total_borderline
        && report.total_cut_violations == 0
        && report.total_missing_on_gpu == 0
        && report.no_readback_bytes == 0
        && report.max_resident_bytes <= report.memory_budget_bytes
        && report.disk_pages_loaded > 0
        && report.origin_shifts > 0
        && report.precision.floating_origin_error_m < 1e-3;
    Ok(report)
}
