#![allow(clippy::expect_used)]

use gera_assets::{GpkArchive, GpkBuilder};
use gera_nav::{
    AgentConfig, CrowdConfig, CrowdSim, NavMesh, NavPathQuery, add_navmesh_to_gpk,
    agent_config_json_schema, find_path, load_navmesh_from_gpk, nav_query_json_schema,
    procedural_arena_triangles,
};

#[test]
fn navmesh_build_and_path_are_bit_exact_deterministic() {
    let tris = procedural_arena_triangles();
    let cfg = AgentConfig::default();

    let nav_a = NavMesh::build_from_triangles(&tris, &cfg).expect("build A");
    let nav_b = NavMesh::build_from_triangles(&tris, &cfg).expect("build B");
    assert_eq!(nav_a.navmesh_hash, nav_b.navmesh_hash);
    assert_eq!(nav_a.walkable_cells, nav_b.walkable_cells);
    assert!(nav_a.walkable_cells > 100);

    let q = NavPathQuery {
        start: [-7.0, 0.0, 0.0],
        goal: [7.0, 0.0, 0.0],
        smooth: true,
    };
    let path_a = find_path(&nav_a, &q);
    let path_b = find_path(&nav_b, &q);
    assert!(path_a.found, "path around central wall must exist");
    assert_eq!(path_a.path_hash, path_b.path_hash);
    assert_eq!(path_a.waypoints, path_b.waypoints);
    // Straight distance is 14m; detour around [-1..1]x[-5..5] wall must be > 15m.
    assert!(path_a.total_length > 15.0, "must detour around wall: {}", path_a.total_length);
    // Funnel smoothing should drastically reduce waypoint count vs raw cells.
    assert!(
        path_a.waypoints.len() < path_a.raw_cell_count / 2,
        "smoothed waypoints {} should be much fewer than raw cells {}",
        path_a.waypoints.len(),
        path_a.raw_cell_count
    );
}

#[test]
fn navmesh_gpk_roundtrip_is_bit_exact() {
    let tris = procedural_arena_triangles();
    let cfg = AgentConfig::default();
    let nav = NavMesh::build_from_triangles(&tris, &cfg).expect("build");

    let mut b1 = GpkBuilder::new();
    add_navmesh_to_gpk(&mut b1, "arena_nav", &nav).expect("add1");
    let bytes1 = b1.build().expect("gpk1");

    let mut b2 = GpkBuilder::new();
    add_navmesh_to_gpk(&mut b2, "arena_nav", &nav).expect("add2");
    let bytes2 = b2.build().expect("gpk2");

    assert_eq!(bytes1, bytes2, ".gpk bytes must be bit-identical");

    let archive = GpkArchive::from_bytes(&bytes1).expect("open gpk");
    let loaded = load_navmesh_from_gpk(&archive, "arena_nav").expect("load navmesh");
    assert_eq!(loaded.navmesh_hash, nav.navmesh_hash);
    assert_eq!(loaded.walkable_cells, nav.walkable_cells);
    assert_eq!(loaded.flags, nav.flags);
}

#[test]
fn orca_crowd_avoids_head_on_collisions_deterministically() {
    let build_crowd = || {
        let mut sim = CrowdSim::new(CrowdConfig::default());
        // 8 agents arranged on a circle of radius 6m moving toward opposite points.
        let n = 8usize;
        for i in 0..n {
            let angle = (i as f32) * std::f32::consts::TAU / (n as f32);
            let r = 5.5 + ((i % 3) as f32) * 0.5;
            let x = angle.cos() * r;
            let z = angle.sin() * r;
            sim.add_agent([x, z], [-x, -z], 0.35, 3.0);
        }
        sim
    };

    let mut sim_a = build_crowd();
    let mut sim_b = build_crowd();
    for _ in 0..420 {
        sim_a.step(None);
        sim_b.step(None);
    }

    let rep_a = sim_a.report();
    let rep_b = sim_b.report();
    assert_eq!(rep_a.crowd_hash, rep_b.crowd_hash);
    assert_eq!(rep_a.collisions, 0, "ORCA must prevent agent overlaps");
    assert!(
        rep_a.mean_goal_distance < 1.0,
        "agents should reach opposite goals, mean_dist={}",
        rep_a.mean_goal_distance
    );
}

#[test]
fn json_schemas_are_valid_objects() {
    let q_schema = nav_query_json_schema();
    assert!(q_schema.is_object());
    assert!(q_schema.get("properties").is_some());

    let c_schema = agent_config_json_schema();
    assert!(c_schema.is_object());
    assert!(c_schema.get("properties").is_some());
}
