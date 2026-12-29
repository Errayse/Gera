use std::collections::VecDeque;

use gera_assets::{AssetKind, AssetRef, GpkArchive, fnv1a64};
use gera_math::{Mat4, Vec3};
use gera_render::{MeshData, RenderInstance, build_primitive};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::config::AgentConfig;
use crate::error::NavError;

/// Safety cap on total heightfield cells (2 million cells).
pub const MAX_GRID_CELLS: usize = 2_000_000;

/// Bit flags stored per heightfield cell.
pub const CELL_WALKABLE: u8 = 1 << 0;
pub const CELL_ERODED: u8 = 1 << 1;

/// Deterministic 2.5D heightfield navigation mesh / grid.
///
/// Built from arbitrary triangle soup, `.gpk` archives, or scene render instances.
/// All arrays are flat row-major `[z * width + x]` for cache-friendly O(1) indexing.
#[derive(Debug, Clone, PartialEq)]
pub struct NavMesh {
    pub origin_x: f32,
    pub origin_z: f32,
    pub cell_size: f32,
    pub width: u32,
    pub depth: u32,
    pub config: AgentConfig,
    /// Per-cell surface height in meters (`0.0` when unwalkable).
    pub heights: Vec<f32>,
    /// Per-cell flags (`CELL_WALKABLE`, `CELL_ERODED`).
    pub flags: Vec<u8>,
    /// Per-cell connected-region id (`0` = non-walkable, `1..` = walkable component).
    pub regions: Vec<u16>,
    /// Number of distinct connected walkable regions.
    pub region_count: u16,
    /// Total number of walkable cells after erosion.
    pub walkable_cells: u32,
    /// Deterministic FNV-1a 64-bit hash over the baked navmesh state.
    pub navmesh_hash: u64,
}

/// Compact AI-agent-friendly summary of a baked `NavMesh`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NavMeshSummary {
    pub origin: [f32; 2],
    pub cell_size: f32,
    pub width: u32,
    pub depth: u32,
    pub total_cells: usize,
    pub walkable_cells: u32,
    pub region_count: u16,
    pub navmesh_hash: String,
    pub config: AgentConfig,
}

impl NavMesh {
    /// Build a deterministic `NavMesh` from world-space triangles.
    pub fn build_from_triangles(
        triangles: &[[Vec3; 3]],
        config: &AgentConfig,
    ) -> Result<Self, NavError> {
        config.validate()?;
        if triangles.is_empty() {
            return Err(NavError::EmptyGeometry);
        }

        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_z = f32::INFINITY;
        let mut max_z = f32::NEG_INFINITY;

        for tri in triangles {
            for v in tri {
                if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() {
                    min_x = min_x.min(v.x);
                    max_x = max_x.max(v.x);
                    min_z = min_z.min(v.z);
                    max_z = max_z.max(v.z);
                }
            }
        }
        if !min_x.is_finite() || !max_x.is_finite() || !min_z.is_finite() || !max_z.is_finite() {
            return Err(NavError::EmptyGeometry);
        }

        let cs = config.cell_size;
        let width = ((max_x - min_x) / cs).ceil().max(1.0) as usize;
        let depth = ((max_z - min_z) / cs).ceil().max(1.0) as usize;
        let total_cells = width.saturating_mul(depth);
        if total_cells > MAX_GRID_CELLS {
            return Err(NavError::GridTooLarge {
                width,
                depth,
                limit: MAX_GRID_CELLS,
            });
        }

        let min_normal_y = config.max_slope_deg.to_radians().cos();
        // Per-cell vertical surface samples: (height_y, is_walkable_slope)
        let mut spans: Vec<Vec<(f32, bool)>> = vec![Vec::new(); total_cells];

        for tri in triangles {
            let [a, b, c] = *tri;
            let ab = b - a;
            let ac = c - a;
            let cross = ab.cross(ac);
            let len = cross.length();
            if len <= 1e-7 {
                continue;
            }
            let normal = cross / len;
            let normal_y = normal.y.abs();
            // Skip purely vertical triangles for XZ rasterization (they have 0 XZ area anyway).
            let tri_min_x = a.x.min(b.x).min(c.x);
            let tri_max_x = a.x.max(b.x).max(c.x);
            let tri_min_z = a.z.min(b.z).min(c.z);
            let tri_max_z = a.z.max(b.z).max(c.z);

            let gx0 = (((tri_min_x - min_x) / cs).floor() as isize).clamp(0, (width - 1) as isize)
                as usize;
            let gx1 = (((tri_max_x - min_x) / cs).floor() as isize).clamp(0, (width - 1) as isize)
                as usize;
            let gz0 = (((tri_min_z - min_z) / cs).floor() as isize).clamp(0, (depth - 1) as isize)
                as usize;
            let gz1 = (((tri_max_z - min_z) / cs).floor() as isize).clamp(0, (depth - 1) as isize)
                as usize;

            // 2D XZ triangle area (signed)
            let denom = (b.z - c.z) * (a.x - c.x) + (c.x - b.x) * (a.z - c.z);
            if denom.abs() <= 1e-7 {
                continue;
            }
            let inv_denom = 1.0 / denom;
            let walkable_slope = normal_y >= min_normal_y;

            for gz in gz0..=gz1 {
                let pz = min_z + (gz as f32 + 0.5) * cs;
                for gx in gx0..=gx1 {
                    let px = min_x + (gx as f32 + 0.5) * cs;
                    let w0 = ((b.z - c.z) * (px - c.x) + (c.x - b.x) * (pz - c.z)) * inv_denom;
                    let w1 = ((c.z - a.z) * (px - c.x) + (a.x - c.x) * (pz - c.z)) * inv_denom;
                    let w2 = 1.0 - w0 - w1;
                    // Small epsilon ensures shared edges between adjacent triangles are never missed.
                    if w0 >= -1e-4 && w1 >= -1e-4 && w2 >= -1e-4 {
                        let y = w0 * a.y + w1 * b.y + w2 * c.y;
                        spans[gz * width + gx].push((y, walkable_slope));
                    }
                }
            }
        }

        let mut heights = vec![0.0_f32; total_cells];
        let mut raw_walkable = vec![false; total_cells];

        for idx in 0..total_cells {
            let cell_spans = &mut spans[idx];
            if cell_spans.is_empty() {
                continue;
            }
            // Deterministic sort ascending by height, then walkable flag.
            cell_spans.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

            // Pick the highest walkable surface that has at least `config.height` clearance above it.
            let mut chosen: Option<f32> = None;
            for (i, &(y, is_walkable)) in cell_spans.iter().enumerate() {
                if !is_walkable {
                    continue;
                }
                let mut blocked_overhead = false;
                for &(other_y, _) in &cell_spans[(i + 1)..] {
                    let dy = other_y - y;
                    if dy > 0.05 && dy < config.height {
                        blocked_overhead = true;
                        break;
                    }
                }
                if !blocked_overhead {
                    chosen = Some(y);
                }
            }
            if let Some(y) = chosen {
                heights[idx] = if y == 0.0 { 0.0 } else { y };
                raw_walkable[idx] = true;
            }
        }

        // Obstacle / ledge erosion by agent radius (Chebyshev/Euclidean disk in grid cells).
        let erode_cells = if config.radius > 0.0 {
            (config.radius / cs).floor() as isize
        } else {
            0
        };
        let erode_r2 = (config.radius / cs) * (config.radius / cs);

        let mut flags = vec![0u8; total_cells];
        if erode_cells <= 0 {
            for idx in 0..total_cells {
                if raw_walkable[idx] {
                    flags[idx] = CELL_WALKABLE;
                }
            }
        } else {
            for gz in 0..depth {
                for gx in 0..width {
                    let idx = gz * width + gx;
                    if !raw_walkable[idx] {
                        continue;
                    }
                    let h = heights[idx];
                    let mut near_obstacle = false;
                    'outer: for dz in -erode_cells..=erode_cells {
                        for dx in -erode_cells..=erode_cells {
                            if dx == 0 && dz == 0 {
                                continue;
                            }
                            if ((dx * dx + dz * dz) as f32) > erode_r2 + 1e-4 {
                                continue;
                            }
                            let nx = gx as isize + dx;
                            let nz = gz as isize + dz;
                            if nx < 0 || nz < 0 || nx >= width as isize || nz >= depth as isize {
                                // Keep outer world perimeter walkable if inside the floor bounds;
                                // only erode around actual interior obstacles/drop-offs.
                                continue;
                            }
                            let nidx = (nz as usize) * width + (nx as usize);
                            if !raw_walkable[nidx]
                                || (heights[nidx] - h).abs() > config.step_height
                            {
                                near_obstacle = true;
                                break 'outer;
                            }
                        }
                    }
                    if near_obstacle {
                        flags[idx] = CELL_ERODED;
                    } else {
                        flags[idx] = CELL_WALKABLE;
                    }
                }
            }
        }

        // Deterministic BFS connected regions.
        let mut regions = vec![0u16; total_cells];
        let mut next_region: u16 = 0;
        let mut queue = VecDeque::new();
        let mut walkable_cells = 0u32;

        for start in 0..total_cells {
            if (flags[start] & CELL_WALKABLE) == 0 {
                continue;
            }
            walkable_cells += 1;
            if regions[start] != 0 {
                continue;
            }
            next_region = next_region.saturating_add(1);
            regions[start] = next_region;
            queue.push_back(start);

            while let Some(curr) = queue.pop_front() {
                let cx = curr % width;
                let cz = curr / width;
                let ch = heights[curr];
                let neighbors = [
                    (cx.wrapping_sub(1), cz),
                    (cx + 1, cz),
                    (cx, cz.wrapping_sub(1)),
                    (cx, cz + 1),
                ];
                for (nx, nz) in neighbors {
                    if nx >= width || nz >= depth {
                        continue;
                    }
                    let nidx = nz * width + nx;
                    if regions[nidx] != 0 || (flags[nidx] & CELL_WALKABLE) == 0 {
                        continue;
                    }
                    if (heights[nidx] - ch).abs() <= config.step_height {
                        regions[nidx] = next_region;
                        queue.push_back(nidx);
                    }
                }
            }
        }

        let mut nav = Self {
            origin_x: min_x,
            origin_z: min_z,
            cell_size: cs,
            width: width as u32,
            depth: depth as u32,
            config: *config,
            heights,
            flags,
            regions,
            region_count: next_region,
            walkable_cells,
            navmesh_hash: 0,
        };
        nav.navmesh_hash = nav.compute_hash();
        Ok(nav)
    }

    /// Build a `NavMesh` directly from zero-copy mesh entries inside a `.gpk` archive.
    pub fn build_from_gpk(
        archive: &GpkArchive,
        config: &AgentConfig,
    ) -> Result<Self, NavError> {
        let mut triangles = Vec::new();
        for asset in &archive.manifest().assets {
            if asset.kind != AssetKind::Mesh {
                continue;
            }
            let Some(view) = archive.mesh_view(AssetRef::Name(&asset.name)) else { continue; };
            for tri in view.indices.as_chunks::<3>().0 {
                let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                if i0 < view.vertices.len()
                    && i1 < view.vertices.len()
                    && i2 < view.vertices.len()
                {
                    let v0 = Vec3::from_array(view.vertices[i0].position);
                    let v1 = Vec3::from_array(view.vertices[i1].position);
                    let v2 = Vec3::from_array(view.vertices[i2].position);
                    triangles.push([v0, v1, v2]);
                }
            }
        }
        Self::build_from_triangles(&triangles, config)
    }

    /// Build a `NavMesh` from `gera-render` scene instances (primitives + optional dynamic meshes).
    pub fn build_from_render_instances(
        instances: &[RenderInstance],
        dynamic_meshes: &[MeshData],
        config: &AgentConfig,
    ) -> Result<Self, NavError> {
        let mut triangles = Vec::new();
        for inst in instances {
            let model: Mat4 = inst.model;
            let mesh_opt = inst
                .mesh_id
                .and_then(|id| dynamic_meshes.get(id as usize));
            let owned_prim;
            let mesh = match mesh_opt {
                Some(m) => m,
                None => {
                    owned_prim = build_primitive(inst.mesh);
                    &owned_prim
                }
            };
            for tri in mesh.indices.as_chunks::<3>().0 {
                let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                if i0 < mesh.vertices.len()
                    && i1 < mesh.vertices.len()
                    && i2 < mesh.vertices.len()
                {
                    let v0 = model.transform_point3(Vec3::from_array(mesh.vertices[i0].position));
                    let v1 = model.transform_point3(Vec3::from_array(mesh.vertices[i1].position));
                    let v2 = model.transform_point3(Vec3::from_array(mesh.vertices[i2].position));
                    triangles.push([v0, v1, v2]);
                }
            }
        }
        Self::build_from_triangles(&triangles, config)
    }

    /// Compute deterministic FNV-1a 64-bit hash of the navmesh.
    pub fn compute_hash(&self) -> u64 {
        let mut bytes = Vec::with_capacity(64 + self.flags.len() * 7);
        bytes.extend_from_slice(&self.width.to_le_bytes());
        bytes.extend_from_slice(&self.depth.to_le_bytes());
        bytes.extend_from_slice(&canonical_f32_bits(self.origin_x).to_le_bytes());
        bytes.extend_from_slice(&canonical_f32_bits(self.origin_z).to_le_bytes());
        bytes.extend_from_slice(&canonical_f32_bits(self.cell_size).to_le_bytes());
        bytes.extend_from_slice(&canonical_f32_bits(self.config.step_height).to_le_bytes());
        bytes.extend_from_slice(&self.flags);
        for &r in &self.regions {
            bytes.extend_from_slice(&r.to_le_bytes());
        }
        for &h in &self.heights {
            bytes.extend_from_slice(&canonical_f32_bits(h).to_le_bytes());
        }
        fnv1a64(&bytes)
    }

    /// Hex-encoded 16-char deterministic navmesh hash.
    pub fn hash_hex(&self) -> String {
        format!("{:016x}", self.navmesh_hash)
    }

    /// Return a compact JSON-serializable summary for AI agents.
    pub fn summary(&self) -> NavMeshSummary {
        NavMeshSummary {
            origin: [self.origin_x, self.origin_z],
            cell_size: self.cell_size,
            width: self.width,
            depth: self.depth,
            total_cells: self.flags.len(),
            walkable_cells: self.walkable_cells,
            region_count: self.region_count,
            navmesh_hash: self.hash_hex(),
            config: self.config,
        }
    }

    #[inline]
    pub fn cell_index(&self, gx: u32, gz: u32) -> usize {
        (gz as usize) * (self.width as usize) + (gx as usize)
    }

    #[inline]
    pub fn is_walkable(&self, gx: u32, gz: u32) -> bool {
        if gx >= self.width || gz >= self.depth {
            return false;
        }
        (self.flags[self.cell_index(gx, gz)] & CELL_WALKABLE) != 0
    }

    /// Convert grid coordinates to world-space cell center.
    #[inline]
    pub fn cell_center_world(&self, gx: u32, gz: u32) -> Vec3 {
        let idx = self.cell_index(gx, gz);
        Vec3::new(
            self.origin_x + (gx as f32 + 0.5) * self.cell_size,
            self.heights[idx],
            self.origin_z + (gz as f32 + 0.5) * self.cell_size,
        )
    }

    /// Map a world-space XZ coordinate to the nearest grid cell (clamped to bounds).
    pub fn world_to_cell(&self, pos: Vec3) -> (u32, u32) {
        let gx = (((pos.x - self.origin_x) / self.cell_size).floor() as isize)
            .clamp(0, (self.width as isize) - 1) as u32;
        let gz = (((pos.z - self.origin_z) / self.cell_size).floor() as isize)
            .clamp(0, (self.depth as isize) - 1) as u32;
        (gx, gz)
    }

    /// Find the nearest walkable cell to a world-space point within `max_radius_cells`.
    pub fn nearest_walkable_cell(&self, pos: Vec3, max_radius_cells: u32) -> Option<(u32, u32)> {
        let (cx, cz) = self.world_to_cell(pos);
        if self.is_walkable(cx, cz) {
            return Some((cx, cz));
        }
        let mut best: Option<(u32, u32, f32)> = None;
        for r in 1..=max_radius_cells {
            let r_i = r as isize;
            for dz in -r_i..=r_i {
                for dx in -r_i..=r_i {
                    if dx.abs() != r_i && dz.abs() != r_i {
                        continue;
                    }
                    let nx = cx as isize + dx;
                    let nz = cz as isize + dz;
                    if nx < 0 || nz < 0 || nx >= self.width as isize || nz >= self.depth as isize {
                        continue;
                    }
                    let (ux, uz) = (nx as u32, nz as u32);
                    if !self.is_walkable(ux, uz) {
                        continue;
                    }
                    let world = self.cell_center_world(ux, uz);
                    let d2 = (world.x - pos.x).powi(2) + (world.z - pos.z).powi(2);
                    let replace = match best {
                        None => true,
                        Some((bx, bz, bd2)) => {
                            d2.to_bits() < bd2.to_bits()
                                || (d2.to_bits() == bd2.to_bits() && (uz, ux) < (bz, bx))
                        }
                    };
                    if replace {
                        best = Some((ux, uz, d2));
                    }
                }
            }
            if let Some((bx, bz, _)) = best {
                return Some((bx, bz));
            }
        }
        None
    }

    /// Check if an agent can step directly between two adjacent cells.
    #[inline]
    pub fn can_step(&self, ax: u32, az: u32, bx: u32, bz: u32) -> bool {
        if !self.is_walkable(ax, az) || !self.is_walkable(bx, bz) {
            return false;
        }
        let ha = self.heights[self.cell_index(ax, az)];
        let hb = self.heights[self.cell_index(bx, bz)];
        (ha - hb).abs() <= self.config.step_height
    }
}

#[inline]
pub(crate) fn canonical_f32_bits(v: f32) -> u32 {
    if v == 0.0 { 0.0_f32.to_bits() } else { v.to_bits() }
}
