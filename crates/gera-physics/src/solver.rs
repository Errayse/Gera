//! Substepped SoA XPBD (Extended Position Based Dynamics) rigid-body solver.
//!
//! Pipeline per substep:
//! 1. Predict positions & orientations (+ gravity).
//! 2. Parallel world AABB update.
//! 3. Canonical broadphase (SpatialHash / BVH / Auto).
//! 4. Parallel narrowphase collected in strict canonical index order.
//! 5. XPBD positional contact solve (skipping sensors).
//! 6. Velocity derivation + linear/angular damping.
//! 7. Velocity solve: restitution (with threshold) + Coulomb friction.

use std::collections::BTreeMap;

use gera_jobs::JobPool;
use gera_math::{Aabb, Quat, Vec3};

use crate::broadphase::find_candidate_pairs;
use crate::narrowphase::{ContactManifold, collide_shapes, compute_world_aabb};
use crate::{BodyHandle, BodySoA, BodyType, ColliderShape, ContactEvent, PhysicsConfig};

/// Compute local-space diagonal inverse inertia tensor for a rigid body.
pub(crate) fn compute_local_inv_inertia(
    shape: ColliderShape,
    body_type: BodyType,
    mass: f32,
) -> Vec3 {
    if body_type != BodyType::Dynamic || mass <= 0.0 {
        return Vec3::ZERO;
    }

    let inertia = match shape {
        ColliderShape::Sphere { radius } => {
            let r = radius.abs().max(1e-3);
            let i = 0.4 * mass * r * r;
            Vec3::splat(i)
        }
        ColliderShape::Aabb { half_extents } | ColliderShape::Obb { half_extents } => {
            let s = half_extents.abs().max(Vec3::splat(1e-3)) * 2.0;
            let k = mass / 12.0;
            Vec3::new(
                k * (s.y * s.y + s.z * s.z),
                k * (s.x * s.x + s.z * s.z),
                k * (s.x * s.x + s.y * s.y),
            )
        }
        ColliderShape::Capsule {
            radius,
            half_height,
        } => {
            let r = radius.abs().max(1e-3);
            let h = (half_height.abs() * 2.0).max(1e-3);
            // Approximate capsule as cylinder + end hemispheres along local Y.
            let cyl_h = h;
            let i_y = 0.5 * mass * r * r;
            let i_xz = mass * (0.25 * r * r + (cyl_h * cyl_h) / 12.0);
            Vec3::new(i_xz, i_y, i_xz)
        }
    };

    Vec3::new(
        if inertia.x > 1e-8 { 1.0 / inertia.x } else { 0.0 },
        if inertia.y > 1e-8 { 1.0 / inertia.y } else { 0.0 },
        if inertia.z > 1e-8 { 1.0 / inertia.z } else { 0.0 },
    )
}

#[inline]
fn world_inv_inertia_mul(rot: Quat, inv_inertia_local: Vec3, v: Vec3) -> Vec3 {
    let local = rot.conjugate() * v;
    rot * (local * inv_inertia_local)
}

#[inline]
fn integrate_quat(q: Quat, omega: Vec3, dt: f32) -> Quat {
    let dq = Quat::from_xyzw(omega.x, omega.y, omega.z, 0.0) * q;
    let next = Quat::from_xyzw(
        q.x + 0.5 * dt * dq.x,
        q.y + 0.5 * dt * dq.y,
        q.z + 0.5 * dt * dq.z,
        q.w + 0.5 * dt * dq.w,
    );
    next.normalize()
}

#[inline]
fn apply_angular_delta(q: Quat, delta_rot: Vec3) -> Quat {
    let dq = Quat::from_xyzw(delta_rot.x, delta_rot.y, delta_rot.z, 0.0) * q;
    let next = Quat::from_xyzw(
        q.x + 0.5 * dq.x,
        q.y + 0.5 * dq.y,
        q.z + 0.5 * dq.z,
        q.w + 0.5 * dq.w,
    );
    next.normalize()
}

/// Update all world AABBs in parallel and write back in canonical index order.
pub(crate) fn update_world_aabbs_parallel(bodies: &mut BodySoA, pool: &JobPool) {
    let n = bodies.len();
    if n == 0 {
        return;
    }

    let shapes = &bodies.shapes;
    let positions = &bodies.positions;
    let rotations = &bodies.rotations;

    let chunks: Vec<Vec<Aabb>> = pool.parallel_map_chunks(n, 64, |start, end| {
        let mut out = Vec::with_capacity(end - start);
        for i in start..end {
            out.push(compute_world_aabb(shapes[i], positions[i], rotations[i]));
        }
        out
    });

    bodies.world_aabbs.clear();
    for chunk in chunks {
        bodies.world_aabbs.extend(chunk);
    }
}

/// Detect all overlapping contacts without modifying body positions or velocities.
pub(crate) fn detect_contacts_only(
    bodies: &mut BodySoA,
    config: &PhysicsConfig,
    pool: &JobPool,
    out_contacts: &mut Vec<ContactEvent>,
) {
    update_world_aabbs_parallel(bodies, pool);
    let pairs = find_candidate_pairs(
        config.broadphase,
        &bodies.world_aabbs,
        &bodies.body_types,
        &bodies.layers,
        &bodies.masks,
    );

    let manifolds = narrowphase_parallel(bodies, &pairs, pool);
    out_contacts.clear();
    out_contacts.reserve(manifolds.len());
    for m in manifolds {
        let a = m.body_a.0 as usize;
        let b = m.body_b.0 as usize;
        out_contacts.push(ContactEvent {
            body_a: m.body_a,
            body_b: m.body_b,
            user_id_a: bodies.user_ids[a],
            user_id_b: bodies.user_ids[b],
            normal: m.normal,
            penetration: m.penetration,
            point: m.point,
            is_sensor: bodies.is_sensors[a] || bodies.is_sensors[b],
        });
    }
}

/// Run parallel narrowphase on canonically ordered candidate pairs, returning manifolds
/// in strictly canonical order (bitwise identical across single-thread and multi-thread pools).
pub(crate) fn narrowphase_parallel(
    bodies: &BodySoA,
    pairs: &[(u32, u32)],
    pool: &JobPool,
) -> Vec<ContactManifold> {
    if pairs.is_empty() {
        return Vec::new();
    }

    let shapes = &bodies.shapes;
    let positions = &bodies.positions;
    let rotations = &bodies.rotations;

    let chunks: Vec<Vec<ContactManifold>> =
        pool.parallel_map_chunks(pairs.len(), 64, |start, end| {
            let mut local = Vec::new();
            for &(a_u32, b_u32) in &pairs[start..end] {
                let a = a_u32 as usize;
                let b = b_u32 as usize;
                if let Some((normal, penetration, point)) = collide_shapes(
                    shapes[a],
                    positions[a],
                    rotations[a],
                    shapes[b],
                    positions[b],
                    rotations[b],
                ) {
                    local.push(ContactManifold {
                        body_a: BodyHandle(a_u32),
                        body_b: BodyHandle(b_u32),
                        normal,
                        penetration,
                        point,
                    });
                }
            }
            local
        });

    let total: usize = chunks.iter().map(Vec::len).sum();
    let mut manifolds = Vec::with_capacity(total);
    for chunk in chunks {
        manifolds.extend(chunk);
    }
    manifolds
}

/// Execute one full deterministic XPBD physics step over `dt` seconds.
pub(crate) fn step_xpbd(
    bodies: &mut BodySoA,
    config: &PhysicsConfig,
    dt: f32,
    pool: &JobPool,
    out_contacts: &mut Vec<ContactEvent>,
) {
    let n = bodies.len();
    if n == 0 || dt <= 0.0 {
        out_contacts.clear();
        return;
    }

    let substeps = config.substeps.max(1);
    let h = dt / (substeps as f32);
    let inv_h = 1.0 / h;
    let alpha_tilde = config.compliance / (h * h);
    let lin_damp = (1.0 - config.linear_damping * h).clamp(0.0, 1.0);
    let ang_damp = (1.0 - config.angular_damping * h).clamp(0.0, 1.0);

    let mut tick_contacts: BTreeMap<(u32, u32), ContactEvent> = BTreeMap::new();

    for _ in 0..substeps {
        // 1. Predict positions and rotations.
        for i in 0..n {
            bodies.prev_positions[i] = bodies.positions[i];
            bodies.prev_rotations[i] = bodies.rotations[i];

            match bodies.body_types[i] {
                BodyType::Static => {}
                BodyType::Kinematic => {
                    bodies.positions[i] += bodies.linear_velocities[i] * h;
                    let w = bodies.angular_velocities[i];
                    if w.length_squared() > 1e-12 {
                        bodies.rotations[i] = integrate_quat(bodies.rotations[i], w, h);
                    }
                }
                BodyType::Dynamic => {
                    let scale = bodies.gravity_scales.get(i).copied().unwrap_or(1.0);
                    if scale == 1.0 {
                        bodies.linear_velocities[i] += config.gravity * h;
                    } else {
                        bodies.linear_velocities[i] += config.gravity * scale * h;
                    }
                    bodies.positions[i] += bodies.linear_velocities[i] * h;
                    let w = bodies.angular_velocities[i];
                    if w.length_squared() > 1e-12 {
                        bodies.rotations[i] = integrate_quat(bodies.rotations[i], w, h);
                    }
                }
            }
        }

        // Save pre-solve velocities for restitution calculation.
        let pre_lin_vel = bodies.linear_velocities.clone();
        let pre_ang_vel = bodies.angular_velocities.clone();

        // 2. Parallel world AABB update.
        update_world_aabbs_parallel(bodies, pool);

        // 3. Broadphase (canonical sorted pairs a < b).
        let pairs = find_candidate_pairs(
            config.broadphase,
            &bodies.world_aabbs,
            &bodies.body_types,
            &bodies.layers,
            &bodies.masks,
        );

        // 4. Parallel narrowphase collected in canonical order.
        let manifolds = narrowphase_parallel(bodies, &pairs, pool);

        // 5. XPBD positional solve & contact event accumulation.
        let mut normal_lambdas = vec![0.0_f32; manifolds.len()];

        for (m_idx, m) in manifolds.iter().enumerate() {
            let a = m.body_a.0 as usize;
            let b = m.body_b.0 as usize;
            let is_sensor = bodies.is_sensors[a] || bodies.is_sensors[b];

            let ev = ContactEvent {
                body_a: m.body_a,
                body_b: m.body_b,
                user_id_a: bodies.user_ids[a],
                user_id_b: bodies.user_ids[b],
                normal: m.normal,
                penetration: m.penetration,
                point: m.point,
                is_sensor,
            };
            tick_contacts
                .entry((m.body_a.0, m.body_b.0))
                .and_modify(|existing| {
                    if ev.penetration > existing.penetration {
                        *existing = ev;
                    }
                })
                .or_insert(ev);

            if is_sensor {
                continue;
            }

            let inv_ma = bodies.inv_masses[a];
            let inv_mb = bodies.inv_masses[b];
            if inv_ma == 0.0 && inv_mb == 0.0 {
                continue;
            }

            let n_dir = m.normal;
            let ra = m.point - bodies.positions[a];
            let rb = m.point - bodies.positions[b];

            let r_a_cross_n = ra.cross(n_dir);
            let r_b_cross_n = rb.cross(n_dir);

            let inv_ia_rn =
                world_inv_inertia_mul(bodies.rotations[a], bodies.inv_inertias_local[a], r_a_cross_n);
            let inv_ib_rn =
                world_inv_inertia_mul(bodies.rotations[b], bodies.inv_inertias_local[b], r_b_cross_n);

            let wa = inv_ma + r_a_cross_n.dot(inv_ia_rn);
            let wb = inv_mb + r_b_cross_n.dot(inv_ib_rn);
            let denom = wa + wb + alpha_tilde;
            if denom <= 1e-12 {
                continue;
            }

            let delta_lambda = m.penetration / denom;
            normal_lambdas[m_idx] = delta_lambda;

            // Normal points from A to B: push A along -n, B along +n.
            let impulse = n_dir * delta_lambda;
            if inv_ma > 0.0 {
                bodies.positions[a] -= impulse * inv_ma;
                bodies.rotations[a] =
                    apply_angular_delta(bodies.rotations[a], -inv_ia_rn * delta_lambda);
            }
            if inv_mb > 0.0 {
                bodies.positions[b] += impulse * inv_mb;
                bodies.rotations[b] =
                    apply_angular_delta(bodies.rotations[b], inv_ib_rn * delta_lambda);
            }
        }

        // 6. Derive velocities from position/rotation deltas + apply damping.
        for i in 0..n {
            if bodies.body_types[i] != BodyType::Dynamic {
                continue;
            }
            bodies.linear_velocities[i] =
                (bodies.positions[i] - bodies.prev_positions[i]) * inv_h * lin_damp;

            let dq = bodies.rotations[i] * bodies.prev_rotations[i].conjugate();
            let sign = if dq.w >= 0.0 { 1.0 } else { -1.0 };
            bodies.angular_velocities[i] =
                Vec3::new(dq.x, dq.y, dq.z) * (2.0 * sign * inv_h) * ang_damp;
        }

        // 7. Velocity solve: restitution + Coulomb friction.
        for (m_idx, m) in manifolds.iter().enumerate() {
            let lambda_n = normal_lambdas[m_idx];
            if lambda_n <= 0.0 {
                continue;
            }
            let a = m.body_a.0 as usize;
            let b = m.body_b.0 as usize;
            if bodies.is_sensors[a] || bodies.is_sensors[b] {
                continue;
            }

            let inv_ma = bodies.inv_masses[a];
            let inv_mb = bodies.inv_masses[b];
            if inv_ma == 0.0 && inv_mb == 0.0 {
                continue;
            }

            let n_dir = m.normal;
            let ra = m.point - bodies.positions[a];
            let rb = m.point - bodies.positions[b];

            // Relative velocity at contact point (v_b - v_a)
            let va = bodies.linear_velocities[a] + bodies.angular_velocities[a].cross(ra);
            let vb = bodies.linear_velocities[b] + bodies.angular_velocities[b].cross(rb);
            let v_rel = vb - va;
            let vn = v_rel.dot(n_dir);

            // Pre-solve normal velocity for restitution
            let pre_va = pre_lin_vel[a] + pre_ang_vel[a].cross(ra);
            let pre_vb = pre_lin_vel[b] + pre_ang_vel[b].cross(rb);
            let pre_vn = (pre_vb - pre_va).dot(n_dir);

            let e = bodies.restitutions[a].max(bodies.restitutions[b]);
            let mu = (bodies.frictions[a] * bodies.frictions[b]).sqrt();

            // Restitution impulse
            if pre_vn < -config.restitution_threshold {
                let target_vn = -e * pre_vn;
                let delta_vn = target_vn - vn;
                if delta_vn > 0.0 {
                    let r_a_cross_n = ra.cross(n_dir);
                    let r_b_cross_n = rb.cross(n_dir);
                    let inv_ia_rn = world_inv_inertia_mul(
                        bodies.rotations[a],
                        bodies.inv_inertias_local[a],
                        r_a_cross_n,
                    );
                    let inv_ib_rn = world_inv_inertia_mul(
                        bodies.rotations[b],
                        bodies.inv_inertias_local[b],
                        r_b_cross_n,
                    );
                    let w_n = inv_ma
                        + inv_mb
                        + r_a_cross_n.dot(inv_ia_rn)
                        + r_b_cross_n.dot(inv_ib_rn);
                    if w_n > 1e-12 {
                        let jn = delta_vn / w_n;
                        let imp = n_dir * jn;
                        if inv_ma > 0.0 {
                            bodies.linear_velocities[a] -= imp * inv_ma;
                            bodies.angular_velocities[a] -= inv_ia_rn * jn;
                        }
                        if inv_mb > 0.0 {
                            bodies.linear_velocities[b] += imp * inv_mb;
                            bodies.angular_velocities[b] += inv_ib_rn * jn;
                        }
                    }
                }
            }

            // Coulomb friction along tangential velocity
            let vt = v_rel - n_dir * vn;
            let vt_len = vt.length();
            if mu > 0.0 && vt_len > 1e-6 {
                let t_dir = vt / vt_len;
                let r_a_cross_t = ra.cross(t_dir);
                let r_b_cross_t = rb.cross(t_dir);
                let inv_ia_rt = world_inv_inertia_mul(
                    bodies.rotations[a],
                    bodies.inv_inertias_local[a],
                    r_a_cross_t,
                );
                let inv_ib_rt = world_inv_inertia_mul(
                    bodies.rotations[b],
                    bodies.inv_inertias_local[b],
                    r_b_cross_t,
                );
                let w_t =
                    inv_ma + inv_mb + r_a_cross_t.dot(inv_ia_rt) + r_b_cross_t.dot(inv_ib_rt);
                if w_t > 1e-12 {
                    let max_jt = mu * (lambda_n * inv_h);
                    let jt = (vt_len / w_t).min(max_jt);
                    let imp_t = t_dir * jt;
                    if inv_ma > 0.0 {
                        bodies.linear_velocities[a] += imp_t * inv_ma;
                        bodies.angular_velocities[a] += inv_ia_rt * jt;
                    }
                    if inv_mb > 0.0 {
                        bodies.linear_velocities[b] -= imp_t * inv_mb;
                        bodies.angular_velocities[b] -= inv_ib_rt * jt;
                    }
                }
            }
        }
    }

    // Final AABB sync so queries after step() see exact post-step bounds.
    update_world_aabbs_parallel(bodies, pool);

    out_contacts.clear();
    out_contacts.extend(tick_contacts.into_values());
}
