//! Запекание, страничная загрузка и двухпроходное отсечение кластеров для CLI и MCP.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use gera_assets::cluster_dag::{DEFAULT_DAG_ASSET, add_cluster_dag, open_cluster_dag_file};
use gera_assets::{AssetKind, GpkArchive, GpkBuilder};
use gera_math::Mat4;
use gera_render::cluster_cull::{CullInput, DepthPyramid, GpuClusterCuller, cull_clusters_cpu};
use gera_render::virtual_geometry::async_stream::AsyncGeometryStreamer;
use gera_render::virtual_geometry::{
    ClusterDag, DagBuildOptions, LodView, StreamConfig, VgInstance, select_lod,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ClusterArgs {
    /// inspect, bake или cull (по умолчанию).
    pub action: Option<String>,
    /// .gpk с запечённым DAG или исходный .gpk для bake. Без пути — демо-сфера.
    pub path: Option<String>,
    /// Имя DAG в архиве.
    pub asset: Option<String>,
    /// Имя исходного меша; без него запекаются все меши.
    pub mesh: Option<String>,
    /// Выходной .gpk для bake.
    pub out: Option<String>,
    /// auto (по умолчанию), gpu или cpu.
    pub backend: Option<String>,
    pub triangle_budget: Option<u32>,
    /// Число повторений демонстрационной сетки, 1..=32.
    pub repeat: Option<u32>,
    /// Бюджет памяти страниц, КиБ.
    pub memory_kib: Option<usize>,
    /// Дополнительно сохранить PNG.
    pub out_png: Option<String>,
}

pub fn demo_bake_bytes(segments: u32, rings: u32) -> Result<Vec<u8>, String> {
    let mesh = gera_render::meshlet::unit_sphere(segments, rings);
    pack_mesh(mesh)
}

pub fn pack_mesh(mesh: gera_render::MeshData) -> Result<Vec<u8>, String> {
    let dag = ClusterDag::build(&mesh, DagBuildOptions::default()).map_err(e)?;
    let mut b = GpkBuilder::new();
    b.add_mesh(
        "mesh:source",
        gera_assets::compiler::BakedMesh::bake(mesh.vertices, mesh.indices),
        None,
        Vec::new(),
    )
    .map_err(e)?;
    add_cluster_dag(&mut b, DEFAULT_DAG_ASSET, &dag).map_err(e)?;
    b.add_dependency(DEFAULT_DAG_ASSET, "mesh:source", "mesh");
    b.build().map_err(e)
}

pub fn bake(a: &ClusterArgs) -> Result<Value, String> {
    let out = a
        .out
        .as_deref()
        .ok_or("для bake требуется выходной файл out")?;
    let t0 = Instant::now();
    let bytes = if let Some(path) = &a.path {
        if Path::new(path).extension().and_then(|x| x.to_str()) != Some("gpk") {
            // Сцена компилируется вместе с DAG.
            let bytes =
                gera_assets::compiler::compile_scene_file_to_gpk(Path::new(path)).map_err(e)?;
            bake_archive(
                &GpkArchive::from_bytes(&bytes).map_err(e)?,
                a.mesh.as_deref(),
            )?
        } else {
            let archive = GpkArchive::from_file(path).map_err(e)?;
            bake_archive(&archive, a.mesh.as_deref())?
        }
    } else {
        demo_bake_bytes(64, 32)?
    };
    std::fs::write(out, &bytes).map_err(|x| format!("{out}: {x}"))?;
    let archive = GpkArchive::from_bytes(&bytes).map_err(e)?;
    let dags: Vec<Value> = archive
        .manifest()
        .assets
        .iter()
        .filter(|x| x.kind == AssetKind::ClusterDag)
        .map(|x| json!({"name": x.name, "bytes": x.byte_len, "sha256": x.sha256}))
        .collect();
    Ok(json!({
        "ok": true,
        "out": out,
        "bytes": bytes.len(),
        "sha256": gera_assets::sha256_hex(&bytes),
        "dags": dags,
        "bake_ms": t0.elapsed().as_secs_f64() * 1000.0,
    }))
}

/// Запечь меши существующего архива, сохранив все исходные ассеты.
pub fn bake_archive(archive: &GpkArchive, mesh: Option<&str>) -> Result<Vec<u8>, String> {
    let meshes: Vec<String> = match mesh {
        Some(m) => vec![m.to_owned()],
        None => archive
            .mesh_names()
            .into_iter()
            .map(str::to_owned)
            .collect(),
    };
    if meshes.is_empty() {
        return Err("в исходном архиве нет мешей".to_owned());
    }
    let mut b = GpkBuilder::from_archive(archive).map_err(e)?;
    for m in meshes {
        let name = format!("dag:{m}");
        if archive.contains(name.as_str()) {
            return Err(format!("архив уже содержит '{name}'"));
        }
        let data = gera_assets::cluster_dag::mesh_from_archive(archive, &m).map_err(e)?;
        gera_assets::cluster_dag::bake_mesh_dag(
            &mut b,
            name.clone(),
            &data,
            DagBuildOptions::default(),
        )
        .map_err(e)?;
        b.add_dependency(&name, &m, "mesh");
    }
    b.build().map_err(e)
}

/// Демонстрационная расстановка: видимые объекты, объекты вне пирамиды видимости
/// и перекрытые объекты. Шаблон зависит только от границ DAG.
pub fn culling_instances(dag: &ClusterDag, repeat: u32) -> Vec<VgInstance> {
    let radius = dag.bounds[3].max(1e-4);
    let center = gera_math::Vec3::new(dag.bounds[0], dag.bounds[1], dag.bounds[2]);
    let mut out = Vec::new();
    for r in 0..repeat {
        for row in 0..3 {
            for col in 0..7 {
                let x = (col as f32 - 3.0) * 3.4;
                let y = (row as f32 - 1.0) * 1.8;
                let z = -(r as f32) * 2.0;
                out.push(VgInstance {
                    asset: 0,
                    model: Mat4::from_translation(gera_math::Vec3::new(x, y, z))
                        * Mat4::from_scale(gera_math::Vec3::splat(0.8 / radius))
                        * Mat4::from_translation(-center),
                    material_id: 0,
                    entity_id: out.len() as u32 + 1,
                });
            }
        }
        out.push(VgInstance {
            asset: 0,
            model: Mat4::from_translation(gera_math::Vec3::new(0.0, 0.0, 20.0 + r as f32))
                * Mat4::from_translation(-center),
            material_id: 0,
            entity_id: out.len() as u32 + 1,
        });
    }
    out
}

/// Предыдущий и текущий буферы глубины с демонстрационными перекрывателями.
pub fn demo_depth() -> Result<(DepthPyramid, DepthPyramid), String> {
    let mut previous = DepthPyramid::filled(128, 64, 1.0).map_err(e)?;
    let mut current = DepthPyramid::filled(128, 64, 1.0).map_err(e)?;
    previous.fill_rect([0, 0, 96, 64], 0.2).map_err(e)?;
    current.fill_rect([0, 0, 32, 64], 0.2).map_err(e)?;
    Ok((previous, current))
}

pub fn load_or_demo(a: &ClusterArgs) -> Result<(ClusterDag, bool), String> {
    match &a.path {
        Some(p) => open_cluster_dag_file(Path::new(p), a.asset.as_deref())
            .map(|d| (d, true))
            .map_err(e),
        None => {
            let mesh = gera_render::meshlet::unit_sphere(48, 24);
            ClusterDag::build(&mesh, DagBuildOptions::default())
                .map(|d| (d, false))
                .map_err(e)
        }
    }
}

/// Загрузить страницы в несколько кадров асинхронного стриминга.
pub fn stream_all(
    assets: Arc<Vec<ClusterDag>>,
    instances: &[VgInstance],
    view: &LodView,
    config: StreamConfig,
) -> Result<AsyncGeometryStreamer, String> {
    let desired = select_lod(&assets, instances, view, None).map_err(e)?;
    let mut streamer = AsyncGeometryStreamer::new(assets, config).map_err(e)?;
    for _ in 0..4096 {
        let n = streamer.request(instances, &desired).map_err(e)?;
        streamer.poll(true).map_err(e)?;
        if n == 0 {
            break;
        }
    }
    Ok(streamer)
}

pub fn call(a: &ClusterArgs) -> Result<Value, String> {
    match a.action.as_deref().unwrap_or("cull") {
        "bake" => bake(a),
        "inspect" => {
            let t = Instant::now();
            let (dag, loaded) = load_or_demo(a)?;
            Ok(json!({
                "ok": true,
                "loaded_from_gpk": loaded,
                "file_backed": dag.is_file_backed(),
                "rebuilt": !loaded,
                "load_ms": t.elapsed().as_secs_f64() * 1000.0,
                "dag": dag.summary(),
                "pinned_bytes": dag.pinned_bytes(),
                "pages": dag.pages,
            }))
        }
        "cull" => cull(a),
        other => Err(format!(
            "неизвестное действие '{other}'; ожидается bake, inspect или cull"
        )),
    }
}

fn cull(a: &ClusterArgs) -> Result<Value, String> {
    let backend = a.backend.as_deref().unwrap_or("auto");
    if !matches!(backend, "auto" | "gpu" | "cpu") {
        return Err("backend должен быть auto, gpu или cpu".to_owned());
    }
    let repeat = a.repeat.unwrap_or(1);
    if !(1..=32).contains(&repeat) {
        return Err("repeat должен быть в диапазоне 1..=32".to_owned());
    }
    let t = Instant::now();
    let (dag, loaded) = load_or_demo(a)?;
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    let view = LodView {
        triangle_budget: a.triangle_budget.unwrap_or(20_000),
        frustum_culling: true,
        ..LodView::default()
    };
    // Разрез выбирается без отсечения экземпляров, чтобы проверить отсечение кластеров.
    let selection_view = LodView {
        frustum_culling: false,
        ..view
    };
    let instances = culling_instances(&dag, repeat);
    let summary = dag.summary();
    let file_backed = dag.is_file_backed();
    let assets = Arc::new(vec![dag]);
    let config = StreamConfig {
        memory_bytes: a
            .memory_kib
            .map_or(StreamConfig::default().memory_bytes, |k| {
                k.saturating_mul(1024)
            }),
        max_pages_per_frame: 16,
        ..Default::default()
    };
    let t = Instant::now();
    let streamer = stream_all(assets.clone(), &instances, &selection_view, config)?;
    let stream_ms = t.elapsed().as_secs_f64() * 1000.0;
    let selection = select_lod(
        &assets,
        &instances,
        &selection_view,
        Some(streamer.streamer()),
    )
    .map_err(e)?;
    let input =
        CullInput::from_selection(&assets, &instances, &selection, Some(streamer.streamer()))
            .map_err(e)?;
    let (previous, current) = demo_depth()?;
    let t = Instant::now();
    let cpu = cull_clusters_cpu(&input, &view, Some(&previous), Some(&current)).map_err(e)?;
    let cpu_ms = t.elapsed().as_secs_f64() * 1000.0;

    let mut gpu_error = None;
    let gpu = if backend == "cpu" {
        None
    } else {
        match GpuClusterCuller::new_headless() {
            Ok(g) => {
                let t = Instant::now();
                let r = g
                    .cull(&input, &view, Some(&previous), Some(&current))
                    .map_err(e)?;
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                Some((r, ms, g.adapter_name().to_owned()))
            }
            Err(gera_render::RenderError::AdapterNotFound(msg)) if backend == "auto" => {
                gpu_error = Some(msg);
                None
            }
            Err(x) => return Err(e(x)),
        }
    };
    let comparison = match &gpu {
        Some((g, _, _)) => Some(cpu.compare(g).map_err(e)?),
        None => None,
    };
    let conservative = comparison.as_ref().is_none_or(|c| c.missing_on_gpu == 0);
    let counts = |r: &gera_render::cluster_cull::CullResult| {
        json!({
            "backend": r.backend,
            "visible": r.visible.len(),
            "early": r.early,
            "late": r.late,
            "frustum_culled": r.frustum_culled,
            "occluded": r.occluded,
            "skipped": r.skipped,
            "visible_triangles": r.visible_triangles,
            "visibility_hash": r.visibility_hash,
        })
    };
    let mut out = json!({
        "ok": conservative,
        "loaded_from_gpk": loaded,
        "file_backed": file_backed,
        "rebuilt": !loaded,
        "dag": summary,
        "lod_hash": selection.lod_hash,
        "candidates": input.candidates.len(),
        "instances": instances.len(),
        "streaming": streamer.stats(),
        "cpu": counts(&cpu),
        "gpu": gpu.as_ref().map(|(g, _, _)| counts(g)),
        "comparison": comparison,
        "fallback_reason": gpu_error,
        "timings_ms": {
            "load": load_ms,
            "stream": stream_ms,
            "cpu": cpu_ms,
            "gpu": gpu.as_ref().map(|g| g.1),
        },
    });
    if let Some(path) = &a.out_png {
        let scene =
            gera_render::virtual_geometry::demo_from_dag(assets[0].clone(), config).map_err(e)?;
        let mut prepared = crate::virtual_scene::PreparedVirtualScene {
            scene,
            camera: view.camera(),
            warnings: Vec::new(),
        };
        let mut renderer = gera_render::GeraRenderer::new().map_err(e)?;
        let req = crate::virtual_scene::VirtualRenderRequest {
            triangle_budget: view.triangle_budget,
            ..Default::default()
        };
        let (frame, _) = crate::virtual_scene::render_prepared(&mut renderer, &mut prepared, &req)?;
        let png =
            gera_render::encode_png_rgba(frame.image.width, frame.image.height, &frame.image.rgba)
                .map_err(e)?;
        std::fs::write(path, &png).map_err(|x| format!("{path}: {x}"))?;
        out["png"] = json!({"path": path, "sha256": gera_assets::sha256_hex(&png)});
    }
    Ok(out)
}
