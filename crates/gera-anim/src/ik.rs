//! Аналитический two-bone IK (Этап 16): бедро → колено → (виртуальная) стопа.
//!
//! Классическое решение по теореме косинусов: сначала сгиб среднего сустава до нужной
//! длины «бедро–цель», затем поворот верхнего сустава на цель. Плоскость сгиба задаёт
//! текущий сгиб или вектор-подсказка (`pole`) для прямой ноги. Конечный эффектор задаётся
//! смещением в системе среднего сустава, поэтому стопа может быть виртуальной.

use gera_math::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::AnimError;
use crate::sampler::{LocalPose, compute_model_poses};
use crate::skeleton::Skeleton;

/// Цепочка из двух костей.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TwoBoneChain {
    pub upper: usize,
    pub mid: usize,
    /// Конечный эффектор в системе среднего сустава.
    pub end_offset: [f32; 3],
    /// Направление сгиба для прямой цепочки (например, вперёд для колена).
    pub pole: [f32; 3],
}

/// Результат решения.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct IkResult {
    /// Расстояние от эффектора до цели после решения (модельное пространство), м.
    pub error: f32,
    /// Цель была дальше суммарной длины костей (цепочка выпрямлена).
    pub clamped: bool,
    /// Угол сгиба среднего сустава после решения, рад.
    pub mid_angle: f32,
}

fn rot_of(m: &Mat4) -> Quat {
    let (_, r, _) = m.to_scale_rotation_translation();
    r.normalize()
}

fn safe_acos(x: f32) -> f32 {
    x.clamp(-1.0, 1.0).acos()
}

fn end_position(models: &[Mat4], chain: &TwoBoneChain) -> Vec3 {
    models[chain.mid].transform_point3(Vec3::from_array(chain.end_offset))
}

/// Решить IK для цели в модельном пространстве скелета; поза меняется на месте.
pub fn solve_two_bone_ik(
    skeleton: &Skeleton,
    pose: &mut LocalPose,
    chain: &TwoBoneChain,
    target: Vec3,
) -> Result<IkResult, AnimError> {
    let n = pose.joint_count();
    if chain.upper >= n || chain.mid >= n || skeleton.parents.get(chain.mid).copied() != Some(chain.upper as i32) {
        return Err(AnimError::InvalidIk("цепочка IK: mid должен быть ребёнком upper".into()));
    }
    let models = compute_model_poses(skeleton, pose)?;
    let a = models[chain.upper].w_axis.truncate();
    let b = models[chain.mid].w_axis.truncate();
    let c = end_position(&models, chain);
    let lab = (b - a).length();
    let lcb = (c - b).length();
    let eps = 1e-4;
    let dist = (target - a).length();
    let clamped = dist > lab + lcb - eps;
    let lat = dist.clamp(eps, lab + lcb - eps);
    let ac = (c - a).normalize_or_zero();
    let ab = (b - a).normalize_or_zero();
    let ba = (a - b).normalize_or_zero();
    let bc = (c - b).normalize_or_zero();
    let at = (target - a).normalize_or_zero();
    let ac_ab_0 = safe_acos(ac.dot(ab));
    let ba_bc_0 = safe_acos(ba.dot(bc));
    let ac_at_0 = safe_acos(ac.dot(at));
    let ac_ab_1 = safe_acos((lcb * lcb - lab * lab - lat * lat) / (-2.0 * lab * lat));
    let ba_bc_1 = safe_acos((lat * lat - lab * lab - lcb * lcb) / (-2.0 * lab * lcb));
    let mut axis0 = (c - a).cross(b - a);
    if axis0.length_squared() < 1e-10 {
        axis0 = (c - a).cross(Vec3::from_array(chain.pole));
    }
    let axis0 = axis0.normalize_or_zero();
    let axis1 = (c - a).cross(target - a).normalize_or_zero();
    let qa = rot_of(&models[chain.upper]);
    let qb = rot_of(&models[chain.mid]);
    let r0 = Quat::from_axis_angle(qa.inverse() * axis0, ac_ab_1 - ac_ab_0);
    let r1 = Quat::from_axis_angle(qb.inverse() * axis0, ba_bc_1 - ba_bc_0);
    let r2 = if axis1.length_squared() > 0.5 {
        Quat::from_axis_angle(qa.inverse() * axis1, ac_at_0)
    } else {
        Quat::IDENTITY
    };
    pose.rotations[chain.upper] = (pose.rotations[chain.upper] * r0 * r2).normalize();
    pose.rotations[chain.mid] = (pose.rotations[chain.mid] * r1).normalize();
    let after = compute_model_poses(skeleton, pose)?;
    let e = end_position(&after, chain);
    Ok(IkResult {
        error: e.distance(target),
        clamped,
        mid_angle: ba_bc_1,
    })
}

/// Цепочки ног процедурного гуманоида (бедро → колено → виртуальная стопа 0.44 м ниже колена).
pub fn humanoid_leg_chains(skeleton: &Skeleton) -> Option<[TwoBoneChain; 2]> {
    let j = |n: &str| skeleton.joint_index(n);
    let leg = |h: usize, k: usize| TwoBoneChain {
        upper: h,
        mid: k,
        end_offset: [0.0, -0.44, 0.0],
        pole: [0.0, 0.0, 1.0],
    };
    Some([leg(j("left_hip")?, j("left_knee")?), leg(j("right_hip")?, j("right_knee")?)])
}

/// Позиция эффектора цепочки в модельном пространстве.
pub fn chain_end(skeleton: &Skeleton, pose: &LocalPose, chain: &TwoBoneChain) -> Result<Vec3, AnimError> {
    let m = compute_model_poses(skeleton, pose)?;
    Ok(end_position(&m, chain))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skeleton::procedural_humanoid;

    #[test]
    fn reaches_target_and_clamps() {
        let sk = procedural_humanoid();
        let legs = humanoid_leg_chains(&sk).unwrap_or_else(|| unreachable!());
        let mut pose = LocalPose::from_bind_pose(&sk);
        let foot = chain_end(&sk, &pose, &legs[0]).unwrap_or(Vec3::ZERO);
        // Поднять стопу на 0.2 м и сдвинуть вперёд на 0.1 м (ступенька).
        let target = foot + Vec3::new(0.0, 0.2, 0.1);
        let r = solve_two_bone_ik(&sk, &mut pose, &legs[0], target).unwrap_or_default();
        assert!(r.error < 1e-3, "{r:?}");
        assert!(!r.clamped);
        let far = foot + Vec3::new(0.0, -1.0, 0.0);
        let r2 = solve_two_bone_ik(&sk, &mut pose, &legs[1], far).unwrap_or_default();
        assert!(r2.clamped);
    }
}
