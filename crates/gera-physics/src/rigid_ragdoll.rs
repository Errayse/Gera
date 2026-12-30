//! Ragdoll на твёрдых телах XPBD со swing/twist-ограничениями (Этап 16).
//!
//! Одно твёрдое тело на сустав скелета: позиция — мировая позиция сустава, ориентация —
//! его мировой поворот. Соединение «родитель → ребёнок»:
//! - шаровой шарнир: начало ребёнка совпадает с точкой `anchor` в системе родителя
//!   (позиционное ограничение твёрдых тел, Müller et al. 2020, §3.3.1);
//! - swing-лимит: угол между осями сустава родителя и ребёнка ≤ `swing`;
//! - twist-лимит: закрутка вокруг оси сустава в диапазоне ±`twist` (§3.4.4).
//!
//! Инерция изотропная, по стержню длины кости (I = L²/3 + 0.004), поэтому поправки ориентации —
//! простые повороты.
//! Столкновения — сфера в начале каждого тела со статическими телами `PhysicsWorld`.
//! Поза скелета восстанавливается обратно: локальный поворот = q_родителя⁻¹ · q_ребёнка.

use gera_math::{Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::{BodyType, ColliderShape, PhysicsWorld, RagdollConfig, collide_shapes};

/// Твёрдое тело кости.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RagdollBone {
    pub position: [f32; 3],
    /// Кватернион [x, y, z, w].
    pub rotation: [f32; 4],
    pub velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub inv_mass: f32,
    pub inv_inertia: f32,
    pub radius: f32,
}

/// Сферическое соединение со swing/twist-лимитами.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SwingTwistJoint {
    pub parent: usize,
    pub child: usize,
    /// Точка крепления ребёнка в локальной системе родителя.
    pub anchor: [f32; 3],
    /// Ось сустава (направление кости) в системе родителя и в системе ребёнка.
    pub axis_parent: [f32; 3],
    pub axis_child: [f32; 3],
    /// Перпендикулярная опорная ось для измерения закрутки (в обеих системах).
    pub ref_parent: [f32; 3],
    pub ref_child: [f32; 3],
    /// Максимальный угол отклонения оси, рад.
    pub swing: f32,
    /// Максимальная закрутка, рад (симметрично).
    pub twist: f32,
}

/// Ragdoll на твёрдых телах.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigidRagdoll {
    pub bones: Vec<RagdollBone>,
    pub joints: Vec<SwingTwistJoint>,
}

/// Метрики соединений (для тестов и отчётов).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct JointMetrics {
    /// Максимальное расхождение шарнира, м.
    pub max_anchor_error: f32,
    /// Максимальное превышение swing-лимита, рад.
    pub max_swing_excess: f32,
    /// Максимальное превышение twist-лимита, рад.
    pub max_twist_excess: f32,
    pub max_swing: f32,
    pub max_twist: f32,
}

/// Итерации Гаусса–Зейделя по соединениям на подшаг.
pub const JOINT_ITERATIONS: usize = 2;

fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::from_array(a)
}

fn q4(a: [f32; 4]) -> Quat {
    Quat::from_array(a)
}

fn any_perp(v: Vec3) -> Vec3 {
    let a = if v.x.abs() < 0.9 { Vec3::X } else { Vec3::Y };
    v.cross(a).normalize_or_zero()
}

/// Применить малый поворот `w` (ось × угол) к ориентации (XPBD-обновление кватерниона).
fn rotate(q: Quat, w: Vec3) -> Quat {
    let dq = Quat::from_xyzw(w.x, w.y, w.z, 0.0) * q;
    Quat::from_xyzw(q.x + 0.5 * dq.x, q.y + 0.5 * dq.y, q.z + 0.5 * dq.z, q.w + 0.5 * dq.w).normalize()
}

/// Знаковый угол закрутки ребёнка относительно родителя вокруг общей оси.
fn twist_angle(axis: Vec3, rp: Vec3, rc: Vec3) -> f32 {
    let a = (rp - axis * rp.dot(axis)).normalize_or_zero();
    let b = (rc - axis * rc.dot(axis)).normalize_or_zero();
    a.cross(b).dot(axis).atan2(a.dot(b))
}

impl RigidRagdoll {
    /// Построить из мировых поз суставов (позиция, поворот) и родителей (parents[i] < i).
    pub fn from_pose(
        positions: &[[f32; 3]],
        rotations: &[[f32; 4]],
        parents: &[Option<usize>],
        radius: f32,
        swing_deg: f32,
        twist_deg: f32,
    ) -> Result<Self, String> {
        let n = positions.len();
        if n == 0 || rotations.len() != n || parents.len() != n || radius.is_nan() || radius <= 0.0 {
            return Err("некорректная поза ragdoll".to_owned());
        }
        let bones = (0..n)
            .map(|i| RagdollBone {
                position: positions[i],
                rotation: q4(rotations[i]).normalize().to_array(),
                velocity: [0.0; 3],
                angular_velocity: [0.0; 3],
                inv_mass: 1.0,
                // Изотропный шар радиуса 0.1 м: I = 2/5·m·r².
                inv_inertia: 1.0 / (0.4 * 0.01),
                radius,
            })
            .collect::<Vec<_>>();
        let mut joints = Vec::new();
        for (i, p) in parents.iter().enumerate() {
            let Some(p) = *p else { continue };
            if p >= i {
                return Err("родитель сустава должен предшествовать потомку".to_owned());
            }
            let qp = q4(bones[p].rotation);
            let qc = q4(bones[i].rotation);
            let d = v3(positions[i]) - v3(positions[p]);
            let anchor = qp.inverse() * d;
            let axis_w = if d.length() > 1e-6 { d.normalize() } else { qp * Vec3::Y };
            let ref_w = any_perp(axis_w);
            joints.push(SwingTwistJoint {
                parent: p,
                child: i,
                anchor: anchor.to_array(),
                axis_parent: (qp.inverse() * axis_w).to_array(),
                axis_child: (qc.inverse() * axis_w).to_array(),
                ref_parent: (qp.inverse() * ref_w).to_array(),
                ref_child: (qc.inverse() * ref_w).to_array(),
                swing: swing_deg.to_radians(),
                twist: twist_deg.to_radians(),
            });
        }
        // Инерция «стержня» до самого дальнего ребёнка: I = m·(L²/3 + 2/5·r²).
        let mut bones = bones;
        for j in &joints {
            let l2 = v3(j.anchor).length_squared();
            let b = &mut bones[j.parent];
            let inertia = l2 / 3.0 + 0.4 * 0.01;
            b.inv_inertia = b.inv_inertia.min(1.0 / inertia);
        }
        Ok(Self { bones, joints })
    }

    pub fn add_velocity(&mut self, v: [f32; 3]) {
        for b in &mut self.bones {
            for k in 0..3 {
                b.velocity[k] += v[k];
            }
        }
    }

    /// Добавить угловую скорость (для тестов лимитов: «закрутить» кость).
    pub fn add_angular_velocity(&mut self, bone: usize, w: [f32; 3]) {
        if let Some(b) = self.bones.get_mut(bone) {
            for k in 0..3 {
                b.angular_velocity[k] += w[k];
            }
        }
    }

    pub fn metrics(&self) -> JointMetrics {
        let mut m = JointMetrics::default();
        for j in &self.joints {
            let (bp, bc) = (&self.bones[j.parent], &self.bones[j.child]);
            let (qp, qc) = (q4(bp.rotation), q4(bc.rotation));
            let anchor = v3(bp.position) + qp * v3(j.anchor);
            m.max_anchor_error = m.max_anchor_error.max(anchor.distance(v3(bc.position)));
            let ap = (qp * v3(j.axis_parent)).normalize();
            let ac = (qc * v3(j.axis_child)).normalize();
            let swing = ap.cross(ac).length().atan2(ap.dot(ac));
            let axis = (ap + ac).normalize_or_zero();
            let tw = twist_angle(axis, qp * v3(j.ref_parent), qc * v3(j.ref_child));
            m.max_swing = m.max_swing.max(swing);
            m.max_twist = m.max_twist.max(tw.abs());
            m.max_swing_excess = m.max_swing_excess.max(swing - j.swing);
            m.max_twist_excess = m.max_twist_excess.max(tw.abs() - j.twist);
        }
        m
    }

    pub fn state_hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        for b in &self.bones {
            for c in b.position.iter().chain(&b.rotation).chain(&b.velocity).chain(&b.angular_velocity) {
                for x in c.to_bits().to_le_bytes() {
                    h ^= u64::from(x);
                    h = h.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        h
    }

    /// Локальные повороты суставов для обратной записи позы скелета: q_родителя⁻¹ · q_ребёнка.
    /// Для корня — мировой поворот.
    pub fn local_rotations(&self, parents: &[Option<usize>]) -> Vec<[f32; 4]> {
        self.bones
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let q = q4(b.rotation);
                match parents.get(i).copied().flatten() {
                    Some(p) => (q4(self.bones[p].rotation).inverse() * q).normalize().to_array(),
                    None => q.to_array(),
                }
            })
            .collect()
    }

    fn solve_joint(&mut self, j: &SwingTwistJoint) {
        let (p, c) = (j.parent, j.child);
        let (bp, bc) = (self.bones[p], self.bones[c]);
        let (mut xp, mut xc) = (v3(bp.position), v3(bc.position));
        let (mut qp, mut qc) = (q4(bp.rotation), q4(bc.rotation));
        // 1. Шаровой шарнир: точка anchor родителя ↔ начало ребёнка.
        let r1 = qp * v3(j.anchor);
        let d = (xp + r1) - xc;
        let len = d.length();
        if len > 1e-9 {
            let n = d / len;
            let rn = r1.cross(n);
            let w1 = bp.inv_mass + bp.inv_inertia * rn.length_squared();
            let w2 = bc.inv_mass;
            let w = w1 + w2;
            if w > 0.0 {
                let lambda = -len / w;
                let imp = n * lambda;
                xp += imp * bp.inv_mass;
                qp = rotate(qp, r1.cross(imp) * bp.inv_inertia);
                xc -= imp * bc.inv_mass;
            }
        }
        // 2. Swing: угол между осями сустава.
        let wsum = bp.inv_inertia + bc.inv_inertia;
        if wsum > 0.0 {
            let ap = (qp * v3(j.axis_parent)).normalize();
            let ac = (qc * v3(j.axis_child)).normalize();
            let cr = ap.cross(ac);
            let s = cr.length();
            let angle = s.atan2(ap.dot(ac));
            if angle > j.swing && s > 1e-9 {
                let n = cr / s;
                let corr = angle - j.swing;
                qp = rotate(qp, n * (corr * bp.inv_inertia / wsum));
                qc = rotate(qc, -n * (corr * bc.inv_inertia / wsum));
            }
            // 3. Twist вокруг средней оси.
            let ap = (qp * v3(j.axis_parent)).normalize();
            let ac = (qc * v3(j.axis_child)).normalize();
            let axis = (ap + ac).normalize_or_zero();
            if axis.length_squared() > 0.5 {
                let tw = twist_angle(axis, qp * v3(j.ref_parent), qc * v3(j.ref_child));
                let clamped = tw.clamp(-j.twist, j.twist);
                if tw != clamped {
                    let corr = tw - clamped;
                    qp = rotate(qp, axis * (corr * bp.inv_inertia / wsum));
                    qc = rotate(qc, -axis * (corr * bc.inv_inertia / wsum));
                }
            }
        }
        self.bones[p].position = xp.to_array();
        self.bones[p].rotation = qp.to_array();
        self.bones[c].position = xc.to_array();
        self.bones[c].rotation = qc.to_array();
    }

    /// Один фиксированный тик с подшагами XPBD.
    pub fn step(&mut self, world: &PhysicsWorld, cfg: &RagdollConfig, dt: f32) {
        let n = self.bones.len();
        if n == 0 || !(dt.is_finite() && dt > 0.0) {
            return;
        }
        let sub = cfg.substeps.clamp(1, 64);
        let h = dt / sub as f32;
        let g = v3(cfg.gravity);
        let damp = (1.0 - cfg.damping.clamp(0.0, 1.0) * h * 60.0).clamp(0.0, 1.0);
        let bodies = world.bodies();
        let mut prev_x = vec![Vec3::ZERO; n];
        let mut prev_q = vec![Quat::IDENTITY; n];
        let joints = self.joints.clone();
        for _ in 0..sub {
            for (i, b) in self.bones.iter_mut().enumerate() {
                let x = v3(b.position);
                let q = q4(b.rotation);
                prev_x[i] = x;
                prev_q[i] = q;
                let mut v = v3(b.velocity);
                let mut w = v3(b.angular_velocity);
                if b.inv_mass > 0.0 {
                    v = (v + g * h) * damp;
                    w *= damp;
                }
                b.velocity = v.to_array();
                b.angular_velocity = w.to_array();
                b.position = (x + v * h).to_array();
                b.rotation = rotate(q, w * h).to_array();
            }
            for _ in 0..JOINT_ITERATIONS {
                for j in &joints {
                    self.solve_joint(j);
                }
            }
            for i in 0..n {
                let r = self.bones[i].radius;
                let mut p = v3(self.bones[i].position);
                let aabb = gera_math::Aabb {
                    min: p - Vec3::splat(r),
                    max: p + Vec3::splat(r),
                };
                for hd in world.query_aabb(aabb) {
                    let k = hd.0 as usize;
                    if bodies.body_types[k] == BodyType::Dynamic || bodies.is_sensors[k] {
                        continue;
                    }
                    if let Some((normal, pen, _)) = collide_shapes(
                        ColliderShape::Sphere { radius: r },
                        p,
                        Quat::IDENTITY,
                        bodies.shapes[k],
                        bodies.positions[k],
                        bodies.rotations[k],
                    ) && pen > 0.0
                        && normal.is_finite()
                    {
                        let out = -normal;
                        p += out * pen;
                        let dx = p - prev_x[i];
                        let tangent = dx - out * dx.dot(out);
                        let tl = tangent.length();
                        if tl > 1e-9 {
                            p -= tangent / tl * (cfg.friction * pen).min(tl);
                        }
                    }
                }
                self.bones[i].position = p.to_array();
            }
            for (i, b) in self.bones.iter_mut().enumerate() {
                let v = (v3(b.position) - prev_x[i]) / h;
                let dq = q4(b.rotation) * prev_q[i].inverse();
                let mut w = Vec3::new(dq.x, dq.y, dq.z) * (2.0 / h);
                if dq.w < 0.0 {
                    w = -w;
                }
                b.velocity = v.to_array();
                b.angular_velocity = w.to_array();
            }
        }
    }
}
