// Visibility Buffer geometry pass (R32Uint) using Programmable Vertex Pulling (PVP).
// Works on 100% of Vulkan / Mesa Lavapipe devices without SHADER_PRIMITIVE_INDEX or 64-bit atomics.

struct GpuLight {
    pos_or_dir: vec4<f32>,
    color_intensity: vec4<f32>,
};

struct SceneUniforms {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_count: vec4<u32>,
    lights: array<GpuLight, 4>,
    csm_matrices: array<mat4x4<f32>, 3>,
    csm_splits: vec4<f32>,
    shadow_params: vec4<f32>,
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

struct GpuMeshMeta {
    index_count: u32,
    first_index: u32,
    base_vertex: i32,
    base_instance_offset: u32,
};

// Exact 48-byte layout matching Rust PbrVertex without vec3 16-byte storage padding.
struct RawVertex {
    px: f32, py: f32, pz: f32,
    nx: f32, ny: f32, nz: f32,
    u: f32,  v: f32,
    tx: f32, ty: f32, tz: f32, tw: f32,
};

@group(0) @binding(0) var<uniform> scene: SceneUniforms;
@group(0) @binding(1) var<storage, read> instances: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> visible_indices: array<u32>;
@group(0) @binding(3) var<storage, read> mesh_metas: array<GpuMeshMeta>;
@group(0) @binding(4) var<storage, read> mega_vertices: array<RawVertex>;
@group(0) @binding(5) var<storage, read> mega_indices: array<u32>;

struct VisVertOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) @interpolate(flat) vis_id: u32,
};

@vertex
fn vs_main(
    @builtin(vertex_index) v_idx: u32,
    @builtin(instance_index) slot: u32,
) -> VisVertOut {
    let inst_idx = visible_indices[slot];
    let inst = instances[inst_idx];
    let mesh = mesh_metas[inst.mesh_id];

    let local_idx = mega_indices[mesh.first_index + v_idx];
    let vert_index = u32(mesh.base_vertex + i32(local_idx));
    let v = mega_vertices[vert_index];

    let world_pos = inst.model * vec4<f32>(v.px, v.py, v.pz, 1.0);
    let tri_id = v_idx / 3u;
    // Pack: upper 14 bits = (inst_idx + 1), lower 18 bits = tri_id. 0u = sky/background.
    let vis_id = ((inst_idx + 1u) << 18u) | (tri_id & 0x3FFFFu);

    var out: VisVertOut;
    out.clip_pos = scene.view_proj * world_pos;
    out.vis_id = vis_id;
    return out;
}

@fragment
fn fs_main(in: VisVertOut) -> @location(0) u32 {
    return in.vis_id;
}
