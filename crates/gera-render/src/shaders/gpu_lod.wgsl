// GPU-выбор LOD-разреза DAG кластеров (Этап 16).
//
// Многопроходный иерархический обход BVH кластеров по уровням: каждый уровень —
// отдельный dispatch_workgroups_indirect, размер которого вычисляет GPU (cs_prepare).
// Не нужны persistent threads и гарантии forward progress, которых нет в WebGPU/wgpu.
// Выбранный кластер пишется в фиксированный слот (база экземпляра + номер кластера),
// поэтому результат детерминирован и побитно сравним с CPU-эталоном.
//
// Правило выбора кластера c экземпляра i (как у Nanite):
//   refine(g)   = resident(g) && projected(g) > threshold
//   выбран(c)   = (c — корень || refine(consumer(c))) && !(есть producer(c) && refine(producer(c)))
// Ошибки и сферы групп монотонны (родитель охватывает детей), поэтому разрез корректен.

struct LodParams {
    // xyz = позиция камеры, w = фокусное расстояние в пикселях
    camera: vec4<f32>,
    // x = порог ошибки (bitcast), y = near (bitcast), z = число экземпляров, w = ёмкость слотов
    counts: vec4<u32>,
    // x = ёмкость очереди (пар), y = смещение узлов, z = смещение списков листьев, w = смещение кластеров
    layout_a: vec4<u32>,
    // x = смещение экземпляров
    layout_b: vec4<u32>,
};

struct LevelParams {
    // x = чётность входной очереди
    parity: vec4<u32>,
    pad: array<vec4<u32>, 15>,
};

struct Candidate {
    bounds: vec4<f32>,
    info: vec4<u32>,
};

struct FeedbackCandidate {
    bounds: vec4<f32>,
    info: vec4<u32>,
};

@group(0) @binding(0) var<uniform> params: LodParams;
@group(0) @binding(1) var<uniform> level: LevelParams;
// Узлы (3 × vec4), списки листьев (по 4 u32 в vec4), кластеры (5 × vec4), экземпляры (2 × vec4).
@group(0) @binding(2) var<storage, read> data: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> models: array<mat4x4<f32>>;
// x = слот страницы обратной связи, y = флаги (бит 0 — группа резидентна с учётом зависимостей)
@group(0) @binding(4) var<storage, read> groups: array<vec2<u32>>;
// [0..2) длины очередей по чётности, [2] выбрано кластеров, [3] треугольников,
// [4..7) аргументы dispatch следующего уровня, [16..) две очереди пар (экземпляр, узел)
@group(0) @binding(5) var<storage, read_write> work: array<atomic<u32>>;
@group(0) @binding(6) var<storage, read_write> candidates: array<Candidate>;
@group(0) @binding(7) var<storage, read_write> draws: array<vec4<u32>>;
@group(0) @binding(8) var<storage, read_write> feedback_candidates: array<FeedbackCandidate>;

const NONE: u32 = 0xffffffffu;
const QUEUE_BASE: u32 = 16u;
// Запас для консервативного отсечения узлов BVH (на результат не влияет).
const NODE_SLACK: f32 = 1.001;

fn f4(i: u32) -> vec4<f32> {
    return bitcast<vec4<f32>>(data[i]);
}

fn threshold() -> f32 {
    return bitcast<f32>(params.counts.x);
}

fn projected(s: vec4<f32>, err: f32, inst: u32, scale: f32) -> f32 {
    let m = models[inst];
    let c = m[0].xyz * s.x + m[1].xyz * s.y + m[2].xyz * s.z + m[3].xyz;
    let v = c - params.camera.xyz;
    let d = max(sqrt(dot(v, v)) - s.w * scale, bitcast<f32>(params.counts.y));
    return err * scale * params.camera.w / d;
}

fn refine(g: u32, s: vec4<f32>, err: f32, inst: u32, scale: f32) -> bool {
    return (groups[g].y & 1u) != 0u && projected(s, err, inst, scale) > threshold();
}

fn queue_slot(parity: u32, k: u32) -> u32 {
    return QUEUE_BASE + parity * 2u * params.layout_a.x + 2u * k;
}

@compute @workgroup_size(64, 1, 1)
fn cs_clear(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) n: vec3<u32>,
) {
    var k = gid.x;
    let stride = n.x * 64u;
    loop {
        if (k >= params.counts.w) {
            break;
        }
        candidates[k] = Candidate(vec4<f32>(0.0), vec4<u32>(0u));
        draws[k] = vec4<u32>(0u);
        feedback_candidates[k] = FeedbackCandidate(vec4<f32>(0.0), vec4<u32>(NONE, 0u, 0u, 0u));
        k = k + stride;
    }
}

@compute @workgroup_size(64, 1, 1)
fn cs_seed(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) n: vec3<u32>,
) {
    if (gid.x == 0u) {
        atomicStore(&work[0], params.counts.z);
        atomicStore(&work[1], 0u);
        atomicStore(&work[2], 0u);
        atomicStore(&work[3], 0u);
    }
    var i = gid.x;
    let stride = n.x * 64u;
    loop {
        if (i >= params.counts.z) {
            break;
        }
        let inst = data[params.layout_b.x + 2u * i];
        let q = queue_slot(0u, i);
        atomicStore(&work[q], i);
        atomicStore(&work[q + 1u], inst.x);
        i = i + stride;
    }
}

// Размер следующего уровня считает GPU: CPU не знает, сколько узлов прошло отбор.
@compute @workgroup_size(1, 1, 1)
fn cs_prepare() {
    let p = level.parity.x;
    let count = atomicLoad(&work[p]);
    atomicStore(&work[4], min((count + 63u) / 64u, 65535u));
    atomicStore(&work[5], 1u);
    atomicStore(&work[6], 1u);
    atomicStore(&work[1u - p], 0u);
}

fn select_cluster(inst: u32, scale: f32, local: u32, cluster_base: u32, group_base: u32, cand_base: u32) {
    let base = params.layout_a.w + 5u * (cluster_base + local);
    let a = data[base + 3u];
    let b = data[base + 4u];
    var parent_ok = true;
    if (a.w != NONE) {
        parent_ok = refine(group_base + a.w, f4(base + 2u), bitcast<f32>(a.y), inst, scale);
    }
    if (!parent_ok) {
        return;
    }
    var self_refined = false;
    if (a.z != NONE) {
        self_refined = refine(group_base + a.z, f4(base + 1u), bitcast<f32>(a.x), inst, scale);
    }
    if (self_refined) {
        return;
    }
    let slot = cand_base + local;
    candidates[slot] = Candidate(f4(base), vec4<u32>(inst, b.x, 1u, local));
    draws[slot] = vec4<u32>(b.y, b.z, b.x, inst);
    if (a.z != NONE && (groups[group_base + a.z].y & 1u) == 0u) {
        feedback_candidates[slot] = FeedbackCandidate(
            f4(base + 1u),
            vec4<u32>(groups[group_base + a.z].x, a.x, bitcast<u32>(scale), 0u),
        );
    }
    atomicAdd(&work[2], 1u);
    atomicAdd(&work[3], b.x);
}

@compute @workgroup_size(64, 1, 1)
fn cs_traverse(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(num_workgroups) n: vec3<u32>,
) {
    let p = level.parity.x;
    let count = min(atomicLoad(&work[p]), params.layout_a.x);
    var k = gid.x;
    let stride = max(n.x, 1u) * 64u;
    loop {
        if (k >= count) {
            break;
        }
        let q = queue_slot(p, k);
        let inst = atomicLoad(&work[q]);
        let node_id = atomicLoad(&work[q + 1u]);
        let ia = data[params.layout_b.x + 2u * inst];
        let ib = data[params.layout_b.x + 2u * inst + 1u];
        let scale = bitcast<f32>(ib.x);
        let nb = params.layout_a.y + 3u * node_id;
        let info = data[nb + 1u];
        let extra = data[nb + 2u];
        let visit = extra.y != 0u
            || projected(f4(nb), bitcast<f32>(extra.x), inst, scale) * NODE_SLACK > threshold();
        if (visit) {
            if (info.y > 0u) {
                for (var c = 0u; c < info.y; c = c + 1u) {
                    let slot = atomicAdd(&work[1u - p], 1u);
                    if (slot < params.layout_a.x) {
                        let o = queue_slot(1u - p, slot);
                        atomicStore(&work[o], inst);
                        atomicStore(&work[o + 1u], info.x + c);
                    }
                }
            } else {
                for (var j = 0u; j < info.w; j = j + 1u) {
                    let e = info.z + j;
                    let local = data[params.layout_a.z + e / 4u][e % 4u];
                    select_cluster(inst, scale, local, ia.y, ia.z, ia.w);
                }
            }
        }
        k = k + stride;
    }
}
