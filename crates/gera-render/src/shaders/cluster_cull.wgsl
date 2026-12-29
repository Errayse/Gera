struct Candidate {
    bounds: vec4<f32>,
    // x = экземпляр, y = число треугольников, z = 1 если кластер участвует в кадре
    info: vec4<u32>,
};

struct Level {
    offset: u32,
    width: u32,
    height: u32,
    pad: u32,
};

struct Params {
    view_proj: mat4x4<f32>,
    planes: array<vec4<f32>, 6>,
    // x = число кандидатов,
    // y = flags (1 frustum, 2 previous hiz, 4 current hiz)
    counts: vec4<u32>,
    // x = номер первого уровня previous, y = число уровней previous,
    // z = номер первого уровня current, w = число уровней current
    hiz: vec4<u32>,
    levels: array<Level, 32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> candidates: array<Candidate>;
@group(0) @binding(2) var<storage, read> instances: array<mat4x4<f32>>;
@group(0) @binding(3) var<storage, read> depth: array<f32>;
@group(0) @binding(4) var<storage, read_write> result: array<atomic<u32>>;

const VISIBLE_EARLY: u32 = 0u;
const VISIBLE_LATE: u32 = 1u;
const FRUSTUM: u32 = 2u;
const OCCLUDED: u32 = 3u;
const SKIPPED: u32 = 4u;
const DEFERRED: u32 = 5u;

fn world_sphere(c: Candidate) -> vec4<f32> {
    let m = instances[c.info.x];
    let center = (m * vec4<f32>(c.bounds.xyz, 1.0)).xyz;
    let x = m[0].xyz;
    let y = m[1].xyz;
    let z = m[2].xyz;
    let xx = dot(x, x);
    let yy = dot(y, y);
    let zz = dot(z, z);
    let xy = abs(dot(x, y));
    let xz = abs(dot(x, z));
    let yz = abs(dot(y, z));
    let bound = max(xx + xy + xz, max(yy + xy + yz, zz + xz + yz));
    return vec4<f32>(center, c.bounds.w * sqrt(bound));
}

fn margin(s: vec4<f32>) -> f32 {
    return s.w * 0.00002 + (1.0 + abs(s.x) + abs(s.y) + abs(s.z)) * 0.000002;
}

fn outside(s: vec4<f32>) -> bool {
    let r = s.w + margin(s);
    for (var i = 0u; i < 6u; i = i + 1u) {
        let p = params.planes[i];
        if (dot(p.xyz, s.xyz) + p.w < -r) {
            return true;
        }
    }
    return false;
}

fn occluded(s: vec4<f32>, first: u32, count: u32) -> bool {
    if (count == 0u) {
        return false;
    }
    let r = s.w + margin(s);
    var lo = vec2<f32>(3.4e38, 3.4e38);
    var hi = vec2<f32>(-3.4e38, -3.4e38);
    var nearest = 3.4e38;
    for (var i = 0u; i < 8u; i = i + 1u) {
        let sign = vec3<f32>(
            select(-1.0, 1.0, (i & 1u) != 0u),
            select(-1.0, 1.0, (i & 2u) != 0u),
            select(-1.0, 1.0, (i & 4u) != 0u)
        );
        let clip = params.view_proj * vec4<f32>(s.xyz + sign * r, 1.0);
        if (clip.w <= 0.00001 || clip.z <= 0.0) {
            return false;
        }
        let ndc = clip.xyz / clip.w;
        lo = min(lo, ndc.xy);
        hi = max(hi, ndc.xy);
        nearest = min(nearest, ndc.z);
    }
    let base = params.levels[first];
    let w = f32(base.width);
    let h = f32(base.height);
    let x0 = (lo.x * 0.5 + 0.5) * w;
    let x1 = (hi.x * 0.5 + 0.5) * w;
    let y0 = (0.5 - hi.y * 0.5) * h;
    let y1 = (0.5 - lo.y * 0.5) * h;
    let ax = u32(clamp(floor(x0) - 1.0, 0.0, w - 1.0));
    let bx = u32(clamp(floor(x1) + 1.0, 0.0, w - 1.0));
    let ay = u32(clamp(floor(y0) - 1.0, 0.0, h - 1.0));
    let by = u32(clamp(floor(y1) + 1.0, 0.0, h - 1.0));

    var level = 0u;
    var span = max(bx - ax, by - ay) + 1u;
    while (span > 1u && level + 1u < count) {
        span = (span + 1u) / 2u;
        level = level + 1u;
    }
    // Выбранный уровень может покрывать до 3x3 ячеек; перебор ограничен.
    let l = params.levels[first + level];
    var farthest = 0.0;
    let lx0 = ax >> level;
    let lx1 = bx >> level;
    let ly0 = ay >> level;
    let ly1 = by >> level;
    if (lx1 < lx0 || ly1 < ly0 || lx1 - lx0 > 4u || ly1 - ly0 > 4u) {
        return false;
    }
    for (var y = ly0; y <= ly1; y = y + 1u) {
        for (var x = lx0; x <= lx1; x = x + 1u) {
            let xx = min(x, l.width - 1u);
            let yy = min(y, l.height - 1u);
            farthest = max(farthest, depth[l.offset + yy * l.width + xx]);
        }
    }
    return nearest > farthest + 0.0001;
}

fn emit(i: u32, state: u32, pass_index: u32) {
    let n = params.counts.x;
    atomicStore(&result[4u + i], state);
    let slot = atomicAdd(&result[0], 1u);
    result_store_compact(n, slot, i);
    atomicAdd(&result[1u + pass_index], 1u);
    let o = 4u + n + n + i * 5u;
    atomicStore(&result[o], candidates[i].info.y * 3u);
    atomicStore(&result[o + 1u], 1u);
    atomicStore(&result[o + 2u], 0u);
    atomicStore(&result[o + 3u], 0u);
    atomicStore(&result[o + 4u], i);
}

fn result_store_compact(n: u32, slot: u32, i: u32) {
    atomicStore(&result[4u + n + slot], i);
}

@compute @workgroup_size(64, 1, 1)
fn cs_early(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    var i = gid.x;
    let stride = groups.x * 64u;
    loop {
        if (i >= params.counts.x) {
            break;
        }
        let c = candidates[i];
        if (c.info.z == 0u) {
            atomicStore(&result[4u + i], SKIPPED);
        } else {
            let s = world_sphere(c);
            if ((params.counts.y & 1u) != 0u && outside(s)) {
                atomicStore(&result[4u + i], FRUSTUM);
            } else if ((params.counts.y & 2u) != 0u && occluded(s, params.hiz.x, params.hiz.y)) {
                atomicStore(&result[4u + i], DEFERRED);
            } else {
                emit(i, VISIBLE_EARLY, 0u);
            }
        }
        i = i + stride;
    }
}

@compute @workgroup_size(64, 1, 1)
fn cs_late(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    var i = gid.x;
    let stride = groups.x * 64u;
    loop {
        if (i >= params.counts.x) {
            break;
        }
        if (atomicLoad(&result[4u + i]) == DEFERRED) {
            let s = world_sphere(candidates[i]);
            if ((params.counts.y & 4u) != 0u && occluded(s, params.hiz.z, params.hiz.w)) {
                atomicStore(&result[4u + i], OCCLUDED);
            } else {
                emit(i, VISIBLE_LATE, 1u);
            }
        }
        i = i + stride;
    }
}
