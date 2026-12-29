//! `gera-nav` — deterministic navigation mesh/grid, A* + funnel string-pulling,
//! and ORCA local avoidance for the Gera engine (`unsafe_code = "forbid"`).

pub mod avoidance;
pub mod config;
pub mod error;
pub mod gpk;
pub mod grid;
pub mod pathfind;

pub use avoidance::{CrowdSim, CrowdStepReport};
pub use config::{AgentConfig, CrowdAgentInit, CrowdConfig, NavPathQuery};
pub use error::NavError;
pub use gpk::{
    GNV_MAGIC, GNV_VERSION, GpkNavHeader, add_navmesh_to_gpk, bake_navmesh_bytes,
    load_navmesh_bytes, load_navmesh_from_gpk,
};
pub use grid::{CELL_ERODED, CELL_WALKABLE, MAX_GRID_CELLS, NavMesh, NavMeshSummary};
pub use pathfind::{NavPathResult, compute_path_hash, find_path};

use schemars::schema_for;
use serde_json::Value;

/// Draft 2020-12 JSON Schema for `NavPathQuery` requests.
pub fn nav_query_json_schema() -> Value {
    serde_json::to_value(schema_for!(NavPathQuery)).unwrap_or(Value::Null)
}

/// Draft 2020-12 JSON Schema for `AgentConfig` navmesh build parameters.
pub fn agent_config_json_schema() -> Value {
    serde_json::to_value(schema_for!(AgentConfig)).unwrap_or(Value::Null)
}

/// Build a canonical procedural arena (floor + central wall obstacle + ramp) for demos, tests, and benchmarks.
pub fn procedural_arena_triangles() -> Vec<[gera_math::Vec3; 3]> {
    use gera_math::Vec3;
    let mut tris = Vec::new();

    // 20x20m flat floor at y = 0.0 (from -10 to +10 on X and Z)
    let f0 = Vec3::new(-10.0, 0.0, -10.0);
    let f1 = Vec3::new(10.0, 0.0, -10.0);
    let f2 = Vec3::new(10.0, 0.0, 10.0);
    let f3 = Vec3::new(-10.0, 0.0, 10.0);
    tris.push([f0, f2, f1]);
    tris.push([f0, f3, f2]);

    // Central wall obstacle: x in [-1.0, 1.0], z in [-5.0, 5.0], height y = 2.5m
    push_box_triangles(&mut tris, Vec3::new(-1.0, 0.0, -5.0), Vec3::new(1.0, 2.5, 5.0));

    // Side pillar obstacle: x in [3.5, 5.5], z in [-2.5, 2.5], height y = 2.5m
    push_box_triangles(&mut tris, Vec3::new(3.5, 0.0, -2.5), Vec3::new(5.5, 2.5, 2.5));

    tris
}

fn push_box_triangles(tris: &mut Vec<[gera_math::Vec3; 3]>, min: gera_math::Vec3, max: gera_math::Vec3) {
    use gera_math::Vec3;
    let v = [
        Vec3::new(min.x, min.y, min.z),
        Vec3::new(max.x, min.y, min.z),
        Vec3::new(max.x, max.y, min.z),
        Vec3::new(min.x, max.y, min.z),
        Vec3::new(min.x, min.y, max.z),
        Vec3::new(max.x, min.y, max.z),
        Vec3::new(max.x, max.y, max.z),
        Vec3::new(min.x, max.y, max.z),
    ];
    let faces = [
        (3, 2, 6, 7), // +Y top
        (0, 1, 2, 3), // -Z
        (5, 4, 7, 6), // +Z
        (4, 0, 3, 7), // -X
        (1, 5, 6, 2), // +X
    ];
    for (a, b, c, d) in faces {
        tris.push([v[a], v[b], v[c]]);
        tris.push([v[a], v[c], v[d]]);
    }
}
