//! Deterministic fixed-tick sampling, linear & additive blending, LBS matrix palettes, and Dual Quaternion palettes.

use gera_math::{Mat4, Quat, Vec3};

use crate::clip::AnimClip;
use crate::error::AnimError;
use crate::quantize::{PackedQuat, PackedVec3, Vec3Range};
use crate::skeleton::Skeleton;

/// SoA local-space pose for a skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalPose {
    pub translations: Vec<Vec3>,
    pub rotations: Vec<Quat>,
    pub scales: Vec<Vec3>,
}

impl LocalPose {
    /// Initialize from the skeleton's bind pose.
    pub fn from_bind_pose(skeleton: &Skeleton) -> Self {
        Self {
            translations: skeleton.bind_translations.clone(),
            rotations: skeleton.bind_rotations.clone(),
            scales: skeleton.bind_scales.clone(),
        }
    }

    pub fn joint_count(&self) -> usize {
        self.translations.len()
    }
}

/// Layer blending mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlendMode {
    Linear,
    Additive,
}

/// Dual quaternion representing a rigid transform (rotation + translation) without candy-wrapper artifacts.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DualQuat {
    pub real: Quat,
    pub dual: Quat,
}

impl DualQuat {
    pub fn from_rotation_translation(r: Quat, t: Vec3) -> Self {
        let r = r.normalize();
        let t_quat = Quat::from_xyzw(t.x, t.y, t.z, 0.0);
        let d = t_quat * r;
        Self {
            real: r,
            dual: Quat::from_xyzw(0.5 * d.x, 0.5 * d.y, 0.5 * d.z, 0.5 * d.w),
        }
    }

    pub fn normalize(self) -> Self {
        let len = (self.real.x * self.real.x
            + self.real.y * self.real.y
            + self.real.z * self.real.z
            + self.real.w * self.real.w)
            .sqrt();
        if len <= 1e-12 {
            return Self {
                real: Quat::IDENTITY,
                dual: Quat::from_xyzw(0.0, 0.0, 0.0, 0.0),
            };
        }
        let inv = 1.0 / len;
        Self {
            real: Quat::from_xyzw(
                self.real.x * inv,
                self.real.y * inv,
                self.real.z * inv,
                self.real.w * inv,
            ),
            dual: Quat::from_xyzw(
                self.dual.x * inv,
                self.dual.y * inv,
                self.dual.z * inv,
                self.dual.w * inv,
            ),
        }
    }

    /// Transform a 3D point by this unit dual quaternion.
    pub fn transform_point(self, p: Vec3) -> Vec3 {
        let r = self.real;
        let d = self.dual;
        let rot_p = r * p;
        // Translation t = 2 * dual * conj(real)
        let r_conj = r.conjugate();
        let t_q = d * r_conj;
        let t = Vec3::new(2.0 * t_q.x, 2.0 * t_q.y, 2.0 * t_q.z);
        rot_p + t
    }

    /// Rotate a direction vector (normal) by the real part.
    pub fn transform_vector(self, v: Vec3) -> Vec3 {
        self.real * v
    }
}

/// Map a simulation `tick` at `sim_hz` to an exact fractional clip tick.
fn map_tick_to_clip_phase(clip: &AnimClip, tick: u64, sim_hz: u16) -> f32 {
    if clip.duration_ticks == 0 || sim_hz == 0 {
        return 0.0;
    }
    let dur = u64::from(clip.duration_ticks);
    // Exact rational numerator/denominator: (tick * clip_hz) / sim_hz
    let num = tick.saturating_mul(u64::from(clip.sample_rate_hz));
    let den = u64::from(sim_hz);
    let whole = num / den;
    let rem = num % den;
    if clip.looping {
        let wrapped_whole = whole % dur;
        wrapped_whole as f32 + (rem as f32 / den as f32)
    } else if whole >= dur {
        dur as f32
    } else {
        whole as f32 + (rem as f32 / den as f32)
    }
}

fn find_keyframe_pair(ticks: &[u32], phase: f32) -> (usize, usize, f32) {
    let n = ticks.len();
    if n <= 1 || phase <= ticks[0] as f32 {
        return (0, 0, 0.0);
    }
    if phase >= ticks[n - 1] as f32 {
        return (n - 1, n - 1, 0.0);
    }
    let idx = ticks.partition_point(|&t| (t as f32) <= phase);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(n - 1);
    let t0 = ticks[i0] as f32;
    let t1 = ticks[i1] as f32;
    let span = t1 - t0;
    let alpha = if span <= 1e-12 {
        0.0
    } else {
        ((phase - t0) / span).clamp(0.0, 1.0)
    };
    (i0, i1, alpha)
}

fn sample_vec3_track(ticks: &[u32], values: &[PackedVec3], range: Vec3Range, phase: f32) -> Option<Vec3> {
    if ticks.is_empty() || values.is_empty() {
        return None;
    }
    let (i0, i1, alpha) = find_keyframe_pair(ticks, phase);
    let a = values[i0].decode(range);
    if i0 == i1 || alpha == 0.0 {
        return Some(a);
    }
    let b = values[i1].decode(range);
    Some(a.lerp(b, alpha))
}

fn shortest_nlerp(a: Quat, b: Quat, alpha: f32) -> Quat {
    let b_adj = if a.dot(b) < 0.0 { -b } else { b };
    Quat::from_xyzw(
        a.x + (b_adj.x - a.x) * alpha,
        a.y + (b_adj.y - a.y) * alpha,
        a.z + (b_adj.z - a.z) * alpha,
        a.w + (b_adj.w - a.w) * alpha,
    )
    .normalize()
}

fn sample_quat_track(ticks: &[u32], values: &[PackedQuat], phase: f32) -> Option<Quat> {
    if ticks.is_empty() || values.is_empty() {
        return None;
    }
    let (i0, i1, alpha) = find_keyframe_pair(ticks, phase);
    let a = values[i0].decode();
    if i0 == i1 || alpha == 0.0 {
        return Some(a);
    }
    let b = values[i1].decode();
    Some(shortest_nlerp(a, b, alpha))
}

/// Deterministically sample `clip` at fixed simulation `tick` and `sim_hz`.
pub fn sample_clip(skeleton: &Skeleton, clip: &AnimClip, tick: u64, sim_hz: u16) -> LocalPose {
    let mut pose = LocalPose::from_bind_pose(skeleton);
    let phase = map_tick_to_clip_phase(clip, tick, sim_hz);
    let joint_count = skeleton.joint_count();

    for ch in &clip.channels {
        let j = ch.joint as usize;
        if j >= joint_count {
            continue;
        }
        if let Some(t) = sample_vec3_track(&ch.t_ticks, &ch.t_values, ch.t_range, phase) {
            pose.translations[j] = t;
        }
        if let Some(r) = sample_quat_track(&ch.r_ticks, &ch.r_values, phase) {
            pose.rotations[j] = r;
        }
        if let Some(s) = sample_vec3_track(&ch.s_ticks, &ch.s_values, ch.s_range, phase) {
            pose.scales[j] = s;
        }
    }
    pose
}

/// Deterministic linear blend between pose `a` and pose `b` with `weight` in `[0, 1]`.
pub fn blend_linear(a: &LocalPose, b: &LocalPose, weight: f32) -> Result<LocalPose, AnimError> {
    if a.joint_count() != b.joint_count() {
        return Err(AnimError::JointCountMismatch {
            expected: a.joint_count(),
            got: b.joint_count(),
        });
    }
    let w = weight.clamp(0.0, 1.0);
    let n = a.joint_count();
    let mut translations = Vec::with_capacity(n);
    let mut rotations = Vec::with_capacity(n);
    let mut scales = Vec::with_capacity(n);
    for i in 0..n {
        translations.push(a.translations[i].lerp(b.translations[i], w));
        rotations.push(shortest_nlerp(a.rotations[i], b.rotations[i], w));
        scales.push(a.scales[i].lerp(b.scales[i], w));
    }
    Ok(LocalPose {
        translations,
        rotations,
        scales,
    })
}

/// Deterministic additive blend: `base + weight * (additive - ref_pose)`.
pub fn blend_additive(
    base: &LocalPose,
    additive: &LocalPose,
    ref_pose: &LocalPose,
    weight: f32,
) -> Result<LocalPose, AnimError> {
    let n = base.joint_count();
    if additive.joint_count() != n {
        return Err(AnimError::JointCountMismatch {
            expected: n,
            got: additive.joint_count(),
        });
    }
    if ref_pose.joint_count() != n {
        return Err(AnimError::JointCountMismatch {
            expected: n,
            got: ref_pose.joint_count(),
        });
    }
    let w = weight.clamp(0.0, 1.0);
    let mut translations = Vec::with_capacity(n);
    let mut rotations = Vec::with_capacity(n);
    let mut scales = Vec::with_capacity(n);
    for i in 0..n {
        let dt = additive.translations[i] - ref_pose.translations[i];
        translations.push(base.translations[i] + dt * w);

        let delta_r = (additive.rotations[i] * ref_pose.rotations[i].conjugate()).normalize();
        let weighted_delta = shortest_nlerp(Quat::IDENTITY, delta_r, w);
        rotations.push((weighted_delta * base.rotations[i]).normalize());

        let ds = additive.scales[i] - ref_pose.scales[i];
        scales.push(base.scales[i] + ds * w);
    }
    Ok(LocalPose {
        translations,
        rotations,
        scales,
    })
}

/// Compute model-space transforms for every joint in a single linear SoA pass (`parents[i] < i`).
pub fn compute_model_poses(skeleton: &Skeleton, pose: &LocalPose) -> Result<Vec<Mat4>, AnimError> {
    let n = skeleton.joint_count();
    if pose.joint_count() != n {
        return Err(AnimError::JointCountMismatch {
            expected: n,
            got: pose.joint_count(),
        });
    }
    let mut models = Vec::with_capacity(n);
    for i in 0..n {
        let local = Mat4::from_scale_rotation_translation(
            pose.scales[i],
            pose.rotations[i],
            pose.translations[i],
        );
        let p = skeleton.parents[i];
        let m = if p < 0 {
            local
        } else {
            models[p as usize] * local
        };
        models.push(m);
    }
    Ok(models)
}

/// Compute LBS skinning matrix palette: `palette[i] = model[i] * inverse_bind[i]`.
pub fn compute_skin_palette(skeleton: &Skeleton, pose: &LocalPose) -> Result<Vec<Mat4>, AnimError> {
    let models = compute_model_poses(skeleton, pose)?;
    Ok(models
        .iter()
        .zip(&skeleton.inverse_bind_matrices)
        .map(|(&m, &ibm)| m * ibm)
        .collect())
}

/// Compute Dual Quaternion skinning palette from an LBS matrix palette (extracting rigid R, T).
pub fn compute_dual_quat_palette(
    skeleton: &Skeleton,
    pose: &LocalPose,
) -> Result<Vec<DualQuat>, AnimError> {
    let palette = compute_skin_palette(skeleton, pose)?;
    Ok(palette
        .into_iter()
        .map(|m| {
            let (_s, r, t) = m.to_scale_rotation_translation();
            DualQuat::from_rotation_translation(r, t)
        })
        .collect())
}

fn canonical_f32_bits(v: f32) -> u32 {
    if v == 0.0 {
        0.0_f32.to_bits()
    } else {
        v.to_bits()
    }
}

fn fnv1a_update(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// Deterministic 64-bit hex hash of a `LocalPose` (normalizes `-0.0 -> +0.0`).
pub fn pose_hash(pose: &LocalPose) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in &pose.translations {
        for c in v.to_array() {
            h = fnv1a_update(h, &canonical_f32_bits(c).to_le_bytes());
        }
    }
    for q in &pose.rotations {
        for c in [q.x, q.y, q.z, q.w] {
            h = fnv1a_update(h, &canonical_f32_bits(c).to_le_bytes());
        }
    }
    for v in &pose.scales {
        for c in v.to_array() {
            h = fnv1a_update(h, &canonical_f32_bits(c).to_le_bytes());
        }
    }
    format!("{h:016x}")
}

/// Deterministic 64-bit hex hash of a skinning matrix palette.
pub fn palette_hash(palette: &[Mat4]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for m in palette {
        for c in m.to_cols_array() {
            h = fnv1a_update(h, &canonical_f32_bits(c).to_le_bytes());
        }
    }
    format!("{h:016x}")
}
