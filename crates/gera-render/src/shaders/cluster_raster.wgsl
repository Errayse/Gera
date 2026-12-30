// Растеризация Visibility Buffer по спискам, построенным GPU-отсечением.
// Один draw_indirect на проход: instance_count записывает compute-шейдер.

struct RasterParams {
    view_proj: mat4x4<f32>,
    // x = начало списка в work, y = максимум треугольников в кластере
    list: vec4<u32>,
};

struct ClusterDraw {
    vertex_offset: u32,
    index_offset: u32,
    triangle_count: u32,
    instance: u32,
};

@group(0) @binding(0) var<uniform> raster: RasterParams;
@group(0) @binding(1) var<storage, read> work: array<u32>;
@group(0) @binding(2) var<storage, read> draws: array<ClusterDraw>;
@group(0) @binding(3) var<storage, read> instances: array<mat4x4<f32>>;
@group(0) @binding(4) var<storage, read> positions: array<vec4<f32>>;
@group(0) @binding(5) var<storage, read> indices: array<u32>;

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) vis_id: u32,
};

@vertex
fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) slot: u32) -> VsOut {
    let candidate = work[raster.list.x + slot];
    let d = draws[candidate];
    let tri = v / 3u;
    var out: VsOut;
    if (tri >= d.triangle_count) {
        // Лишние вершины фиксированного размера кластера отбрасываются отсечением по объёму.
        out.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        out.vis_id = 0u;
        return out;
    }
    let local = indices[d.index_offset + v];
    let p = positions[d.vertex_offset + local];
    out.clip = raster.view_proj * (instances[d.instance] * vec4<f32>(p.xyz, 1.0));
    out.vis_id = ((candidate + 1u) << 7u) | tri;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) u32 {
    return in.vis_id;
}
