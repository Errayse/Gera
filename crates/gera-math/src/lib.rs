//! `gera-math` — thin, zero-bloat math crate for the Gera AAA engine.
//!
//! Built on top of `glam` with `unsafe_code = "forbid"`. Provides:
//! - Standard SIMD-accelerated `Vec2`, `Vec3`, `Vec4`, `DVec3`, `Quat`, `Mat4`, `EulerRot`.
//! - `WorldPos(DVec3)` for jitter-free open-world double-precision coordinates.
//! - `Transform`, `Aabb`, `Ray`, and `Frustum` primitives shared across `gera-core`,
//!   `gera-scene`, and `gera-headless`.

pub use glam::{DVec3, EulerRot, Mat4, Quat, Vec2, Vec3, Vec4};
use serde::{Deserialize, Serialize};

/// Double-precision world-space position for large open worlds without f32 jitter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldPos(pub DVec3);

impl WorldPos {
    pub const ZERO: Self = Self(DVec3::ZERO);

    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self(DVec3::new(x, y, z))
    }

    /// Convert to camera-relative f32 coordinates for GPU rendering.
    #[inline]
    pub fn to_local_f32(self, origin: WorldPos) -> Vec3 {
        (self.0 - origin.0).as_vec3()
    }

    #[inline]
    pub fn translate(self, delta: Vec3) -> Self {
        Self(self.0 + delta.as_dvec3())
    }

    #[inline]
    pub fn distance_to(self, other: WorldPos) -> f64 {
        self.0.distance(other.0)
    }
}

/// 3D transform using position, Euler rotation in degrees (XYZ), and non-uniform scale.
/// Compatible with `gera-scene` / `gera-core` / `gera-headless`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform {
    pub position: Vec3,
    pub rotation_deg: Vec3,
    pub scale: Vec3,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Self = Self {
        position: Vec3::ZERO,
        rotation_deg: Vec3::ZERO,
        scale: Vec3::ONE,
    };

    #[inline]
    pub fn from_arrays(position: [f32; 3], rotation_deg: [f32; 3], scale: [f32; 3]) -> Self {
        Self {
            position: Vec3::from_array(position),
            rotation_deg: Vec3::from_array(rotation_deg),
            scale: Vec3::from_array(scale),
        }
    }

    #[inline]
    pub fn rotation_quat(&self) -> Quat {
        Quat::from_euler(
            EulerRot::XYZ,
            self.rotation_deg.x.to_radians(),
            self.rotation_deg.y.to_radians(),
            self.rotation_deg.z.to_radians(),
        )
    }

    #[inline]
    pub fn to_mat4(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation_quat(), self.position)
    }
}

/// Axis-aligned bounding box in 3D space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    #[inline]
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self {
            min: min.min(max),
            max: min.max(max),
        }
    }

    #[inline]
    pub fn from_center_half_extents(center: Vec3, half_extents: Vec3) -> Self {
        let he = half_extents.abs();
        Self {
            min: center - he,
            max: center + he,
        }
    }

    #[inline]
    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    #[inline]
    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }

    #[inline]
    pub fn half_extents(&self) -> Vec3 {
        self.size() * 0.5
    }

    #[inline]
    pub fn contains_point(&self, p: Vec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }

    #[inline]
    pub fn intersects(&self, other: &Aabb) -> bool {
        self.min.x <= other.max.x
            && self.max.x >= other.min.x
            && self.min.y <= other.max.y
            && self.max.y >= other.min.y
            && self.min.z <= other.max.z
            && self.max.z >= other.min.z
    }

    #[inline]
    pub fn expand_point(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    /// Compute a conservative world-space AABB after applying an affine matrix.
    pub fn transformed(&self, mat: Mat4) -> Self {
        let corners = [
            Vec3::new(self.min.x, self.min.y, self.min.z),
            Vec3::new(self.max.x, self.min.y, self.min.z),
            Vec3::new(self.min.x, self.max.y, self.min.z),
            Vec3::new(self.max.x, self.max.y, self.min.z),
            Vec3::new(self.min.x, self.min.y, self.max.z),
            Vec3::new(self.max.x, self.min.y, self.max.z),
            Vec3::new(self.min.x, self.max.y, self.max.z),
            Vec3::new(self.max.x, self.max.y, self.max.z),
        ];
        let first = mat.transform_point3(corners[0]);
        let mut out = Self {
            min: first,
            max: first,
        };
        for &c in &corners[1..] {
            out.expand_point(mat.transform_point3(c));
        }
        out
    }
}

/// 3D ray with origin and normalized direction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

impl Ray {
    #[inline]
    pub fn new(origin: Vec3, direction: Vec3) -> Self {
        Self {
            origin,
            direction: direction.normalize_or_zero(),
        }
    }

    #[inline]
    pub fn at(&self, t: f32) -> Vec3 {
        self.origin + self.direction * t
    }

    /// Slab ray-AABB intersection. Returns entry distance `t >= 0.0` if hit.
    pub fn intersect_aabb(&self, aabb: &Aabb) -> Option<f32> {
        let mut tmin = 0.0_f32;
        let mut tmax = f32::INFINITY;

        for axis in 0..3 {
            let origin = self.origin[axis];
            let dir = self.direction[axis];
            let min_b = aabb.min[axis];
            let max_b = aabb.max[axis];

            if dir.abs() < 1e-8 {
                if origin < min_b || origin > max_b {
                    return None;
                }
            } else {
                let inv_d = 1.0 / dir;
                let mut t1 = (min_b - origin) * inv_d;
                let mut t2 = (max_b - origin) * inv_d;
                if t1 > t2 {
                    std::mem::swap(&mut t1, &mut t2);
                }
                tmin = tmin.max(t1);
                tmax = tmax.min(t2);
                if tmin > tmax {
                    return None;
                }
            }
        }
        Some(tmin)
    }
}

/// Six-plane view frustum (Gribb-Hartmann extraction) for CPU/GPU culling.
/// Each plane is stored as `(nx, ny, nz, d)` where `n.dot(p) + d >= 0` is inside.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frustum {
    pub planes: [Vec4; 6],
}

impl Frustum {
    /// Extract 6 normalized frustum planes from a column-major view-projection matrix.
    pub fn from_view_proj(vp: Mat4) -> Self {
        let row0 = vp.row(0);
        let row1 = vp.row(1);
        let row2 = vp.row(2);
        let row3 = vp.row(3);

        let raw = [
            row3 + row0, // Left
            row3 - row0, // Right
            row3 + row1, // Bottom
            row3 - row1, // Top
            row2,        // Near (0..1 depth)
            row3 - row2, // Far
        ];

        let mut planes = [Vec4::ZERO; 6];
        for (i, p) in raw.into_iter().enumerate() {
            let len = p.truncate().length();
            planes[i] = if len > 1e-8 { p / len } else { p };
        }
        Self { planes }
    }

    /// Conservative AABB-vs-frustum test.
    pub fn intersects_aabb(&self, aabb: &Aabb) -> bool {
        for plane in &self.planes {
            let p = Vec3::new(
                if plane.x >= 0.0 { aabb.max.x } else { aabb.min.x },
                if plane.y >= 0.0 { aabb.max.y } else { aabb.min.y },
                if plane.z >= 0.0 { aabb.max.z } else { aabb.min.z },
            );
            if plane.truncate().dot(p) + plane.w < 0.0 {
                return false;
            }
        }
        true
    }
}

/// Right-handed camera view matrix (wraps `glam::camera::rh::view::look_at_mat4`).
#[inline]
pub fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    glam::camera::rh::view::look_at_mat4(eye, center, up)
}

/// Right-handed perspective projection matrix with `[0, 1]` depth (Vulkan/wgpu).
#[inline]
pub fn perspective_rh(fov_y_radians: f32, aspect_ratio: f32, z_near: f32, z_far: f32) -> Mat4 {
    glam::camera::rh::proj::directx::perspective(fov_y_radians, aspect_ratio, z_near, z_far)
}
