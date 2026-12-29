//! Quantized SoA animation clips with deterministic tick-indexed keyframes.

use gera_math::{Quat, Vec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::AnimError;
use crate::quantize::{PackedQuat, PackedVec3, Vec3Range};
use crate::skeleton::Skeleton;

fn default_hz() -> u16 {
    60
}

fn default_true() -> bool {
    true
}

/// Single `Vec3` keyframe at an exact clip tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyframeVec3Spec {
    pub tick: u32,
    pub value: [f32; 3],
}

/// Single quaternion `[x, y, z, w]` keyframe at an exact clip tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyframeQuatSpec {
    pub tick: u32,
    pub value: [f32; 4],
}

/// Declarative per-joint animation channel (T/R/S).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JointChannelSpec {
    pub joint: u32,
    #[serde(default)]
    pub translations: Vec<KeyframeVec3Spec>,
    #[serde(default)]
    pub rotations: Vec<KeyframeQuatSpec>,
    #[serde(default)]
    pub scales: Vec<KeyframeVec3Spec>,
}

/// Declarative animation clip specification (JSON / RON / AI-agent friendly).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnimClipSpec {
    pub name: String,
    pub duration_ticks: u32,
    #[serde(default = "default_hz")]
    pub sample_rate_hz: u16,
    #[serde(default = "default_true")]
    pub looping: bool,
    pub channels: Vec<JointChannelSpec>,
}

/// Quantized SoA channel for a single joint inside an `AnimClip`.
#[derive(Debug, Clone, PartialEq)]
pub struct JointChannel {
    pub joint: u32,
    pub t_range: Vec3Range,
    pub t_ticks: Vec<u32>,
    pub t_values: Vec<PackedVec3>,
    pub r_ticks: Vec<u32>,
    pub r_values: Vec<PackedQuat>,
    pub s_range: Vec3Range,
    pub s_ticks: Vec<u32>,
    pub s_values: Vec<PackedVec3>,
}

/// Runtime SoA quantized animation clip.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimClip {
    pub name: String,
    pub duration_ticks: u32,
    pub sample_rate_hz: u16,
    pub looping: bool,
    pub channels: Vec<JointChannel>,
}

impl AnimClip {
    /// Compile and quantize a declarative `AnimClipSpec` into a compact SoA `AnimClip`.
    pub fn from_spec(spec: &AnimClipSpec) -> Result<Self, AnimError> {
        if spec.sample_rate_hz == 0 {
            return Err(AnimError::InvalidClip(
                "sample_rate_hz must be > 0".to_owned(),
            ));
        }
        let mut channels = Vec::with_capacity(spec.channels.len());
        for ch in &spec.channels {
            let mut t_sorted = ch.translations.clone();
            t_sorted.sort_by_key(|k| k.tick);
            let t_vecs: Vec<Vec3> = t_sorted
                .iter()
                .map(|k| Vec3::from_array(k.value))
                .collect();
            let t_range = Vec3Range::from_slice(&t_vecs);
            let t_ticks: Vec<u32> = t_sorted.iter().map(|k| k.tick).collect();
            let t_values: Vec<PackedVec3> = t_vecs
                .iter()
                .map(|&v| PackedVec3::encode(v, t_range))
                .collect();

            let mut r_sorted = ch.rotations.clone();
            r_sorted.sort_by_key(|k| k.tick);
            let r_ticks: Vec<u32> = r_sorted.iter().map(|k| k.tick).collect();
            let r_values: Vec<PackedQuat> = r_sorted
                .iter()
                .map(|k| {
                    PackedQuat::encode(Quat::from_xyzw(
                        k.value[0], k.value[1], k.value[2], k.value[3],
                    ))
                })
                .collect();

            let mut s_sorted = ch.scales.clone();
            s_sorted.sort_by_key(|k| k.tick);
            let s_vecs: Vec<Vec3> = s_sorted
                .iter()
                .map(|k| Vec3::from_array(k.value))
                .collect();
            let s_range = Vec3Range::from_slice(&s_vecs);
            let s_ticks: Vec<u32> = s_sorted.iter().map(|k| k.tick).collect();
            let s_values: Vec<PackedVec3> = s_vecs
                .iter()
                .map(|&v| PackedVec3::encode(v, s_range))
                .collect();

            channels.push(JointChannel {
                joint: ch.joint,
                t_range,
                t_ticks,
                t_values,
                r_ticks,
                r_values,
                s_range,
                s_ticks,
                s_values,
            });
        }
        channels.sort_by_key(|c| c.joint);
        Ok(Self {
            name: spec.name.clone(),
            duration_ticks: spec.duration_ticks,
            sample_rate_hz: spec.sample_rate_hz,
            looping: spec.looping,
            channels,
        })
    }

    /// Raw uncompressed byte estimate for T/R/S keyframes (for compression ratio telemetry).
    pub fn uncompressed_keyframe_bytes(&self) -> usize {
        self.channels
            .iter()
            .map(|c| {
                c.t_values.len() * (4 + 12)
                    + c.r_values.len() * (4 + 16)
                    + c.s_values.len() * (4 + 12)
            })
            .sum()
    }

    /// Quantized byte size of keyframe payloads (ticks + packed values).
    pub fn quantized_keyframe_bytes(&self) -> usize {
        self.channels
            .iter()
            .map(|c| {
                c.t_values.len() * (4 + 8)
                    + c.r_values.len() * (4 + 8)
                    + c.s_values.len() * (4 + 8)
            })
            .sum()
    }
}

/// Deterministic 60-tick walk cycle for `procedural_humanoid()`.
pub fn procedural_walk_clip(skeleton: &Skeleton) -> AnimClip {
    let duration = 60u32;
    let steps = [0u32, 15, 30, 45, 60];
    let mut channels = Vec::new();

    if let Some(hips) = skeleton.joint_index("hips") {
        let base = skeleton.bind_translations[hips];
        channels.push(JointChannelSpec {
            joint: hips as u32,
            translations: steps
                .iter()
                .map(|&t| {
                    let phase = (t as f32 / duration as f32) * std::f32::consts::TAU * 2.0;
                    KeyframeVec3Spec {
                        tick: t,
                        value: [base.x, base.y + phase.sin() * 0.04, base.z],
                    }
                })
                .collect(),
            rotations: vec![],
            scales: vec![],
        });
    }

    let swing_pairs = [
        ("left_hip", 0.55_f32),
        ("right_hip", -0.55_f32),
        ("left_shoulder", -0.40_f32),
        ("right_shoulder", 0.40_f32),
    ];
    for (name, amp) in swing_pairs {
        if let Some(idx) = skeleton.joint_index(name) {
            channels.push(JointChannelSpec {
                joint: idx as u32,
                translations: vec![],
                rotations: steps
                    .iter()
                    .map(|&t| {
                        let phase = (t as f32 / duration as f32) * std::f32::consts::TAU;
                        let q = Quat::from_rotation_x(phase.sin() * amp);
                        KeyframeQuatSpec {
                            tick: t,
                            value: [q.x, q.y, q.z, q.w],
                        }
                    })
                    .collect(),
                scales: vec![],
            });
        }
    }

    let spec = AnimClipSpec {
        name: "walk".to_owned(),
        duration_ticks: duration,
        sample_rate_hz: 60,
        looping: true,
        channels,
    };
    AnimClip::from_spec(&spec).unwrap_or_else(|_| AnimClip {
        name: "walk".to_owned(),
        duration_ticks: duration,
        sample_rate_hz: 60,
        looping: true,
        channels: vec![],
    })
}

/// Deterministic 60-tick upper-body wave clip for additive / linear blending tests.
pub fn procedural_wave_clip(skeleton: &Skeleton) -> AnimClip {
    let duration = 60u32;
    let steps = [0u32, 15, 30, 45, 60];
    let mut channels = Vec::new();
    for (name, base_z, amp) in [
        ("right_shoulder", 1.1_f32, 0.25_f32),
        ("right_elbow", 0.4_f32, 0.45_f32),
    ] {
        if let Some(idx) = skeleton.joint_index(name) {
            channels.push(JointChannelSpec {
                joint: idx as u32,
                translations: vec![],
                rotations: steps
                    .iter()
                    .map(|&t| {
                        let phase = (t as f32 / duration as f32) * std::f32::consts::TAU;
                        let q = Quat::from_rotation_z(base_z + phase.sin() * amp);
                        KeyframeQuatSpec {
                            tick: t,
                            value: [q.x, q.y, q.z, q.w],
                        }
                    })
                    .collect(),
                scales: vec![],
            });
        }
    }
    let spec = AnimClipSpec {
        name: "wave".to_owned(),
        duration_ticks: duration,
        sample_rate_hz: 60,
        looping: true,
        channels,
    };
    AnimClip::from_spec(&spec).unwrap_or_else(|_| AnimClip {
        name: "wave".to_owned(),
        duration_ticks: duration,
        sample_rate_hz: 60,
        looping: true,
        channels: vec![],
    })
}

/// Procedural clip animating every joint of a chain skeleton (for N-joint benchmarks).
pub fn procedural_chain_clip(skeleton: &Skeleton, name: &str, phase_offset: f32) -> AnimClip {
    let duration = 120u32;
    let key_ticks = [0u32, 30, 60, 90, 120];
    let mut channels = Vec::with_capacity(skeleton.joint_count());
    for j in 0..skeleton.joint_count() {
        let freq = 1.0 + (j % 4) as f32 * 0.25;
        let rotations = key_ticks
            .iter()
            .map(|&t| {
                let p = (t as f32 / duration as f32) * std::f32::consts::TAU + phase_offset;
                let angle = (p * freq + j as f32 * 0.15).sin() * 0.35;
                let q = Quat::from_rotation_z(angle) * Quat::from_rotation_x(angle * 0.5);
                KeyframeQuatSpec {
                    tick: t,
                    value: [q.x, q.y, q.z, q.w],
                }
            })
            .collect();
        channels.push(JointChannelSpec {
            joint: j as u32,
            translations: vec![],
            rotations,
            scales: vec![],
        });
    }
    let spec = AnimClipSpec {
        name: name.to_owned(),
        duration_ticks: duration,
        sample_rate_hz: 60,
        looping: true,
        channels,
    };
    AnimClip::from_spec(&spec).unwrap_or_else(|_| AnimClip {
        name: name.to_owned(),
        duration_ticks: duration,
        sample_rate_hz: 60,
        looping: true,
        channels: vec![],
    })
}
