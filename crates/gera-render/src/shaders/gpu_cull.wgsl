// Полностью GPU-driven двухпроходное отсечение кластеров (Этап 15).
// Результат пишется прямо в косвенные аргументы отрисовки и диспетчеризации:
// CPU не читает буферы обратно, пока не включена проверка.

struct Candidate {
    bounds: vec4<f32>,
    // x = экземпляр, y = число треугольников, z = 1 если кластер резидентен, w = исходный кластер
    info: vec4<u32>,
};

// Запрос страницы для уточнения кластера: сфера группы-источника и её объектная ошибка.
struct FeedbackCandidate {
    bounds: vec4<f32>,
    // x = слот страницы (0xffffffff — запрос не нужен), y = bitcast ошибки, z = bitcast масштаба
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
    // xyz = позиция камеры, w = фокусное расстояние в пикселях
    camera: vec4<f32>,
    // x = число кандидатов, y = флаги (1 frustum, 2 есть прошлая Hi-Z), z = число слотов страниц, w = порог ошибки (bitcast)
    counts: vec4<u32>,
    // x = число уровней одной пирамиды, y = смещение текущей пирамиды, z = near (bitcast)
    hiz: vec4<u32>,
    levels: array<Level, 16>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> candidates: array<Candidate>;
@group(0) @binding(2) var<storage, read> instances: array<mat4x4<f32>>;
@group(0) @binding(3) var<storage, read> feedback_candidates: array<FeedbackCandidate>;
@group(0) @binding(4) var<storage, read> hiz: array<f32>;
// [0] = число отложенных, [16..16+n) состояния, затем ранний, поздний и отложенный списки
@group(0) @binding(5) var<storage, read_write> work: array<atomic<u32>>;
// [0..4) ранний draw_indirect, [4..8) поздний draw_indirect, [8..11) dispatch_indirect
@group(0) @binding(6) var<storage, read_write> args: array<atomic<u32>>;
@group(0) @binding(7) var<storage, read_write> feedback: array<atomic<u32>>;

const VISIBLE_EARLY: u32 = 0u;
const VISIBLE_LATE: u32 = 1u;
const FRUSTUM: u32 = 2u;
const OCCLUDED: u32 = 3u;
const SKIPPED: u32 = 4u;
const DEFERRED: u32 = 5u;
const HEADER: u32 = 16u;
const MAX_CLUSTER_TRIANGLES: u32 = 128u;

fn n_candidates() -> u32 {
    return params.counts.x;
}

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

// base = 0 для прошлой пирамиды, params.hiz.y для текущей.
fn occluded(s: vec4<f32>, base: u32) -> bool {
    let count = params.hiz.x;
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
    let lv0 = params.levels[0];
    let w = f32(lv0.width);
    let h = f32(lv0.height);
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
    let l = params.levels[level];
    let lx0 = ax >> level;
    let lx1 = bx >> level;
    let ly0 = ay >> level;
    let ly1 = by >> level;
    if (lx1 < lx0 || ly1 < ly0 || lx1 - lx0 > 4u || ly1 - ly0 > 4u) {
        return false;
    }
    var farthest = 0.0;
    for (var y = ly0; y <= ly1; y = y + 1u) {
        for (var x = lx0; x <= lx1; x = x + 1u) {
            let xx = min(x, l.width - 1u);
            let yy = min(y, l.height - 1u);
            farthest = max(farthest, hiz[base + l.offset + yy * l.width + xx]);
        }
    }
    return nearest > farthest + 0.0001;
}

// Обратная связь стриминга: только видимые кластеры запрашивают более детальные страницы.
fn request_page(i: u32) {
    let f = feedback_candidates[i];
    let slot = f.info.x;
    if (slot == 0xffffffffu || slot >= params.counts.z) {
        return;
    }
    let m = instances[candidates[i].info.x];
    let scale = bitcast<f32>(f.info.z);
    let center = (m * vec4<f32>(f.bounds.xyz, 1.0)).xyz;
    let near = bitcast<f32>(params.hiz.z);
    let d = max(distance(center, params.camera.xyz) - f.bounds.w * scale, near);
    let priority = bitcast<f32>(f.info.y) * scale * params.camera.w / d;
    if (priority > bitcast<f32>(params.counts.w)) {
        atomicMax(&feedback[slot], bitcast<u32>(priority));
    }
}

@compute @workgroup_size(1, 1, 1)
fn cs_reset() {
    atomicStore(&work[0], 0u);
    for (var k = 0u; k < 2u; k = k + 1u) {
        atomicStore(&args[k * 4u], MAX_CLUSTER_TRIANGLES * 3u);
        atomicStore(&args[k * 4u + 1u], 0u);
        atomicStore(&args[k * 4u + 2u], 0u);
        atomicStore(&args[k * 4u + 3u], 0u);
    }
    atomicStore(&args[8], 0u);
    atomicStore(&args[9], 1u);
    atomicStore(&args[10], 1u);
}

@compute @workgroup_size(64, 1, 1)
fn cs_early(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let n = n_candidates();
    var i = gid.x;
    let stride = groups.x * 64u;
    loop {
        if (i >= n) {
            break;
        }
        let c = candidates[i];
        if (c.info.z == 0u) {
            atomicStore(&work[HEADER + i], SKIPPED);
        } else {
            let s = world_sphere(c);
            if ((params.counts.y & 1u) != 0u && outside(s)) {
                atomicStore(&work[HEADER + i], FRUSTUM);
            } else if ((params.counts.y & 2u) != 0u && occluded(s, 0u)) {
                atomicStore(&work[HEADER + i], DEFERRED);
                let slot = atomicAdd(&work[0], 1u);
                atomicStore(&work[HEADER + 3u * n + slot], i);
            } else {
                atomicStore(&work[HEADER + i], VISIBLE_EARLY);
                let slot = atomicAdd(&args[1], 1u);
                atomicStore(&work[HEADER + n + slot], i);
                request_page(i);
            }
        }
        i = i + stride;
    }
}

// Число групп позднего прохода вычисляется на GPU — CPU не знает, сколько кластеров отложено.
@compute @workgroup_size(1, 1, 1)
fn cs_prepare_late() {
    let count = atomicLoad(&work[0]);
    atomicStore(&args[8], min((count + 63u) / 64u, 65535u));
    atomicStore(&args[9], 1u);
    atomicStore(&args[10], 1u);
}

@compute @workgroup_size(64, 1, 1)
fn cs_late(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let n = n_candidates();
    let deferred = atomicLoad(&work[0]);
    var k = gid.x;
    let stride = max(groups.x, 1u) * 64u;
    loop {
        if (k >= deferred) {
            break;
        }
        let i = atomicLoad(&work[HEADER + 3u * n + k]);
        let s = world_sphere(candidates[i]);
        if (occluded(s, params.hiz.y)) {
            atomicStore(&work[HEADER + i], OCCLUDED);
        } else {
            atomicStore(&work[HEADER + i], VISIBLE_LATE);
            let slot = atomicAdd(&args[5], 1u);
            atomicStore(&work[HEADER + 2u * n + slot], i);
            request_page(i);
        }
        k = k + stride;
    }
}
