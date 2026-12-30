//! `gera-physics` — Deterministic SoA substepped XPBD rigid-body physics engine for Gera.
//!
//! Zero Bevy dependencies, `unsafe_code = "forbid"`, bitwise deterministic across
//! `JobMode::DeterministicSingleThread` and `JobMode::Parallel(n)`.

pub mod broadphase;
pub mod character;
pub mod narrowphase;
pub mod ragdoll;
pub mod rigid_ragdoll;
pub mod solver;

use gera_jobs::JobPool;
use gera_math::{Aabb, Quat, Vec3};
use serde::{Deserialize, Serialize};

pub use broadphase::{BroadphaseMode, DynamicBvh, find_candidate_pairs, spatial_hash_pairs};
pub use character::{
    CharacterConfig, CharacterInput, CharacterState, CharacterStepReport, DynamicProxy, PushReport,
    push_dynamic_bodies, step_character,
};
pub use narrowphase::{ContactManifold, collide_shapes, compute_world_aabb, raycast_shape};
pub use ragdoll::{Joint, JointKind, Ragdoll, RagdollConfig};
pub use rigid_ragdoll::{JointMetrics, RagdollBone, RigidRagdoll, SwingTwistJoint};

use crate::broadphase::aabb_intersects;
use crate::solver::{
    compute_local_inv_inertia, detect_contacts_only, step_xpbd, update_world_aabbs_parallel,
};

/// Rigid body simulation classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BodyType {
    Static,
    Dynamic,
    Kinematic,
}

/// Dense handle referencing a body inside `PhysicsWorld` / `BodySoA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BodyHandle(pub u32);

/// Analytical collider shapes supported by `gera-physics`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ColliderShape {
    Aabb { half_extents: Vec3 },
    Sphere { radius: f32 },
    Capsule { radius: f32, half_height: f32 },
    Obb { half_extents: Vec3 },
}

/// Creation descriptor for adding a rigid body to `PhysicsWorld`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BodyDesc {
    pub position: Vec3,
    pub rotation: Quat,
    pub linear_velocity: Vec3,
    pub angular_velocity: Vec3,
    pub mass: f32,
    pub friction: f32,
    pub restitution: f32,
    pub shape: ColliderShape,
    pub body_type: BodyType,
    pub is_sensor: bool,
    pub layer: u32,
    pub mask: u32,
    pub user_id: u64,
}

impl Default for BodyDesc {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            linear_velocity: Vec3::ZERO,
            angular_velocity: Vec3::ZERO,
            mass: 1.0,
            friction: 0.5,
            restitution: 0.2,
            shape: ColliderShape::Aabb {
                half_extents: Vec3::splat(0.5),
            },
            body_type: BodyType::Dynamic,
            is_sensor: false,
            layer: 1,
            mask: u32::MAX,
            user_id: 0,
        }
    }
}

/// Contiguous Structure-of-Arrays (SoA) storage for all rigid bodies.
#[derive(Debug, Clone, Default)]
pub struct BodySoA {
    pub positions: Vec<Vec3>,
    pub prev_positions: Vec<Vec3>,
    pub rotations: Vec<Quat>,
    pub prev_rotations: Vec<Quat>,
    pub linear_velocities: Vec<Vec3>,
    pub angular_velocities: Vec<Vec3>,
    pub inv_masses: Vec<f32>,
    pub inv_inertias_local: Vec<Vec3>,
    pub frictions: Vec<f32>,
    pub restitutions: Vec<f32>,
    pub shapes: Vec<ColliderShape>,
    pub body_types: Vec<BodyType>,
    pub is_sensors: Vec<bool>,
    pub layers: Vec<u32>,
    pub masks: Vec<u32>,
    pub user_ids: Vec<u64>,
    pub world_aabbs: Vec<Aabb>,
    /// Per-body gravity multiplier; missing entries mean 1.0.
    pub gravity_scales: Vec<f32>,
}

impl BodySoA {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn clear(&mut self) {
        self.positions.clear();
        self.prev_positions.clear();
        self.rotations.clear();
        self.prev_rotations.clear();
        self.linear_velocities.clear();
        self.angular_velocities.clear();
        self.inv_masses.clear();
        self.inv_inertias_local.clear();
        self.frictions.clear();
        self.restitutions.clear();
        self.shapes.clear();
        self.body_types.clear();
        self.is_sensors.clear();
        self.layers.clear();
        self.masks.clear();
        self.user_ids.clear();
        self.world_aabbs.clear();
        self.gravity_scales.clear();
    }

    pub fn push(&mut self, desc: BodyDesc) -> BodyHandle {
        let handle = BodyHandle(self.positions.len() as u32);
        let rot = if desc.rotation.length_squared() > 1e-8 {
            desc.rotation.normalize()
        } else {
            Quat::IDENTITY
        };
        let inv_mass = if desc.body_type == BodyType::Dynamic && desc.mass > 0.0 {
            1.0 / desc.mass
        } else {
            0.0
        };
        let inv_inertia = compute_local_inv_inertia(desc.shape, desc.body_type, desc.mass);
        let aabb = compute_world_aabb(desc.shape, desc.position, rot);

        self.positions.push(desc.position);
        self.prev_positions.push(desc.position);
        self.rotations.push(rot);
        self.prev_rotations.push(rot);
        self.linear_velocities.push(desc.linear_velocity);
        self.angular_velocities.push(desc.angular_velocity);
        self.inv_masses.push(inv_mass);
        self.inv_inertias_local.push(inv_inertia);
        self.frictions.push(desc.friction.max(0.0));
        self.restitutions.push(desc.restitution.clamp(0.0, 1.0));
        self.shapes.push(desc.shape);
        self.body_types.push(desc.body_type);
        self.is_sensors.push(desc.is_sensor);
        self.layers.push(desc.layer);
        self.masks.push(desc.mask);
        self.user_ids.push(desc.user_id);
        self.world_aabbs.push(aabb);
        handle
    }
}

/// Configuration for `PhysicsWorld`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PhysicsConfig {
    pub gravity: Vec3,
    pub substeps: u32,
    pub compliance: f32,
    pub broadphase: BroadphaseMode,
    pub restitution_threshold: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0.0, -9.81, 0.0),
            substeps: 4,
            compliance: 0.0,
            broadphase: BroadphaseMode::Auto,
            restitution_threshold: 1.0,
            linear_damping: 0.01,
            angular_damping: 0.02,
        }
    }
}

/// Contact event emitted for each overlapping pair during a physics step (including sensors).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContactEvent {
    pub body_a: BodyHandle,
    pub body_b: BodyHandle,
    pub user_id_a: u64,
    pub user_id_b: u64,
    pub normal: Vec3,
    pub penetration: f32,
    pub point: Vec3,
    pub is_sensor: bool,
}

/// Closest raycast intersection result.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RaycastHit {
    pub body: BodyHandle,
    pub user_id: u64,
    pub distance: f32,
    pub point: Vec3,
    pub normal: Vec3,
}

/// Deterministic SoA XPBD rigid-body physics world.
#[derive(Debug, Clone)]
pub struct PhysicsWorld {
    config: PhysicsConfig,
    bodies: BodySoA,
    contacts: Vec<ContactEvent>,
}

impl Default for PhysicsWorld {
    fn default() -> Self {
        Self::new(PhysicsConfig::default())
    }
}

impl PhysicsWorld {
    pub fn new(config: PhysicsConfig) -> Self {
        Self {
            config,
            bodies: BodySoA::default(),
            contacts: Vec::new(),
        }
    }

    pub fn config(&self) -> &PhysicsConfig {
        &self.config
    }

    pub fn set_config(&mut self, config: PhysicsConfig) {
        self.config = config;
    }

    pub fn bodies(&self) -> &BodySoA {
        &self.bodies
    }

    pub fn body_count(&self) -> usize {
        self.bodies.len()
    }

    pub fn clear(&mut self) {
        self.bodies.clear();
        self.contacts.clear();
    }

    pub fn add_body(&mut self, desc: BodyDesc) -> BodyHandle {
        self.bodies.push(desc)
    }

    pub fn position(&self, handle: BodyHandle) -> Option<Vec3> {
        self.bodies.positions.get(handle.0 as usize).copied()
    }

    pub fn rotation(&self, handle: BodyHandle) -> Option<Quat> {
        self.bodies.rotations.get(handle.0 as usize).copied()
    }

    pub fn linear_velocity(&self, handle: BodyHandle) -> Option<Vec3> {
        self.bodies
            .linear_velocities
            .get(handle.0 as usize)
            .copied()
    }

    pub fn angular_velocity(&self, handle: BodyHandle) -> Option<Vec3> {
        self.bodies
            .angular_velocities
            .get(handle.0 as usize)
            .copied()
    }

    pub fn world_aabb(&self, handle: BodyHandle) -> Option<Aabb> {
        self.bodies.world_aabbs.get(handle.0 as usize).copied()
    }

    pub fn user_id(&self, handle: BodyHandle) -> Option<u64> {
        self.bodies.user_ids.get(handle.0 as usize).copied()
    }

    pub fn set_position(&mut self, handle: BodyHandle, pos: Vec3) {
        let idx = handle.0 as usize;
        if let Some(p) = self.bodies.positions.get_mut(idx) {
            *p = pos;
            self.bodies.world_aabbs[idx] =
                compute_world_aabb(self.bodies.shapes[idx], pos, self.bodies.rotations[idx]);
        }
    }

    pub fn set_rotation(&mut self, handle: BodyHandle, rot: Quat) {
        let idx = handle.0 as usize;
        if let Some(r) = self.bodies.rotations.get_mut(idx) {
            let norm = if rot.length_squared() > 1e-8 {
                rot.normalize()
            } else {
                Quat::IDENTITY
            };
            *r = norm;
            self.bodies.world_aabbs[idx] =
                compute_world_aabb(self.bodies.shapes[idx], self.bodies.positions[idx], norm);
        }
    }

    pub fn set_linear_velocity(&mut self, handle: BodyHandle, vel: Vec3) {
        if let Some(v) = self.bodies.linear_velocities.get_mut(handle.0 as usize) {
            *v = vel;
        }
    }

    pub fn set_angular_velocity(&mut self, handle: BodyHandle, vel: Vec3) {
        if let Some(v) = self.bodies.angular_velocities.get_mut(handle.0 as usize) {
            *v = vel;
        }
    }

    /// Recompute all world-space AABBs in parallel.
    pub fn update_world_aabbs(&mut self, pool: &JobPool) {
        update_world_aabbs_parallel(&mut self.bodies, pool);
    }

    /// Detect resting contacts within a small tolerance without changing the world.
    /// Pairs moving apart faster than 0.5 m/s are not reported as resting.
    pub fn resting_contacts(&self, tolerance: f32) -> Vec<ContactEvent> {
        let b = &self.bodies;
        let tol = tolerance.clamp(0.0, 0.1);
        let expand = |s: ColliderShape| match s {
            ColliderShape::Sphere { radius } => ColliderShape::Sphere {
                radius: radius.abs() + tol,
            },
            ColliderShape::Aabb { half_extents } => ColliderShape::Aabb {
                half_extents: half_extents.abs() + Vec3::splat(tol),
            },
            ColliderShape::Obb { half_extents } => ColliderShape::Obb {
                half_extents: half_extents.abs() + Vec3::splat(tol),
            },
            ColliderShape::Capsule {
                radius,
                half_height,
            } => ColliderShape::Capsule {
                radius: radius.abs() + tol,
                half_height,
            },
        };
        let shapes: Vec<_> = b.shapes.iter().copied().map(expand).collect();
        let aabbs: Vec<_> = (0..b.len())
            .map(|i| compute_world_aabb(shapes[i], b.positions[i], b.rotations[i]))
            .collect();
        let pairs = find_candidate_pairs(
            self.config.broadphase,
            &aabbs,
            &b.body_types,
            &b.layers,
            &b.masks,
        );
        let mut out = Vec::new();
        for (a, c) in pairs {
            let (i, j) = (a as usize, c as usize);
            if let Some((normal, depth, point)) = collide_shapes(
                shapes[i],
                b.positions[i],
                b.rotations[i],
                shapes[j],
                b.positions[j],
                b.rotations[j],
            ) {
                let separating = (b.linear_velocities[j] - b.linear_velocities[i]).dot(normal);
                if separating > 0.5 {
                    continue;
                }
                out.push(ContactEvent {
                    body_a: BodyHandle(a),
                    body_b: BodyHandle(c),
                    user_id_a: b.user_ids[i],
                    user_id_b: b.user_ids[j],
                    normal,
                    penetration: (depth - 2.0 * tol).max(0.0),
                    point,
                    is_sensor: b.is_sensors[i] || b.is_sensors[j],
                });
            }
        }
        out
    }

    /// Run contact detection only (without modifying body positions/velocities).
    pub fn detect_contacts(&mut self, pool: &JobPool) -> &[ContactEvent] {
        detect_contacts_only(&mut self.bodies, &self.config, pool, &mut self.contacts);
        &self.contacts
    }

    /// Lock all rotational degrees of freedom of a body (character-like body).
    pub fn lock_rotation(&mut self, handle: BodyHandle) {
        let i = handle.0 as usize;
        if i < self.bodies.len() {
            self.bodies.inv_inertias_local[i] = Vec3::ZERO;
            self.bodies.angular_velocities[i] = Vec3::ZERO;
        }
    }

    /// Set per-body gravity multiplier.
    pub fn set_gravity_scale(&mut self, handle: BodyHandle, scale: f32) {
        let i = handle.0 as usize;
        if i >= self.bodies.len() {
            return;
        }
        if self.bodies.gravity_scales.len() <= i {
            self.bodies.gravity_scales.resize(self.bodies.len(), 1.0);
        }
        self.bodies.gravity_scales[i] = scale;
    }

    /// Advance the XPBD physics simulation by `dt` seconds using `pool`.
    pub fn step(&mut self, dt: f32, pool: &JobPool) {
        step_xpbd(&mut self.bodies, &self.config, dt, pool, &mut self.contacts);
    }

    /// Contacts detected during the most recent `step()` or `detect_contacts()` call.
    pub fn contacts(&self) -> &[ContactEvent] {
        &self.contacts
    }

    /// Find all canonically ordered body pairs `(a, b, dist)` with `a < b` whose world AABBs
    /// are within `radius` meters of each other (distance 0.0 when overlapping).
    pub fn near_pairs(&self, radius: f32) -> Vec<(BodyHandle, BodyHandle, f32)> {
        let n = self.bodies.len();
        if n < 2 || radius < 0.0 {
            return Vec::new();
        }

        let pad = Vec3::splat(radius);
        let expanded: Vec<Aabb> = self
            .bodies
            .world_aabbs
            .iter()
            .map(|a| Aabb {
                min: a.min - pad,
                max: a.max + pad,
            })
            .collect();

        let bvh = DynamicBvh::build(&expanded);
        let mut results = Vec::new();

        for i in 0..n {
            let candidates = bvh.query_aabb(expanded[i]);
            for j_u32 in candidates {
                let j = j_u32 as usize;
                if j <= i {
                    continue;
                }
                let dist = aabb_distance(&self.bodies.world_aabbs[i], &self.bodies.world_aabbs[j]);
                if dist <= radius {
                    results.push((BodyHandle(i as u32), BodyHandle(j_u32), dist));
                }
            }
        }

        results.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        results
    }

    /// Cast a ray from `origin` along `dir` up to `max_dist`, returning the closest hit.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<RaycastHit> {
        let len_sq = dir.length_squared();
        if len_sq < 1e-12 || max_dist < 0.0 || self.bodies.is_empty() {
            return None;
        }
        let unit_dir = dir / len_sq.sqrt();
        let bvh = DynamicBvh::build(&self.bodies.world_aabbs);
        let candidates = bvh.raycast_candidates(origin, unit_dir, max_dist);

        let mut best: Option<RaycastHit> = None;
        for idx_u32 in candidates {
            let idx = idx_u32 as usize;
            let limit = best.map_or(max_dist, |b| b.distance);
            if let Some((dist, normal)) = raycast_shape(
                origin,
                unit_dir,
                limit,
                self.bodies.shapes[idx],
                self.bodies.positions[idx],
                self.bodies.rotations[idx],
            ) {
                let replace = match best {
                    None => true,
                    Some(prev) => {
                        dist < prev.distance
                            || ((dist - prev.distance).abs() <= 1e-7 && idx_u32 < prev.body.0)
                    }
                };
                if replace {
                    best = Some(RaycastHit {
                        body: BodyHandle(idx_u32),
                        user_id: self.bodies.user_ids[idx],
                        distance: dist,
                        point: origin + unit_dir * dist,
                        normal,
                    });
                }
            }
        }
        best
    }

    /// Return all bodies whose world AABB intersects `aabb`, sorted by `BodyHandle`.
    pub fn query_aabb(&self, aabb: Aabb) -> Vec<BodyHandle> {
        if self.bodies.is_empty() {
            return Vec::new();
        }
        let bvh = DynamicBvh::build(&self.bodies.world_aabbs);
        bvh.query_aabb(aabb)
            .into_iter()
            .filter(|&i| aabb_intersects(&self.bodies.world_aabbs[i as usize], &aabb))
            .map(BodyHandle)
            .collect()
    }

    /// AI-native JSON summary of the physics world state.
    pub fn summary_json(&self) -> serde_json::Value {
        serde_json::json!({
            "body_count": self.bodies.len(),
            "contact_count": self.contacts.len(),
            "state_hash": format!("{:#018x}", self.state_hash()),
            "broadphase": self.config.broadphase,
            "substeps": self.config.substeps,
        })
    }

    /// Compute a canonical FNV-1a 64-bit hash of the full simulation state, normalizing `-0.0`
    /// to `+0.0` so bitwise determinism can be verified across threads and runs.
    pub fn state_hash(&self) -> u64 {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

        let mut h = FNV_OFFSET;
        for &b in &(self.bodies.len() as u64).to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        let mut feed_f32 = |v: f32| {
            let norm = if v == 0.0 { 0.0_f32 } else { v };
            for &b in &norm.to_bits().to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(FNV_PRIME);
            }
        };
        for i in 0..self.bodies.len() {
            let p = self.bodies.positions[i];
            let r = self.bodies.rotations[i];
            let lv = self.bodies.linear_velocities[i];
            let av = self.bodies.angular_velocities[i];
            feed_f32(p.x);
            feed_f32(p.y);
            feed_f32(p.z);
            feed_f32(r.x);
            feed_f32(r.y);
            feed_f32(r.z);
            feed_f32(r.w);
            feed_f32(lv.x);
            feed_f32(lv.y);
            feed_f32(lv.z);
            feed_f32(av.x);
            feed_f32(av.y);
            feed_f32(av.z);
        }
        h
    }
}

#[inline]
fn aabb_distance(a: &Aabb, b: &Aabb) -> f32 {
    let dx = (a.min.x - b.max.x).max(b.min.x - a.max.x).max(0.0);
    let dy = (a.min.y - b.max.y).max(b.min.y - a.max.y).max(0.0);
    let dz = (a.min.z - b.max.z).max(b.min.z - a.max.z).max(0.0);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gera_jobs::JobMode;

    fn build_1000_body_world(broadphase: BroadphaseMode) -> PhysicsWorld {
        let mut world = PhysicsWorld::new(PhysicsConfig {
            broadphase,
            ..PhysicsConfig::default()
        });

        // Static floor
        world.add_body(BodyDesc {
            position: Vec3::new(0.0, -1.0, 0.0),
            shape: ColliderShape::Aabb {
                half_extents: Vec3::new(100.0, 1.0, 100.0),
            },
            body_type: BodyType::Static,
            user_id: 1,
            ..BodyDesc::default()
        });

        // 1,000 dynamic rigid bodies across all 4 collider shapes
        for i in 0..1000_u32 {
            let x = ((i % 20) as f32 - 9.5) * 1.15;
            let z = (((i / 20) % 20) as f32 - 9.5) * 1.15;
            let y = 1.0 + ((i / 400) as f32) * 1.3 + ((i % 5) as f32) * 0.05;
            let shape = match i % 4 {
                0 => ColliderShape::Sphere { radius: 0.45 },
                1 => ColliderShape::Aabb {
                    half_extents: Vec3::splat(0.42),
                },
                2 => ColliderShape::Capsule {
                    radius: 0.3,
                    half_height: 0.35,
                },
                _ => ColliderShape::Obb {
                    half_extents: Vec3::new(0.45, 0.35, 0.4),
                },
            };
            let rot = if i % 4 == 3 {
                Quat::from_rotation_y((i as f32) * 0.13) * Quat::from_rotation_x(0.2)
            } else {
                Quat::IDENTITY
            };
            world.add_body(BodyDesc {
                position: Vec3::new(x, y, z),
                rotation: rot,
                shape,
                body_type: BodyType::Dynamic,
                mass: 1.0,
                restitution: 0.2,
                friction: 0.5,
                user_id: u64::from(i) + 10,
                ..BodyDesc::default()
            });
        }
        world
    }

    #[test]
    fn bitwise_determinism_1000_bodies_single_vs_parallel() {
        let mut w_single_a = build_1000_body_world(BroadphaseMode::SpatialHash { cell_size: 2.0 });
        let mut w_single_b = build_1000_body_world(BroadphaseMode::SpatialHash { cell_size: 2.0 });
        let mut w_parallel = build_1000_body_world(BroadphaseMode::SpatialHash { cell_size: 2.0 });

        let pool_st = JobPool::new(JobMode::DeterministicSingleThread);
        let pool_mt = JobPool::new(JobMode::Parallel(4));

        let dt = 1.0 / 60.0;
        for _ in 0..20 {
            w_single_a.step(dt, &pool_st);
            w_single_b.step(dt, &pool_st);
            w_parallel.step(dt, &pool_mt);
        }

        let h_a = w_single_a.state_hash();
        let h_b = w_single_b.state_hash();
        let h_p = w_parallel.state_hash();
        assert_eq!(h_a, h_b, "two single-thread runs must be bitwise identical");
        assert_eq!(
            h_a, h_p,
            "single-thread and Parallel(4) runs must be bitwise identical"
        );
        assert!(
            !w_single_a.contacts().is_empty(),
            "1000 falling bodies should generate contacts"
        );
    }

    #[test]
    fn spatial_hash_and_bvh_broadphase_are_equivalent() {
        let mut w_sh = build_1000_body_world(BroadphaseMode::SpatialHash { cell_size: 2.5 });
        let mut w_bvh = build_1000_body_world(BroadphaseMode::Bvh);
        let pool = JobPool::deterministic();

        let dt = 1.0 / 60.0;
        for _ in 0..10 {
            w_sh.step(dt, &pool);
            w_bvh.step(dt, &pool);
        }

        assert_eq!(
            w_sh.state_hash(),
            w_bvh.state_hash(),
            "SpatialHash and BVH must produce identical canonical pairs and physics state"
        );
    }

    #[test]
    fn all_collider_shape_combinations_collide() {
        let shapes = [
            ColliderShape::Sphere { radius: 0.6 },
            ColliderShape::Aabb {
                half_extents: Vec3::splat(0.55),
            },
            ColliderShape::Capsule {
                radius: 0.35,
                half_height: 0.4,
            },
            ColliderShape::Obb {
                half_extents: Vec3::new(0.6, 0.5, 0.55),
            },
        ];

        let rot_a = Quat::from_rotation_y(0.4) * Quat::from_rotation_x(0.2);
        let rot_b = Quat::from_rotation_z(0.35) * Quat::from_rotation_y(-0.25);

        for (i, &sa) in shapes.iter().enumerate() {
            for (j, &sb) in shapes.iter().enumerate() {
                let hit = collide_shapes(sa, Vec3::ZERO, rot_a, sb, Vec3::new(0.5, 0.1, 0.0), rot_b);
                assert!(
                    hit.is_some(),
                    "expected collision between shape {i} and shape {j}"
                );
                if let Some((normal, pen, _pt)) = hit {
                    assert!(
                        (normal.length() - 1.0).abs() < 1e-3,
                        "normal must be unit length for ({i}, {j})"
                    );
                    assert!(pen > 0.0, "penetration must be positive for ({i}, {j})");
                }

                // Far apart must not collide
                let miss =
                    collide_shapes(sa, Vec3::ZERO, rot_a, sb, Vec3::new(10.0, 0.0, 0.0), rot_b);
                assert!(
                    miss.is_none(),
                    "expected no collision when far apart for ({i}, {j})"
                );
            }
        }
    }

    #[test]
    fn sensor_emits_contact_without_pushing_body() {
        let mut world = PhysicsWorld::new(PhysicsConfig {
            gravity: Vec3::ZERO,
            ..PhysicsConfig::default()
        });
        let moving = world.add_body(BodyDesc {
            position: Vec3::new(0.0, 0.0, 0.0),
            linear_velocity: Vec3::new(1.0, 0.0, 0.0),
            shape: ColliderShape::Sphere { radius: 0.5 },
            body_type: BodyType::Dynamic,
            user_id: 1,
            ..BodyDesc::default()
        });
        world.add_body(BodyDesc {
            position: Vec3::new(0.4, 0.0, 0.0),
            shape: ColliderShape::Aabb {
                half_extents: Vec3::splat(0.5),
            },
            body_type: BodyType::Static,
            is_sensor: true,
            user_id: 2,
            ..BodyDesc::default()
        });

        let pool = JobPool::deterministic();
        world.step(0.1, &pool);

        assert_eq!(world.contacts().len(), 1);
        assert!(world.contacts()[0].is_sensor);
        let pos = world.position(moving).unwrap_or(Vec3::ZERO);
        assert!(
            pos.x > 0.08,
            "moving body should pass through sensor without positional push (x={})",
            pos.x
        );
    }

    #[test]
    fn raycast_and_query_aabb_and_near_pairs() {
        let mut world = PhysicsWorld::default();
        let b0 = world.add_body(BodyDesc {
            position: Vec3::new(0.0, 0.0, 0.0),
            shape: ColliderShape::Sphere { radius: 0.5 },
            body_type: BodyType::Static,
            user_id: 100,
            ..BodyDesc::default()
        });
        let b1 = world.add_body(BodyDesc {
            position: Vec3::new(2.0, 0.0, 0.0),
            shape: ColliderShape::Obb {
                half_extents: Vec3::splat(0.5),
            },
            rotation: Quat::from_rotation_y(0.5),
            body_type: BodyType::Static,
            user_id: 200,
            ..BodyDesc::default()
        });
        let b2 = world.add_body(BodyDesc {
            position: Vec3::new(5.0, 0.0, 0.0),
            shape: ColliderShape::Capsule {
                radius: 0.4,
                half_height: 0.6,
            },
            body_type: BodyType::Static,
            user_id: 300,
            ..BodyDesc::default()
        });

        let hit = world.raycast(Vec3::new(-3.0, 0.0, 0.0), Vec3::X, 10.0);
        assert!(hit.is_some());
        if let Some(h) = hit {
            assert_eq!(h.body, b0);
            assert_eq!(h.user_id, 100);
            assert!((h.distance - 2.5).abs() < 1e-3);
        }

        let hit_cap = world.raycast(Vec3::new(5.0, 3.0, 0.0), -Vec3::Y, 10.0);
        assert!(hit_cap.is_some());
        if let Some(h) = hit_cap {
            assert_eq!(h.body, b2);
            assert!((h.distance - 2.0).abs() < 1e-3);
        }

        let found = world.query_aabb(Aabb::new(
            Vec3::new(-1.0, -1.0, -1.0),
            Vec3::new(2.2, 1.0, 1.0),
        ));
        assert_eq!(found, vec![b0, b1]);

        let near = world.near_pairs(1.2);
        assert_eq!(near.len(), 1);
        assert_eq!(near[0].0, b0);
        assert_eq!(near[0].1, b1);

        let cfg_json = serde_json::to_string(world.config());
        assert!(cfg_json.is_ok());
    }
}
