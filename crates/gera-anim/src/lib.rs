//! `gera-anim` — Deterministic SoA skeletal animation for Gera.
//!
//! Features:
//! - Data-oriented SoA `Skeleton` with topological parent ordering (`parents[i] < i`),
//! - ACL-inspired Smallest-Three quaternion quantization (`PackedQuat`, 8 bytes) & range-quantized `PackedVec3`,
//! - Fixed-tick deterministic sampling (`sample_clip`), linear & additive blending,
//! - CPU reference LBS & Dual Quaternion Skinning (DQS) + `wgpu 30` WGSL compute GPU skinning,
//! - Zero-copy POD baking into `.gpk` v1 archives (`AssetKind::Skeleton` / `AssetKind::AnimClip`),
//! - Zero-unsafe glTF 2.0 `.glb` skin + animation importer,
//! - AI-native JSON inspection and Draft 2020-12 JSON Schemas.

pub mod clip;
pub mod error;
pub mod glb_import;
pub mod graph;
pub mod ik;
pub mod gpk;
pub mod inspect;
pub mod quantize;
pub mod sampler;
pub mod skeleton;
pub mod skinning;

pub use clip::{
    AnimClip, AnimClipSpec, JointChannel, JointChannelSpec, KeyframeQuatSpec, KeyframeVec3Spec,
    procedural_chain_clip, procedural_walk_clip, procedural_wave_clip,
};
pub use error::AnimError;
pub use ik::{IkResult, TwoBoneChain, chain_end, humanoid_leg_chains, solve_two_bone_ik};
pub use glb_import::{GlbAnimBundle, import_glb_anim};
pub use graph::{
    AnimGraph, AnimGraphSpec, AnimGraphState, AnimParamSpec, AnimStateSpec, BlendPointSpec,
    CompareOp, ConditionSpec, MotionSpec, TransitionSpec, default_character_graph,
};
pub use gpk::{
    GAC_MAGIC, GSK_MAGIC, GpkChannelPod, GpkClipHeader, GpkJointPod, GpkSkeletonHeader,
    bake_clip_pod, bake_skeleton_pod, load_clip_from_archive, load_clip_pod,
    load_skeleton_from_archive, load_skeleton_pod, pack_anim_gpk,
};
pub use inspect::{
    AnimInspection, JointWorldState, clip_json_schema, inspect_animation, skeleton_json_schema,
};
pub use quantize::{PackedQuat, PackedVec3, Vec3Range};
pub use sampler::{
    BlendMode, DualQuat, LocalPose, blend_additive, blend_linear, compute_dual_quat_palette,
    compute_model_poses, compute_skin_palette, palette_hash, pose_hash, sample_clip,
};
pub use skeleton::{JointSpec, Skeleton, SkeletonSpec, procedural_chain, procedural_humanoid};
pub use skinning::{
    GpuSkinner, SKINNING_WGSL, SkinnedOutputVertex, SkinnedVertex, procedural_skinned_mesh,
    skin_vertices_cpu, skin_vertices_dqs_cpu,
};
