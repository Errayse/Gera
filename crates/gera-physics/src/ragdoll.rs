//! Физические соединения и ragdoll на XPBD-частицах (детерминированно, без аллокаций в шаге).
//!
//! Каждая кость — сфера-частица; шарнир «ball-socket» — XPBD-ограничение расстояния
//! между соседними частицами, ограничение сгиба — минимальное расстояние между
//! «дедушкой» и потомком (аналог конусного лимита). Столкновения — со статическими
//! телами `PhysicsWorld` с кулоновским трением по смещению (Müller et al., 2020).

use gera_math::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::{BodyType, ColliderShape, PhysicsWorld, collide_shapes};

/// Вид соединения.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JointKind {
    /// Шаровой шарнир: расстояние между центрами фиксировано.
    BallSocket { rest: f32 },
    /// Ограничение диапазона расстояния (лимит сгиба через дальний сустав).
    DistanceRange { min: f32, max: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Joint {
    pub a: usize,
    pub b: usize,
    pub kind: JointKind,
    /// Податливость XPBD (0 — жёсткое).
    pub compliance: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RagdollConfig {
    pub substeps: u32,
    pub gravity: [f32; 3],
    pub friction: f32,
    pub damping: f32,
    /// Swing-лимит суставов ragdoll на твёрдых телах, градусы (Этап 16).
    pub swing_deg: f32,
    /// Twist-лимит (±), градусы.
    pub twist_deg: f32,
}

impl Default for RagdollConfig {
    fn default() -> Self {
        Self {
            substeps: 8,
            gravity: [0.0, -9.81, 0.0],
            friction: 0.6,
            damping: 0.02,
            swing_deg: 50.0,
            twist_deg: 30.0,
        }
    }
}

/// Ragdoll: состояние частиц и соединения.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ragdoll {
    pub positions: Vec<[f32; 3]>,
    pub velocities: Vec<[f32; 3]>,
    pub radii: Vec<f32>,
    pub inv_masses: Vec<f32>,
    pub joints: Vec<Joint>,
}

impl Ragdoll {
    /// Построить из мировых позиций суставов и родителей (`parents[i] < i` или `None`).
    pub fn from_skeleton(points: &[[f32; 3]], parents: &[Option<usize>], radius: f32) -> Result<Self, String> {
        if points.len() != parents.len() || points.is_empty() || radius.is_nan() || radius <= 0.0 {
            return Err("некорректный скелет ragdoll".to_owned());
        }
        let mut joints = Vec::new();
        for (i, p) in parents.iter().enumerate() {
            let Some(p) = *p else { continue };
            if p >= i {
                return Err("родитель сустава должен предшествовать потомку".to_owned());
            }
            let rest = Vec3::from_array(points[i]).distance(Vec3::from_array(points[p]));
            joints.push(Joint {
                a: p,
                b: i,
                kind: JointKind::BallSocket { rest },
                compliance: 0.0,
            });
            if let Some(gp) = parents[p] {
                let d = Vec3::from_array(points[i]).distance(Vec3::from_array(points[gp]));
                joints.push(Joint {
                    a: gp,
                    b: i,
                    kind: JointKind::DistanceRange { min: d * 0.55, max: d * 1.02 },
                    compliance: 1e-6,
                });
            }
        }
        Ok(Self {
            positions: points.to_vec(),
            velocities: vec![[0.0; 3]; points.len()],
            radii: vec![radius; points.len()],
            inv_masses: vec![1.0; points.len()],
            joints,
        })
    }

    /// Добавить начальную скорость всем частицам (например, импульс удара).
    pub fn add_velocity(&mut self, v: [f32; 3]) {
        for x in &mut self.velocities {
            for k in 0..3 {
                x[k] += v[k];
            }
        }
    }

    /// Максимальная ошибка соединений (для тестов стабильности).
    pub fn max_joint_error(&self) -> f32 {
        let mut e = 0.0_f32;
        for j in &self.joints {
            let d = Vec3::from_array(self.positions[j.a]).distance(Vec3::from_array(self.positions[j.b]));
            let err = match j.kind {
                JointKind::BallSocket { rest } => (d - rest).abs(),
                JointKind::DistanceRange { min, max } => (min - d).max(d - max).max(0.0),
            };
            e = e.max(err);
        }
        e
    }

    pub fn state_hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for v in self.positions.iter().chain(&self.velocities) {
            for c in v {
                for b in c.to_bits().to_le_bytes() {
                    h ^= u64::from(b);
                    h = h.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        h
    }

    /// Один фиксированный тик с подшагами XPBD.
    pub fn step(&mut self, world: &PhysicsWorld, cfg: &RagdollConfig, dt: f32) {
        let n = self.positions.len();
        if n == 0 || !(dt.is_finite() && dt > 0.0) {
            return;
        }
        let sub = cfg.substeps.clamp(1, 64);
        let h = dt / sub as f32;
        let g = Vec3::from_array(cfg.gravity);
        let damp = (1.0 - cfg.damping.clamp(0.0, 1.0) * h * 60.0).clamp(0.0, 1.0);
        let b = world.bodies();
        let mut prev = vec![Vec3::ZERO; n];
        for _ in 0..sub {
            for i in 0..n {
                let mut v = Vec3::from_array(self.velocities[i]);
                let x = Vec3::from_array(self.positions[i]);
                prev[i] = x;
                if self.inv_masses[i] > 0.0 {
                    v = (v + g * h) * damp;
                }
                self.velocities[i] = v.to_array();
                self.positions[i] = (x + v * h).to_array();
            }
            for j in &self.joints {
                let (wa, wb) = (self.inv_masses[j.a], self.inv_masses[j.b]);
                let w = wa + wb;
                if w <= 0.0 {
                    continue;
                }
                let pa = Vec3::from_array(self.positions[j.a]);
                let pb = Vec3::from_array(self.positions[j.b]);
                let d = pb - pa;
                let len = d.length();
                if len < 1e-9 {
                    continue;
                }
                let c = match j.kind {
                    JointKind::BallSocket { rest } => len - rest,
                    JointKind::DistanceRange { min, max } => {
                        if len < min {
                            len - min
                        } else if len > max {
                            len - max
                        } else {
                            continue;
                        }
                    }
                };
                let alpha = j.compliance / (h * h);
                let lambda = -c / (w + alpha);
                let corr = d / len * lambda;
                self.positions[j.a] = (pa - corr * wa).to_array();
                self.positions[j.b] = (pb + corr * wb).to_array();
            }
            for i in 0..n {
                let mut p = Vec3::from_array(self.positions[i]);
                let shape = ColliderShape::Sphere { radius: self.radii[i] };
                let aabb = gera_math::Aabb {
                    min: p - Vec3::splat(self.radii[i]),
                    max: p + Vec3::splat(self.radii[i]),
                };
                for hd in world.query_aabb(aabb) {
                    let k = hd.0 as usize;
                    if b.body_types[k] == BodyType::Dynamic || b.is_sensors[k] {
                        continue;
                    }
                    if let Some((normal, pen, _)) =
                        collide_shapes(shape, p, Quat::IDENTITY, b.shapes[k], b.positions[k], b.rotations[k])
                        && pen > 0.0
                        && normal.is_finite()
                    {
                        let out = -normal;
                        p += out * pen;
                        // Статическое трение по смещению за подшаг.
                        let dx = p - prev[i];
                        let tangent = dx - out * dx.dot(out);
                        let tl = tangent.length();
                        if tl > 1e-9 {
                            let cut = (cfg.friction * pen).min(tl);
                            p -= tangent / tl * cut;
                        }
                    }
                }
                self.positions[i] = p.to_array();
            }
            for i in 0..n {
                let v = (Vec3::from_array(self.positions[i]) - prev[i]) / h;
                self.velocities[i] = v.to_array();
            }
        }
    }
}
