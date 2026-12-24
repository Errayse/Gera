use std::f32::consts::{FRAC_PI_2, PI, TAU};

use bytemuck::{Pod, Zeroable};
use gera_core::Aabb3d;
use gera_schema::MeshSpec;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

/// Build a procedural triangle mesh for an entity's `MeshSpec` (or AABB proxy box if none/external).
pub fn build_entity_mesh(mesh: Option<&MeshSpec>, local_aabb: &Aabb3d) -> MeshData {
    match mesh {
        Some(MeshSpec::Box { size }) => build_box(*size, [0.0, 0.0, 0.0]),
        Some(MeshSpec::Sphere { radius }) => build_sphere(*radius, 24, 16),
        Some(MeshSpec::Cylinder { radius, height }) => build_cylinder(*radius, *height, 24),
        Some(MeshSpec::Capsule { radius, length }) => build_capsule(*radius, *length, 24, 8),
        Some(MeshSpec::Plane { size }) => build_plane(*size),
        Some(MeshSpec::Sculta { .. } | MeshSpec::Gltf { .. }) | None => {
            let size = local_aabb.size();
            let safe_size = [
                size[0].abs().max(0.05),
                size[1].abs().max(0.05),
                size[2].abs().max(0.05),
            ];
            build_box(safe_size, local_aabb.center())
        }
    }
}

pub fn build_plane(size: [f32; 2]) -> MeshData {
    let hx = size[0].abs().max(0.01) * 0.5;
    let hz = size[1].abs().max(0.01) * 0.5;
    let n = [0.0, 1.0, 0.0];
    let vertices = vec![
        Vertex {
            position: [-hx, 0.0, -hz],
            normal: n,
        },
        Vertex {
            position: [-hx, 0.0, hz],
            normal: n,
        },
        Vertex {
            position: [hx, 0.0, hz],
            normal: n,
        },
        Vertex {
            position: [hx, 0.0, -hz],
            normal: n,
        },
    ];
    let indices = vec![0, 1, 2, 0, 2, 3];
    MeshData { vertices, indices }
}

pub fn build_box(size: [f32; 3], center: [f32; 3]) -> MeshData {
    let hx = size[0].abs().max(0.001) * 0.5;
    let hy = size[1].abs().max(0.001) * 0.5;
    let hz = size[2].abs().max(0.001) * 0.5;
    let [cx, cy, cz] = center;

    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        // +X
        (
            [1.0, 0.0, 0.0],
            [
                [cx + hx, cy - hy, cz + hz],
                [cx + hx, cy - hy, cz - hz],
                [cx + hx, cy + hy, cz - hz],
                [cx + hx, cy + hy, cz + hz],
            ],
        ),
        // -X
        (
            [-1.0, 0.0, 0.0],
            [
                [cx - hx, cy - hy, cz - hz],
                [cx - hx, cy - hy, cz + hz],
                [cx - hx, cy + hy, cz + hz],
                [cx - hx, cy + hy, cz - hz],
            ],
        ),
        // +Y
        (
            [0.0, 1.0, 0.0],
            [
                [cx - hx, cy + hy, cz + hz],
                [cx + hx, cy + hy, cz + hz],
                [cx + hx, cy + hy, cz - hz],
                [cx - hx, cy + hy, cz - hz],
            ],
        ),
        // -Y
        (
            [0.0, -1.0, 0.0],
            [
                [cx - hx, cy - hy, cz - hz],
                [cx + hx, cy - hy, cz - hz],
                [cx + hx, cy - hy, cz + hz],
                [cx - hx, cy - hy, cz + hz],
            ],
        ),
        // +Z
        (
            [0.0, 0.0, 1.0],
            [
                [cx - hx, cy - hy, cz + hz],
                [cx + hx, cy - hy, cz + hz],
                [cx + hx, cy + hy, cz + hz],
                [cx - hx, cy + hy, cz + hz],
            ],
        ),
        // -Z
        (
            [0.0, 0.0, -1.0],
            [
                [cx + hx, cy - hy, cz - hz],
                [cx - hx, cy - hy, cz - hz],
                [cx - hx, cy + hy, cz - hz],
                [cx + hx, cy + hy, cz - hz],
            ],
        ),
    ];

    let mut vertices = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(36);

    for (normal, corners) in faces {
        let base = vertices.len() as u32;
        for pos in corners {
            vertices.push(Vertex {
                position: pos,
                normal,
            });
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    MeshData { vertices, indices }
}

pub fn build_sphere(radius: f32, sectors: u32, stacks: u32) -> MeshData {
    let r = radius.abs().max(0.001);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    for i in 0..=stacks {
        let v = i as f32 / stacks as f32;
        let phi = v * PI;
        let (sin_phi, cos_phi) = phi.sin_cos();

        for j in 0..=sectors {
            let u = j as f32 / sectors as f32;
            let theta = u * TAU;
            let (sin_theta, cos_theta) = theta.sin_cos();

            let nx = sin_phi * cos_theta;
            let ny = cos_phi;
            let nz = sin_phi * sin_theta;
            vertices.push(Vertex {
                position: [nx * r, ny * r, nz * r],
                normal: [nx, ny, nz],
            });
        }
    }

    let stride = sectors + 1;
    for i in 0..stacks {
        for j in 0..sectors {
            let a = i * stride + j;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, b, b + 1, a + 1]);
        }
    }

    MeshData { vertices, indices }
}

pub fn build_cylinder(radius: f32, height: f32, segments: u32) -> MeshData {
    let r = radius.abs().max(0.001);
    let hh = height.abs().max(0.001) * 0.5;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    // Side wall
    let side_base = 0u32;
    for i in 0..=segments {
        let theta = (i as f32 / segments as f32) * TAU;
        let (sin_t, cos_t) = theta.sin_cos();
        let n = [cos_t, 0.0, sin_t];
        vertices.push(Vertex {
            position: [cos_t * r, -hh, sin_t * r],
            normal: n,
        });
        vertices.push(Vertex {
            position: [cos_t * r, hh, sin_t * r],
            normal: n,
        });
    }
    for i in 0..segments {
        let a = side_base + i * 2;
        indices.extend_from_slice(&[a, a + 1, a + 2, a + 1, a + 3, a + 2]);
    }

    // Top cap
    let top_center = vertices.len() as u32;
    vertices.push(Vertex {
        position: [0.0, hh, 0.0],
        normal: [0.0, 1.0, 0.0],
    });
    for i in 0..=segments {
        let theta = (i as f32 / segments as f32) * TAU;
        let (sin_t, cos_t) = theta.sin_cos();
        vertices.push(Vertex {
            position: [cos_t * r, hh, sin_t * r],
            normal: [0.0, 1.0, 0.0],
        });
    }
    for i in 0..segments {
        indices.extend_from_slice(&[top_center, top_center + 1 + i + 1, top_center + 1 + i]);
    }

    // Bottom cap
    let bot_center = vertices.len() as u32;
    vertices.push(Vertex {
        position: [0.0, -hh, 0.0],
        normal: [0.0, -1.0, 0.0],
    });
    for i in 0..=segments {
        let theta = (i as f32 / segments as f32) * TAU;
        let (sin_t, cos_t) = theta.sin_cos();
        vertices.push(Vertex {
            position: [cos_t * r, -hh, sin_t * r],
            normal: [0.0, -1.0, 0.0],
        });
    }
    for i in 0..segments {
        indices.extend_from_slice(&[bot_center, bot_center + 1 + i, bot_center + 1 + i + 1]);
    }

    MeshData { vertices, indices }
}

pub fn build_capsule(radius: f32, length: f32, sectors: u32, hemi_rings: u32) -> MeshData {
    let r = radius.abs().max(0.001);
    let half_len = length.abs() * 0.5;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();

    // Build latitude rings from top pole to bottom pole
    let mut ring_specs: Vec<(f32, f32, f32)> = Vec::new(); // (y, ring_radius, ny)
    for i in 0..=hemi_rings {
        let t = i as f32 / hemi_rings as f32;
        let angle = t * FRAC_PI_2;
        let (sin_a, cos_a) = angle.sin_cos();
        ring_specs.push((half_len + cos_a * r, sin_a * r, cos_a));
    }
    for i in 0..=hemi_rings {
        let t = i as f32 / hemi_rings as f32;
        let angle = t * FRAC_PI_2;
        let (sin_a, cos_a) = angle.sin_cos();
        ring_specs.push((-half_len - sin_a * r, cos_a * r, -sin_a));
    }

    let total_rings = ring_specs.len() as u32;
    for &(y, ring_r, ny) in &ring_specs {
        let horiz_n = (1.0 - ny * ny).max(0.0).sqrt();
        for j in 0..=sectors {
            let theta = (j as f32 / sectors as f32) * TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            vertices.push(Vertex {
                position: [cos_t * ring_r, y, sin_t * ring_r],
                normal: [cos_t * horiz_n, ny, sin_t * horiz_n],
            });
        }
    }

    let stride = sectors + 1;
    for i in 0..(total_rings - 1) {
        for j in 0..sectors {
            let a = i * stride + j;
            let b = a + stride;
            indices.extend_from_slice(&[a, b, a + 1, b, b + 1, a + 1]);
        }
    }

    MeshData { vertices, indices }
}
