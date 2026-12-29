//! Zero-unsafe glTF 2.0 Binary (`.glb`) importer for `skins` and `animations`.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::clip::{AnimClip, AnimClipSpec, JointChannelSpec, KeyframeQuatSpec, KeyframeVec3Spec};
use crate::error::AnimError;
use crate::skeleton::{JointSpec, Skeleton, SkeletonSpec};

const GLB_MAGIC: u32 = 0x4654_6C67;
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

#[derive(Debug, Deserialize)]
struct GltfRoot {
    #[serde(default)]
    nodes: Vec<GltfNode>,
    #[serde(default)]
    skins: Vec<GltfSkin>,
    #[serde(default)]
    animations: Vec<GltfAnimation>,
    #[serde(default)]
    accessors: Vec<GltfAccessor>,
    #[serde(default, rename = "bufferViews")]
    buffer_views: Vec<GltfBufferView>,
}

#[derive(Debug, Deserialize)]
struct GltfNode {
    name: Option<String>,
    #[serde(default)]
    children: Vec<usize>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scale: Option<[f32; 3]>,
}

#[derive(Debug, Deserialize)]
struct GltfSkin {
    name: Option<String>,
    joints: Vec<usize>,
    #[serde(rename = "inverseBindMatrices")]
    inverse_bind_matrices: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct GltfAnimation {
    name: Option<String>,
    #[serde(default)]
    channels: Vec<GltfAnimChannel>,
    #[serde(default)]
    samplers: Vec<GltfAnimSampler>,
}

#[derive(Debug, Deserialize)]
struct GltfAnimChannel {
    sampler: usize,
    target: GltfAnimTarget,
}

#[derive(Debug, Deserialize)]
struct GltfAnimTarget {
    node: Option<usize>,
    path: String,
}

#[derive(Debug, Deserialize)]
struct GltfAnimSampler {
    input: usize,
    output: usize,
}

#[derive(Debug, Deserialize)]
struct GltfAccessor {
    #[serde(rename = "bufferView")]
    buffer_view: Option<usize>,
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "componentType")]
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    accessor_type: String,
}

#[derive(Debug, Deserialize)]
struct GltfBufferView {
    #[serde(default, rename = "byteOffset")]
    byte_offset: usize,
    #[serde(rename = "byteLength")]
    byte_length: usize,
}

/// Imported skin skeleton and animation clips from a `.glb` file.
#[derive(Debug, Clone)]
pub struct GlbAnimBundle {
    pub skeleton: Skeleton,
    pub clips: Vec<AnimClip>,
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32, AnimError> {
    let slice = bytes
        .get(off..off + 4)
        .ok_or_else(|| AnimError::InvalidGlb("unexpected EOF reading u32".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_f32_accessor(
    root: &GltfRoot,
    bin: &[u8],
    accessor_idx: usize,
    expected_type: &str,
    components: usize,
) -> Result<Vec<f32>, AnimError> {
    let acc = root
        .accessors
        .get(accessor_idx)
        .ok_or_else(|| AnimError::InvalidGlb(format!("missing accessor {accessor_idx}")))?;
    if acc.component_type != 5126 || acc.accessor_type != expected_type {
        return Err(AnimError::InvalidGlb(format!(
            "accessor {accessor_idx} expected FLOAT/{expected_type}, got {}/{}",
            acc.component_type, acc.accessor_type
        )));
    }
    let bv_idx = acc
        .buffer_view
        .ok_or_else(|| AnimError::InvalidGlb(format!("accessor {accessor_idx} missing bufferView")))?;
    let bv = root
        .buffer_views
        .get(bv_idx)
        .ok_or_else(|| AnimError::InvalidGlb(format!("missing bufferView {bv_idx}")))?;
    let start = bv.byte_offset + acc.byte_offset;
    let total_floats = acc.count * components;
    let byte_len = total_floats * 4;
    if start + byte_len > bin.len() || acc.byte_offset + byte_len > bv.byte_length {
        return Err(AnimError::InvalidGlb("accessor slice out of bounds".to_owned()));
    }
    let mut out = Vec::with_capacity(total_floats);
    for i in 0..total_floats {
        let o = start + i * 4;
        out.push(f32::from_le_bytes([bin[o], bin[o + 1], bin[o + 2], bin[o + 3]]));
    }
    Ok(out)
}

/// Import the first glTF 2.0 `skin` and all `animations` targeting it from raw `.glb` bytes.
pub fn import_glb_anim(glb_bytes: &[u8], sample_rate_hz: u16) -> Result<GlbAnimBundle, AnimError> {
    if glb_bytes.len() < 20 {
        return Err(AnimError::InvalidGlb("GLB too small".to_owned()));
    }
    if read_u32_le(glb_bytes, 0)? != GLB_MAGIC {
        return Err(AnimError::InvalidGlb("invalid GLB magic".to_owned()));
    }
    let mut pos = 12usize;
    let mut json_chunk: Option<&[u8]> = None;
    let mut bin_chunk: &[u8] = &[];
    while pos + 8 <= glb_bytes.len() {
        let len = read_u32_le(glb_bytes, pos)? as usize;
        let kind = read_u32_le(glb_bytes, pos + 4)?;
        pos += 8;
        if pos + len > glb_bytes.len() {
            return Err(AnimError::InvalidGlb("chunk exceeds GLB length".to_owned()));
        }
        let data = &glb_bytes[pos..pos + len];
        if kind == CHUNK_JSON {
            json_chunk = Some(data);
        } else if kind == CHUNK_BIN {
            bin_chunk = data;
        }
        pos += len;
    }
    let json_bytes = json_chunk.ok_or_else(|| AnimError::InvalidGlb("missing JSON chunk".to_owned()))?;
    let root: GltfRoot = serde_json::from_slice(json_bytes)
        .map_err(|e| AnimError::InvalidGlb(format!("invalid glTF JSON: {e}")))?;

    let skin = root
        .skins
        .first()
        .ok_or_else(|| AnimError::InvalidGlb("GLB contains no skins".to_owned()))?;

    // Map node_index -> parent_node_index
    let mut node_parent: BTreeMap<usize, usize> = BTreeMap::new();
    for (p_idx, node) in root.nodes.iter().enumerate() {
        for &c_idx in &node.children {
            node_parent.insert(c_idx, p_idx);
        }
    }

    // Build node_index -> joint_index map in topological order (skin.joints assumed parent-before-child)
    let mut node_to_joint: BTreeMap<usize, usize> = BTreeMap::new();
    for (j_idx, &node_idx) in skin.joints.iter().enumerate() {
        node_to_joint.insert(node_idx, j_idx);
    }

    let ibms_flat = if let Some(ibm_acc) = skin.inverse_bind_matrices {
        Some(read_f32_accessor(&root, bin_chunk, ibm_acc, "MAT4", 16)?)
    } else {
        None
    };

    let mut joint_specs = Vec::with_capacity(skin.joints.len());
    for (j_idx, &node_idx) in skin.joints.iter().enumerate() {
        let node = root
            .nodes
            .get(node_idx)
            .ok_or_else(|| AnimError::InvalidGlb(format!("skin joint node {node_idx} missing")))?;
        let parent = node_parent
            .get(&node_idx)
            .and_then(|pn| node_to_joint.get(pn))
            .map_or(-1, |&pj| pj as i32);
        let ibm = ibms_flat.as_ref().and_then(|flat| {
            let base = j_idx * 16;
            if base + 16 <= flat.len() {
                let mut m = [0.0f32; 16];
                m.copy_from_slice(&flat[base..base + 16]);
                Some(m)
            } else {
                None
            }
        });
        joint_specs.push(JointSpec {
            name: node
                .name
                .clone()
                .unwrap_or_else(|| format!("joint_{j_idx}")),
            parent,
            translation: node.translation.unwrap_or([0.0, 0.0, 0.0]),
            rotation: node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]),
            scale: node.scale.unwrap_or([1.0, 1.0, 1.0]),
            inverse_bind_matrix: ibm,
        });
    }

    let skeleton = Skeleton::from_spec(&SkeletonSpec {
        name: skin.name.clone().unwrap_or_else(|| "glb_skin".to_owned()),
        joints: joint_specs,
    })?;

    let mut clips = Vec::with_capacity(root.animations.len());
    for (a_idx, anim) in root.animations.iter().enumerate() {
        let mut by_joint: BTreeMap<u32, JointChannelSpec> = BTreeMap::new();
        let mut max_tick = 0u32;

        for ch in &anim.channels {
            let Some(target_node) = ch.target.node else {
                continue;
            };
            let Some(&joint_idx) = node_to_joint.get(&target_node) else {
                continue;
            };
            let sampler = anim
                .samplers
                .get(ch.sampler)
                .ok_or_else(|| AnimError::InvalidGlb("missing animation sampler".to_owned()))?;
            let times = read_f32_accessor(&root, bin_chunk, sampler.input, "SCALAR", 1)?;
            let entry = by_joint
                .entry(joint_idx as u32)
                .or_insert_with(|| JointChannelSpec {
                    joint: joint_idx as u32,
                    translations: Vec::new(),
                    rotations: Vec::new(),
                    scales: Vec::new(),
                });

            match ch.target.path.as_str() {
                "translation" => {
                    let vals = read_f32_accessor(&root, bin_chunk, sampler.output, "VEC3", 3)?;
                    for (i, &t_s) in times.iter().enumerate() {
                        let tick = (t_s.max(0.0) * f32::from(sample_rate_hz)).round() as u32;
                        max_tick = max_tick.max(tick);
                        entry.translations.push(KeyframeVec3Spec {
                            tick,
                            value: [vals[i * 3], vals[i * 3 + 1], vals[i * 3 + 2]],
                        });
                    }
                }
                "rotation" => {
                    let vals = read_f32_accessor(&root, bin_chunk, sampler.output, "VEC4", 4)?;
                    for (i, &t_s) in times.iter().enumerate() {
                        let tick = (t_s.max(0.0) * f32::from(sample_rate_hz)).round() as u32;
                        max_tick = max_tick.max(tick);
                        entry.rotations.push(KeyframeQuatSpec {
                            tick,
                            value: [vals[i * 4], vals[i * 4 + 1], vals[i * 4 + 2], vals[i * 4 + 3]],
                        });
                    }
                }
                "scale" => {
                    let vals = read_f32_accessor(&root, bin_chunk, sampler.output, "VEC3", 3)?;
                    for (i, &t_s) in times.iter().enumerate() {
                        let tick = (t_s.max(0.0) * f32::from(sample_rate_hz)).round() as u32;
                        max_tick = max_tick.max(tick);
                        entry.scales.push(KeyframeVec3Spec {
                            tick,
                            value: [vals[i * 3], vals[i * 3 + 1], vals[i * 3 + 2]],
                        });
                    }
                }
                _ => {}
            }
        }

        let clip_spec = AnimClipSpec {
            name: anim
                .name
                .clone()
                .unwrap_or_else(|| format!("clip_{a_idx}")),
            duration_ticks: max_tick.max(1),
            sample_rate_hz,
            looping: true,
            channels: by_joint.into_values().collect(),
        };
        clips.push(AnimClip::from_spec(&clip_spec)?);
    }

    Ok(GlbAnimBundle { skeleton, clips })
}
