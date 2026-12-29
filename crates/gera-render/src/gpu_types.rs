use bytemuck::{Pod, Zeroable};

/// Per-instance GPU record (`160` bytes, 16-byte aligned).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuInstance {
    pub model: [[f32; 4]; 4],
    pub normal_mat: [[f32; 4]; 4],
    /// World-space bounding sphere `[cx, cy, cz, radius]`.
    pub bounds_sphere: [f32; 4],
    pub material_id: u32,
    pub mesh_id: u32,
    pub flags: u32,
    pub entity_id: u32,
}

/// Per-material PBR parameters (`48` bytes, 16-byte aligned).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuMaterial {
    pub base_color: [f32; 4],
    /// `xyz` = emissive RGB, `w` = perceptual roughness in `[0.04, 1.0]`.
    pub emissive_roughness: [f32; 4],
    /// `x` = metallic, `y` = ambient occlusion, `z` = normal perturbation strength, `w` = flags.
    pub metallic_ao_normal_flags: [f32; 4],
}

/// Metadata per unique mesh stored in the mega-buffer (`16` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuMeshMeta {
    pub index_count: u32,
    pub first_index: u32,
    pub base_vertex: i32,
    /// Starting offset in `visible_indices` for this mesh's disjoint instance range.
    pub base_instance_offset: u32,
}

/// Exact WebGPU / Vulkan `DrawIndexedIndirectArgs` layout (`20` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct DrawIndexedIndirectArgs {
    pub index_count: u32,
    pub instance_count: u32,
    pub first_index: u32,
    pub base_vertex: i32,
    pub first_instance: u32,
}

/// Uniforms for the GPU compute frustum + Hi-Z culling pass (`208` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuCullUniforms {
    /// 6 normalized frustum planes `(nx, ny, nz, d)` where `dot(n, p) + d >= 0` is inside.
    pub frustum_planes: [[f32; 4]; 6],
    /// View-projection matrix for Hi-Z screen-space sphere projection.
    pub view_proj: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    /// `[instance_count, mesh_count, enable_frustum, enable_hiz]`.
    pub counts: [u32; 4],
    /// `[hiz_width, hiz_height, hiz_mip_count, hiz_valid]`.
    pub hiz_params: [f32; 4],
}

/// Directional or point light descriptor (`32` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuLight {
    /// `w == 0.0`: directional light direction; `w == 1.0`: point light world position.
    pub pos_or_dir: [f32; 4],
    /// `xyz` = linear RGB color, `w` = radiant intensity.
    pub color_intensity: [f32; 4],
}

/// Main PBR + CSM scene uniform buffer (`512` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuSceneUniforms {
    pub view_proj: [[f32; 4]; 4],
    pub view: [[f32; 4]; 4],
    pub camera_pos: [f32; 4],
    /// `[light_count, enable_shadows, csm_cascade_count, 0]`.
    pub light_count: [u32; 4],
    pub lights: [GpuLight; 4],
    pub csm_matrices: [[[f32; 4]; 4]; 3],
    pub csm_splits: [f32; 4],
    /// `[shadow_map_size, depth_bias, normal_bias, pcf_radius]`.
    pub shadow_params: [f32; 4],
}

/// Per-cascade shadow pass uniforms (`80` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuShadowPassUniforms {
    pub light_view_proj: [[f32; 4]; 4],
    pub cascade_info: [u32; 4],
}

/// Uniforms for Hi-Z mip reduction (`16` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuHizUniforms {
    pub src_size: [u32; 2],
    pub dst_size: [u32; 2],
}

/// Uniforms for the Visibility Buffer fullscreen resolve pass (`32` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GpuResolveParams {
    /// `[width, height, 1/width, 1/height]`.
    pub screen_size: [f32; 4],
    /// `rgb` = linear clear color, `w` = vis_mode (`0`=PBR+DDGI, `1`=MeshletID, `2`=TriID, `3`=DDGI-only).
    pub clear_color: [f32; 4],
}
