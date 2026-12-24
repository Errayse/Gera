//! Analytical narrowphase collision detection and raycasting for all pairs of
//! `Aabb`, `Sphere`, `Capsule`, and `Obb`.
//!
//! Convention: `normal` always points from `body_a` toward `body_b`, and `penetration > 0.0`.

use gera_math::{Aabb, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::{BodyHandle, ColliderShape};

/// Contact manifold produced by narrowphase collision detection.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContactManifold {
    pub body_a: BodyHandle,
    pub body_b: BodyHandle,
    /// Unit normal pointing from `body_a` toward `body_b`.
    pub normal: Vec3,
    /// Positive penetration depth along `normal`.
    pub penetration: f32,
    /// Representative world-space contact point.
    pub point: Vec3,
}

/// Compute the tight world-space AABB for a collider at `(pos, rot)`.
#[inline]
pub fn compute_world_aabb(shape: ColliderShape, pos: Vec3, rot: Quat) -> Aabb {
    match shape {
        ColliderShape::Aabb { half_extents } => {
            Aabb::from_center_half_extents(pos, half_extents.abs())
        }
        ColliderShape::Sphere { radius } => {
            Aabb::from_center_half_extents(pos, Vec3::splat(radius.abs()))
        }
        ColliderShape::Capsule {
            radius,
            half_height,
        } => {
            let r = radius.abs();
            let hh = half_height.abs();
            let axis = rot * Vec3::Y;
            let p0 = pos - axis * hh;
            let p1 = pos + axis * hh;
            let min = p0.min(p1) - Vec3::splat(r);
            let max = p0.max(p1) + Vec3::splat(r);
            Aabb { min, max }
        }
        ColliderShape::Obb { half_extents } => {
            let he = half_extents.abs();
            let ax = (rot * Vec3::X).abs();
            let ay = (rot * Vec3::Y).abs();
            let az = (rot * Vec3::Z).abs();
            let world_he = ax * he.x + ay * he.y + az * he.z;
            Aabb::from_center_half_extents(pos, world_he)
        }
    }
}

/// Analytical collision test between any two collider shapes.
/// Returns `Some((normal_a_to_b, penetration, contact_point))` if overlapping.
pub fn collide_shapes(
    shape_a: ColliderShape,
    pos_a: Vec3,
    rot_a: Quat,
    shape_b: ColliderShape,
    pos_b: Vec3,
    rot_b: Quat,
) -> Option<(Vec3, f32, Vec3)> {
    match (shape_a, shape_b) {
        (ColliderShape::Sphere { radius: ra }, ColliderShape::Sphere { radius: rb }) => {
            collide_sphere_sphere(pos_a, ra.abs(), pos_b, rb.abs())
        }
        (ColliderShape::Sphere { radius }, ColliderShape::Aabb { half_extents }) => {
            collide_sphere_aabb(pos_a, radius.abs(), pos_b, half_extents.abs())
        }
        (ColliderShape::Aabb { half_extents }, ColliderShape::Sphere { radius }) => {
            flip(collide_sphere_aabb(
                pos_b,
                radius.abs(),
                pos_a,
                half_extents.abs(),
            ))
        }
        (ColliderShape::Sphere { radius }, ColliderShape::Obb { half_extents }) => {
            collide_sphere_obb(pos_a, radius.abs(), pos_b, rot_b, half_extents.abs())
        }
        (ColliderShape::Obb { half_extents }, ColliderShape::Sphere { radius }) => {
            flip(collide_sphere_obb(
                pos_b,
                radius.abs(),
                pos_a,
                rot_a,
                half_extents.abs(),
            ))
        }
        (
            ColliderShape::Sphere { radius: ra },
            ColliderShape::Capsule {
                radius: rb,
                half_height: hhb,
            },
        ) => collide_sphere_capsule(pos_a, ra.abs(), pos_b, rot_b, rb.abs(), hhb.abs()),
        (
            ColliderShape::Capsule {
                radius: ra,
                half_height: hha,
            },
            ColliderShape::Sphere { radius: rb },
        ) => flip(collide_sphere_capsule(
            pos_b,
            rb.abs(),
            pos_a,
            rot_a,
            ra.abs(),
            hha.abs(),
        )),
        (
            ColliderShape::Aabb { half_extents: ha },
            ColliderShape::Aabb { half_extents: hb },
        ) => collide_aabb_aabb(pos_a, ha.abs(), pos_b, hb.abs()),
        (
            ColliderShape::Aabb { half_extents: ha },
            ColliderShape::Obb { half_extents: hb },
        ) => collide_obb_obb(pos_a, Quat::IDENTITY, ha.abs(), pos_b, rot_b, hb.abs()),
        (
            ColliderShape::Obb { half_extents: ha },
            ColliderShape::Aabb { half_extents: hb },
        ) => collide_obb_obb(pos_a, rot_a, ha.abs(), pos_b, Quat::IDENTITY, hb.abs()),
        (
            ColliderShape::Obb { half_extents: ha },
            ColliderShape::Obb { half_extents: hb },
        ) => collide_obb_obb(pos_a, rot_a, ha.abs(), pos_b, rot_b, hb.abs()),
        (
            ColliderShape::Capsule {
                radius: ra,
                half_height: hha,
            },
            ColliderShape::Capsule {
                radius: rb,
                half_height: hhb,
            },
        ) => collide_capsule_capsule(
            pos_a,
            rot_a,
            ra.abs(),
            hha.abs(),
            pos_b,
            rot_b,
            rb.abs(),
            hhb.abs(),
        ),
        (
            ColliderShape::Capsule {
                radius,
                half_height,
            },
            ColliderShape::Aabb { half_extents },
        ) => collide_capsule_aabb(
            pos_a,
            rot_a,
            radius.abs(),
            half_height.abs(),
            pos_b,
            half_extents.abs(),
        ),
        (
            ColliderShape::Aabb { half_extents },
            ColliderShape::Capsule {
                radius,
                half_height,
            },
        ) => flip(collide_capsule_aabb(
            pos_b,
            rot_b,
            radius.abs(),
            half_height.abs(),
            pos_a,
            half_extents.abs(),
        )),
        (
            ColliderShape::Capsule {
                radius,
                half_height,
            },
            ColliderShape::Obb { half_extents },
        ) => collide_capsule_obb(
            pos_a,
            rot_a,
            radius.abs(),
            half_height.abs(),
            pos_b,
            rot_b,
            half_extents.abs(),
        ),
        (
            ColliderShape::Obb { half_extents },
            ColliderShape::Capsule {
                radius,
                half_height,
            },
        ) => flip(collide_capsule_obb(
            pos_b,
            rot_b,
            radius.abs(),
            half_height.abs(),
            pos_a,
            rot_a,
            half_extents.abs(),
        )),
    }
}

#[inline]
fn flip(res: Option<(Vec3, f32, Vec3)>) -> Option<(Vec3, f32, Vec3)> {
    res.map(|(n, p, pt)| (-n, p, pt))
}

#[inline]
fn collide_sphere_sphere(
    pos_a: Vec3,
    ra: f32,
    pos_b: Vec3,
    rb: f32,
) -> Option<(Vec3, f32, Vec3)> {
    let delta = pos_b - pos_a;
    let dist_sq = delta.length_squared();
    let r_sum = ra + rb;
    if dist_sq >= r_sum * r_sum {
        return None;
    }
    let dist = dist_sq.sqrt();
    let normal = if dist > 1e-6 {
        delta / dist
    } else {
        Vec3::Y
    };
    let penetration = r_sum - dist;
    let point = pos_a + normal * (ra - penetration * 0.5);
    Some((normal, penetration, point))
}

#[inline]
fn collide_sphere_aabb(
    sphere_pos: Vec3,
    radius: f32,
    box_pos: Vec3,
    half_extents: Vec3,
) -> Option<(Vec3, f32, Vec3)> {
    let rel = sphere_pos - box_pos;
    let closest_local = rel.clamp(-half_extents, half_extents);
    let diff = rel - closest_local;
    let dist_sq = diff.length_squared();

    if dist_sq >= radius * radius {
        return None;
    }

    if dist_sq > 1e-10 {
        let dist = dist_sq.sqrt();
        // diff points from box to sphere, so normal (sphere -> box) is -diff/dist
        let normal = -diff / dist;
        let penetration = radius - dist;
        let point = box_pos + closest_local;
        return Some((normal, penetration, point));
    }

    // Sphere center is inside the AABB: pick axis with smallest distance to face.
    let dx = half_extents.x - rel.x.abs();
    let dy = half_extents.y - rel.y.abs();
    let dz = half_extents.z - rel.z.abs();

    let (face_outward, face_dist) = if dx <= dy && dx <= dz {
        let s = if rel.x >= 0.0 { 1.0 } else { -1.0 };
        (Vec3::new(s, 0.0, 0.0), dx)
    } else if dy <= dz {
        let s = if rel.y >= 0.0 { 1.0 } else { -1.0 };
        (Vec3::new(0.0, s, 0.0), dy)
    } else {
        let s = if rel.z >= 0.0 { 1.0 } else { -1.0 };
        (Vec3::new(0.0, 0.0, s), dz)
    };

    // Normal points from sphere (A) toward box (B), i.e. opposite of face_outward.
    let normal = -face_outward;
    let penetration = radius + face_dist;
    let point = sphere_pos + face_outward * face_dist;
    Some((normal, penetration, point))
}

#[inline]
fn collide_sphere_obb(
    sphere_pos: Vec3,
    radius: f32,
    obb_pos: Vec3,
    obb_rot: Quat,
    half_extents: Vec3,
) -> Option<(Vec3, f32, Vec3)> {
    let inv_rot = obb_rot.conjugate();
    let local_sphere = inv_rot * (sphere_pos - obb_pos);
    let (local_n, pen, local_pt) =
        collide_sphere_aabb(local_sphere, radius, Vec3::ZERO, half_extents)?;
    Some((obb_rot * local_n, pen, obb_pos + obb_rot * local_pt))
}

#[inline]
fn closest_point_on_segment(p: Vec3, a: Vec3, b: Vec3) -> Vec3 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq < 1e-10 {
        return a;
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    a + ab * t
}

#[inline]
fn capsule_segment(pos: Vec3, rot: Quat, half_height: f32) -> (Vec3, Vec3) {
    let axis = rot * Vec3::Y;
    (pos - axis * half_height, pos + axis * half_height)
}

#[inline]
fn collide_sphere_capsule(
    sphere_pos: Vec3,
    ra: f32,
    cap_pos: Vec3,
    cap_rot: Quat,
    rb: f32,
    half_height: f32,
) -> Option<(Vec3, f32, Vec3)> {
    let (p0, p1) = capsule_segment(cap_pos, cap_rot, half_height);
    let closest = closest_point_on_segment(sphere_pos, p0, p1);
    collide_sphere_sphere(sphere_pos, ra, closest, rb)
}

#[inline]
fn collide_aabb_aabb(
    pos_a: Vec3,
    ha: Vec3,
    pos_b: Vec3,
    hb: Vec3,
) -> Option<(Vec3, f32, Vec3)> {
    let delta = pos_b - pos_a;
    let ox = (ha.x + hb.x) - delta.x.abs();
    if ox <= 0.0 {
        return None;
    }
    let oy = (ha.y + hb.y) - delta.y.abs();
    if oy <= 0.0 {
        return None;
    }
    let oz = (ha.z + hb.z) - delta.z.abs();
    if oz <= 0.0 {
        return None;
    }

    let (normal, penetration) = if ox <= oy && ox <= oz {
        let s = if delta.x >= 0.0 { 1.0 } else { -1.0 };
        (Vec3::new(s, 0.0, 0.0), ox)
    } else if oy <= oz {
        let s = if delta.y >= 0.0 { 1.0 } else { -1.0 };
        (Vec3::new(0.0, s, 0.0), oy)
    } else {
        let s = if delta.z >= 0.0 { 1.0 } else { -1.0 };
        (Vec3::new(0.0, 0.0, s), oz)
    };

    let min_a = pos_a - ha;
    let max_a = pos_a + ha;
    let min_b = pos_b - hb;
    let max_b = pos_b + hb;
    let overlap_min = min_a.max(min_b);
    let overlap_max = max_a.min(max_b);
    let point = (overlap_min + overlap_max) * 0.5;
    Some((normal, penetration, point))
}

/// Full 15-axis Separating Axis Theorem (SAT) for OBB-OBB (and AABB-OBB).
fn collide_obb_obb(
    pos_a: Vec3,
    rot_a: Quat,
    ha: Vec3,
    pos_b: Vec3,
    rot_b: Quat,
    hb: Vec3,
) -> Option<(Vec3, f32, Vec3)> {
    let axes_a = [rot_a * Vec3::X, rot_a * Vec3::Y, rot_a * Vec3::Z];
    let axes_b = [rot_b * Vec3::X, rot_b * Vec3::Y, rot_b * Vec3::Z];
    let center_delta = pos_b - pos_a;

    let mut min_overlap = f32::MAX;
    let mut best_axis = Vec3::Y;

    let project_box = |axes: &[Vec3; 3], half: Vec3, axis: Vec3| -> f32 {
        half.x * axes[0].dot(axis).abs()
            + half.y * axes[1].dot(axis).abs()
            + half.z * axes[2].dot(axis).abs()
    };

    // 6 face axes (3 from A, 3 from B)
    for axis in axes_a.iter().chain(axes_b.iter()) {
        let len_sq = axis.length_squared();
        if len_sq < 1e-10 {
            continue;
        }
        let n = *axis / len_sq.sqrt();
        let ra = project_box(&axes_a, ha, n);
        let rb = project_box(&axes_b, hb, n);
        let dist = center_delta.dot(n).abs();
        let overlap = ra + rb - dist;
        if overlap <= 0.0 {
            return None;
        }
        if overlap < min_overlap {
            min_overlap = overlap;
            best_axis = n;
        }
    }

    // 9 edge-edge cross product axes (with small bias favoring face normals to reduce edge jitter)
    for ua in &axes_a {
        for ub in &axes_b {
            let cross = ua.cross(*ub);
            let len_sq = cross.length_squared();
            if len_sq < 1e-6 {
                continue;
            }
            let n = cross / len_sq.sqrt();
            let ra = project_box(&axes_a, ha, n);
            let rb = project_box(&axes_b, hb, n);
            let dist = center_delta.dot(n).abs();
            let overlap = ra + rb - dist;
            if overlap <= 0.0 {
                return None;
            }
            if overlap < min_overlap - 1e-4 {
                min_overlap = overlap;
                best_axis = n;
            }
        }
    }

    let normal = if center_delta.dot(best_axis) < 0.0 {
        -best_axis
    } else {
        best_axis
    };

    // Representative contact point: midpoint between deepest support points along normal.
    let support_a = obb_support(pos_a, &axes_a, ha, normal);
    let support_b = obb_support(pos_b, &axes_b, hb, -normal);
    let point = (support_a + support_b) * 0.5;
    Some((normal, min_overlap, point))
}

#[inline]
fn obb_support(pos: Vec3, axes: &[Vec3; 3], half: Vec3, dir: Vec3) -> Vec3 {
    let sx = if dir.dot(axes[0]) >= 0.0 { half.x } else { -half.x };
    let sy = if dir.dot(axes[1]) >= 0.0 { half.y } else { -half.y };
    let sz = if dir.dot(axes[2]) >= 0.0 { half.z } else { -half.z };
    pos + axes[0] * sx + axes[1] * sy + axes[2] * sz
}

/// Closest points between two 3D line segments `(p1, q1)` and `(p2, q2)` (Christer Ericson).
fn closest_points_segments(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> (Vec3, Vec3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);

    let (s, t) = if a <= 1e-8 && e <= 1e-8 {
        (0.0, 0.0)
    } else if a <= 1e-8 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1.dot(r);
        if e <= 1e-8 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s_val = if denom > 1e-8 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t_val = (b * s_val + f) / e;
            if t_val < 0.0 {
                t_val = 0.0;
                s_val = (-c / a).clamp(0.0, 1.0);
            } else if t_val > 1.0 {
                t_val = 1.0;
                s_val = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s_val, t_val)
        }
    };

    (p1 + d1 * s, p2 + d2 * t)
}

#[allow(clippy::too_many_arguments)]
fn collide_capsule_capsule(
    pos_a: Vec3,
    rot_a: Quat,
    ra: f32,
    hha: f32,
    pos_b: Vec3,
    rot_b: Quat,
    rb: f32,
    hhb: f32,
) -> Option<(Vec3, f32, Vec3)> {
    let (a0, a1) = capsule_segment(pos_a, rot_a, hha);
    let (b0, b1) = capsule_segment(pos_b, rot_b, hhb);
    let (ca, cb) = closest_points_segments(a0, a1, b0, b1);
    collide_sphere_sphere(ca, ra, cb, rb)
}

fn collide_capsule_aabb(
    cap_pos: Vec3,
    cap_rot: Quat,
    radius: f32,
    half_height: f32,
    box_pos: Vec3,
    half_extents: Vec3,
) -> Option<(Vec3, f32, Vec3)> {
    let (p0, p1) = capsule_segment(cap_pos, cap_rot, half_height);
    let seg_point = closest_segment_point_to_aabb(p0, p1, box_pos, half_extents);
    collide_sphere_aabb(seg_point, radius, box_pos, half_extents)
}

fn collide_capsule_obb(
    cap_pos: Vec3,
    cap_rot: Quat,
    radius: f32,
    half_height: f32,
    obb_pos: Vec3,
    obb_rot: Quat,
    half_extents: Vec3,
) -> Option<(Vec3, f32, Vec3)> {
    let inv_rot = obb_rot.conjugate();
    let local_pos = inv_rot * (cap_pos - obb_pos);
    let local_rot = inv_rot * cap_rot;
    let (local_n, pen, local_pt) =
        collide_capsule_aabb(local_pos, local_rot, radius, half_height, Vec3::ZERO, half_extents)?;
    Some((obb_rot * local_n, pen, obb_pos + obb_rot * local_pt))
}

/// Find the point on segment `(p0, p1)` closest to AABB `(box_pos, half_extents)`.
/// Because `dist_sq(p(t), box)` is convex on `t in [0, 1]`, golden-section search finds the
/// global minimum reliably, and if the segment penetrates the box, slab clipping finds the
/// interior midpoint.
fn closest_segment_point_to_aabb(
    p0: Vec3,
    p1: Vec3,
    box_pos: Vec3,
    half_extents: Vec3,
) -> Vec3 {
    let d = p1 - p0;
    if d.length_squared() < 1e-10 {
        return p0;
    }

    // Check if the segment intersects the AABB interior via slab clipping.
    let rel0 = p0 - box_pos;
    let mut tmin = 0.0_f32;
    let mut tmax = 1.0_f32;
    let mut intersects = true;
    for axis in 0..3 {
        let o = rel0[axis];
        let dir = d[axis];
        let h = half_extents[axis];
        if dir.abs() < 1e-8 {
            if o < -h || o > h {
                intersects = false;
                break;
            }
        } else {
            let inv = 1.0 / dir;
            let mut t0 = (-h - o) * inv;
            let mut t1 = (h - o) * inv;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
            }
            tmin = tmin.max(t0);
            tmax = tmax.min(t1);
            if tmin > tmax {
                intersects = false;
                break;
            }
        }
    }
    if intersects {
        let t_mid = 0.5 * (tmin + tmax);
        return p0 + d * t_mid;
    }

    let dist_sq_at = |t: f32| -> f32 {
        let pt = p0 + d * t;
        let rel = pt - box_pos;
        let clamped = rel.clamp(-half_extents, half_extents);
        (rel - clamped).length_squared()
    };

    const INV_PHI: f32 = 0.618_034;
    let mut a = 0.0_f32;
    let mut b = 1.0_f32;
    let mut c = b - (b - a) * INV_PHI;
    let mut e = a + (b - a) * INV_PHI;
    let mut fc = dist_sq_at(c);
    let mut fe = dist_sq_at(e);

    for _ in 0..24 {
        if fc < fe {
            b = e;
            e = c;
            fe = fc;
            c = b - (b - a) * INV_PHI;
            fc = dist_sq_at(c);
        } else {
            a = c;
            c = e;
            fc = fe;
            e = a + (b - a) * INV_PHI;
            fe = dist_sq_at(e);
        }
    }

    let mut best_t = 0.5 * (a + b);
    let mut best_d = dist_sq_at(best_t);
    for candidate in [0.0_f32, 1.0_f32] {
        let dc = dist_sq_at(candidate);
        if dc < best_d {
            best_d = dc;
            best_t = candidate;
        }
    }
    p0 + d * best_t
}

/// Analytical raycast against a single collider shape.
/// `dir` must be normalized. Returns `Some((distance, hit_normal))`.
pub fn raycast_shape(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    shape: ColliderShape,
    pos: Vec3,
    rot: Quat,
) -> Option<(f32, Vec3)> {
    match shape {
        ColliderShape::Sphere { radius } => {
            raycast_sphere(origin, dir, max_dist, pos, radius.abs())
        }
        ColliderShape::Aabb { half_extents } => {
            raycast_aabb(origin, dir, max_dist, pos, half_extents.abs())
        }
        ColliderShape::Obb { half_extents } => {
            let inv_rot = rot.conjugate();
            let local_origin = inv_rot * (origin - pos);
            let local_dir = inv_rot * dir;
            let (t, local_n) =
                raycast_aabb(local_origin, local_dir, max_dist, Vec3::ZERO, half_extents.abs())?;
            Some((t, (rot * local_n).normalize_or_zero()))
        }
        ColliderShape::Capsule {
            radius,
            half_height,
        } => {
            let inv_rot = rot.conjugate();
            let local_origin = inv_rot * (origin - pos);
            let local_dir = inv_rot * dir;
            let (t, local_n) = raycast_local_capsule(
                local_origin,
                local_dir,
                max_dist,
                radius.abs(),
                half_height.abs(),
            )?;
            Some((t, (rot * local_n).normalize_or_zero()))
        }
    }
}

fn raycast_sphere(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    center: Vec3,
    radius: f32,
) -> Option<(f32, Vec3)> {
    let oc = origin - center;
    let b = oc.dot(dir);
    let c = oc.dot(oc) - radius * radius;
    if c <= 0.0 {
        let n = if oc.length_squared() > 1e-8 {
            oc.normalize()
        } else {
            -dir
        };
        return Some((0.0, n));
    }
    if b > 0.0 {
        return None;
    }
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let t = -b - disc.sqrt();
    if t < 0.0 || t > max_dist {
        return None;
    }
    let hit_pt = origin + dir * t;
    let normal = (hit_pt - center).normalize_or_zero();
    Some((t, normal))
}

fn raycast_aabb(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    center: Vec3,
    half_extents: Vec3,
) -> Option<(f32, Vec3)> {
    let rel = origin - center;
    let mut tmin = 0.0_f32;
    let mut tmax = max_dist;
    let mut hit_normal = Vec3::ZERO;

    for axis in 0..3 {
        let o = rel[axis];
        let d = dir[axis];
        let h = half_extents[axis];
        if d.abs() < 1e-8 {
            if o < -h || o > h {
                return None;
            }
        } else {
            let inv_d = 1.0 / d;
            let mut t0 = (-h - o) * inv_d;
            let mut t1 = (h - o) * inv_d;
            let mut n_sign = -1.0_f32;
            if t0 > t1 {
                std::mem::swap(&mut t0, &mut t1);
                n_sign = 1.0;
            }
            if t0 > tmin {
                tmin = t0;
                hit_normal = Vec3::ZERO;
                hit_normal[axis] = n_sign;
            }
            tmax = tmax.min(t1);
            if tmin > tmax {
                return None;
            }
        }
    }

    if tmin > max_dist {
        return None;
    }
    if hit_normal.length_squared() < 0.5 {
        hit_normal = -dir;
    }
    Some((tmin, hit_normal))
}

fn raycast_local_capsule(
    origin: Vec3,
    dir: Vec3,
    max_dist: f32,
    radius: f32,
    half_height: f32,
) -> Option<(f32, Vec3)> {
    let mut best: Option<(f32, Vec3)> = None;
    let mut consider = |hit: Option<(f32, Vec3)>| {
        if let Some((t, n)) = hit {
            match best {
                Some((bt, _)) if t >= bt => {}
                _ => best = Some((t, n)),
            }
        }
    };

    // Hemispherical end caps at y = +half_height and y = -half_height
    consider(raycast_sphere(
        origin,
        dir,
        max_dist,
        Vec3::new(0.0, half_height, 0.0),
        radius,
    ));
    consider(raycast_sphere(
        origin,
        dir,
        max_dist,
        Vec3::new(0.0, -half_height, 0.0),
        radius,
    ));

    // Infinite cylinder x^2 + z^2 = r^2 clipped to |y| <= half_height
    let a = dir.x * dir.x + dir.z * dir.z;
    if a > 1e-8 {
        let b = 2.0 * (origin.x * dir.x + origin.z * dir.z);
        let c = origin.x * origin.x + origin.z * origin.z - radius * radius;
        let disc = b * b - 4.0 * a * c;
        if disc >= 0.0 {
            let t = (-b - disc.sqrt()) / (2.0 * a);
            if (0.0..=max_dist).contains(&t) {
                let hit = origin + dir * t;
                if hit.y.abs() <= half_height {
                    let n = Vec3::new(hit.x, 0.0, hit.z).normalize_or_zero();
                    consider(Some((t, n)));
                }
            }
        }
    }

    best
}
