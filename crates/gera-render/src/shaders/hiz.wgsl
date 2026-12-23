struct HizUniforms {
    src_size: vec2<u32>,
    dst_size: vec2<u32>,
};

@group(0) @binding(0) var<uniform> params: HizUniforms;
@group(0) @binding(1) var depth_tex: texture_depth_2d;
@group(0) @binding(2) var dst_tex: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var src_tex: texture_2d<f32>;

@compute @workgroup_size(8, 8, 1)
fn cs_copy_depth(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.dst_size.x || gid.y >= params.dst_size.y) {
        return;
    }
    let sx = min(gid.x, params.src_size.x - 1u);
    let sy = min(gid.y, params.src_size.y - 1u);
    let d = textureLoad(depth_tex, vec2<i32>(i32(sx), i32(sy)), 0);
    textureStore(dst_tex, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(d, 0.0, 0.0, 1.0));
}

@compute @workgroup_size(8, 8, 1)
fn cs_downsample(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.dst_size.x || gid.y >= params.dst_size.y) {
        return;
    }
    let base_x = gid.x * 2u;
    let base_y = gid.y * 2u;
    let max_x = params.src_size.x - 1u;
    let max_y = params.src_size.y - 1u;

    let x0 = i32(min(base_x, max_x));
    let x1 = i32(min(base_x + 1u, max_x));
    let y0 = i32(min(base_y, max_y));
    let y1 = i32(min(base_y + 1u, max_y));

    let d00 = textureLoad(src_tex, vec2<i32>(x0, y0), 0).x;
    let d10 = textureLoad(src_tex, vec2<i32>(x1, y0), 0).x;
    let d01 = textureLoad(src_tex, vec2<i32>(x0, y1), 0).x;
    let d11 = textureLoad(src_tex, vec2<i32>(x1, y1), 0).x;

    let max_d = max(max(d00, d10), max(d01, d11));
    textureStore(dst_tex, vec2<i32>(i32(gid.x), i32(gid.y)), vec4<f32>(max_d, 0.0, 0.0, 1.0));
}
