//! Deterministic Dynamic Diffuse Global Illumination (DDGI) probe volume
//! (Majercik et al., 2019): 3D probe grid, octahedral irradiance & Chebyshev
//! visibility moments, deterministic spherical Fibonacci ray casting, and probe classification.

use bytemuck::{Pod, Zeroable};
use gera_math::{Mat4, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::image_metrics::fnv1a64_hex;
use crate::meshlet::{MeshData, build_primitive};
use crate::renderer::{RenderInstance, RenderLight, RenderMaterial};

/// Inner octahedral resolution per probe (`6x6`).
pub const DDGI_OCT_INNER: usize = 6;
/// Full octahedral tile resolution including 1-texel wrap border (`8x8 = 64` texels per probe).
pub const DDGI_OCT_TILE: usize = DDGI_OCT_INNER + 2;
/// Texels stored per probe in irradiance and visibility arrays.
pub const DDGI_TEXELS_PER_PROBE: usize = DDGI_OCT_TILE * DDGI_OCT_TILE;

/// Configuration of a 3D uniform DDGI probe volume.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DdgiConfig {
    /// World-space position of probe `(0, 0, 0)`.
    pub origin: [f32; 3],
    /// Spacing between adjacent probes along `(X, Y, Z)` in meters.
    pub spacing: [f32; 3],
    /// Grid dimensions `[nx, ny, nz]`.
    pub dims: [u32; 3],
    /// Deterministic spherical Fibonacci rays traced per probe.
    pub rays_per_probe: u32,
    /// Temporal hysteresis in `[0.0, 0.98]` (`0.0` = fresh deterministic solve).
    pub hysteresis: f32,
    /// Indirect diffuse intensity multiplier.
    pub intensity: f32,
    /// Maximum ray distance in meters.
    pub max_ray_distance: f32,
    /// Enable/disable DDGI contribution in the Visibility Buffer resolve pass.
    pub enabled: bool,
}

impl Default for DdgiConfig {
    fn default() -> Self {
        Self {
            origin: [-6.0, 0.6, -6.0],
            spacing: [4.0, 2.0, 4.0],
            dims: [4, 3, 4],
            rays_per_probe: 64,
            hysteresis: 0.0,
            intensity: 0.85,
            max_ray_distance: 24.0,
            enabled: true,
        }
    }
}

/// GPU uniform layout for DDGI sampling in `vis_resolve.wgsl` (`48` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuDdgiUniforms {
    /// `xyz` = grid origin, `w` = indirect intensity.
    pub origin_intensity: [f32; 4],
    /// `xyz` = probe spacing, `w` = max ray distance.
    pub spacing_max_dist: [f32; 4],
    /// `xyz` = grid dims `[nx, ny, nz]`, `w` = enabled (`1` or `0`).
    pub dims_enabled: [u32; 4],
}

/// CPU-solved deterministic DDGI probe volume ready for GPU upload.
#[derive(Debug, Clone)]
pub struct DdgiVolume {
    pub config: DdgiConfig,
    /// Octahedral irradiance atlas: `probe_count * 64` texels (`rgb` = irradiance, `a` = active `0/1`).
    pub irradiance: Vec<[f32; 4]>,
    /// Octahedral Chebyshev visibility moments: `probe_count * 64` texels (`x` = mean dist, `y` = mean dist^2).
    pub visibility: Vec<[f32; 2]>,
    pub active_probes: u32,
    pub inactive_probes: u32,
    pub ddgi_hash: String,
}

struct TraceInstance<'a> {
    inv_model: Mat4,
    normal_mat: Mat4,
    bounds_center: Vec3,
    bounds_radius: f32,
    mesh: &'a MeshData,
    albedo: Vec3,
    emissive: Vec3,
}

impl DdgiVolume {
    /// Allocate a zero-initialized DDGI probe volume for `config`.
    pub fn new(config: DdgiConfig) -> Self {
        let count = Self::probe_count_for(&config);
        Self {
            config,
            irradiance: vec![[0.0, 0.0, 0.0, 1.0]; count * DDGI_TEXELS_PER_PROBE],
            visibility: vec![[config.max_ray_distance, config.max_ray_distance * config.max_ray_distance]; count * DDGI_TEXELS_PER_PROBE],
            active_probes: count as u32,
            inactive_probes: 0,
            ddgi_hash: String::new(),
        }
    }

    pub fn probe_count(&self) -> usize {
        Self::probe_count_for(&self.config)
    }

    fn probe_count_for(cfg: &DdgiConfig) -> usize {
        (cfg.dims[0].max(1) as usize)
            * (cfg.dims[1].max(1) as usize)
            * (cfg.dims[2].max(1) as usize)
    }

    pub fn gpu_uniforms(&self) -> GpuDdgiUniforms {
        GpuDdgiUniforms {
            origin_intensity: [
                self.config.origin[0],
                self.config.origin[1],
                self.config.origin[2],
                self.config.intensity,
            ],
            spacing_max_dist: [
                self.config.spacing[0].max(0.01),
                self.config.spacing[1].max(0.01),
                self.config.spacing[2].max(0.01),
                self.config.max_ray_distance,
            ],
            dims_enabled: [
                self.config.dims[0].max(1),
                self.config.dims[1].max(1),
                self.config.dims[2].max(1),
                u32::from(self.config.enabled),
            ],
        }
    }

    /// Deterministically trace spherical Fibonacci rays from every probe and update
    /// octahedral irradiance + Chebyshev visibility moments + probe classification.
    pub fn update_cpu(
        &mut self,
        instances: &[RenderInstance],
        materials: &[RenderMaterial],
        lights: &[RenderLight],
        dynamic_meshes: &[MeshData],
        sky_color: [f32; 3],
    ) {
        let prim_meshes: Vec<MeshData> = crate::meshlet::PrimitiveMesh::ALL
            .iter()
            .map(|&k| build_primitive(k))
            .collect();

        let mut trace_instances = Vec::with_capacity(instances.len());
        for inst in instances {
            let mesh: &MeshData = match inst.mesh_id.and_then(|id| dynamic_meshes.get(id as usize)) {
                Some(m) => m,
                None => &prim_meshes[inst.mesh as usize],
            };
            let inv_model = inst.model.inverse();
            let normal_mat = inv_model.transpose();
            let mat = materials
                .get(inst.material_id as usize)
                .copied()
                .unwrap_or_default();
            let (bc, br) = if inst.bounds_sphere[3] > 0.0 {
                (
                    Vec3::new(
                        inst.bounds_sphere[0],
                        inst.bounds_sphere[1],
                        inst.bounds_sphere[2],
                    ),
                    inst.bounds_sphere[3],
                )
            } else {
                let s0 = inst.model.x_axis.truncate().length();
                let s1 = inst.model.y_axis.truncate().length();
                let s2 = inst.model.z_axis.truncate().length();
                let max_s = s0.max(s1).max(s2).max(1e-3);
                let center = inst.model.transform_point3(Vec3::ZERO);
                (center, 1.5 * max_s)
            };
            trace_instances.push(TraceInstance {
                inv_model,
                normal_mat,
                bounds_center: bc,
                bounds_radius: br,
                mesh,
                albedo: Vec3::new(mat.base_color[0], mat.base_color[1], mat.base_color[2]),
                emissive: Vec3::from_array(mat.emissive),
            });
        }

        let ray_count = self.config.rays_per_probe.max(8) as usize;
        let ray_dirs: Vec<Vec3> = (0..ray_count)
            .map(|i| spherical_fibonacci(i, ray_count))
            .collect();

        // Precompute octahedral direction for each inner 6x6 texel.
        let mut texel_dirs = [Vec3::Y; DDGI_OCT_INNER * DDGI_OCT_INNER];
        for ty in 0..DDGI_OCT_INNER {
            for tx in 0..DDGI_OCT_INNER {
                let u = ((tx as f32 + 0.5) / (DDGI_OCT_INNER as f32)) * 2.0 - 1.0;
                let v = ((ty as f32 + 0.5) / (DDGI_OCT_INNER as f32)) * 2.0 - 1.0;
                texel_dirs[ty * DDGI_OCT_INNER + tx] = oct_decode(Vec2::new(u, v));
            }
        }

        let [nx, ny, nz] = [
            self.config.dims[0].max(1),
            self.config.dims[1].max(1),
            self.config.dims[2].max(1),
        ];
        let origin = Vec3::from_array(self.config.origin);
        let spacing = Vec3::from_array(self.config.spacing);
        let max_dist = self.config.max_ray_distance;
        let hyst = self.config.hysteresis.clamp(0.0, 0.98);
        let sky = Vec3::from_array(sky_color);

        let mut active_probes = 0u32;
        let mut inactive_probes = 0u32;

        let mut ray_radiance = vec![Vec3::ZERO; ray_count];
        let mut ray_dist = vec![max_dist; ray_count];

        for pz in 0..nz {
            for py in 0..ny {
                for px in 0..nx {
                    let probe_idx = ((pz * ny + py) * nx + px) as usize;
                    let probe_pos = origin
                        + Vec3::new(
                            px as f32 * spacing.x,
                            py as f32 * spacing.y,
                            pz as f32 * spacing.z,
                        );

                    let mut backface_hits = 0usize;
                    for (ri, &dir) in ray_dirs.iter().enumerate() {
                        if let Some(hit) = trace_ray(probe_pos, dir, max_dist, &trace_instances) {
                            if hit.backface {
                                backface_hits += 1;
                                ray_radiance[ri] = Vec3::ZERO;
                                ray_dist[ri] = hit.dist * 0.2;
                            } else {
                                let rad = shade_hit_diffuse(
                                    hit.pos,
                                    hit.normal,
                                    hit.albedo,
                                    hit.emissive,
                                    lights,
                                    sky,
                                );
                                ray_radiance[ri] = rad;
                                ray_dist[ri] = hit.dist;
                            }
                        } else {
                            // Sky hemisphere gradient
                            let t = (dir.y * 0.5 + 0.5).clamp(0.0, 1.0);
                            ray_radiance[ri] = sky * (0.45 + 0.75 * t);
                            ray_dist[ri] = max_dist;
                        }
                    }

                    // Probe classification: >25% backface hits => probe is inside solid geometry.
                    let is_active = backface_hits * 4 <= ray_count;
                    let active_f = if is_active {
                        active_probes += 1;
                        1.0_f32
                    } else {
                        inactive_probes += 1;
                        0.0_f32
                    };

                    let base = probe_idx * DDGI_TEXELS_PER_PROBE;
                    for ty in 0..DDGI_OCT_INNER {
                        for tx in 0..DDGI_OCT_INNER {
                            let tdir = texel_dirs[ty * DDGI_OCT_INNER + tx];
                            let mut irr_sum = Vec3::ZERO;
                            let mut irr_w = 0.0_f32;
                            let mut d_sum = 0.0_f32;
                            let mut d2_sum = 0.0_f32;
                            let mut vis_w = 0.0_f32;

                            for ri in 0..ray_count {
                                let w = tdir.dot(ray_dirs[ri]).max(0.0);
                                if w > 1e-4 {
                                    irr_sum += ray_radiance[ri] * w;
                                    irr_w += w;
                                    let vw = w.powi(4);
                                    let d = ray_dist[ri];
                                    d_sum += d * vw;
                                    d2_sum += d * d * vw;
                                    vis_w += vw;
                                }
                            }

                            let new_irr = if irr_w > 1e-5 {
                                irr_sum / irr_w
                            } else {
                                Vec3::ZERO
                            };
                            let (new_d, new_d2) = if vis_w > 1e-5 {
                                (d_sum / vis_w, d2_sum / vis_w)
                            } else {
                                (max_dist, max_dist * max_dist)
                            };

                            let idx = base + (ty + 1) * DDGI_OCT_TILE + (tx + 1);
                            let prev_irr = Vec3::new(
                                self.irradiance[idx][0],
                                self.irradiance[idx][1],
                                self.irradiance[idx][2],
                            );
                            let blended_irr = prev_irr * hyst + new_irr * (1.0 - hyst);
                            self.irradiance[idx] = [
                                blended_irr.x,
                                blended_irr.y,
                                blended_irr.z,
                                active_f,
                            ];

                            let prev_vis = self.visibility[idx];
                            self.visibility[idx] = [
                                prev_vis[0] * hyst + new_d * (1.0 - hyst),
                                prev_vis[1] * hyst + new_d2 * (1.0 - hyst),
                            ];
                        }
                    }

                    copy_octahedral_border(&mut self.irradiance[base..base + DDGI_TEXELS_PER_PROBE]);
                    copy_octahedral_border(&mut self.visibility[base..base + DDGI_TEXELS_PER_PROBE]);
                }
            }
        }

        self.active_probes = active_probes;
        self.inactive_probes = inactive_probes;
        self.ddgi_hash = self.compute_hash();
    }

    fn compute_hash(&self) -> String {
        let mut bytes = Vec::with_capacity(self.irradiance.len() * 16 + self.visibility.len() * 8);
        for &[r, g, b, a] in &self.irradiance {
            for v in [r, g, b, a] {
                let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
                bytes.extend_from_slice(&bits.to_le_bytes());
            }
        }
        for &[d, d2] in &self.visibility {
            for v in [d, d2] {
                let bits = if v == 0.0 { 0u32 } else { v.to_bits() };
                bytes.extend_from_slice(&bits.to_le_bytes());
            }
        }
        fnv1a64_hex(&bytes)
    }
}

struct RayHit {
    dist: f32,
    pos: Vec3,
    normal: Vec3,
    albedo: Vec3,
    emissive: Vec3,
    backface: bool,
}

fn trace_ray(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    instances: &[TraceInstance<'_>],
) -> Option<RayHit> {
    let mut best_t = max_dist;
    let mut best: Option<RayHit> = None;

    for inst in instances {
        // Fast bounding-sphere rejection in world space.
        let oc = origin - inst.bounds_center;
        let b = oc.dot(dir);
        let c = oc.length_squared() - inst.bounds_radius * inst.bounds_radius;
        if c > 0.0 && b > 0.0 {
            continue;
        }
        let disc = b * b - c;
        if disc < 0.0 {
            continue;
        }
        let t_near = (-b - disc.sqrt()).max(0.0);
        if t_near > best_t {
            continue;
        }

        // Transform ray to instance local space.
        let local_origin = inst.inv_model.transform_point3(origin);
        let local_dir = inst.inv_model.transform_vector3(dir);

        let verts = &inst.mesh.vertices;
        for tri in inst.mesh.indices.as_chunks::<3>().0 {
            let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
            if i0 >= verts.len() || i1 >= verts.len() || i2 >= verts.len() {
                continue;
            }
            let v0 = Vec3::from_array(verts[i0].position);
            let v1 = Vec3::from_array(verts[i1].position);
            let v2 = Vec3::from_array(verts[i2].position);
            if let Some((t, u, v)) = moller_trumbore(local_origin, local_dir, v0, v1, v2)
                && t > 1e-4
                && t < best_t
            {
                let w = 1.0 - u - v;
                let n0 = Vec3::from_array(verts[i0].normal);
                let n1 = Vec3::from_array(verts[i1].normal);
                let n2 = Vec3::from_array(verts[i2].normal);
                let local_n = (n0 * w + n1 * u + n2 * v).normalize_or_zero();
                let world_n = inst.normal_mat.transform_vector3(local_n).normalize_or_zero();
                let backface = world_n.dot(dir) > 0.0;
                best_t = t;
                best = Some(RayHit {
                    dist: t,
                    pos: origin + dir * t,
                    normal: world_n,
                    albedo: inst.albedo,
                    emissive: inst.emissive,
                    backface,
                });
            }
        }
    }
    best
}

#[inline]
fn moller_trumbore(orig: Vec3, dir: Vec3, v0: Vec3, v1: Vec3, v2: Vec3) -> Option<(f32, f32, f32)> {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let h = dir.cross(e2);
    let a = e1.dot(h);
    if a.abs() < 1e-7 {
        return None;
    }
    let f = 1.0 / a;
    let s = orig - v0;
    let u = f * s.dot(h);
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = f * dir.dot(q);
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = f * e2.dot(q);
    if t > 1e-5 { Some((t, u, v)) } else { None }
}

fn shade_hit_diffuse(
    world_pos: Vec3,
    normal: Vec3,
    albedo: Vec3,
    emissive: Vec3,
    lights: &[RenderLight],
    sky: Vec3,
) -> Vec3 {
    let mut radiance = emissive + albedo * sky * 0.18;
    for light in lights {
        let (l_dir, atten) = if light.pos_or_dir[3] < 0.5 {
            (
                -Vec3::new(light.pos_or_dir[0], light.pos_or_dir[1], light.pos_or_dir[2])
                    .normalize_or_zero(),
                1.0_f32,
            )
        } else {
            let l_pos = Vec3::new(light.pos_or_dir[0], light.pos_or_dir[1], light.pos_or_dir[2]);
            let delta = l_pos - world_pos;
            let dist_sq = delta.length_squared().max(0.04);
            (delta / dist_sq.sqrt(), 1.0 / dist_sq)
        };
        let n_dot_l = normal.dot(l_dir).max(0.0);
        if n_dot_l > 0.0 {
            let lc = Vec3::from_array(light.color) * light.intensity * atten;
            radiance += (albedo / std::f32::consts::PI) * lc * n_dot_l;
        }
    }
    radiance
}

/// Deterministic spherical Fibonacci point on the unit sphere.
pub fn spherical_fibonacci(index: usize, count: usize) -> Vec3 {
    let phi = 0.5_f32 * (1.0 + 5.0_f32.sqrt());
    let i = index as f32;
    let n = count.max(1) as f32;
    let theta = std::f32::consts::TAU * ((i / phi).fract());
    let z = 1.0 - (2.0 * i + 1.0) / n;
    let r = (1.0 - z * z).max(0.0).sqrt();
    Vec3::new(r * theta.cos(), z, r * theta.sin()).normalize_or_zero()
}

/// Decode octahedral coordinates `[-1, 1]^2` to a unit 3D direction.
pub fn oct_decode(e: Vec2) -> Vec3 {
    let mut v = Vec3::new(e.x, 1.0 - e.x.abs() - e.y.abs(), e.y);
    if v.y < 0.0 {
        let ox = (1.0 - v.z.abs()) * if v.x >= 0.0 { 1.0 } else { -1.0 };
        let oz = (1.0 - v.x.abs()) * if v.z >= 0.0 { 1.0 } else { -1.0 };
        v.x = ox;
        v.z = oz;
    }
    v.normalize_or_zero()
}

/// Copy 1-texel octahedral wrap border around the `6x6` inner tile inside an `8x8` tile.
fn copy_octahedral_border<T: Copy>(tile: &mut [T]) {
    let n = DDGI_OCT_INNER;
    let t = DDGI_OCT_TILE;
    // Top & bottom borders (mirror across octahedral fold)
    for i in 0..n {
        let rev = n - 1 - i;
        tile[i + 1] = tile[t + (rev + 1)];
        tile[(t - 1) * t + (i + 1)] = tile[(t - 2) * t + (rev + 1)];
        tile[(i + 1) * t] = tile[(rev + 1) * t + 1];
        tile[(i + 1) * t + (t - 1)] = tile[(rev + 1) * t + (t - 2)];
    }
    // 4 diagonal corners
    tile[0] = tile[(t - 2) * t + (t - 2)];
    tile[t - 1] = tile[(t - 2) * t + 1];
    tile[(t - 1) * t] = tile[t + (t - 2)];
    tile[(t - 1) * t + (t - 1)] = tile[t + 1];
}
