// Построение консервативной Hi-Z пирамиды (максимум глубины) на GPU.
// Раскладка уровней совпадает с CPU-эталоном DepthPyramid побитово.

struct Step {
    // x = смещение источника, y = ширина, z = высота
    src: vec4<u32>,
    // x = смещение приёмника, y = ширина, z = высота
    dst: vec4<u32>,
};

@group(0) @binding(0) var<uniform> step: Step;
@group(0) @binding(1) var depth_tex: texture_depth_2d;
@group(0) @binding(2) var<storage, read_write> hiz: array<f32>;

@compute @workgroup_size(8, 8, 1)
fn cs_copy(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= step.dst.y || gid.y >= step.dst.z) {
        return;
    }
    let d = textureLoad(depth_tex, vec2<i32>(i32(gid.x), i32(gid.y)), 0);
    hiz[step.dst.x + gid.y * step.dst.y + gid.x] = clamp(d, 0.0, 1.0);
}

@compute @workgroup_size(8, 8, 1)
fn cs_reduce(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= step.dst.y || gid.y >= step.dst.z) {
        return;
    }
    var m = 0.0;
    let y_end = min(gid.y * 2u + 2u, step.src.z);
    let x_end = min(gid.x * 2u + 2u, step.src.y);
    for (var y = gid.y * 2u; y < y_end; y = y + 1u) {
        for (var x = gid.x * 2u; x < x_end; x = x + 1u) {
            m = max(m, hiz[step.src.x + y * step.src.y + x]);
        }
    }
    hiz[step.dst.x + gid.y * step.dst.y + gid.x] = m;
}
