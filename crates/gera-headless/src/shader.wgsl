struct LightUniform {
    pos_or_dir: vec4<f32>, // xyz = direction (directional) or position (point); w = 0.0 directional, 1.0 point
    color_intensity: vec4<f32>, // rgb = color, a = normalized intensity
};

struct SceneUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_count: vec4<u32>, // x = count
    lights: array<LightUniform, 4>,
};

struct ModelUniforms {
    model: mat4x4<f32>,
    normal_mat: mat4x4<f32>,
    base_color: vec4<f32>,
    emissive_roughness: vec4<f32>, // rgb = emissive, w = roughness
    metallic_pad: vec4<f32>,       // x = metallic
};

@group(0) @binding(0) var<uniform> scene: SceneUniforms;
@group(1) @binding(0) var<uniform> model_u: ModelUniforms;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    let world_p = model_u.model * vec4<f32>(in.position, 1.0);
    out.world_pos = world_p.xyz;
    out.world_normal = normalize((model_u.normal_mat * vec4<f32>(in.normal, 0.0)).xyz);
    out.clip_pos = scene.view_proj * world_p;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let v = normalize(scene.camera_pos.xyz - in.world_pos);
    let albedo = model_u.base_color.rgb;
    let roughness = clamp(model_u.emissive_roughness.w, 0.05, 1.0);
    let metallic = clamp(model_u.metallic_pad.x, 0.0, 1.0);

    // Hemisphere ambient (sky + ground bounce)
    let hemi = n.y * 0.5 + 0.5;
    let sky_color = vec3<f32>(0.32, 0.38, 0.48);
    let ground_color = vec3<f32>(0.14, 0.13, 0.12);
    var color = albedo * mix(ground_color, sky_color, hemi);

    let shininess = mix(96.0, 6.0, roughness);
    let spec_strength = mix(0.25, 0.85, metallic) * (1.0 - roughness * 0.65);

    let count = min(scene.light_count.x, 4u);
    for (var i: u32 = 0u; i < count; i = i + 1u) {
        let light = scene.lights[i];
        var l_dir: vec3<f32>;
        var atten: f32 = 1.0;

        if (light.pos_or_dir.w < 0.5) {
            // Directional light (pos_or_dir.xyz is light travel direction)
            l_dir = normalize(-light.pos_or_dir.xyz);
        } else {
            let to_light = light.pos_or_dir.xyz - in.world_pos;
            let dist = length(to_light);
            l_dir = to_light / max(dist, 0.001);
            atten = 1.0 / (1.0 + 0.09 * dist + 0.032 * dist * dist);
        }

        let ndotl = max(dot(n, l_dir), 0.0);
        let h = normalize(l_dir + v);
        let spec = pow(max(dot(n, h), 0.0), shininess) * spec_strength;
        let radiance = light.color_intensity.rgb * light.color_intensity.w * atten;

        color = color + (albedo * ndotl + vec3<f32>(spec)) * radiance;
    }

    color = color + model_u.emissive_roughness.rgb;
    // Simple Reinhard tone mapping (surface is sRGB so hardware applies gamma)
    let mapped = color / (color + vec3<f32>(1.0));
    return vec4<f32>(mapped, model_u.base_color.a);
}
