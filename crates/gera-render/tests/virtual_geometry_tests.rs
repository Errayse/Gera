#![allow(clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};

use gera_math::Mat4;
use gera_render::virtual_geometry::*;
use gera_render::{
    DdgiConfig, GeraRenderOptions, GeraRenderer, VisBufferMode, VisBufferOptions, unit_plane,
    unit_sphere,
};

#[test]
fn dag_is_deterministic_monotonic_and_reduces_geometry() {
    let mesh = unit_sphere(64, 32);
    let a = ClusterDag::build(&mesh, DagBuildOptions::default()).expect("dag");
    let b = ClusterDag::build(&mesh, DagBuildOptions::default()).expect("dag");
    assert_eq!(a.build_hash, b.build_hash);
    assert!(a.levels >= 3, "{:?}", a.summary());
    assert!(
        a.root_triangles() * 4 < a.original_triangles,
        "{:?}",
        a.summary()
    );
    for g in &a.groups {
        assert!(g.parent_triangles < g.child_triangles);
        for &c in &g.children {
            let child = &a.clusters[c];
            assert_eq!(child.consumer, Some(g.id));
            if let Some(p) = child.producer {
                let prev = &a.groups[p];
                assert!(g.error >= prev.error);
                assert!(prev.level < g.level);
                let d = ((0..3)
                    .map(|k| (g.bounds[k] - prev.bounds[k]).powi(2))
                    .sum::<f32>())
                .sqrt();
                assert!(d + prev.bounds[3] <= g.bounds[3] + 1e-4);
            }
        }
    }
}

fn assert_closed(dag: &ClusterDag, sel: &LodSelection) {
    let mut edges: BTreeMap<([u32; 3], [u32; 3]), i32> = BTreeMap::new();
    let key = |p: [f32; 3]| p.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
    let mut pages: BTreeMap<usize, Vec<ClusterGeometry>> = BTreeMap::new();
    let mut unique = BTreeSet::new();
    for &c in &sel.clusters[0] {
        assert!(unique.insert(c));
        let p = dag.clusters[c].page;
        let data = pages
            .entry(p)
            .or_insert_with(|| dag.load_page(p).expect("page"));
        let g = data.iter().find(|g| g.cluster == c).expect("cluster");
        for t in g.indices.as_chunks::<3>().0 {
            for k in 0..3 {
                let a = key(g.vertices[t[k] as usize].position);
                let b = key(g.vertices[t[(k + 1) % 3] as usize].position);
                *edges.entry((a, b)).or_default() += 1;
            }
        }
    }
    let mut bad = 0;
    for (&(a, b), &n) in &edges {
        if n != 1 || edges.get(&(b, a)).copied().unwrap_or(0) != 1 {
            bad += 1;
        }
    }
    assert_eq!(
        bad, 0,
        "трещина в разрезе LOD: triangles={} budget={}",
        sel.triangles, sel.triangle_budget
    );
}

#[test]
fn cuts_are_watertight_and_respect_triangle_budget() {
    let dag = ClusterDag::build(&unit_sphere(64, 32), DagBuildOptions::default()).expect("dag");
    let assets = vec![dag];
    let instances = vec![VgInstance {
        asset: 0,
        model: Mat4::from_scale(gera_math::Vec3::splat(2.0)),
        material_id: 0,
        entity_id: 1,
    }];
    let mut previous = 0;
    for budget in [assets[0].root_triangles(), 300, 800, 1600, 10_000] {
        let view = LodView {
            camera_position: [0.0, 0.0, 1.6],
            error_threshold: 0.0,
            triangle_budget: budget,
            ..Default::default()
        };
        let s = select_lod(&assets, &instances, &view, None).expect("cut");
        assert!(s.triangles <= budget);
        assert!(s.triangles >= previous);
        previous = s.triangles;
        assert_closed(&assets[0], &s);
        let again = select_lod(&assets, &instances, &view, None).expect("cut again");
        assert_eq!(s.lod_hash, again.lod_hash);
    }
    let near = LodView {
        camera_position: [0.0, 0.0, 2.0],
        error_threshold: 0.5,
        triangle_budget: 100_000,
        ..Default::default()
    };
    let far = LodView {
        camera_position: [0.0, 0.0, 150.0],
        ..near
    };
    let n = select_lod(&assets, &instances, &near, None).expect("near");
    let f = select_lod(&assets, &instances, &far, None).expect("far");
    assert!(n.triangles > f.triangles);
    assert_eq!(f.triangles, assets[0].root_triangles());
    let tiny = LodView {
        triangle_budget: 0,
        ..near
    };
    assert!(select_lod(&assets, &instances, &tiny, None).is_err());
}

#[test]
fn streaming_respects_memory_and_io_limits_and_reads_files() {
    let mut dag = ClusterDag::build(&unit_sphere(48, 24), DagBuildOptions::default()).expect("dag");
    let path = std::env::temp_dir().join(format!("gera-vg-{}.bin", std::process::id()));
    dag.spill_to_file(&path).expect("spill");
    assert!(dag.is_file_backed());
    let mut scene = demo_from_dag(
        dag,
        StreamConfig {
            memory_bytes: 16 * 1024 * 1024,
            max_bytes_per_frame: 1,
            max_pages_per_frame: 3,
        },
    )
    .expect("scene");
    let view = LodView {
        camera_position: [0.0, 0.0, 6.0],
        error_threshold: 0.0,
        triangle_budget: 3000,
        ..Default::default()
    };
    let first = scene.prepare(&view).expect("first");
    assert!(first.1.loaded_pages <= 3);
    assert!(first.1.pending_pages > 0);
    let desired = select_lod(&scene.assets, &scene.instances, &view, None).expect("desired");
    let mut done = false;
    for _ in 0..500 {
        let (s, st, _, _) = scene.prepare(&view).expect("frame");
        assert!(s.triangles <= view.triangle_budget);
        if st.pending_pages == 0 {
            assert_eq!(s.lod_hash, desired.lod_hash);
            done = true;
            break;
        }
    }
    assert!(done);

    let dag = scene.assets[0].clone();
    let min = dag.pinned_bytes();
    let largest = dag.pages.iter().map(|p| p.decoded_bytes).max().unwrap_or(0);
    let mut limited = demo_from_dag(
        dag,
        StreamConfig {
            memory_bytes: min + largest * 3,
            max_bytes_per_frame: usize::MAX,
            max_pages_per_frame: usize::MAX,
        },
    )
    .expect("limited");
    for i in 0..8 {
        let mut v = view;
        v.camera_position = [0.0, 0.0, if i % 2 == 0 { 5.0 } else { 18.0 }];
        let (s, st, _, _) = limited.prepare(&v).expect("limited frame");
        assert!(st.resident_bytes <= min + largest * 3);
        assert!(s.triangles <= v.triangle_budget);
        limited.assemble(&s).expect("resident geometry");
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn small_meshes_and_invalid_input_are_handled() {
    let plane = unit_plane();
    let dag = ClusterDag::build(&plane, DagBuildOptions::default()).expect("plane");
    assert!(!dag.roots.is_empty());
    let mut bad = plane;
    bad.indices.push(999_999);
    assert!(ClusterDag::build(&bad, DagBuildOptions::default()).is_err());
}

#[test]
fn virtual_geometry_renders_bit_exactly_through_visbuffer() {
    let mut a = demo_virtual_geometry(StreamConfig::default()).expect("demo");
    let mut b = demo_virtual_geometry(StreamConfig::default()).expect("demo");
    let mut renderer = GeraRenderer::new().expect("renderer");
    let before = renderer.mesh_count();
    let view = LodView {
        camera_position: [0.0, 0.5, 7.0],
        triangle_budget: 2500,
        error_threshold: 0.25,
        width: 160,
        height: 120,
        ..Default::default()
    };
    let opts = VisBufferOptions {
        render: GeraRenderOptions {
            width: 160,
            height: 120,
            enable_shadows: false,
            ..Default::default()
        },
        ddgi: DdgiConfig {
            enabled: false,
            ..Default::default()
        },
        mode: VisBufferMode::MeshletId,
    };
    let fa = a.render(&mut renderer, &view, opts).expect("render a");
    let fb = b.render(&mut renderer, &view, opts).expect("render b");
    assert_eq!(fa.image.rgba, fb.image.rgba);
    assert_eq!(fa.stats.lod_hash, fb.stats.lod_hash);
    assert!(fa.stats.triangles <= 2500);
    assert!(fa.stats.triangles > 0);
    assert_eq!(renderer.mesh_count(), before);
    let first = &fa.image.rgba[0..4];
    assert!(fa.image.rgba.as_chunks::<4>().0.iter().any(|p| p != first));
}
