// Visibility Buffer Deferred Resolve + DDGI Probe Sampling + Cook-Torrance PBR + CSM Shadows.

const PI: f32 = 3.14159265359;
const DDGI_OCT_INNER: f32 = 6.0;
const DDGI_OCT_TILE: u32 = 8u;
const DDGI_TEXELS_PER_PROBE: u32 = 64u;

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

struct GpuMeshMeta {
    index_count: u32,
    first_index: u32,
    base_vertex: i32,
    base_instance_offset: u32,
};

struct RawVertex {
    px: f32, py: f32, pz: f32,
    nx: f32, ny: f32, nz: f32,
    u: f32,  v: f32,
    tx: f32, ty: f32, tz: f32, tw: f32,
};

struct DdgiUniforms {
    origin_intensity: vec4<f32>,
    spacing_max_dist: vec4<f32>,
    dims_enabled: vec4<u32>,
};

struct ResolveParams {
    screen_size: vec4<f32>, // width, height, inv_w, inv_h
    clear_color: vec4<f32>, // linear rgb + vis_mode (0=pbr+ddgi, 1=meshlet, 2=tri, 3=ddgi_only)
};

@group(0) @binding(0) var<uniform> scene: SceneUniforms;
@group(0) @binding(1) var<storage, read> instances: array<GpuInstance>;
@group(0) @binding(2) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(3) var<storage, read> mesh_metas: array<GpuMeshMeta>;
@group(0) @binding(4) var<storage, read> mega_vertices: array<RawVertex>;
@group(0) @binding(5) var<storage, read> mega_indices: array<u32>;
@group(0) @binding(6) var vis_tex: texture_2d<u32>;
@group(0) @binding(7) var shadow_map: texture_depth_2d_array;
@group(0) @binding(8) var shadow_sampler: sampler_comparison;
@group(0) @binding(9) var<uniform> ddgi: DdgiUniforms;
@group(0) @binding(10) var<storage, read> ddgi_irradiance: array<vec4<f32>>;
@group(0) @binding(11) var<storage, read> ddgi_visibility: array<vec2<f32>>;
@group(0) @binding(12) var<uniform> resolve: ResolveParams;

struct FsVertOut {
    @builtin(position) clip_pos: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> FsVertOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    var out: FsVertOut;
    out.clip_pos = vec4<f32>(pos[idx], 0.0, 1.0);
    return out;
}

fn oct_encode(n: vec3<f32>) -> vec2<f32> {
    let l1 = abs(n.x) + abs(n.y) + abs(n.z);
    var p = vec2<f32>(n.x, n.z) / max(l1, 1e-6);
    if n.y < 0.0 {
        let sx = select(-1.0, 1.0, p.x >= 0.0);
        let sy = select(-1.0, 1.0, p.y >= 0.0);
        p = vec2<f32>((1.0 - abs(p.y)) * sx, (1.0 - abs(p.x)) * sy);
    }
    return p;
}

fn sample_probe_irradiance(probe_idx: u32, dir: vec3<f32>) -> vec4<f32> {
    let oct = oct_encode(normalize(dir)) * 0.5 + 0.5;
    let fx = clamp(oct.x, 0.0, 1.0) * DDGI_OCT_INNER + 0.5;
    let fy = clamp(oct.y, 0.0, 1.0) * DDGI_OCT_INNER + 0.5;
    let x0 = u32(floor(fx));
    let y0 = u32(floor(fy));
    let x1 = min(x0 + 1u, DDGI_OCT_TILE - 1u);
    let y1 = min(y0 + 1u, DDGI_OCT_TILE - 1u);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let base = probe_idx * DDGI_TEXELS_PER_PROBE;
    let c00 = ddgi_irradiance[base + y0 * DDGI_OCT_TILE + x0];
    let c10 = ddgi_irradiance[base + y0 * DDGI_OCT_TILE + x1];
    let c01 = ddgi_irradiance[base + y1 * DDGI_OCT_TILE + x0];
    let c11 = ddgi_irradiance[base + y1 * DDGI_OCT_TILE + x1];
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn sample_probe_visibility(probe_idx: u32, dir: vec3<f32>) -> vec2<f32> {
    let oct = oct_encode(normalize(dir)) * 0.5 + 0.5;
    let fx = clamp(oct.x, 0.0, 1.0) * DDGI_OCT_INNER + 0.5;
    let fy = clamp(oct.y, 0.0, 1.0) * DDGI_OCT_INNER + 0.5;
    let x0 = u32(floor(fx));
    let y0 = u32(floor(fy));
    let x1 = min(x0 + 1u, DDGI_OCT_TILE - 1u);
    let y1 = min(y0 + 1u, DDGI_OCT_TILE - 1u);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let base = probe_idx * DDGI_TEXELS_PER_PROBE;
    let c00 = ddgi_visibility[base + y0 * DDGI_OCT_TILE + x0];
    let c10 = ddgi_visibility[base + y0 * DDGI_OCT_TILE + x1];
    let c01 = ddgi_visibility[base + y1 * DDGI_OCT_TILE + x0];
    let c11 = ddgi_visibility[base + y1 * DDGI_OCT_TILE + x1];
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn sample_ddgi(world_pos: vec3<f32>, normal: vec3<f32>, view_dir: vec3<f32>) -> vec3<f32> {
    if ddgi.dims_enabled.w == 0u {
        return vec3<f32>(0.0);
    }
    let dims = ddgi.dims_enabled.xyz;
    let origin = ddgi.origin_intensity.xyz;
    let spacing = ddgi.spacing_max_dist.xyz;
    let biased_pos = world_pos + (normal * 0.15 + view_dir * 0.05);
    let rel = (biased_pos - origin) / spacing;
    let max_coord = vec3<f32>(f32(dims.x - 1u), f32(dims.y - 1u), f32(dims.z - 1u));
    let clamped = clamp(rel, vec3<f32>(0.0), max_coord);
    let base_i = vec3<u32>(floor(clamped));
    let alpha = clamped - vec3<f32>(base_i);

    var sum_irr = vec3<f32>(0.0);
    var sum_w = 0.0;

    for (var i: u32 = 0u; i < 8u; i = i + 1u) {
        let ox = i & 1u;
        let oy = (i >> 1u) & 1u;
        let oz = (i >> 2u) & 1u;
        let pc = min(base_i + vec3<u32>(ox, oy, oz), dims - vec3<u32>(1u));
        let p_idx = (pc.z * dims.y + pc.y) * dims.x + pc.x;
        let probe_pos = origin + vec3<f32>(pc) * spacing;

        let trilinear = mix(1.0 - alpha, alpha, vec3<f32>(f32(ox), f32(oy), f32(oz)));
        var w = trilinear.x * trilinear.y * trilinear.z;

        let to_probe = probe_pos - world_pos;
        let dist = length(to_probe);
        let dir_to_probe = to_probe / max(dist, 1e-4);

        // Smooth backface weight (Majercik 2019)
        let bf = (dot(dir_to_probe, normal) + 1.0) * 0.5;
        w *= (bf * bf + 0.05);

        // Chebyshev upper-bound visibility test
        let moments = sample_probe_visibility(p_idx, -dir_to_probe);
        let mean = moments.x;
        let variance = max(moments.y - mean * mean, 0.001);
        if dist > mean {
            let d = dist - mean;
            let cheb = variance / (variance + d * d);
            w *= max(cheb * cheb * cheb, 0.05);
        }

        let irr_sample = sample_probe_irradiance(p_idx, normal);
        w *= irr_sample.a; // 0 for inactive probes inside geometry

        sum_irr += irr_sample.rgb * w;
        sum_w += w;
    }

    if sum_w > 1e-5 {
        return (sum_irr / sum_w) * ddgi.origin_intensity.w;
    }
    return vec3<f32>(0.0);
}

fn distribution_ggx(n_dot_h: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * denom * denom, 1e-6);
}

fn geometry_schlick_ggx(n_dot_x: f32, roughness: f32) -> f32 {
    let r = roughness + 1.0;
    let k = (r * r) / 8.0;
    return n_dot_x / max(n_dot_x * (1.0 - k) + k, 1e-6);
}

fn geometry_smith(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    return geometry_schlick_ggx(n_dot_v, roughness) * geometry_schlick_ggx(n_dot_l, roughness);
}

fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

fn sample_csm_shadow(world_pos: vec3<f32>, world_normal: vec3<f32>, view_depth: f32) -> f32 {
    if scene.light_count.y == 0u {
        return 1.0;
    }
    var cascade: i32 = 2;
    if view_depth < scene.csm_splits.x {
        cascade = 0;
    } else if view_depth < scene.csm_splits.y {
        cascade = 1;
    }
    let normal_bias = scene.shadow_params.z;
    let biased_pos = world_pos + world_normal * normal_bias;
    let light_clip = scene.csm_matrices[cascade] * vec4<f32>(biased_pos, 1.0);
    let ndc = light_clip.xyz / max(light_clip.w, 1e-6);
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, -ndc.y * 0.5 + 0.5);
    if uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || ndc.z < 0.0 || ndc.z > 1.0 {
        return 1.0;
    }
    let texel = 1.0 / max(scene.shadow_params.x, 1.0);
    let depth_ref = clamp(ndc.z - scene.shadow_params.y, 0.0, 1.0);
    var sum = 0.0;
    for (var dy: i32 = -1; dy <= 1; dy = dy + 1) {
        for (var dx: i32 = -1; dx <= 1; dx = dx + 1) {
            let off = vec2<f32>(f32(dx), f32(dy)) * texel * scene.shadow_params.w;
            sum += textureSampleCompareLevel(shadow_map, shadow_sampler, uv + off, cascade, depth_ref);
        }
    }
    return sum / 9.0;
}

fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn hash_color(id: u32) -> vec3<f32> {
    let h1 = ((id * 747796405u + 2891336453u) >> 8u) & 0xFFu;
    let h2 = ((id * 277803737u + 1442695041u) >> 8u) & 0xFFu;
    let h3 = ((id * 1103515245u + 12345u) >> 8u) & 0xFFu;
    return vec3<f32>(f32(h1), f32(h2), f32(h3)) / 255.0;
}

@fragment
fn fs_main(in: FsVertOut) -> @location(0) vec4<f32> {
    let pix = vec2<i32>(in.clip_pos.xy);
    let vis_id = textureLoad(vis_tex, pix, 0).r;
    if vis_id == 0u {
        return vec4<f32>(resolve.clear_color.rgb, 1.0);
    }

    let inst_idx = (vis_id >> 18u) - 1u;
    let tri_id = vis_id & 0x3FFFFu;
    let vis_mode = u32(resolve.clear_color.w + 0.5);

    if vis_mode == 1u {
        let meshlet_id = (inst_idx * 1024u) + (tri_id / 126u);
        return vec4<f32>(hash_color(meshlet_id + 1u), 1.0);
    }
    if vis_mode == 2u {
        return vec4<f32>(hash_color((inst_idx << 12u) ^ (tri_id + 1u)), 1.0);
    }

    let inst = instances[inst_idx];
    let mesh = mesh_metas[inst.mesh_id];
    let mat = materials[inst.material_id];

    let base_idx = mesh.first_index + tri_id * 3u;
    let i0 = u32(mesh.base_vertex + i32(mega_indices[base_idx]));
    let i1 = u32(mesh.base_vertex + i32(mega_indices[base_idx + 1u]));
    let i2 = u32(mesh.base_vertex + i32(mega_indices[base_idx + 2u]));

    let v0 = mega_vertices[i0];
    let v1 = mega_vertices[i1];
    let v2 = mega_vertices[i2];

    let wp0 = (inst.model * vec4<f32>(v0.px, v0.py, v0.pz, 1.0)).xyz;
    let wp1 = (inst.model * vec4<f32>(v1.px, v1.py, v1.pz, 1.0)).xyz;
    let wp2 = (inst.model * vec4<f32>(v2.px, v2.py, v2.pz, 1.0)).xyz;

    let c0 = scene.view_proj * vec4<f32>(wp0, 1.0);
    let c1 = scene.view_proj * vec4<f32>(wp1, 1.0);
    let c2 = scene.view_proj * vec4<f32>(wp2, 1.0);

    let inv_w0 = 1.0 / max(c0.w, 1e-6);
    let inv_w1 = 1.0 / max(c1.w, 1e-6);
    let inv_w2 = 1.0 / max(c2.w, 1e-6);

    let ndc0 = c0.xy * inv_w0;
    let ndc1 = c1.xy * inv_w1;
    let ndc2 = c2.xy * inv_w2;

    // Pixel center NDC
    let p_ndc = vec2<f32>(
        (in.clip_pos.x * resolve.screen_size.z) * 2.0 - 1.0,
        1.0 - (in.clip_pos.y * resolve.screen_size.w) * 2.0,
    );

    let e0 = ndc1 - ndc0;
    let e1 = ndc2 - ndc0;
    let ep = p_ndc - ndc0;
    let area = e0.x * e1.y - e0.y * e1.x;
    var b1 = 0.3333333;
    var b2 = 0.3333333;
    if abs(area) > 1e-8 {
        b1 = (ep.x * e1.y - ep.y * e1.x) / area;
        b2 = (e0.x * ep.y - e0.y * ep.x) / area;
    }
    let b0 = 1.0 - b1 - b2;

    // Perspective-correct interpolation weights
    let pw0 = b0 * inv_w0;
    let pw1 = b1 * inv_w1;
    let pw2 = b2 * inv_w2;
    let inv_pw = 1.0 / max(pw0 + pw1 + pw2, 1e-6);
    let w0 = pw0 * inv_pw;
    let w1 = pw1 * inv_pw;
    let w2 = pw2 * inv_pw;

    let world_pos = wp0 * w0 + wp1 * w1 + wp2 * w2;
    let n_local = vec3<f32>(v0.nx, v0.ny, v0.nz) * w0
                + vec3<f32>(v1.nx, v1.ny, v1.nz) * w1
                + vec3<f32>(v2.nx, v2.ny, v2.nz) * w2;
    let n = normalize((inst.normal_mat * vec4<f32>(n_local, 0.0)).xyz);
    let v_dir = normalize(scene.camera_pos.xyz - world_pos);

    let ddgi_irr = sample_ddgi(world_pos, n, v_dir);
    if vis_mode == 3u {
        return vec4<f32>(aces_filmic(ddgi_irr), 1.0);
    }

    let albedo = mat.base_color.rgb;
    let roughness = clamp(mat.emissive_roughness.w, 0.04, 1.0);
    let metallic = clamp(mat.metallic_ao_normal_flags.x, 0.0, 1.0);
    let ao = clamp(mat.metallic_ao_normal_flags.y, 0.0, 1.0);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);

    let view_pos = scene.view * vec4<f32>(world_pos, 1.0);
    let view_depth = -view_pos.z;
    let shadow = sample_csm_shadow(world_pos, n, view_depth);

    var lo = vec3<f32>(0.0);
    let n_lights = min(scene.light_count.x, 4u);
    for (var li: u32 = 0u; li < n_lights; li = li + 1u) {
        let light = scene.lights[li];
        var l_dir: vec3<f32>;
        var atten: f32 = 1.0;
        if light.pos_or_dir.w < 0.5 {
            l_dir = normalize(-light.pos_or_dir.xyz);
        } else {
            let delta = light.pos_or_dir.xyz - world_pos;
            let d2 = max(dot(delta, delta), 0.04);
            l_dir = delta * inverseSqrt(d2);
            atten = 1.0 / d2;
        }
        let n_dot_l = max(dot(n, l_dir), 0.0);
        if n_dot_l <= 0.0 {
            continue;
        }
        let h_dir = normalize(v_dir + l_dir);
        let n_dot_v = max(dot(n, v_dir), 1e-4);
        let n_dot_h = max(dot(n, h_dir), 0.0);
        let h_dot_v = max(dot(h_dir, v_dir), 0.0);

        let d_term = distribution_ggx(n_dot_h, roughness);
        let g_term = geometry_smith(n_dot_v, n_dot_l, roughness);
        let f_term = fresnel_schlick(h_dot_v, f0);

        let spec = (d_term * g_term * f_term) / max(4.0 * n_dot_v * n_dot_l, 1e-4);
        let kd = (vec3<f32>(1.0) - f_term) * (1.0 - metallic);
        let radiance = light.color_intensity.rgb * light.color_intensity.w * atten;
        let vis_factor = select(1.0, shadow, li == 0u && light.pos_or_dir.w < 0.5);
        lo += (kd * albedo / PI + spec) * radiance * n_dot_l * vis_factor;
    }

    // Ambient + DDGI indirect diffuse
    let kd_ambient = (1.0 - metallic) * ao;
    let ambient = vec3<f32>(0.03, 0.035, 0.045) * albedo * kd_ambient
                + (albedo / PI) * ddgi_irr * kd_ambient;
    let color = ambient + lo + mat.emissive_roughness.rgb;
    return vec4<f32>(aces_filmic(color), 1.0);
}
