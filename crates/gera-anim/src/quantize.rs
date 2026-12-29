//! ACL-inspired quantization for animation channels:
//! - Smallest-Three quaternion packing (`PackedQuat`, 8 bytes, `Pod`, max component error <= 2.2e-5)
//! - Range-reduced `Vec3` packing (`PackedVec3`, 8 bytes, `Pod`)

use bytemuck::{Pod, Zeroable};
use gera_math::{Quat, Vec3};

/// Inv-sqrt(2) upper bound for the three non-largest components of a unit quaternion.
const MAX_SMALL_COMP: f32 = std::f32::consts::FRAC_1_SQRT_2;
const I16_SCALE: f32 = 32767.0;

/// Smallest-Three quantized unit quaternion (8 bytes, 50% of `[f32; 4]`).
///
/// The largest absolute component is omitted and reconstructed as
/// `sqrt(max(0, 1 - a^2 - b^2 - c^2))` with positive sign (by negating the quaternion
/// before encoding when the largest component is negative, since `q` and `-q` represent
/// the same rotation).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable)]
pub struct PackedQuat {
    /// Three remaining components quantized to `[-1/sqrt(2), +1/sqrt(2)] -> [-32767, +32767]`.
    pub comp: [i16; 3],
    /// Index of the omitted largest component in `0..=3` (x=0, y=1, z=2, w=3).
    pub largest_idx: u16,
}

impl PackedQuat {
    /// Encode a quaternion using Smallest-Three quantization.
    pub fn encode(q: Quat) -> Self {
        let q = q.normalize();
        let mut arr = [q.x, q.y, q.z, q.w];
        let mut largest_idx = 0usize;
        let mut largest_abs = arr[0].abs();
        for (i, &v) in arr.iter().enumerate().skip(1) {
            let a = v.abs();
            if a > largest_abs {
                largest_abs = a;
                largest_idx = i;
            }
        }
        if arr[largest_idx] < 0.0 {
            for v in &mut arr {
                *v = -*v;
            }
        }
        let mut comp = [0i16; 3];
        let mut out_i = 0usize;
        for (i, &v) in arr.iter().enumerate() {
            if i == largest_idx {
                continue;
            }
            let normalized = (v / MAX_SMALL_COMP).clamp(-1.0, 1.0);
            comp[out_i] = (normalized * I16_SCALE).round() as i16;
            out_i += 1;
        }
        Self {
            comp,
            largest_idx: largest_idx as u16,
        }
    }

    /// Decode back into a normalized unit `Quat`.
    pub fn decode(self) -> Quat {
        let largest_idx = (self.largest_idx as usize).min(3);
        let mut arr = [0.0f32; 4];
        let mut sum_sq = 0.0f32;
        let mut in_i = 0usize;
        for (i, slot) in arr.iter_mut().enumerate() {
            if i == largest_idx {
                continue;
            }
            let v = (f32::from(self.comp[in_i]) / I16_SCALE) * MAX_SMALL_COMP;
            *slot = v;
            sum_sq += v * v;
            in_i += 1;
        }
        arr[largest_idx] = (1.0 - sum_sq).max(0.0).sqrt();
        Quat::from_xyzw(arr[0], arr[1], arr[2], arr[3]).normalize()
    }
}

/// Range metadata for decoding a stream of `PackedVec3` values.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Vec3Range {
    pub min: [f32; 3],
    pub _pad0: f32,
    pub extent: [f32; 3],
    pub _pad1: f32,
}

impl Vec3Range {
    /// Compute tight bounding range over a slice of vectors.
    pub fn from_slice(values: &[Vec3]) -> Self {
        if values.is_empty() {
            return Self::zeroed();
        }
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for &v in values {
            min = min.min(v);
            max = max.max(v);
        }
        let extent = max - min;
        Self {
            min: min.to_array(),
            _pad0: 0.0,
            extent: extent.to_array(),
            _pad1: 0.0,
        }
    }
}

/// Range-quantized `Vec3` (8 bytes vs 12 bytes raw `[f32; 3]`, 16-bit per axis).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable)]
pub struct PackedVec3 {
    pub q: [u16; 3],
    pub _pad: u16,
}

impl PackedVec3 {
    pub fn encode(v: Vec3, range: Vec3Range) -> Self {
        let mut q = [0u16; 3];
        let arr = v.to_array();
        for i in 0..3 {
            let ext = range.extent[i];
            if ext <= 1e-12 {
                q[i] = 0;
            } else {
                let t = ((arr[i] - range.min[i]) / ext).clamp(0.0, 1.0);
                q[i] = (t * 65535.0).round() as u16;
            }
        }
        Self { q, _pad: 0 }
    }

    pub fn decode(self, range: Vec3Range) -> Vec3 {
        let x = range.min[0] + (f32::from(self.q[0]) / 65535.0) * range.extent[0];
        let y = range.min[1] + (f32::from(self.q[1]) / 65535.0) * range.extent[1];
        let z = range.min[2] + (f32::from(self.q[2]) / 65535.0) * range.extent[2];
        Vec3::new(x, y, z)
    }
}

const _: () = assert!(std::mem::size_of::<PackedQuat>() == 8);
const _: () = assert!(std::mem::size_of::<PackedVec3>() == 8);
const _: () = assert!(std::mem::size_of::<Vec3Range>() == 32);
