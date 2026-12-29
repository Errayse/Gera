// Gera Phase 11 — GPU Compute Linear Blend Skinning (LBS) shader.

struct SkinnedVertex {
    position: vec4<f32>,
    normal: vec4<f32>,
    joints: vec4<u32>,
    weights: vec4<f32>,
}

struct OutputVertex {
    position: vec4<f32>,
    normal: vec4<f32>,
}

struct SkinParams {
    vertex_count: u32,
    joint_count: u32,
    _pad0: u32,
    _pad1: u32,
}

@group(0) @binding(0) var<uniform> params: SkinParams;
@group(0) @binding(1) var<storage, read> src_vertices: array<SkinnedVertex>;
@group(0) @binding(2) var<storage, read> joint_matrices: array<mat4x4<f32>>;
@group(0) @binding(3) var<storage, read_write> dst_vertices: array<OutputVertex>;

@compute @workgroup_size(64)
fn cs_skin(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= params.vertex_count) {
        return;
    }

    let v = src_vertices[idx];
    let p = vec4<f32>(v.position.xyz, 1.0);
    let n = vec4<f32>(v.normal.xyz, 0.0);

    var skinned_p = vec4<f32>(0.0, 0.0, 0.0, 0.0);
    var skinned_n = vec4<f32>(0.0, 0.0, 0.0, 0.0);

    let max_j = max(params.joint_count, 1u) - 1u;

    let j0 = min(v.joints.x, max_j);
    let j1 = min(v.joints.y, max_j);
    let j2 = min(v.joints.z, max_j);
    let j3 = min(v.joints.w, max_j);

    if (v.weights.x > 0.0) {
        let m = joint_matrices[j0];
        skinned_p += (m * p) * v.weights.x;
        skinned_n += (m * n) * v.weights.x;
    }
    if (v.weights.y > 0.0) {
        let m = joint_matrices[j1];
        skinned_p += (m * p) * v.weights.y;
        skinned_n += (m * n) * v.weights.y;
    }
    if (v.weights.z > 0.0) {
        let m = joint_matrices[j2];
        skinned_p += (m * p) * v.weights.z;
        skinned_n += (m * n) * v.weights.z;
    }
    if (v.weights.w > 0.0) {
        let m = joint_matrices[j3];
        skinned_p += (m * p) * v.weights.w;
        skinned_n += (m * n) * v.weights.w;
    }

    let n_len = length(skinned_n.xyz);
    let final_n = select(vec3<f32>(0.0, 1.0, 0.0), skinned_n.xyz / n_len, n_len > 1e-8);

    dst_vertices[idx] = OutputVertex(
        vec4<f32>(skinned_p.xyz, 1.0),
        vec4<f32>(final_n, 0.0),
    );
}
