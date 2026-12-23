const PI: f32 = 3.14159265359;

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

struct GpuMaterial {
    base_color: vec4<f32>,
    emissive_roughness: vec4<f32>,
    metallic_ao_normal_flags: vec4<f32>,
};

@group(0) @binding(0) var<uniform> scene: SceneUniforms;
@group(0) @binding(1) var<storage, read> instances: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(3) var<storage, read> visible_indices: array<u32>;
@group(0) @binding(4) var shadow_map: texture_depth_2d_array;
@group(0) @binding(5) var shadow_sampler: sampler_comparison;

struct VertIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
};

struct VertOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) world_tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) view_depth: f32,
    @location(5) @interpolate(flat) material_id: u32,
};

@vertex
fn vs_main(
    in: VertIn,
    @builtin(instance_index) slot: u32,
) -> VertOut {
    let inst_idx = visible_indices[slot];
    let inst = instances[inst_idx];

    let world_pos = inst.model * vec4<f32>(in.position, 1.0);
    let view_pos = scene.view * world_pos;
    let world_normal = normalize((inst.normal_mat * vec4<f32>(in.normal, 0.0)).xyz);
    let world_t = normalize((inst.normal_mat * vec4<f32>(in.tangent.xyz, 0.0)).xyz);

    var out: VertOut;
    out.clip_pos = scene.view_proj * world_pos;
    out.world_pos = world_pos.xyz;
    out.world_normal = world_normal;
    out.world_tangent = vec4<f32>(world_t, in.tangent.w);
    out.uv = in.uv;
    out.view_depth = -view_pos.z;
    out.material_id = inst.material_id;
    return out;
}

fn distribution_ggx(n_dot_h: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * denom * denom, 1e-5);
}

fn geometry_schlick_ggx(n_dot_v: f32, roughness: f32) -> f32 {
    let r = roughness + 1.0;
    let k = (r * r) / 8.0;
    return n_dot_v / max(n_dot_v * (1.0 - k) + k, 1e-5);
}

fn geometry_smith(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    return geometry_schlick_ggx(n_dot_v, roughness) * geometry_schlick_ggx(n_dot_l, roughness);
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    let m = clamp(1.0 - cos_theta, 0.0, 1.0);
    let m2 = m * m;
    return f0 + (vec3<f32>(1.0) - f0) * (m2 * m2 * m);
}

fn sample_csm_shadow(world_pos: vec3<f32>, world_normal: vec3<f32>, view_depth: f32) -> f32 {
    if (scene.light_count.y == 0u || scene.light_count.z == 0u) {
        return 1.0;
    }

    let cascade_count = min(scene.light_count.z, 3u);
    var cascade_idx: i32 = i32(cascade_count) - 1;
    if (view_depth <= scene.csm_splits.x) {
        cascade_idx = 0;
    } else if (cascade_count > 1u && view_depth <= scene.csm_splits.y) {
        cascade_idx = 1;
    } else if (cascade_count > 2u && view_depth <= scene.csm_splits.z) {
        cascade_idx = 2;
    }

    let normal_bias = scene.shadow_params.z * (1.0 + f32(cascade_idx) * 0.5);
    let biased_pos = world_pos + world_normal * normal_bias;

    var light_clip = scene.csm_matrices[0] * vec4<f32>(biased_pos, 1.0);
    if (cascade_idx == 1) {
        light_clip = scene.csm_matrices[1] * vec4<f32>(biased_pos, 1.0);
    } else if (cascade_idx == 2) {
        light_clip = scene.csm_matrices[2] * vec4<f32>(biased_pos, 1.0);
    }

    let ndc = light_clip.xyz / max(light_clip.w, 1e-5);
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let depth = ndc.z - scene.shadow_params.y;

    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || depth <= 0.0 || depth >= 1.0) {
        return 1.0;
    }

    let texel = scene.shadow_params.w / max(scene.shadow_params.x, 1.0);
    var visibility = 0.0;
    for (var oy = -1; oy <= 1; oy = oy + 1) {
        for (var ox = -1; ox <= 1; ox = ox + 1) {
            let offset = vec2<f32>(f32(ox), f32(oy)) * texel;
            visibility = visibility + textureSampleCompareLevel(
                shadow_map,
                shadow_sampler,
                uv + offset,
                cascade_idx,
                depth,
            );
        }
    }
    return visibility / 9.0;
}

fn aces_film(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VertOut) -> @location(0) vec4<f32> {
    let mat = materials[in.material_id];
    let albedo = mat.base_color.rgb;
    let roughness = clamp(mat.emissive_roughness.w, 0.04, 1.0);
    let metallic = clamp(mat.metallic_ao_normal_flags.x, 0.0, 1.0);
    let ao = clamp(mat.metallic_ao_normal_flags.y, 0.0, 1.0);
    let normal_strength = mat.metallic_ao_normal_flags.z;

    let base_n = normalize(in.world_normal);
    let t = normalize(in.world_tangent.xyz - base_n * dot(in.world_tangent.xyz, base_n));
    let b = cross(base_n, t) * in.world_tangent.w;

    var n = base_n;
    if (normal_strength > 0.001) {
        let wave_u = sin(in.uv.x * 24.0) * 0.08 * normal_strength;
        let wave_v = cos(in.uv.y * 24.0) * 0.08 * normal_strength;
        n = normalize(base_n + t * wave_u + b * wave_v);
    }

    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let n_dot_v = max(dot(n, v), 1e-4);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);

    let shadow_vis = sample_csm_shadow(in.world_pos, base_n, in.view_depth);

    var lo = vec3<f32>(0.0);
    let count = min(scene.light_count.x, 4u);
    for (var i = 0u; i < count; i = i + 1u) {
        let light = scene.lights[i];
        var l: vec3<f32>;
        var atten: f32 = 1.0;
        var shadow_factor: f32 = 1.0;

        if (light.pos_or_dir.w < 0.5) {
            l = normalize(-light.pos_or_dir.xyz);
            if (i == 0u) {
                shadow_factor = shadow_vis;
            }
        } else {
            let to_light = light.pos_or_dir.xyz - in.world_pos;
            let dist = max(length(to_light), 0.1);
            l = to_light / dist;
            atten = 1.0 / (1.0 + 0.09 * dist + 0.032 * dist * dist);
        }

        let n_dot_l = max(dot(n, l), 0.0);
        if (n_dot_l > 0.0) {
            let h = normalize(v + l);
            let n_dot_h = max(dot(n, h), 0.0);
            let h_dot_v = max(dot(h, v), 0.0);

            let ndf = distribution_ggx(n_dot_h, roughness);
            let g = geometry_smith(n_dot_v, n_dot_l, roughness);
            let f = fresnel_schlick(h_dot_v, f0);

            let specular = (ndf * g * f) / max(4.0 * n_dot_v * n_dot_l, 1e-4);
            let kd = (vec3<f32>(1.0) - f) * (1.0 - metallic);
            let diffuse = kd * albedo / PI;

            let radiance = light.color_intensity.rgb * light.color_intensity.w * atten * shadow_factor;
            lo = lo + (diffuse + specular) * radiance * n_dot_l;
        }
    }

    // Hemisphere ambient lighting
    let sky_t = clamp(n.y * 0.5 + 0.5, 0.0, 1.0);
    let ambient_light = mix(vec3<f32>(0.10, 0.11, 0.14), vec3<f32>(0.28, 0.34, 0.44), sky_t);
    let ambient = ambient_light * albedo * ao * (1.0 - 0.5 * metallic);

    let color = ambient + lo + mat.emissive_roughness.rgb;
    let mapped = aces_film(color);
    return vec4<f32>(mapped, mat.base_color.a);
}
