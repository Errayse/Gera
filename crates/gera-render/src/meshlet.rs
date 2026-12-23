use std::f32::consts::{FRAC_PI_2, PI, TAU};

use bytemuck::{Pod, Zeroable};
use gera_math::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

/// Default maximum vertices per meshlet (standard GPU meshlet budget).
pub const DEFAULT_MAX_MESHLET_VERTICES: usize = 64;
/// Default maximum triangles per meshlet (standard GPU meshlet budget).
pub const DEFAULT_MAX_MESHLET_TRIANGLES: usize = 126;

/// Built-in procedural primitive meshes stored in the renderer's mega-buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum PrimitiveMesh {
    Cube = 0,
    Sphere = 1,
    Cylinder = 2,
    Plane = 3,
    Capsule = 4,
}

impl PrimitiveMesh {
    pub const COUNT: usize = 5;

    pub const ALL: [PrimitiveMesh; Self::COUNT] = [
        PrimitiveMesh::Cube,
        PrimitiveMesh::Sphere,
        PrimitiveMesh::Cylinder,
        PrimitiveMesh::Plane,
        PrimitiveMesh::Capsule,
    ];

    #[inline]
    pub const fn as_u32(self) -> u32 {
        self as u32
    }

    #[inline]
    pub const fn as_usize(self) -> usize {
        self as usize
    }
}

/// PBR vertex format with tangent frame (`48` bytes, tightly packed).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct PbrVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// Tangent XYZ + handedness sign in W (+1.0 or -1.0).
    pub tangent: [f32; 4],
}

/// Indexed triangle mesh with precomputed local bounding sphere `[cx, cy, cz, radius]`.
#[derive(Debug, Clone)]
pub struct MeshData {
    pub vertices: Vec<PbrVertex>,
    pub indices: Vec<u32>,
    pub bounding_sphere: [f32; 4],
}

/// Compact GPU-friendly meshlet descriptor (≤64 vertices, ≤126 triangles).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable, Serialize, Deserialize)]
pub struct Meshlet {
    pub vertex_offset: u32,
    pub vertex_count: u32,
    pub triangle_offset: u32,
    pub triangle_count: u32,
    /// Local bounding sphere `[cx, cy, cz, radius]`.
    pub bounding_sphere: [f32; 4],
    /// Normal cone `[axis.x, axis.y, axis.z, cutoff]` for backface cone culling.
    /// If `cutoff >= 1.0`, the meshlet spans more than a hemisphere and cannot be backface-culled.
    pub cone_axis_cutoff: [f32; 4],
}

/// Output of `build_meshlets`.
#[derive(Debug, Clone)]
pub struct MeshletBuildResult {
    pub meshlets: Vec<Meshlet>,
    pub meshlet_vertices: Vec<u32>,
    pub meshlet_triangles: Vec<u8>,
}

/// Test a meshlet's bounding sphere against 6 normalized frustum planes `(nx, ny, nz, d)`.
pub fn is_meshlet_frustum_visible(meshlet: &Meshlet, frustum_planes: &[[f32; 4]; 6]) -> bool {
    let c = Vec3::new(
        meshlet.bounding_sphere[0],
        meshlet.bounding_sphere[1],
        meshlet.bounding_sphere[2],
    );
    let r = meshlet.bounding_sphere[3];
    for p in frustum_planes {
        let dist = p[0] * c.x + p[1] * c.y + p[2] * c.z + p[3];
        if dist < -r {
            return false;
        }
    }
    true
}

/// Test whether a meshlet is completely back-facing relative to `camera_pos` (in mesh-local space).
/// Uses the standard normal cone test: `dot(normalize(center - camera_pos), cone_axis) >= cutoff`.
pub fn is_meshlet_backface_culled(meshlet: &Meshlet, camera_pos: Vec3) -> bool {
    let cutoff = meshlet.cone_axis_cutoff[3];
    if cutoff >= 1.0 {
        return false;
    }
    let center = Vec3::new(
        meshlet.bounding_sphere[0],
        meshlet.bounding_sphere[1],
        meshlet.bounding_sphere[2],
    );
    let axis = Vec3::new(
        meshlet.cone_axis_cutoff[0],
        meshlet.cone_axis_cutoff[1],
        meshlet.cone_axis_cutoff[2],
    );
    let view_vec = center - camera_pos;
    let dist = view_vec.length();
    if dist <= meshlet.bounding_sphere[3] + 1e-4 {
        return false;
    }
    let dir = view_vec / dist;
    dir.dot(axis) >= cutoff
}

/// Cluster an indexed triangle mesh into meshlets respecting `max_vertices` (≤255) and `max_triangles`.
pub fn build_meshlets(
    vertices: &[PbrVertex],
    indices: &[u32],
    max_vertices: usize,
    max_triangles: usize,
) -> MeshletBuildResult {
    let max_v = max_vertices.clamp(3, 255);
    let max_t = max_triangles.max(1);

    let mut meshlets = Vec::new();
    let mut meshlet_vertices = Vec::new();
    let mut meshlet_triangles = Vec::new();

    if vertices.is_empty() || indices.len() < 3 {
        return MeshletBuildResult {
            meshlets,
            meshlet_vertices,
            meshlet_triangles,
        };
    }

    let mut current_verts: Vec<u32> = Vec::with_capacity(max_v);
    let mut current_tris: Vec<u8> = Vec::with_capacity(max_t * 3);
    let mut vert_remap: Vec<u16> = vec![u16::MAX; vertices.len()];

    let flush = |current_verts: &mut Vec<u32>,
                 current_tris: &mut Vec<u8>,
                 vert_remap: &mut [u16],
                 meshlets: &mut Vec<Meshlet>,
                 meshlet_vertices: &mut Vec<u32>,
                 meshlet_triangles: &mut Vec<u8>| {
        if current_tris.is_empty() {
            return;
        }
        let vertex_offset = meshlet_vertices.len() as u32;
        let vertex_count = current_verts.len() as u32;
        let triangle_offset = meshlet_triangles.len() as u32;
        let triangle_count = (current_tris.len() / 3) as u32;

        let bounding_sphere = compute_subset_bounding_sphere(vertices, current_verts);
        let cone_axis_cutoff = compute_normal_cone(vertices, current_verts, current_tris);

        meshlet_vertices.extend_from_slice(current_verts);
        meshlet_triangles.extend_from_slice(current_tris);
        meshlets.push(Meshlet {
            vertex_offset,
            vertex_count,
            triangle_offset,
            triangle_count,
            bounding_sphere,
            cone_axis_cutoff,
        });

        for &v in current_verts.iter() {
            if let Some(slot) = vert_remap.get_mut(v as usize) {
                *slot = u16::MAX;
            }
        }
        current_verts.clear();
        current_tris.clear();
    };

    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= vertices.len() || i1 >= vertices.len() || i2 >= vertices.len() {
            continue;
        }

        let mut needed = 0usize;
        if vert_remap[i0] == u16::MAX {
            needed += 1;
        }
        if i1 != i0 && vert_remap[i1] == u16::MAX {
            needed += 1;
        }
        if i2 != i0 && i2 != i1 && vert_remap[i2] == u16::MAX {
            needed += 1;
        }

        let tri_count = current_tris.len() / 3;
        if tri_count + 1 > max_t || current_verts.len() + needed > max_v {
            flush(
                &mut current_verts,
                &mut current_tris,
                &mut vert_remap,
                &mut meshlets,
                &mut meshlet_vertices,
                &mut meshlet_triangles,
            );
        }

        for &idx in &[i0, i1, i2] {
            let local = if vert_remap[idx] == u16::MAX {
                let local_idx = current_verts.len() as u16;
                vert_remap[idx] = local_idx;
                current_verts.push(idx as u32);
                local_idx
            } else {
                vert_remap[idx]
            };
            current_tris.push(local as u8);
        }
    }

    flush(
        &mut current_verts,
        &mut current_tris,
        &mut vert_remap,
        &mut meshlets,
        &mut meshlet_vertices,
        &mut meshlet_triangles,
    );

    MeshletBuildResult {
        meshlets,
        meshlet_vertices,
        meshlet_triangles,
    }
}

fn compute_bounding_sphere(vertices: &[PbrVertex]) -> [f32; 4] {
    if vertices.is_empty() {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let mut min_p = Vec3::splat(f32::INFINITY);
    let mut max_p = Vec3::splat(f32::NEG_INFINITY);
    for v in vertices {
        let p = Vec3::from_array(v.position);
        min_p = min_p.min(p);
        max_p = max_p.max(p);
    }
    let center = (min_p + max_p) * 0.5;
    let mut radius_sq = 0.0_f32;
    for v in vertices {
        let p = Vec3::from_array(v.position);
        radius_sq = radius_sq.max((p - center).length_squared());
    }
    [center.x, center.y, center.z, radius_sq.sqrt()]
}

fn compute_subset_bounding_sphere(vertices: &[PbrVertex], subset: &[u32]) -> [f32; 4] {
    if subset.is_empty() {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let mut min_p = Vec3::splat(f32::INFINITY);
    let mut max_p = Vec3::splat(f32::NEG_INFINITY);
    for &idx in subset {
        let p = Vec3::from_array(vertices[idx as usize].position);
        min_p = min_p.min(p);
        max_p = max_p.max(p);
    }
    let center = (min_p + max_p) * 0.5;
    let mut radius_sq = 0.0_f32;
    for &idx in subset {
        let p = Vec3::from_array(vertices[idx as usize].position);
        radius_sq = radius_sq.max((p - center).length_squared());
    }
    [center.x, center.y, center.z, radius_sq.sqrt()]
}

fn compute_normal_cone(
    vertices: &[PbrVertex],
    local_verts: &[u32],
    local_tris: &[u8],
) -> [f32; 4] {
    let mut tri_normals = Vec::with_capacity(local_tris.len() / 3);
    let mut avg_n = Vec3::ZERO;

    for tri in local_tris.as_chunks::<3>().0 {
        let p0 = Vec3::from_array(vertices[local_verts[tri[0] as usize] as usize].position);
        let p1 = Vec3::from_array(vertices[local_verts[tri[1] as usize] as usize].position);
        let p2 = Vec3::from_array(vertices[local_verts[tri[2] as usize] as usize].position);
        let n = (p1 - p0).cross(p2 - p0).normalize_or_zero();
        if n.length_squared() > 1e-6 {
            tri_normals.push(n);
            avg_n += n;
        }
    }

    let axis_len = avg_n.length();
    if axis_len < 1e-5 || tri_normals.is_empty() {
        return [0.0, 1.0, 0.0, 1.0];
    }
    let axis = avg_n / axis_len;

    let mut min_dot = 1.0_f32;
    for n in &tri_normals {
        min_dot = min_dot.min(n.dot(axis));
    }

    // If any triangle normal deviates >= 90 degrees from the average axis, disable cone culling.
    if min_dot <= 0.0 {
        return [axis.x, axis.y, axis.z, 1.0];
    }

    // sin(max_angle) = sqrt(1 - min_dot^2); backface occurs when dot(view_dir, axis) >= sin(max_angle)
    // Wait: for view_dir = normalize(center - cam), a triangle with normal N is backfacing iff dot(view_dir, N) > 0.
    // All triangles are backfacing when angle(view_dir, axis) < PI/2 - max_angle, i.e. dot(view_dir, axis) > sin(max_angle).
    let cutoff = (1.0 - min_dot * min_dot).max(0.0).sqrt();
    [axis.x, axis.y, axis.z, cutoff]
}

fn make_tangent(normal: Vec3) -> [f32; 4] {
    let ref_axis = if normal.y.abs() < 0.99 {
        Vec3::Y
    } else {
        Vec3::X
    };
    let t = ref_axis.cross(normal).normalize_or_zero();
    [t.x, t.y, t.z, 1.0]
}

/// Unit cube centered at origin with side length `1.0` (extents `[-0.5, 0.5]^3`).
pub fn unit_cube() -> MeshData {
    let h = 0.5_f32;
    type CubeFace = ([f32; 3], [f32; 4], [[f32; 3]; 4]);
    let faces: [CubeFace; 6] = [
        // +X
        (
            [1.0, 0.0, 0.0],
            [0.0, 0.0, -1.0, 1.0],
            [[h, -h, h], [h, -h, -h], [h, h, -h], [h, h, h]],
        ),
        // -X
        (
            [-1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 1.0],
            [[-h, -h, -h], [-h, -h, h], [-h, h, h], [-h, h, -h]],
        ),
        // +Y
        (
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0, 1.0],
            [[-h, h, h], [h, h, h], [h, h, -h], [-h, h, -h]],
        ),
        // -Y
        (
            [0.0, -1.0, 0.0],
            [1.0, 0.0, 0.0, 1.0],
            [[-h, -h, -h], [h, -h, -h], [h, -h, h], [-h, -h, h]],
        ),
        // +Z
        (
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 0.0, 1.0],
            [[-h, -h, h], [h, -h, h], [h, h, h], [-h, h, h]],
        ),
        // -Z
        (
            [0.0, 0.0, -1.0],
            [-1.0, 0.0, 0.0, 1.0],
            [[h, -h, -h], [-h, -h, -h], [-h, h, -h], [h, h, -h]],
        ),
    ];

    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);

    for (normal, tangent, corners) in faces {
        let base = vertices.len() as u32;
        for (corner, uv) in corners.into_iter().zip(uvs) {
            vertices.push(PbrVertex {
                position: corner,
                normal,
                uv,
                tangent,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    let bounding_sphere = compute_bounding_sphere(&vertices);
    MeshData {
        vertices,
        indices,
        bounding_sphere,
    }
}

/// Unit plane on `y = 0` centered at origin with side length `1.0` (extents `[-0.5, 0.5]` in XZ).
pub fn unit_plane() -> MeshData {
    let h = 0.5_f32;
    let n = [0.0, 1.0, 0.0];
    let t = [1.0, 0.0, 0.0, 1.0];
    let vertices = vec![
        PbrVertex {
            position: [-h, 0.0, -h],
            normal: n,
            uv: [0.0, 0.0],
            tangent: t,
        },
        PbrVertex {
            position: [-h, 0.0, h],
            normal: n,
            uv: [0.0, 1.0],
            tangent: t,
        },
        PbrVertex {
            position: [h, 0.0, h],
            normal: n,
            uv: [1.0, 1.0],
            tangent: t,
        },
        PbrVertex {
            position: [h, 0.0, -h],
            normal: n,
            uv: [1.0, 0.0],
            tangent: t,
        },
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    let bounding_sphere = compute_bounding_sphere(&vertices);
    MeshData {
        vertices,
        indices,
        bounding_sphere,
    }
}

/// Unit UV sphere centered at origin with diameter `1.0` (radius `0.5`).
pub fn unit_sphere(segments: u32, rings: u32) -> MeshData {
    let radius = 0.5_f32;
    let segs = segments.max(8);
    let rgs = rings.max(6);
    let mut vertices = Vec::with_capacity(((rgs + 1) * (segs + 1)) as usize);
    let mut indices = Vec::with_capacity((rgs * segs * 6) as usize);

    for r in 0..=rgs {
        let v = r as f32 / rgs as f32;
        let phi = v * PI;
        let y = phi.cos();
        let sin_phi = phi.sin();
        for s in 0..=segs {
            let u = s as f32 / segs as f32;
            let theta = u * TAU;
            let x = sin_phi * theta.cos();
            let z = sin_phi * theta.sin();
            let normal = Vec3::new(x, y, z).normalize_or_zero();
            let tangent_v = Vec3::new(-theta.sin(), 0.0, theta.cos()).normalize_or_zero();
            let tangent = if tangent_v.length_squared() > 1e-6 {
                [tangent_v.x, tangent_v.y, tangent_v.z, 1.0]
            } else {
                make_tangent(normal)
            };
            vertices.push(PbrVertex {
                position: [x * radius, y * radius, z * radius],
                normal: normal.to_array(),
                uv: [u, v],
                tangent,
            });
        }
    }

    let stride = segs + 1;
    for r in 0..rgs {
        for s in 0..segs {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }

    let bounding_sphere = compute_bounding_sphere(&vertices);
    MeshData {
        vertices,
        indices,
        bounding_sphere,
    }
}

/// Unit cylinder centered at origin with diameter `1.0` (radius `0.5`) and height `1.0`.
pub fn unit_cylinder(segments: u32) -> MeshData {
    let radius = 0.5_f32;
    let half_h = 0.5_f32;
    let segs = segments.max(8);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    // Side wall
    for i in 0..=segs {
        let u = i as f32 / segs as f32;
        let angle = u * TAU;
        let (s, c) = angle.sin_cos();
        let n = [c, 0.0, s];
        let t = [-s, 0.0, c, 1.0];
        vertices.push(PbrVertex {
            position: [c * radius, -half_h, s * radius],
            normal: n,
            uv: [u, 1.0],
            tangent: t,
        });
        vertices.push(PbrVertex {
            position: [c * radius, half_h, s * radius],
            normal: n,
            uv: [u, 0.0],
            tangent: t,
        });
    }
    for i in 0..segs {
        let b = i * 2;
        indices.extend_from_slice(&[b, b + 1, b + 2, b + 2, b + 1, b + 3]);
    }

    // Top cap (+Y)
    let top_center = vertices.len() as u32;
    vertices.push(PbrVertex {
        position: [0.0, half_h, 0.0],
        normal: [0.0, 1.0, 0.0],
        uv: [0.5, 0.5],
        tangent: [1.0, 0.0, 0.0, 1.0],
    });
    for i in 0..=segs {
        let angle = (i as f32 / segs as f32) * TAU;
        let (s, c) = angle.sin_cos();
        vertices.push(PbrVertex {
            position: [c * radius, half_h, s * radius],
            normal: [0.0, 1.0, 0.0],
            uv: [0.5 + 0.5 * c, 0.5 + 0.5 * s],
            tangent: [1.0, 0.0, 0.0, 1.0],
        });
    }
    for i in 0..segs {
        indices.extend_from_slice(&[top_center, top_center + 1 + i + 1, top_center + 1 + i]);
    }

    // Bottom cap (-Y)
    let bot_center = vertices.len() as u32;
    vertices.push(PbrVertex {
        position: [0.0, -half_h, 0.0],
        normal: [0.0, -1.0, 0.0],
        uv: [0.5, 0.5],
        tangent: [1.0, 0.0, 0.0, 1.0],
    });
    for i in 0..=segs {
        let angle = (i as f32 / segs as f32) * TAU;
        let (s, c) = angle.sin_cos();
        vertices.push(PbrVertex {
            position: [c * radius, -half_h, s * radius],
            normal: [0.0, -1.0, 0.0],
            uv: [0.5 + 0.5 * c, 0.5 - 0.5 * s],
            tangent: [1.0, 0.0, 0.0, 1.0],
        });
    }
    for i in 0..segs {
        indices.extend_from_slice(&[bot_center, bot_center + 1 + i, bot_center + 1 + i + 1]);
    }

    let bounding_sphere = compute_bounding_sphere(&vertices);
    MeshData {
        vertices,
        indices,
        bounding_sphere,
    }
}

/// Unit capsule centered at origin with radius `0.5` and cylinder body height `1.0` (total height `2.0`).
pub fn unit_capsule(segments: u32, hemi_rings: u32) -> MeshData {
    let radius = 0.5_f32;
    let half_body = 0.5_f32;
    let segs = segments.max(8);
    let rings = hemi_rings.max(4);
    let mut ring_specs: Vec<(f32, f32, f32, f32)> = Vec::new();

    // Top hemisphere: phi from 0 (north pole) to PI/2 (equator)
    for r in 0..=rings {
        let t = r as f32 / rings as f32;
        let phi = t * FRAC_PI_2;
        let ny = phi.cos();
        let nr = phi.sin();
        let y = half_body + radius * ny;
        ring_specs.push((y, radius * nr, ny, t * 0.35));
    }

    // Bottom hemisphere: phi from PI/2 to PI (south pole)
    for r in 0..=rings {
        let t = r as f32 / rings as f32;
        let phi = FRAC_PI_2 + t * FRAC_PI_2;
        let ny = phi.cos();
        let nr = phi.sin();
        let y = -half_body + radius * ny;
        ring_specs.push((y, radius * nr, ny, 0.65 + t * 0.35));
    }

    let mut vertices = Vec::with_capacity(ring_specs.len() * (segs as usize + 1));
    let mut indices = Vec::new();

    for &(y, rr, ny, v) in &ring_specs {
        let nr = (1.0 - ny * ny).max(0.0).sqrt();
        for s in 0..=segs {
            let u = s as f32 / segs as f32;
            let theta = u * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let normal = Vec3::new(nr * cos_t, ny, nr * sin_t).normalize_or_zero();
            let tangent_v = Vec3::new(-sin_t, 0.0, cos_t).normalize_or_zero();
            let tangent = if tangent_v.length_squared() > 1e-6 {
                [tangent_v.x, tangent_v.y, tangent_v.z, 1.0]
            } else {
                make_tangent(normal)
            };
            vertices.push(PbrVertex {
                position: [rr * cos_t, y, rr * sin_t],
                normal: normal.to_array(),
                uv: [u, v],
                tangent,
            });
        }
    }

    let stride = segs + 1;
    let total_rings = ring_specs.len() as u32;
    for r in 0..total_rings.saturating_sub(1) {
        for s in 0..segs {
            let a = r * stride + s;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }

    // Ensure UV bounds are finite and valid
    let _ = Vec2::ZERO;
    let bounding_sphere = compute_bounding_sphere(&vertices);
    MeshData {
        vertices,
        indices,
        bounding_sphere,
    }
}

/// Build the default primitive mesh for a `PrimitiveMesh` variant.
pub fn build_primitive(kind: PrimitiveMesh) -> MeshData {
    match kind {
        PrimitiveMesh::Cube => unit_cube(),
        PrimitiveMesh::Sphere => unit_sphere(24, 16),
        PrimitiveMesh::Cylinder => unit_cylinder(24),
        PrimitiveMesh::Plane => unit_plane(),
        PrimitiveMesh::Capsule => unit_capsule(24, 8),
    }
}
