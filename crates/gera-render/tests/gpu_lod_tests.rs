#![allow(clippy::expect_used, clippy::unwrap_used)]
//! GPU-выбор LOD-разреза DAG без CPU-списка кандидатов (Этап 16).

use gera_render::gpu_driven::lod::{LodHierarchy, run_gpu_lod_world};
use gera_render::gpu_driven::{LargeWorldConfig, build_large_world};

#[test]
fn lod_hierarchy_is_monotone_and_covers_all_clusters() {
    let cfg = LargeWorldConfig { grid: 2, detail: 24, ..Default::default() };
    let (assets, _, _) = build_large_world(&cfg).unwrap();
    for dag in &assets {
        let h = LodHierarchy::build(dag).unwrap();
        let mut seen = vec![0u32; dag.clusters.len()];
        for &c in &h.leaf_clusters {
            seen[c as usize] += 1;
        }
        assert!(seen.iter().all(|&s| s == 1), "каждый кластер ровно в одном листе");
        for g in &dag.groups {
            for &ch in &g.children {
                if let Some(p) = dag.clusters[ch].producer {
                    assert!(h.group_error[g.id] >= h.group_error[p]);
                    let (a, b) = (h.group_sphere[g.id], h.group_sphere[p]);
                    let d = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
                    assert!(d + b[3] <= a[3] * 1.0001 + 1e-5, "сфера потребителя охватывает источник");
                }
            }
        }
        for n in &h.nodes {
            assert!(n.child_count as usize <= 4 && n.leaf_count as usize <= 8);
        }
    }
}

#[test]
fn gpu_lod_matches_cpu_reference_with_streaming() {
    let cfg = LargeWorldConfig {
        grid: 6,
        detail: 24,
        frames: 4,
        timed_frames: 2,
        width: 160,
        height: 120,
        camera_step: 0.6,
        ..Default::default()
    };
    let r = run_gpu_lod_world(&cfg, 6).unwrap();
    eprintln!("slots={}/{} uploaded={} deferred={} evicted={} loaded_bytes={}", r.gpu_slots_used, r.gpu_slots, r.gpu_pages_uploaded, r.gpu_pages_deferred, r.pages_evicted, r.loaded_bytes);
    for f in &r.frames {
        eprintln!("x={} sel={}/{} mism={} border={} viol={} early={} late={} fb={} loaded={}", f.camera_x, f.lod.gpu_selected, f.lod.cpu_selected, f.lod.mismatched_slots, f.lod.borderline_slots, f.lod.cut_violations, f.early, f.late, f.feedback_requests, f.loaded_pages);
    }
    assert!(r.ok, "{r:?}");
    assert!(r.frames.iter().all(|f| f.lod.cpu_selected > 0));
    assert_eq!(r.no_readback_bytes, 0);
    assert!(r.pages_loaded > 0, "GPU-обратная связь должна запросить страницы");
}


#[test]
fn compressed_pages_roundtrip_memory_and_disk() {
    use gera_render::virtual_geometry::ClusterDag;
    let cfg = LargeWorldConfig { grid: 2, detail: 32, ..Default::default() };
    let (assets, _, _) = build_large_world(&cfg).unwrap();
    let dag = &assets[0];
    let mut c = dag.clone();
    let (before, after) = c.compress_pages().unwrap();
    eprintln!("pages={} raw={before} compressed={after} ratio={:.3}", c.pages.len(), after as f64 / before as f64);
    assert!(after < before);
    assert_eq!(c.compressed_pages(), c.pages.len());
    for p in 0..dag.pages.len() {
        assert_eq!(dag.load_page(p).unwrap(), c.load_page(p).unwrap());
    }
    let baked = c.bake_bytes().unwrap();
    let path = std::env::temp_dir().join(format!("gera-p16-{}.gcd", std::process::id()));
    std::fs::write(&path, &baked).unwrap();
    let f = ClusterDag::open_baked_file(&path, 0, baked.len() as u64).unwrap();
    assert!(f.is_file_backed());
    for p in 0..dag.pages.len() {
        assert_eq!(dag.load_page(p).unwrap(), f.load_page(p).unwrap());
    }
    let _ = std::fs::remove_file(&path);
}

