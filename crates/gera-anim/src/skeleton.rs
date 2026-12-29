//! SoA skeletal hierarchy with topological ordering (`parents[i] < i`) and inverse-bind matrices.

use std::collections::BTreeSet;

use gera_math::{Mat4, Quat, Vec3};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::AnimError;

fn default_scale() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

fn default_rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

fn default_parent() -> i32 {
    -1
}

/// Declarative joint specification (JSON / RON / AI-agent friendly).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JointSpec {
    pub name: String,
    /// Parent joint index (`-1` for root). Must satisfy `parent < self_index` (topological order).
    #[serde(default = "default_parent")]
    pub parent: i32,
    /// Local bind-pose translation `[x, y, z]`.
    #[serde(default)]
    pub translation: [f32; 3],
    /// Local bind-pose rotation quaternion `[x, y, z, w]`.
    #[serde(default = "default_rotation")]
    pub rotation: [f32; 4],
    /// Local bind-pose scale `[x, y, z]`.
    #[serde(default = "default_scale")]
    pub scale: [f32; 3],
    /// Optional explicit column-major inverse-bind matrix; computed from bind hierarchy if omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inverse_bind_matrix: Option<[f32; 16]>,
}

/// Declarative skeleton asset specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkeletonSpec {
    pub name: String,
    pub joints: Vec<JointSpec>,
}

/// Data-oriented SoA runtime skeleton (ozz-inspired topological flat arrays).
#[derive(Debug, Clone, PartialEq)]
pub struct Skeleton {
    pub name: String,
    pub names: Vec<String>,
    /// Parent joint index per joint (`-1` for root; guaranteed `parents[i] < i as i32`).
    pub parents: Vec<i32>,
    pub bind_translations: Vec<Vec3>,
    pub bind_rotations: Vec<Quat>,
    pub bind_scales: Vec<Vec3>,
    pub inverse_bind_matrices: Vec<Mat4>,
}

impl Skeleton {
    /// Build and validate a runtime SoA `Skeleton` from a declarative `SkeletonSpec`.
    pub fn from_spec(spec: &SkeletonSpec) -> Result<Self, AnimError> {
        if spec.joints.is_empty() {
            return Err(AnimError::EmptySkeleton);
        }
        let n = spec.joints.len();
        let mut names = Vec::with_capacity(n);
        let mut parents = Vec::with_capacity(n);
        let mut bind_translations = Vec::with_capacity(n);
        let mut bind_rotations = Vec::with_capacity(n);
        let mut bind_scales = Vec::with_capacity(n);
        let mut seen_names = BTreeSet::new();

        for (i, j) in spec.joints.iter().enumerate() {
            if !seen_names.insert(j.name.as_str()) {
                return Err(AnimError::DuplicateJointName(j.name.clone()));
            }
            if j.parent < -1 || j.parent >= i as i32 {
                return Err(AnimError::InvalidParent {
                    index: i,
                    name: j.name.clone(),
                    parent: j.parent,
                });
            }
            names.push(j.name.clone());
            parents.push(j.parent);
            bind_translations.push(Vec3::from_array(j.translation));
            bind_rotations.push(Quat::from_xyzw(
                j.rotation[0],
                j.rotation[1],
                j.rotation[2],
                j.rotation[3],
            ).normalize());
            bind_scales.push(Vec3::from_array(j.scale));
        }

        // Compute model-space bind matrices in a single linear pass (parents[i] < i).
        let mut bind_models = Vec::with_capacity(n);
        for i in 0..n {
            let local = Mat4::from_scale_rotation_translation(
                bind_scales[i],
                bind_rotations[i],
                bind_translations[i],
            );
            let p = parents[i];
            let model = if p < 0 {
                local
            } else {
                bind_models[p as usize] * local
            };
            bind_models.push(model);
        }

        let mut inverse_bind_matrices = Vec::with_capacity(n);
        for (i, j) in spec.joints.iter().enumerate() {
            let ibm = if let Some(raw) = j.inverse_bind_matrix {
                Mat4::from_cols_array(&raw)
            } else {
                bind_models[i].inverse()
            };
            inverse_bind_matrices.push(ibm);
        }

        Ok(Self {
            name: spec.name.clone(),
            names,
            parents,
            bind_translations,
            bind_rotations,
            bind_scales,
            inverse_bind_matrices,
        })
    }

    /// Convert back to a declarative `SkeletonSpec`.
    pub fn to_spec(&self) -> SkeletonSpec {
        let joints = (0..self.joint_count())
            .map(|i| JointSpec {
                name: self.names[i].clone(),
                parent: self.parents[i],
                translation: self.bind_translations[i].to_array(),
                rotation: [
                    self.bind_rotations[i].x,
                    self.bind_rotations[i].y,
                    self.bind_rotations[i].z,
                    self.bind_rotations[i].w,
                ],
                scale: self.bind_scales[i].to_array(),
                inverse_bind_matrix: Some(self.inverse_bind_matrices[i].to_cols_array()),
            })
            .collect();
        SkeletonSpec {
            name: self.name.clone(),
            joints,
        }
    }

    /// Number of joints.
    pub fn joint_count(&self) -> usize {
        self.parents.len()
    }

    /// Find joint index by name.
    pub fn joint_index(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n == name)
    }
}

/// Deterministic 16-joint procedural humanoid skeleton for demos, tests, and benchmarks.
pub fn procedural_humanoid() -> Skeleton {
    let joints = vec![
        ("root", -1, [0.0, 0.0, 0.0]),
        ("hips", 0, [0.0, 0.95, 0.0]),
        ("spine", 1, [0.0, 0.25, 0.0]),
        ("chest", 2, [0.0, 0.25, 0.0]),
        ("neck", 3, [0.0, 0.20, 0.0]),
        ("head", 4, [0.0, 0.15, 0.0]),
        ("left_shoulder", 3, [-0.18, 0.14, 0.0]),
        ("left_elbow", 6, [-0.28, 0.0, 0.0]),
        ("left_hand", 7, [-0.26, 0.0, 0.0]),
        ("right_shoulder", 3, [0.18, 0.14, 0.0]),
        ("right_elbow", 9, [0.28, 0.0, 0.0]),
        ("right_hand", 10, [0.26, 0.0, 0.0]),
        ("left_hip", 1, [-0.11, -0.05, 0.0]),
        ("left_knee", 12, [0.0, -0.44, 0.0]),
        ("right_hip", 1, [0.11, -0.05, 0.0]),
        ("right_knee", 14, [0.0, -0.44, 0.0]),
    ];

    let spec = SkeletonSpec {
        name: "humanoid_16".to_owned(),
        joints: joints
            .into_iter()
            .map(|(name, parent, translation)| JointSpec {
                name: name.to_owned(),
                parent,
                translation,
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
                inverse_bind_matrix: None,
            })
            .collect(),
    };
    // Safe fallback impossible for valid hardcoded spec.
    Skeleton::from_spec(&spec).unwrap_or_else(|_| Skeleton {
        name: "humanoid_16".to_owned(),
        names: vec!["root".to_owned()],
        parents: vec![-1],
        bind_translations: vec![Vec3::ZERO],
        bind_rotations: vec![Quat::IDENTITY],
        bind_scales: vec![Vec3::ONE],
        inverse_bind_matrices: vec![Mat4::IDENTITY],
    })
}

/// Deterministic N-joint procedural skeleton (e.g. 64 joints) for benchmarking SoA sampling & skinning.
pub fn procedural_chain(joint_count: usize) -> Skeleton {
    let count = joint_count.max(1);
    let mut joints = Vec::with_capacity(count);
    for i in 0..count {
        joints.push(JointSpec {
            name: format!("joint_{i:03}"),
            parent: if i == 0 { -1 } else { (i - 1) as i32 },
            translation: if i == 0 {
                [0.0, 0.0, 0.0]
            } else {
                [0.0, 0.15, 0.0]
            },
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            inverse_bind_matrix: None,
        });
    }
    let spec = SkeletonSpec {
        name: format!("chain_{count}"),
        joints,
    };
    Skeleton::from_spec(&spec).unwrap_or_else(|_| procedural_humanoid())
}
