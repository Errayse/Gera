//! Deterministic Broadphase collision detection: Spatial Hash Grid and Dynamic AABB Tree (BVH).
//!
//! Both backends are guaranteed to output canonically sorted, deduplicated candidate pairs
//! `(a, b)` with `a < b`.

use std::collections::BTreeMap;

use gera_math::{Aabb, Vec3};
use serde::{Deserialize, Serialize};

use crate::BodyType;

/// Broadphase acceleration structure selection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum BroadphaseMode {
    /// Uniform spatial hash grid — O(N) for dense, uniformly sized scenes.
    SpatialHash { cell_size: f32 },
    /// Dynamic AABB Tree (BVH) — O(N log N) for multi-scale open-world scenes.
    Bvh,
    /// Automatically selects between SpatialHash and BVH based on body count and size spread.
    #[default]
    Auto,
}

#[inline]
pub(crate) fn can_collide(
    a: usize,
    b: usize,
    body_types: &[BodyType],
    layers: &[u32],
    masks: &[u32],
) -> bool {
    if a == b {
        return false;
    }
    if body_types[a] == BodyType::Static && body_types[b] == BodyType::Static {
        return false;
    }
    (layers[a] & masks[b]) != 0 && (layers[b] & masks[a]) != 0
}

#[inline]
pub(crate) fn aabb_intersects(a: &Aabb, b: &Aabb) -> bool {
    a.min.x <= b.max.x
        && a.max.x >= b.min.x
        && a.min.y <= b.max.y
        && a.max.y >= b.min.y
        && a.min.z <= b.max.z
        && a.max.z >= b.min.z
}

#[inline]
fn aabb_union(a: &Aabb, b: &Aabb) -> Aabb {
    Aabb {
        min: a.min.min(b.min),
        max: a.max.max(b.max),
    }
}

/// Find all overlapping candidate pairs `(a, b)` with `a < b`, canonically sorted and deduplicated.
pub fn find_candidate_pairs(
    mode: BroadphaseMode,
    world_aabbs: &[Aabb],
    body_types: &[BodyType],
    layers: &[u32],
    masks: &[u32],
) -> Vec<(u32, u32)> {
    let n = world_aabbs.len();
    if n < 2 {
        return Vec::new();
    }

    let resolved = match mode {
        BroadphaseMode::Auto => select_auto_mode(world_aabbs),
        other => other,
    };

    match resolved {
        BroadphaseMode::SpatialHash { cell_size } => {
            spatial_hash_pairs(cell_size, world_aabbs, body_types, layers, masks)
        }
        BroadphaseMode::Bvh | BroadphaseMode::Auto => {
            let bvh = DynamicBvh::build(world_aabbs);
            bvh.find_pairs(world_aabbs, body_types, layers, masks)
        }
    }
}

fn select_auto_mode(world_aabbs: &[Aabb]) -> BroadphaseMode {
    let n = world_aabbs.len();
    if n < 32 {
        return BroadphaseMode::Bvh;
    }

    let mut extents = Vec::with_capacity(n);
    let mut min_ext = f32::MAX;
    let mut max_ext = 0.0_f32;

    for aabb in world_aabbs {
        let size = aabb.size();
        let ext = size.x.max(size.y).max(size.z).max(1e-3);
        extents.push(ext);
        if ext < min_ext {
            min_ext = ext;
        }
        if ext > max_ext {
            max_ext = ext;
        }
    }

    if n >= 64 && (max_ext / min_ext.max(1e-3)) > 8.0 {
        return BroadphaseMode::Bvh;
    }

    extents.sort_unstable_by(f32::total_cmp);
    let median = extents[extents.len() / 2];
    BroadphaseMode::SpatialHash {
        cell_size: (median * 2.0).clamp(0.5, 64.0),
    }
}

/// Deterministic Spatial Hash Grid broadphase.
pub fn spatial_hash_pairs(
    cell_size: f32,
    world_aabbs: &[Aabb],
    body_types: &[BodyType],
    layers: &[u32],
    masks: &[u32],
) -> Vec<(u32, u32)> {
    const MAX_CELLS_PER_BODY: i64 = 64;
    let inv_cell = 1.0 / cell_size.max(1e-3);
    let n = world_aabbs.len();

    let mut grid: BTreeMap<(i32, i32, i32), Vec<u32>> = BTreeMap::new();
    let mut large_bodies: Vec<u32> = Vec::new();

    for (i, aabb) in world_aabbs.iter().enumerate() {
        let min_x = (aabb.min.x * inv_cell).floor() as i64;
        let min_y = (aabb.min.y * inv_cell).floor() as i64;
        let min_z = (aabb.min.z * inv_cell).floor() as i64;
        let max_x = (aabb.max.x * inv_cell).floor() as i64;
        let max_y = (aabb.max.y * inv_cell).floor() as i64;
        let max_z = (aabb.max.z * inv_cell).floor() as i64;

        let dx = (max_x - min_x + 1).max(1);
        let dy = (max_y - min_y + 1).max(1);
        let dz = (max_z - min_z + 1).max(1);
        let cell_count = dx.saturating_mul(dy).saturating_mul(dz);

        if cell_count > MAX_CELLS_PER_BODY {
            large_bodies.push(i as u32);
            continue;
        }

        for cx in min_x..=max_x {
            for cy in min_y..=max_y {
                for cz in min_z..=max_z {
                    grid.entry((cx as i32, cy as i32, cz as i32))
                        .or_default()
                        .push(i as u32);
                }
            }
        }
    }

    let mut pairs: Vec<(u32, u32)> = Vec::new();

    for bucket in grid.values() {
        let len = bucket.len();
        if len < 2 {
            continue;
        }
        for p in 0..len {
            let a = bucket[p] as usize;
            for &b_u32 in &bucket[(p + 1)..len] {
                let b = b_u32 as usize;
                if can_collide(a, b, body_types, layers, masks)
                    && aabb_intersects(&world_aabbs[a], &world_aabbs[b])
                {
                    let lo = bucket[p].min(b_u32);
                    let hi = bucket[p].max(b_u32);
                    pairs.push((lo, hi));
                }
            }
        }
    }

    for &large_u32 in &large_bodies {
        let l = large_u32 as usize;
        for j in 0..n {
            if can_collide(l, j, body_types, layers, masks)
                && aabb_intersects(&world_aabbs[l], &world_aabbs[j])
            {
                let j_u32 = j as u32;
                let lo = large_u32.min(j_u32);
                let hi = large_u32.max(j_u32);
                pairs.push((lo, hi));
            }
        }
    }

    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

#[derive(Debug, Clone)]
struct BvhNode {
    aabb: Aabb,
    /// If `leaf_body != u32::MAX`, this is a leaf node holding `leaf_body`.
    leaf_body: u32,
    left: usize,
    right: usize,
}

/// Deterministic flat-array AABB Bounding Volume Hierarchy (BVH).
#[derive(Debug, Clone, Default)]
pub struct DynamicBvh {
    nodes: Vec<BvhNode>,
}

impl DynamicBvh {
    /// Build a deterministic median-split BVH over `world_aabbs`.
    pub fn build(world_aabbs: &[Aabb]) -> Self {
        let n = world_aabbs.len();
        if n == 0 {
            return Self { nodes: Vec::new() };
        }

        let mut indices: Vec<u32> = (0..n as u32).collect();
        let mut nodes = Vec::with_capacity(n * 2);
        Self::build_range(world_aabbs, &mut indices, &mut nodes);
        Self { nodes }
    }

    fn build_range(world_aabbs: &[Aabb], slice: &mut [u32], nodes: &mut Vec<BvhNode>) -> usize {
        if slice.len() == 1 {
            let body = slice[0];
            let idx = nodes.len();
            nodes.push(BvhNode {
                aabb: world_aabbs[body as usize],
                leaf_body: body,
                left: usize::MAX,
                right: usize::MAX,
            });
            return idx;
        }

        let mut bounds = world_aabbs[slice[0] as usize];
        let mut centroid_min = bounds.center();
        let mut centroid_max = centroid_min;

        for &b in &slice[1..] {
            let aabb = world_aabbs[b as usize];
            bounds = aabb_union(&bounds, &aabb);
            let c = aabb.center();
            centroid_min = centroid_min.min(c);
            centroid_max = centroid_max.max(c);
        }

        let extent = centroid_max - centroid_min;
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0
        } else if extent.y >= extent.z {
            1
        } else {
            2
        };

        let mid = slice.len() / 2;
        slice.select_nth_unstable_by(mid, |&a, &b| {
            let ca = world_aabbs[a as usize].center()[axis];
            let cb = world_aabbs[b as usize].center()[axis];
            ca.total_cmp(&cb).then_with(|| a.cmp(&b))
        });

        let node_idx = nodes.len();
        nodes.push(BvhNode {
            aabb: bounds,
            leaf_body: u32::MAX,
            left: usize::MAX,
            right: usize::MAX,
        });

        let (left_slice, right_slice) = slice.split_at_mut(mid);
        let left_child = Self::build_range(world_aabbs, left_slice, nodes);
        let right_child = Self::build_range(world_aabbs, right_slice, nodes);
        nodes[node_idx].left = left_child;
        nodes[node_idx].right = right_child;
        node_idx
    }

    /// Find all canonically sorted, deduplicated overlapping pairs `(a, b)` with `a < b`.
    pub fn find_pairs(
        &self,
        world_aabbs: &[Aabb],
        body_types: &[BodyType],
        layers: &[u32],
        masks: &[u32],
    ) -> Vec<(u32, u32)> {
        if self.nodes.is_empty() || world_aabbs.len() < 2 {
            return Vec::new();
        }

        let mut pairs = Vec::new();
        let mut stack = Vec::with_capacity(64);

        for (i, query_aabb) in world_aabbs.iter().enumerate() {
            let i_u32 = i as u32;
            stack.clear();
            stack.push(0usize);

            while let Some(node_idx) = stack.pop() {
                let node = &self.nodes[node_idx];
                if !aabb_intersects(&node.aabb, query_aabb) {
                    continue;
                }
                if node.leaf_body != u32::MAX {
                    let b = node.leaf_body;
                    if b > i_u32 && can_collide(i, b as usize, body_types, layers, masks) {
                        pairs.push((i_u32, b));
                    }
                } else {
                    if node.right != usize::MAX {
                        stack.push(node.right);
                    }
                    if node.left != usize::MAX {
                        stack.push(node.left);
                    }
                }
            }
        }

        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// Return all body indices whose world AABB intersects `query`, sorted in ascending order.
    pub fn query_aabb(&self, query: Aabb) -> Vec<u32> {
        if self.nodes.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        let mut stack = Vec::with_capacity(64);
        stack.push(0usize);

        while let Some(node_idx) = stack.pop() {
            let node = &self.nodes[node_idx];
            if !aabb_intersects(&node.aabb, &query) {
                continue;
            }
            if node.leaf_body != u32::MAX {
                hits.push(node.leaf_body);
            } else {
                if node.right != usize::MAX {
                    stack.push(node.right);
                }
                if node.left != usize::MAX {
                    stack.push(node.left);
                }
            }
        }

        hits.sort_unstable();
        hits
    }

    /// Return all body indices whose world AABB is hit by the ray, sorted in ascending order.
    pub fn raycast_candidates(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Vec<u32> {
        if self.nodes.is_empty() || max_dist < 0.0 {
            return Vec::new();
        }
        let mut hits = Vec::new();
        let mut stack = Vec::with_capacity(64);
        stack.push(0usize);

        while let Some(node_idx) = stack.pop() {
            let node = &self.nodes[node_idx];
            if !ray_intersects_aabb(origin, dir, max_dist, &node.aabb) {
                continue;
            }
            if node.leaf_body != u32::MAX {
                hits.push(node.leaf_body);
            } else {
                if node.right != usize::MAX {
                    stack.push(node.right);
                }
                if node.left != usize::MAX {
                    stack.push(node.left);
                }
            }
        }

        hits.sort_unstable();
        hits
    }
}

#[inline]
fn ray_intersects_aabb(origin: Vec3, dir: Vec3, max_dist: f32, aabb: &Aabb) -> bool {
    let mut tmin = 0.0_f32;
    let mut tmax = max_dist;
    for axis in 0..3 {
        let o = origin[axis];
        let d = dir[axis];
        let bmin = aabb.min[axis];
        let bmax = aabb.max[axis];
        if d.abs() < 1e-8 {
            if o < bmin || o > bmax {
                return false;
            }
        } else {
            let inv_d = 1.0 / d;
            let mut t0 = (bmin - o) * inv_d;
            let mut t1 = (bmax - o) * inv_d;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmin > tmax {
                return false;
            }
        }
    }
    true
}
