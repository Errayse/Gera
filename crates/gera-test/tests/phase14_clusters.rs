#![allow(clippy::panic_in_result_fn)]
use std::path::PathBuf;
use std::sync::Arc;

use gera_assets::cluster_dag::{DEFAULT_DAG_ASSET, load_cluster_dag, open_cluster_dag_file};
use gera_assets::{AssetKind, GpkArchive};
use gera_render::cluster_cull::{CullInput, GpuClusterCuller, cull_clusters_cpu};
use gera_render::virtual_geometry::{
    ClusterDag, DagBuildOptions, LodView, StreamConfig, select_lod,
};
use gera_test::clusters::{
    ClusterArgs, culling_instances, demo_bake_bytes, demo_depth, stream_all,
};

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("gera-p14-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&p).ok();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn baked_dag_roundtrip_and_legacy_archive() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Temp::new("roundtrip");
    let mesh = gera_render::meshlet::unit_sphere(32, 16);
    let built = ClusterDag::build(&mesh, DagBuildOptions::default())?;
    let mut legacy = gera_assets::GpkBuilder::new();
    legacy.add_mesh(
        "mesh:old",
        gera_assets::BakedMesh::bake(mesh.vertices.clone(), mesh.indices.clone()),
        None,
        vec![],
    )?;
    let old = GpkArchive::from_bytes(&legacy.build()?)?;
    assert!(old.contains("mesh:old"));
    let bytes = gera_test::clusters::bake_archive(&old, None)?;
    let path = dir.0.join("dag.gpk");
    std::fs::write(&path, &bytes)?;
    let archive = GpkArchive::from_file(&path)?;
    assert_eq!(archive.kind_of("dag:mesh:old"), Some(AssetKind::ClusterDag));
    assert_eq!(
        archive.mesh_view("mesh:old").map(|m| m.indices.to_vec()),
        Some(mesh.indices.clone())
    );
    let loaded = open_cluster_dag_file(&path, Some("dag:mesh:old"))?;
    assert!(loaded.is_file_backed());
    assert_eq!(loaded.build_hash, built.build_hash);
    assert_eq!(loaded.clusters, built.clusters);
    assert_eq!(loaded.groups, built.groups);
    assert_eq!(loaded.pages, built.pages);
    for p in 0..built.pages.len() {
        assert_eq!(
            format!("{:?}", loaded.load_page(p)?),
            format!("{:?}", built.load_page(p)?)
        );
    }
    gera_assets::cluster_dag::verify_cluster_dag(&archive, "dag:mesh:old")?;
    let memory = load_cluster_dag(&archive, "dag:mesh:old")?;
    assert_eq!(memory.bake_bytes()?, built.bake_bytes()?);

    let mut bad = built.bake_bytes()?;
    bad[0] ^= 0xff;
    assert!(ClusterDag::from_baked_bytes(&bad).is_err());
    assert!(ClusterDag::from_baked_bytes(&bad[..8]).is_err());
    Ok(())
}

#[test]
fn gpu_culling_keeps_every_cpu_visible_cluster() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Temp::new("cull");
    let path = dir.0.join("dag.gpk");
    std::fs::write(&path, demo_bake_bytes(32, 16)?)?;
    let dag = open_cluster_dag_file(&path, Some(DEFAULT_DAG_ASSET))?;
    let instances = culling_instances(&dag, 1);
    let assets = Arc::new(vec![dag]);
    let view = LodView {
        triangle_budget: 8000,
        ..Default::default()
    };
    let all = LodView {
        frustum_culling: false,
        ..view
    };
    let streamer = stream_all(assets.clone(), &instances, &all, StreamConfig::default())?;
    assert!(streamer.stats().worker_reads > 0);
    assert_eq!(streamer.stats().in_flight_pages, 0);
    let sel = select_lod(&assets, &instances, &all, Some(streamer.streamer()))?;
    let full = select_lod(&assets, &instances, &all, None)?;
    assert_eq!(sel.clusters, full.clusters);
    let input = CullInput::from_selection(&assets, &instances, &sel, Some(streamer.streamer()))?;
    let (previous, current) = demo_depth()?;
    let cpu = cull_clusters_cpu(&input, &view, Some(&previous), Some(&current))?;
    assert!(cpu.early > 0 && cpu.late > 0);
    assert!(cpu.frustum_culled > 0 && cpu.occluded > 0);
    let again = cull_clusters_cpu(&input, &view, Some(&previous), Some(&current))?;
    assert_eq!(cpu, again);

    match GpuClusterCuller::new_headless() {
        Ok(gpu) => {
            let g = gpu.cull(&input, &view, Some(&previous), Some(&current))?;
            let c = cpu.compare(&g)?;
            println!("adapter={} {c:?}", gpu.adapter_name());
            assert_eq!(c.missing_on_gpu, 0, "{c:?}");
            for (prev, cur) in [(None, None), (None, Some(&current)), (Some(&current), None)] {
                let a = cull_clusters_cpu(&input, &view, prev, cur)?;
                let b = gpu.cull(&input, &view, prev, cur)?;
                assert_eq!(a.compare(&b)?.missing_on_gpu, 0);
            }
            let empty = gpu.cull(&CullInput::default(), &view, None, None)?;
            assert!(empty.visible.is_empty());
        }
        Err(gera_render::RenderError::AdapterNotFound(e)) => {
            println!("GPU adapter unavailable: {e}");
        }
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

#[test]
fn streaming_respects_memory_budget() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = demo_bake_bytes(32, 16)?;
    let archive = GpkArchive::from_bytes(&bytes)?;
    let dag = load_cluster_dag(&archive, DEFAULT_DAG_ASSET)?;
    let instances = culling_instances(&dag, 1);
    let budget = dag.pinned_bytes() + dag.pages.iter().map(|p| p.decoded_bytes).max().unwrap_or(0);
    let assets = Arc::new(vec![dag]);
    let view = LodView {
        triangle_budget: 100_000,
        frustum_culling: false,
        ..Default::default()
    };
    let s = stream_all(
        assets.clone(),
        &instances,
        &view,
        StreamConfig {
            memory_bytes: budget,
            max_pages_per_frame: 1,
            ..Default::default()
        },
    )?;
    assert!(s.stats().resident_bytes <= budget);
    let sel = select_lod(&assets, &instances, &view, Some(s.streamer()))?;
    for (i, cs) in sel.clusters.iter().enumerate() {
        for &c in cs {
            let page = assets[instances[i].asset].clusters[c].page;
            assert!(s.is_resident(0, page));
        }
    }
    let report = gera_test::clusters::call(&ClusterArgs {
        backend: Some("cpu".into()),
        triangle_budget: Some(2000),
        ..Default::default()
    })?;
    assert_eq!(report["ok"], true);
    Ok(())
}
