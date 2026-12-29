//! Zero-copy POD baking and loading of skeletons (`GSK1`) and quantized animation clips (`GAC1`) in `.gpk` v1 archives.

use bytemuck::{Pod, Zeroable};
use gera_assets::{AssetKind, GpkArchive, GpkBuilder};
use gera_math::{Mat4, Quat, Vec3};

use crate::clip::{AnimClip, JointChannel};
use crate::error::AnimError;
use crate::quantize::{PackedQuat, PackedVec3, Vec3Range};
use crate::skeleton::Skeleton;

/// Magic for baked skeleton POD section.
pub const GSK_MAGIC: [u8; 4] = *b"GSK1";
/// Magic for baked animation clip POD section.
pub const GAC_MAGIC: [u8; 4] = *b"GAC1";

/// Fixed 32-byte POD header for a baked skeleton section.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable)]
pub struct GpkSkeletonHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub joint_count: u32,
    pub name_len: u32,
    pub joints_offset: u32,
    pub names_offset: u32,
    pub names_bytes: u32,
    pub reserved: u32,
}

/// Fixed 112-byte POD record for one skeleton joint.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GpkJointPod {
    pub parent: i32,
    pub name_offset: u32,
    pub name_len: u32,
    pub _pad: u32,
    pub bind_translation: [f32; 3],
    pub _pad_t: f32,
    pub bind_rotation: [f32; 4],
    pub bind_scale: [f32; 3],
    pub _pad_s: f32,
    pub inverse_bind_matrix: [f32; 16],
}

/// Fixed 48-byte POD header for a baked quantized animation clip section.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Pod, Zeroable)]
pub struct GpkClipHeader {
    pub magic: [u8; 4],
    pub version: u32,
    pub duration_ticks: u32,
    pub sample_rate_hz: u16,
    pub flags: u16, // bit 0 = looping
    pub channel_count: u32,
    pub name_len: u32,
    pub channels_offset: u32,
    pub t_ticks_offset: u32,
    pub t_values_offset: u32,
    pub r_ticks_offset: u32,
    pub r_values_offset: u32,
    pub s_ticks_offset: u32,
    pub s_values_offset: u32,
    pub total_t_keys: u32,
    pub total_r_keys: u32,
    pub total_s_keys: u32,
    pub _pad: u32,
    pub _pad2: u32,
}

/// Fixed 96-byte POD descriptor for one quantized joint channel.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GpkChannelPod {
    pub joint: u32,
    pub t_start: u32,
    pub t_count: u32,
    pub r_start: u32,
    pub r_count: u32,
    pub s_start: u32,
    pub s_count: u32,
    pub _pad: u32,
    pub t_range: Vec3Range,
    pub s_range: Vec3Range,
}

const _: () = assert!(std::mem::size_of::<GpkSkeletonHeader>() == 32);
const _: () = assert!(std::mem::size_of::<GpkJointPod>() == 128);
const _: () = assert!(std::mem::size_of::<GpkClipHeader>() == 72);
const _: () = assert!(std::mem::size_of::<GpkChannelPod>() == 96);

fn pad_to(buf: &mut Vec<u8>, align: usize) {
    let rem = buf.len() % align;
    if rem != 0 {
        buf.resize(buf.len() + (align - rem), 0);
    }
}

/// Bake a `Skeleton` into a deterministic 16-byte-aligned POD byte buffer.
pub fn bake_skeleton_pod(skeleton: &Skeleton) -> Vec<u8> {
    let n = skeleton.joint_count();
    let mut name_blob = Vec::new();
    let skel_name_bytes = skeleton.name.as_bytes();
    name_blob.extend_from_slice(skel_name_bytes);

    let mut joint_pods = Vec::with_capacity(n);
    for i in 0..n {
        let jn = skeleton.names[i].as_bytes();
        let name_offset = name_blob.len() as u32;
        name_blob.extend_from_slice(jn);
        joint_pods.push(GpkJointPod {
            parent: skeleton.parents[i],
            name_offset,
            name_len: jn.len() as u32,
            _pad: 0,
            bind_translation: skeleton.bind_translations[i].to_array(),
            _pad_t: 0.0,
            bind_rotation: [
                skeleton.bind_rotations[i].x,
                skeleton.bind_rotations[i].y,
                skeleton.bind_rotations[i].z,
                skeleton.bind_rotations[i].w,
            ],
            bind_scale: skeleton.bind_scales[i].to_array(),
            _pad_s: 0.0,
            inverse_bind_matrix: skeleton.inverse_bind_matrices[i].to_cols_array(),
        });
    }

    let joints_offset = std::mem::size_of::<GpkSkeletonHeader>() as u32;
    let joints_bytes = (n * std::mem::size_of::<GpkJointPod>()) as u32;
    let names_offset = joints_offset + joints_bytes;

    let header = GpkSkeletonHeader {
        magic: GSK_MAGIC,
        version: 1,
        joint_count: n as u32,
        name_len: skel_name_bytes.len() as u32,
        joints_offset,
        names_offset,
        names_bytes: name_blob.len() as u32,
        reserved: 0,
    };

    let mut out = Vec::with_capacity((names_offset as usize) + name_blob.len() + 16);
    out.extend_from_slice(bytemuck::bytes_of(&header));
    out.extend_from_slice(bytemuck::cast_slice(&joint_pods));
    out.extend_from_slice(&name_blob);
    pad_to(&mut out, 16);
    out
}

/// Load a `Skeleton` from a baked `GSK1` POD buffer.
pub fn load_skeleton_pod(bytes: &[u8]) -> Result<Skeleton, AnimError> {
    let hdr_size = std::mem::size_of::<GpkSkeletonHeader>();
    if bytes.len() < hdr_size {
        return Err(AnimError::InvalidPod("skeleton buffer too small".to_owned()));
    }
    let header: GpkSkeletonHeader = *bytemuck::try_from_bytes(&bytes[..hdr_size])
        .map_err(|e| AnimError::InvalidPod(format!("skeleton header cast: {e}")))?;
    if header.magic != GSK_MAGIC || header.version != 1 {
        return Err(AnimError::InvalidPod("bad GSK1 magic or version".to_owned()));
    }
    let n = header.joint_count as usize;
    let j_start = header.joints_offset as usize;
    let j_end = j_start + n * std::mem::size_of::<GpkJointPod>();
    let n_start = header.names_offset as usize;
    let n_end = n_start + header.names_bytes as usize;
    if j_end > bytes.len() || n_end > bytes.len() {
        return Err(AnimError::InvalidPod("skeleton section out of bounds".to_owned()));
    }

    let joint_pods: &[GpkJointPod] = bytemuck::try_cast_slice(&bytes[j_start..j_end])
        .map_err(|e| AnimError::InvalidPod(format!("joint POD cast: {e}")))?;
    let name_blob = &bytes[n_start..n_end];
    let skel_name_len = header.name_len as usize;
    if skel_name_len > name_blob.len() {
        return Err(AnimError::InvalidPod("skeleton name out of bounds".to_owned()));
    }
    let name = String::from_utf8(name_blob[..skel_name_len].to_vec())
        .map_err(|e| AnimError::InvalidPod(format!("invalid UTF-8 skeleton name: {e}")))?;

    let mut names = Vec::with_capacity(n);
    let mut parents = Vec::with_capacity(n);
    let mut bind_translations = Vec::with_capacity(n);
    let mut bind_rotations = Vec::with_capacity(n);
    let mut bind_scales = Vec::with_capacity(n);
    let mut inverse_bind_matrices = Vec::with_capacity(n);

    for jp in joint_pods {
        let off = jp.name_offset as usize;
        let len = jp.name_len as usize;
        if off + len > name_blob.len() {
            return Err(AnimError::InvalidPod("joint name out of bounds".to_owned()));
        }
        let jname = String::from_utf8(name_blob[off..off + len].to_vec())
            .map_err(|e| AnimError::InvalidPod(format!("invalid UTF-8 joint name: {e}")))?;
        names.push(jname);
        parents.push(jp.parent);
        bind_translations.push(Vec3::from_array(jp.bind_translation));
        bind_rotations.push(Quat::from_xyzw(
            jp.bind_rotation[0],
            jp.bind_rotation[1],
            jp.bind_rotation[2],
            jp.bind_rotation[3],
        ));
        bind_scales.push(Vec3::from_array(jp.bind_scale));
        inverse_bind_matrices.push(Mat4::from_cols_array(&jp.inverse_bind_matrix));
    }

    Ok(Skeleton {
        name,
        names,
        parents,
        bind_translations,
        bind_rotations,
        bind_scales,
        inverse_bind_matrices,
    })
}

/// Bake a quantized `AnimClip` into a deterministic POD byte buffer.
pub fn bake_clip_pod(clip: &AnimClip) -> Vec<u8> {
    let mut channels_pod = Vec::with_capacity(clip.channels.len());
    let mut t_ticks: Vec<u32> = Vec::new();
    let mut t_values: Vec<PackedVec3> = Vec::new();
    let mut r_ticks: Vec<u32> = Vec::new();
    let mut r_values: Vec<PackedQuat> = Vec::new();
    let mut s_ticks: Vec<u32> = Vec::new();
    let mut s_values: Vec<PackedVec3> = Vec::new();

    for ch in &clip.channels {
        channels_pod.push(GpkChannelPod {
            joint: ch.joint,
            t_start: t_ticks.len() as u32,
            t_count: ch.t_ticks.len() as u32,
            r_start: r_ticks.len() as u32,
            r_count: ch.r_ticks.len() as u32,
            s_start: s_ticks.len() as u32,
            s_count: ch.s_ticks.len() as u32,
            _pad: 0,
            t_range: ch.t_range,
            s_range: ch.s_range,
        });
        t_ticks.extend_from_slice(&ch.t_ticks);
        t_values.extend_from_slice(&ch.t_values);
        r_ticks.extend_from_slice(&ch.r_ticks);
        r_values.extend_from_slice(&ch.r_values);
        s_ticks.extend_from_slice(&ch.s_ticks);
        s_values.extend_from_slice(&ch.s_values);
    }

    let name_bytes = clip.name.as_bytes();
    let mut out = vec![0u8; std::mem::size_of::<GpkClipHeader>()];
    out.extend_from_slice(name_bytes);
    pad_to(&mut out, 8);
    let channels_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&channels_pod));
    pad_to(&mut out, 8);

    let t_ticks_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&t_ticks));
    pad_to(&mut out, 8);

    let t_values_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&t_values));
    pad_to(&mut out, 8);

    let r_ticks_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&r_ticks));
    pad_to(&mut out, 8);

    let r_values_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&r_values));
    pad_to(&mut out, 8);

    let s_ticks_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&s_ticks));
    pad_to(&mut out, 8);

    let s_values_offset = out.len() as u32;
    out.extend_from_slice(bytemuck::cast_slice(&s_values));
    pad_to(&mut out, 16);

    let header = GpkClipHeader {
        magic: GAC_MAGIC,
        version: 1,
        duration_ticks: clip.duration_ticks,
        sample_rate_hz: clip.sample_rate_hz,
        flags: u16::from(clip.looping),
        channel_count: clip.channels.len() as u32,
        name_len: name_bytes.len() as u32,
        channels_offset,
        t_ticks_offset,
        t_values_offset,
        r_ticks_offset,
        r_values_offset,
        s_ticks_offset,
        s_values_offset,
        total_t_keys: t_ticks.len() as u32,
        total_r_keys: r_ticks.len() as u32,
        total_s_keys: s_ticks.len() as u32,
        _pad: 0,
        _pad2: 0,
    };
    out[..std::mem::size_of::<GpkClipHeader>()].copy_from_slice(bytemuck::bytes_of(&header));
    out
}

fn slice_pod<'a, T: Pod>(bytes: &'a [u8], offset: u32, count: u32, what: &str) -> Result<&'a [T], AnimError> {
    let start = offset as usize;
    let end = start + (count as usize) * std::mem::size_of::<T>();
    if end > bytes.len() {
        return Err(AnimError::InvalidPod(format!("{what} out of bounds")));
    }
    bytemuck::try_cast_slice(&bytes[start..end])
        .map_err(|e| AnimError::InvalidPod(format!("{what} cast: {e}")))
}

/// Load a quantized `AnimClip` from a baked `GAC1` POD buffer.
pub fn load_clip_pod(bytes: &[u8]) -> Result<AnimClip, AnimError> {
    let hdr_size = std::mem::size_of::<GpkClipHeader>();
    if bytes.len() < hdr_size {
        return Err(AnimError::InvalidPod("clip buffer too small".to_owned()));
    }
    let header: GpkClipHeader = *bytemuck::try_from_bytes(&bytes[..hdr_size])
        .map_err(|e| AnimError::InvalidPod(format!("clip header cast: {e}")))?;
    if header.magic != GAC_MAGIC || header.version != 1 {
        return Err(AnimError::InvalidPod("bad GAC1 magic or version".to_owned()));
    }
    let name_end = hdr_size + header.name_len as usize;
    if name_end > bytes.len() {
        return Err(AnimError::InvalidPod("clip name out of bounds".to_owned()));
    }
    let name = String::from_utf8(bytes[hdr_size..name_end].to_vec())
        .map_err(|e| AnimError::InvalidPod(format!("invalid UTF-8 clip name: {e}")))?;

    let channels_pod: &[GpkChannelPod] = slice_pod(bytes, header.channels_offset, header.channel_count, "channels")?;
    let t_ticks: &[u32] = slice_pod(bytes, header.t_ticks_offset, header.total_t_keys, "t_ticks")?;
    let t_values: &[PackedVec3] = slice_pod(bytes, header.t_values_offset, header.total_t_keys, "t_values")?;
    let r_ticks: &[u32] = slice_pod(bytes, header.r_ticks_offset, header.total_r_keys, "r_ticks")?;
    let r_values: &[PackedQuat] = slice_pod(bytes, header.r_values_offset, header.total_r_keys, "r_values")?;
    let s_ticks: &[u32] = slice_pod(bytes, header.s_ticks_offset, header.total_s_keys, "s_ticks")?;
    let s_values: &[PackedVec3] = slice_pod(bytes, header.s_values_offset, header.total_s_keys, "s_values")?;

    let mut channels = Vec::with_capacity(channels_pod.len());
    for cp in channels_pod {
        let ts = cp.t_start as usize;
        let te = ts + cp.t_count as usize;
        let rs = cp.r_start as usize;
        let re = rs + cp.r_count as usize;
        let ss = cp.s_start as usize;
        let se = ss + cp.s_count as usize;
        if te > t_ticks.len() || re > r_ticks.len() || se > s_ticks.len() {
            return Err(AnimError::InvalidPod("channel key range out of bounds".to_owned()));
        }
        channels.push(JointChannel {
            joint: cp.joint,
            t_range: cp.t_range,
            t_ticks: t_ticks[ts..te].to_vec(),
            t_values: t_values[ts..te].to_vec(),
            r_ticks: r_ticks[rs..re].to_vec(),
            r_values: r_values[rs..re].to_vec(),
            s_range: cp.s_range,
            s_ticks: s_ticks[ss..se].to_vec(),
            s_values: s_values[ss..se].to_vec(),
        });
    }

    Ok(AnimClip {
        name,
        duration_ticks: header.duration_ticks,
        sample_rate_hz: header.sample_rate_hz,
        looping: (header.flags & 1) != 0,
        channels,
    })
}

/// Pack a skeleton and one or more animation clips into a deterministic `.gpk` v1 archive.
pub fn pack_anim_gpk(skeleton: &Skeleton, clips: &[&AnimClip]) -> Result<Vec<u8>, AnimError> {
    let mut builder = GpkBuilder::new();
    let skel_asset = format!("skeleton/{}", skeleton.name);
    builder.add_raw(
        skel_asset.clone(),
        AssetKind::Skeleton,
        bake_skeleton_pod(skeleton),
        Some("gera-anim".to_owned()),
    )?;
    for clip in clips {
        let clip_asset = format!("anim/{}", clip.name);
        builder.add_raw(
            clip_asset.clone(),
            AssetKind::AnimClip,
            bake_clip_pod(clip),
            Some("gera-anim".to_owned()),
        )?;
        builder.add_dependency(&clip_asset, &skel_asset, "targets_skeleton");
    }
    Ok(builder.build()?)
}

/// Load a baked `Skeleton` from a `.gpk` archive by asset name.
pub fn load_skeleton_from_archive(archive: &GpkArchive, name: &str) -> Result<Skeleton, AnimError> {
    if archive.kind_of(name) != Some(AssetKind::Skeleton) {
        return Err(AnimError::InvalidPod(format!(
            "asset '{name}' is missing or not AssetKind::Skeleton"
        )));
    }
    let bytes = archive
        .raw(name)
        .ok_or_else(|| AnimError::InvalidPod(format!("missing raw bytes for '{name}'")))?;
    load_skeleton_pod(bytes)
}

/// Load a baked `AnimClip` from a `.gpk` archive by asset name.
pub fn load_clip_from_archive(archive: &GpkArchive, name: &str) -> Result<AnimClip, AnimError> {
    if archive.kind_of(name) != Some(AssetKind::AnimClip) {
        return Err(AnimError::InvalidPod(format!(
            "asset '{name}' is missing or not AssetKind::AnimClip"
        )));
    }
    let bytes = archive
        .raw(name)
        .ok_or_else(|| AnimError::InvalidPod(format!("missing raw bytes for '{name}'")))?;
    load_clip_pod(bytes)
}
