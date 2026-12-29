use std::cmp::Ordering;
use std::collections::BinaryHeap;

use gera_assets::fnv1a64;
use gera_math::Vec3;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::NavPathQuery;
use crate::grid::{NavMesh, canonical_f32_bits};

/// Result of a deterministic A* (+ optional funnel/string-pulling) path query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NavPathResult {
    pub found: bool,
    pub waypoints: Vec<[f32; 3]>,
    pub raw_cell_count: usize,
    pub expanded_nodes: usize,
    pub total_length: f32,
    pub smoothed: bool,
    pub path_hash: String,
    pub navmesh_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenNode {
    /// `f = g + h` encoded as canonical IEEE-754 bits (monotonic for finite non-negative f32).
    f_bits: u32,
    /// Heuristic `h` bits used as secondary tie-breaker.
    h_bits: u32,
    /// Flat cell index used as final deterministic tie-breaker.
    cell: u32,
}

impl Ord for OpenNode {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse order for BinaryHeap (min-heap).
        other
            .f_bits
            .cmp(&self.f_bits)
            .then_with(|| other.h_bits.cmp(&self.h_bits))
            .then_with(|| other.cell.cmp(&self.cell))
    }
}

impl PartialOrd for OpenNode {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Octile distance heuristic in meters for 8-connected grids.
#[inline]
fn octile_heuristic(ax: u32, az: u32, bx: u32, bz: u32, cell_size: f32) -> f32 {
    let dx = ax.abs_diff(bx) as f32;
    let dz = az.abs_diff(bz) as f32;
    let diag = dx.min(dz);
    let straight = dx.max(dz) - diag;
    (straight + diag * std::f32::consts::SQRT_2) * cell_size
}

/// Execute a deterministic A* path query with optional funnel/string-pulling smoothing.
pub fn find_path(nav: &NavMesh, query: &NavPathQuery) -> NavPathResult {
    let start_pos = Vec3::from_array(query.start);
    let goal_pos = Vec3::from_array(query.goal);
    let nav_hash = nav.hash_hex();

    let (Some((sx, sz)), Some((gx, gz))) = (
        nav.nearest_walkable_cell(start_pos, 6),
        nav.nearest_walkable_cell(goal_pos, 6),
    ) else {
        return empty_path(query.smooth, nav_hash);
    };

    let start_idx = nav.cell_index(sx, sz);
    let goal_idx = nav.cell_index(gx, gz);

    // Fast reject if start and goal lie in disconnected regions.
    if nav.regions[start_idx] == 0 || nav.regions[start_idx] != nav.regions[goal_idx] {
        return empty_path(query.smooth, nav_hash);
    }

    if start_idx == goal_idx {
        let p = nav.cell_center_world(sx, sz).to_array();
        let waypoints = vec![p];
        let path_hash = compute_path_hash(&waypoints);
        return NavPathResult {
            found: true,
            waypoints,
            raw_cell_count: 1,
            expanded_nodes: 1,
            total_length: 0.0,
            smoothed: query.smooth,
            path_hash,
            navmesh_hash: nav_hash,
        };
    }

    let total = (nav.width as usize) * (nav.depth as usize);
    let mut g_score = vec![f32::INFINITY; total];
    let mut came_from = vec![u32::MAX; total];
    let mut closed = vec![false; total];
    let mut open = BinaryHeap::new();

    g_score[start_idx] = 0.0;
    let h0 = octile_heuristic(sx, sz, gx, gz, nav.cell_size);
    open.push(OpenNode {
        f_bits: canonical_f32_bits(h0),
        h_bits: canonical_f32_bits(h0),
        cell: start_idx as u32,
    });

    // Fixed deterministic neighbor iteration order (4 cardinal + 4 diagonal).
    const DIRS: [(i32, i32, f32); 8] = [
        (1, 0, 1.0),
        (-1, 0, 1.0),
        (0, 1, 1.0),
        (0, -1, 1.0),
        (1, 1, std::f32::consts::SQRT_2),
        (1, -1, std::f32::consts::SQRT_2),
        (-1, 1, std::f32::consts::SQRT_2),
        (-1, -1, std::f32::consts::SQRT_2),
    ];

    let mut expanded_nodes = 0usize;
    let mut reached = false;

    while let Some(node) = open.pop() {
        let curr = node.cell as usize;
        if closed[curr] {
            continue;
        }
        closed[curr] = true;
        expanded_nodes += 1;

        if curr == goal_idx {
            reached = true;
            break;
        }

        let cx = (curr % (nav.width as usize)) as u32;
        let cz = (curr / (nav.width as usize)) as u32;
        let curr_g = g_score[curr];

        for &(dx, dz, step_mul) in &DIRS {
            let nx_i = cx as i32 + dx;
            let nz_i = cz as i32 + dz;
            if nx_i < 0 || nz_i < 0 || nx_i >= nav.width as i32 || nz_i >= nav.depth as i32 {
                continue;
            }
            let nx = nx_i as u32;
            let nz = nz_i as u32;
            let nidx = nav.cell_index(nx, nz);
            if closed[nidx] || !nav.can_step(cx, cz, nx, nz) {
                continue;
            }
            // Prevent diagonal corner-cutting across non-walkable cells.
            if dx != 0 && dz != 0 {
                let adj1_x = (cx as i32 + dx) as u32;
                let adj2_z = (cz as i32 + dz) as u32;
                if !nav.can_step(cx, cz, adj1_x, cz) || !nav.can_step(cx, cz, cx, adj2_z) {
                    continue;
                }
            }

            let tentative_g = curr_g + step_mul * nav.cell_size;
            if tentative_g < g_score[nidx] {
                g_score[nidx] = tentative_g;
                came_from[nidx] = curr as u32;
                let h = octile_heuristic(nx, nz, gx, gz, nav.cell_size);
                let f = tentative_g + h;
                open.push(OpenNode {
                    f_bits: canonical_f32_bits(f),
                    h_bits: canonical_f32_bits(h),
                    cell: nidx as u32,
                });
            }
        }
    }

    if !reached {
        return empty_path(query.smooth, nav_hash);
    }

    // Reconstruct raw cell chain from goal back to start.
    let mut cell_path: Vec<(u32, u32)> = Vec::new();
    let mut cur = goal_idx;
    while cur != start_idx {
        cell_path.push(((cur % (nav.width as usize)) as u32, (cur / (nav.width as usize)) as u32));
        let prev = came_from[cur];
        if prev == u32::MAX {
            return empty_path(query.smooth, nav_hash);
        }
        cur = prev as usize;
    }
    cell_path.push((sx, sz));
    cell_path.reverse();

    let raw_cell_count = cell_path.len();
    let final_cells = if query.smooth {
        string_pull_cells(nav, &cell_path)
    } else {
        cell_path
    };

    let waypoints: Vec<[f32; 3]> = final_cells
        .iter()
        .map(|&(x, z)| nav.cell_center_world(x, z).to_array())
        .collect();

    let mut total_length = 0.0_f32;
    for pair in waypoints.windows(2) {
        let a = Vec3::from_array(pair[0]);
        let b = Vec3::from_array(pair[1]);
        total_length += a.distance(b);
    }

    let path_hash = compute_path_hash(&waypoints);
    NavPathResult {
        found: true,
        waypoints,
        raw_cell_count,
        expanded_nodes,
        total_length,
        smoothed: query.smooth,
        path_hash,
        navmesh_hash: nav_hash,
    }
}

/// Deterministic funnel / string-pulling over the walkable heightfield grid
/// using supercover line-of-sight checks.
fn string_pull_cells(nav: &NavMesh, cells: &[(u32, u32)]) -> Vec<(u32, u32)> {
    if cells.len() <= 2 {
        return cells.to_vec();
    }
    let mut out = Vec::with_capacity(cells.len());
    let mut anchor = 0usize;
    out.push(cells[anchor]);

    while anchor + 1 < cells.len() {
        let mut furthest = anchor + 1;
        // Scan forward for the furthest directly visible cell on the corridor.
        for candidate in (anchor + 2)..cells.len() {
            if has_walkable_los(nav, cells[anchor], cells[candidate]) {
                furthest = candidate;
            }
        }
        out.push(cells[furthest]);
        anchor = furthest;
    }
    out
}

/// Supercover grid line-of-sight check: every cell touched by the segment
/// between `a` and `b` must be walkable and satisfy `step_height`.
fn has_walkable_los(nav: &NavMesh, a: (u32, u32), b: (u32, u32)) -> bool {
    let mut x0 = a.0 as i32;
    let mut z0 = a.1 as i32;
    let x1 = b.0 as i32;
    let z1 = b.1 as i32;

    let dx = (x1 - x0).abs();
    let dz = (z1 - z0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sz = if z0 < z1 { 1 } else { -1 };
    let mut err = dx - dz;
    let mut prev = (a.0, a.1);

    loop {
        if x0 < 0 || z0 < 0 || x0 >= nav.width as i32 || z0 >= nav.depth as i32 {
            return false;
        }
        let curr = (x0 as u32, z0 as u32);
        if curr != prev && !nav.can_step(prev.0, prev.1, curr.0, curr.1) {
            return false;
        }
        prev = curr;
        if x0 == x1 && z0 == z1 {
            return true;
        }
        let e2 = err * 2;
        let step_x = e2 > -dz;
        let step_z = e2 < dx;
        if step_x && step_z {
            // Supercover: check both orthogonal corner cells so the line never clips an obstacle corner.
            let c1 = ((x0 + sx) as u32, z0 as u32);
            let c2 = (x0 as u32, (z0 + sz) as u32);
            if !nav.can_step(curr.0, curr.1, c1.0, c1.1)
                || !nav.can_step(curr.0, curr.1, c2.0, c2.1)
            {
                return false;
            }
            err -= dz;
            err += dx;
            x0 += sx;
            z0 += sz;
        } else if step_x {
            err -= dz;
            x0 += sx;
        } else {
            err += dx;
            z0 += sz;
        }
    }
}

/// Compute a deterministic 16-char hex FNV-1a 64-bit hash over all waypoint bits.
pub fn compute_path_hash(waypoints: &[[f32; 3]]) -> String {
    let mut bytes = Vec::with_capacity(8 + waypoints.len() * 12);
    bytes.extend_from_slice(&(waypoints.len() as u64).to_le_bytes());
    for wp in waypoints {
        for &c in wp {
            bytes.extend_from_slice(&canonical_f32_bits(c).to_le_bytes());
        }
    }
    format!("{:016x}", fnv1a64(&bytes))
}

fn empty_path(smoothed: bool, navmesh_hash: String) -> NavPathResult {
    NavPathResult {
        found: false,
        waypoints: Vec::new(),
        raw_cell_count: 0,
        expanded_nodes: 0,
        total_length: 0.0,
        smoothed,
        path_hash: compute_path_hash(&[]),
        navmesh_hash,
    }
}
