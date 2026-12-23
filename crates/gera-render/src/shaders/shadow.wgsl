struct ShadowPassUniforms {
    light_view_proj: mat4x4<f32>,
    cascade_info: vec4<u32>,
};

struct GpuInstance {
    model: mat4x4<f32>,
    normal_mat: mat4x4<f32>,
    bounds_sphere: vec4<f32>,
    material_id: u32,
    mesh_id: u32,
    flags: u32,
    entity_id: u32,
};

@group(0) @binding(0) var<uniform> shadow_u: ShadowPassUniforms;
@group(0) @binding(1) var<storage, read> instances: array<GpuInstance>;

struct ShadowVertIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
};

@vertex
fn vs_shadow(
    in: ShadowVertIn,
    @builtin(instance_index) inst_idx: u32,
) -> @builtin(position) vec4<f32> {
    let inst = instances[inst_idx];
    let world_pos = inst.model * vec4<f32>(in.position, 1.0);
    return shadow_u.light_view_proj * world_pos;
}
