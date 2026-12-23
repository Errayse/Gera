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

struct DrawIndexedIndirectArgs {
    index_count: u32,
    instance_count: atomic<u32>,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};

struct CullUniforms {
    frustum_planes: array<vec4<f32>, 6>,
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    counts: vec4<u32>,
    hiz_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> cull: CullUniforms;
@group(0) @binding(1) var<storage, read> instances: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> mesh_meta: array<GpuMeshMeta>;
@group(0) @binding(3) var<storage, read_write> draw_args: array<DrawIndexedIndirectArgs>;
@group(0) @binding(4) var<storage, read_write> visible_indices: array<u32>;
@group(0) @binding(5) var hiz_tex: texture_2d<f32>;

fn is_in_frustum(center: vec3<f32>, radius: f32) -> bool {
    for (var i = 0u; i < 6u; i = i + 1u) {
        let p = cull.frustum_planes[i];
        let dist = dot(p.xyz, center) + p.w;
        if (dist < -radius) {
            return false;
        }
    }
    return true;
}

fn is_occluded_by_hiz(center: vec3<f32>, radius: f32) -> bool {
    if (cull.counts.w == 0u || cull.hiz_params.w < 0.5) {
        return false;
    }
    // If camera is inside or very close to the bounding sphere, never occlude.
    let to_cam = cull.camera_pos.xyz - center;
    let cam_dist = length(to_cam);
    if (cam_dist <= radius * 1.15) {
        return false;
    }

    // Closest point on sphere towards camera for conservative minimum depth.
    let closest_world = center + (to_cam / cam_dist) * radius;
    let clip_closest = cull.view_proj * vec4<f32>(closest_world, 1.0);
    if (clip_closest.w <= 0.001) {
        return false;
    }
    let sphere_min_z = clip_closest.z / clip_closest.w;
    if (sphere_min_z <= 0.0 || sphere_min_z >= 1.0) {
        return false;
    }

    let clip_center = cull.view_proj * vec4<f32>(center, 1.0);
    if (clip_center.w <= 0.001) {
        return false;
    }
    let ndc = clip_center.xy / clip_center.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
        return false;
    }

    let hiz_w = cull.hiz_params.x;
    let hiz_h = cull.hiz_params.y;
    let max_mip = max(i32(cull.hiz_params.z) - 1, 0);

    // Estimate projected diameter in Hi-Z mip 0 pixels.
    let proj_r = (radius / max(clip_center.w, 0.1)) * max(hiz_w, hiz_h);
    let mip_f = clamp(ceil(log2(max(proj_r * 2.0, 1.0))), 0.0, f32(max_mip));
    let mip = i32(mip_f);

    let mip_w = max(i32(hiz_w) >> u32(mip), 1);
    let mip_h = max(i32(hiz_h) >> u32(mip), 1);
    let tx = clamp(i32(uv.x * f32(mip_w)), 0, mip_w - 1);
    let ty = clamp(i32(uv.y * f32(mip_h)), 0, mip_h - 1);

    let hiz_depth = textureLoad(hiz_tex, vec2<i32>(tx, ty), mip).x;
    return sphere_min_z > hiz_depth + 0.002;
}

@compute @workgroup_size(64, 1, 1)
fn cs_cull(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= cull.counts.x) {
        return;
    }

    let inst = instances[idx];
    let mesh_id = inst.mesh_id;
    if (mesh_id >= cull.counts.y) {
        return;
    }

    var visible = true;
    if (cull.counts.z != 0u) {
        visible = is_in_frustum(inst.bounds_sphere.xyz, inst.bounds_sphere.w);
    }
    if (visible && is_occluded_by_hiz(inst.bounds_sphere.xyz, inst.bounds_sphere.w)) {
        visible = false;
    }

    if (visible) {
        let slot = atomicAdd(&draw_args[mesh_id].instance_count, 1u);
        let base_offset = mesh_meta[mesh_id].base_instance_offset;
        visible_indices[base_offset + slot] = idx;
    }
}
