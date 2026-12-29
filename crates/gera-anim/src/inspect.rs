//! AI-agent friendly JSON inspection and Draft 2020-12 JSON Schemas for `gera-anim`.

use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};

use crate::clip::{AnimClip, AnimClipSpec};
use crate::error::AnimError;
use crate::sampler::{
    blend_additive, blend_linear, compute_model_poses, compute_skin_palette, palette_hash,
    pose_hash, sample_clip, LocalPose,
};
use crate::skeleton::{Skeleton, SkeletonSpec};

/// World-space joint summary for AI-agent inspection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JointWorldState {
    pub index: usize,
    pub name: String,
    pub parent: i32,
    pub world_position: [f32; 3],
}

/// Complete deterministic animation inspection snapshot at a given fixed tick.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnimInspection {
    pub skeleton_name: String,
    pub joint_count: usize,
    pub clip_name: String,
    pub blend_clip_name: Option<String>,
    pub blend_weight: f32,
    pub additive: bool,
    pub tick: u64,
    pub sim_hz: u16,
    pub pose_hash: String,
    pub palette_hash: String,
    pub compression_ratio: f32,
    pub joints: Vec<JointWorldState>,
}

/// Sample (and optionally blend) a skeleton at `tick` and return an `AnimInspection` JSON payload.
pub fn inspect_animation(
    skeleton: &Skeleton,
    clip: &AnimClip,
    blend_clip: Option<&AnimClip>,
    blend_weight: f32,
    additive: bool,
    tick: u64,
    sim_hz: u16,
) -> Result<AnimInspection, AnimError> {
    let base_pose = sample_clip(skeleton, clip, tick, sim_hz);
    let final_pose = if let Some(other) = blend_clip {
        let other_pose = sample_clip(skeleton, other, tick, sim_hz);
        if additive {
            let ref_pose = LocalPose::from_bind_pose(skeleton);
            blend_additive(&base_pose, &other_pose, &ref_pose, blend_weight)?
        } else {
            blend_linear(&base_pose, &other_pose, blend_weight)?
        }
    } else {
        base_pose
    };

    let models = compute_model_poses(skeleton, &final_pose)?;
    let palette = compute_skin_palette(skeleton, &final_pose)?;

    let joints = (0..skeleton.joint_count())
        .map(|i| {
            let col = models[i].w_axis;
            JointWorldState {
                index: i,
                name: skeleton.names[i].clone(),
                parent: skeleton.parents[i],
                world_position: [col.x, col.y, col.z],
            }
        })
        .collect();

    let raw_bytes = clip.uncompressed_keyframe_bytes().max(1) as f32;
    let packed_bytes = clip.quantized_keyframe_bytes().max(1) as f32;

    Ok(AnimInspection {
        skeleton_name: skeleton.name.clone(),
        joint_count: skeleton.joint_count(),
        clip_name: clip.name.clone(),
        blend_clip_name: blend_clip.map(|c| c.name.clone()),
        blend_weight,
        additive,
        tick,
        sim_hz,
        pose_hash: pose_hash(&final_pose),
        palette_hash: palette_hash(&palette),
        compression_ratio: raw_bytes / packed_bytes,
        joints,
    })
}

/// Export Draft 2020-12 JSON Schema for `SkeletonSpec`.
pub fn skeleton_json_schema() -> serde_json::Value {
    serde_json::to_value(schema_for!(SkeletonSpec)).unwrap_or(serde_json::Value::Null)
}

/// Export Draft 2020-12 JSON Schema for `AnimClipSpec`.
pub fn clip_json_schema() -> serde_json::Value {
    serde_json::to_value(schema_for!(AnimClipSpec)).unwrap_or(serde_json::Value::Null)
}
