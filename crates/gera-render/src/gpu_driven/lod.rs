//! GPU-выбор LOD-разреза DAG кластеров без CPU-списка кандидатов (Этап 16).
//!
//! Каждый DAG получает BVH над наборами кластеров с одинаковой группой-источником
//! (не более [LEAF_MAX] кластеров в листе, ветвление [BRANCH]). Узел хранит сферу,
//! охватывающую сферы групп-потребителей своих кластеров, и максимальную ошибку
//! этих групп: если даже она проецируется ниже порога, ни один кластер поддерева
//! не может попасть в разрез.
//!
//! Кадр на GPU: `cs_clear` → `cs_seed` → для каждого уровня BVH `cs_prepare` → копия аргументов → `cs_traverse` (`dispatch_workgroups_indirect`).
//! CPU пишет только uniform камеры. Выбранный кластер записывается в слот
//! `база экземпляра + номер кластера` в буферы кандидатов, отрисовки и обратной связи
//! существующего GPU-driven кадра, поэтому отсечение и растеризация не меняются.
//!
//! [GpuLodData::reference] — побитовый CPU-эталон того же правила (полный перебор кластеров,
//! без BVH), а также проверка корректности разреза (нет перекрытий и дыр).

use std::collections::BTreeMap;

use bytemuck::{Pod, Zeroable};
use gera_math::Mat4;
use serde::{Deserialize, Serialize};
use wgpu::util::DeviceExt;

use super::{
    ClusterDraw, FeedbackCandidate, GpuDrivenRenderer, focal_px, invalid, layout_entry, buf_ty, model_scale,
};
use crate::cluster_cull::CullCandidate;
use crate::error::RenderError;
use crate::virtual_geometry::feedback::{NO_PAGE_SLOT, PageSlots};
use crate::virtual_geometry::{ClusterDag, LodView, VgInstance};

pub const GPU_LOD_WGSL: &str = include_str!("../shaders/gpu_lod.wgsl");
/// Отсутствующая группа (корень или исходный meshlet).
pub const LOD_NONE: u32 = u32::MAX;
/// Максимум кластеров в листе BVH.
pub const LEAF_MAX: usize = 8;
/// Ветвление BVH.
pub const BRANCH: usize = 4;
const QUEUE_BASE: usize = 16;
const LEVEL_STRIDE: u64 = 256;
/// Относительный запас, с которым решение считается «пограничным» (зависит от округления f32).
pub const BORDERLINE_EPS: f32 = 1e-4;

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct LodParams {
    camera: [f32; 4],
    counts: [u32; 4],
    layout_a: [u32; 4],
    layout_b: [u32; 4],
}

type Sphere = [f64; 4];

fn to_f64(s: [f32; 4]) -> Sphere {
    s.map(f64::from)
}

/// Сфера, охватывающая обе сферы, с небольшим запасом против ошибок округления f32.
fn enclose(a: Sphere, b: Sphere) -> Sphere {
    let d = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
    if d + b[3] <= a[3] {
        return a;
    }
    if d + a[3] <= b[3] {
        return b;
    }
    let r = (d + a[3] + b[3]) * 0.5;
    let t = if d > 0.0 { (r - a[3]) / d } else { 0.0 };
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        r,
    ]
}

fn pad(s: Sphere) -> [f32; 4] {
    let m = 1.0 + s[0].abs() + s[1].abs() + s[2].abs();
    [s[0] as f32, s[1] as f32, s[2] as f32, (s[3] * (1.0 + 1e-4) + m * 1e-5) as f32]
}

/// Узел BVH одного DAG (индексы детей локальны для DAG).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LodBvhNode {
    pub sphere: [f32; 4],
    pub max_error: f32,
    pub has_root: bool,
    pub first_child: u32,
    pub child_count: u32,
    pub leaf_first: u32,
    pub leaf_count: u32,
}

/// Иерархия выбора LOD одного DAG: монотонные ошибки/сферы групп и BVH.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LodHierarchy {
    /// Монотонная ошибка группы: не меньше ошибок всех групп-источников её детей.
    pub group_error: Vec<f32>,
    /// Монотонная сфера группы: охватывает сферы групп-источников её детей.
    pub group_sphere: Vec<[f32; 4]>,
    pub nodes: Vec<LodBvhNode>,
    pub leaf_clusters: Vec<u32>,
    /// Глубина BVH (корень — 0): число проходов обхода = depth + 1.
    pub depth: u32,
}

struct TempNode {
    sphere: Sphere,
    max_error: f32,
    has_root: bool,
    children: Vec<usize>,
    clusters: Vec<u32>,
}

impl LodHierarchy {
    pub fn build(dag: &ClusterDag) -> Result<Self, RenderError> {
        let ng = dag.groups.len();
        let mut err: Vec<Option<f32>> = vec![None; ng];
        let mut sph: Vec<Sphere> = vec![[0.0; 4]; ng];
        // Порядок по уровню: группы-источники детей имеют меньший уровень.
        let mut order: Vec<usize> = (0..ng).collect();
        order.sort_by_key(|&g| (dag.groups[g].level, g));
        for _pass in 0..2 {
            for &g in &order {
                let grp = &dag.groups[g];
                let mut e = grp.error.max(0.0);
                let mut s = to_f64(grp.bounds);
                for &ch in &grp.children {
                    let c = dag.clusters.get(ch).ok_or_else(|| invalid("ребёнок группы вне диапазона"))?;
                    if let Some(p) = c.producer {
                        if p >= ng {
                            return Err(invalid("группа-источник вне диапазона"));
                        }
                        if let Some(pe) = err[p] {
                            e = e.max(pe);
                            s = enclose(s, sph[p]);
                        }
                    }
                }
                err[g] = Some(e);
                sph[g] = s;
            }
        }
        let group_error: Vec<f32> = err.iter().map(|e| e.unwrap_or(0.0)).collect();
        let group_sphere: Vec<[f32; 4]> = sph.iter().map(|&s| pad(s)).collect();
        // Наборы кластеров с общей группой-источником.
        let mut sets: BTreeMap<Option<usize>, Vec<u32>> = BTreeMap::new();
        for c in &dag.clusters {
            sets.entry(c.producer).or_default().push(c.id as u32);
        }
        let center = |c: u32| {
            let b = dag.clusters[c as usize].bounds;
            [f64::from(b[0]), f64::from(b[1]), f64::from(b[2])]
        };
        let mut leaves: Vec<Vec<u32>> = Vec::new();
        fn split(mut v: Vec<u32>, center: &dyn Fn(u32) -> [f64; 3], out: &mut Vec<Vec<u32>>) {
            if v.len() <= LEAF_MAX {
                out.push(v);
                return;
            }
            let axis = largest_axis(v.iter().map(|&c| center(c)));
            v.sort_by(|&a, &b| center(a)[axis].total_cmp(&center(b)[axis]).then(a.cmp(&b)));
            let right = v.split_off(v.len() / 2);
            split(v, center, out);
            split(right, center, out);
        }
        for (_, v) in sets {
            split(v, &center, &mut leaves);
        }
        let mut arena: Vec<TempNode> = Vec::new();
        let mut items = Vec::new();
        for l in leaves {
            let mut s: Option<Sphere> = None;
            let mut e = 0.0_f32;
            let mut root = false;
            for &c in &l {
                match dag.clusters[c as usize].consumer {
                    Some(g) => {
                        let gs = to_f64(group_sphere[g]);
                        s = Some(s.map_or(gs, |x| enclose(x, gs)));
                        e = e.max(group_error[g]);
                    }
                    None => root = true,
                }
            }
            let fallback = to_f64(dag.clusters[l[0] as usize].bounds);
            arena.push(TempNode {
                sphere: s.unwrap_or(fallback),
                max_error: e,
                has_root: root,
                children: Vec::new(),
                clusters: l,
            });
            items.push(arena.len() - 1);
        }
        if items.is_empty() {
            return Err(invalid("DAG без кластеров"));
        }
        let root = build_tree(&mut arena, items);
        // Плоская раскладка в ширину: дети узла идут подряд.
        let mut nodes = Vec::new();
        let mut leaf_clusters = Vec::new();
        let mut queue = vec![(root, 0u32)];
        let mut depth = 0;
        let mut head = 0;
        nodes.push(LodBvhNode {
            sphere: [0.0; 4],
            max_error: 0.0,
            has_root: false,
            first_child: 0,
            child_count: 0,
            leaf_first: 0,
            leaf_count: 0,
        });
        while head < queue.len() {
            let (t, d) = queue[head];
            depth = depth.max(d);
            let tn = &arena[t];
            let mut n = LodBvhNode {
                sphere: pad(tn.sphere),
                max_error: tn.max_error,
                has_root: tn.has_root,
                first_child: 0,
                child_count: 0,
                leaf_first: leaf_clusters.len() as u32,
                leaf_count: 0,
            };
            if tn.children.is_empty() {
                n.leaf_count = tn.clusters.len() as u32;
                leaf_clusters.extend_from_slice(&tn.clusters);
            } else {
                n.first_child = nodes.len() as u32;
                n.child_count = tn.children.len() as u32;
                for &c in &tn.children {
                    queue.push((c, d + 1));
                    nodes.push(n);
                }
            }
            nodes[head] = n;
            head += 1;
        }
        Ok(Self {
            group_error,
            group_sphere,
            nodes,
            leaf_clusters,
            depth,
        })
    }
}

fn largest_axis(points: impl Iterator<Item = [f64; 3]>) -> usize {
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for p in points {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let ext = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    if ext[0] >= ext[1] && ext[0] >= ext[2] {
        0
    } else if ext[1] >= ext[2] {
        1
    } else {
        2
    }
}

fn build_tree(arena: &mut Vec<TempNode>, mut items: Vec<usize>) -> usize {
    if items.len() == 1 {
        return items[0];
    }
    let children = if items.len() <= BRANCH {
        items
    } else {
        let axis = largest_axis(items.iter().map(|&i| {
            let s = arena[i].sphere;
            [s[0], s[1], s[2]]
        }));
        items.sort_by(|&a, &b| arena[a].sphere[axis].total_cmp(&arena[b].sphere[axis]).then(a.cmp(&b)));
        let chunk = items.len().div_ceil(BRANCH);
        let parts: Vec<Vec<usize>> = items.chunks(chunk).map(<[usize]>::to_vec).collect();
        parts.into_iter().map(|p| build_tree(arena, p)).collect()
    };
    let mut s = arena[children[0]].sphere;
    let mut e = 0.0_f32;
    let mut root = false;
    for &c in &children {
        s = enclose(s, arena[c].sphere);
        e = e.max(arena[c].max_error);
        root |= arena[c].has_root;
    }
    arena.push(TempNode {
        sphere: s,
        max_error: e,
        has_root: root,
        children,
        clusters: Vec::new(),
    });
    arena.len() - 1
}

/// Монотонная резидентность групп: группу можно уточнить, только если её страница
/// резидентна и уточняемы группы-потребители всех её родителей.
pub fn residency_closure(dag: &ClusterDag, page_resident: &dyn Fn(usize) -> bool) -> Vec<bool> {
    let ng = dag.groups.len();
    let mut order: Vec<usize> = (0..ng).collect();
    // Потребители родителей имеют больший уровень: идём сверху вниз.
    order.sort_by_key(|&g| (std::cmp::Reverse(dag.groups[g].level), g));
    let mut res = vec![false; ng];
    for _pass in 0..2 {
        for &g in &order {
            let grp = &dag.groups[g];
            let mut ok = page_resident(grp.page) || dag.pages.get(grp.page).is_some_and(|p| p.pinned);
            for &p in &grp.parents {
                if let Some(c) = dag.clusters.get(p).and_then(|c| c.consumer) {
                    ok &= c != g && res.get(c).copied().unwrap_or(false);
                }
            }
            res[g] = ok;
        }
    }
    res
}

/// Данные GPU-выбора LOD для набора ассетов и экземпляров.
#[derive(Debug, Clone)]
pub struct GpuLodData {
    pub hierarchies: Vec<LodHierarchy>,
    pub models: Vec<Mat4>,
    pub scales: Vec<f32>,
    /// Ёмкость слотов кандидатов: сумма числа кластеров по экземплярам.
    pub capacity: usize,
    /// Ёмкость очереди обхода: сумма числа узлов BVH по экземплярам.
    pub queue_capacity: usize,
    /// Число проходов обхода (максимальная глубина BVH + 1).
    pub levels: u32,
    data: Vec<[u32; 4]>,
    layout: [u32; 5],
    groups: Vec<[u32; 2]>,
    group_base: Vec<u32>,
    instance_asset: Vec<usize>,
    cand_base: Vec<u32>,
    cluster_base: Vec<u32>,
    assets: Vec<ClusterDag>,
    /// Слоты потоковых страниц в GPU-пуле геометрии.
    pub pool: PagePool,
}

/// Результат CPU-эталона (в раскладке слотов GPU).
#[derive(Debug, Clone, Default)]
pub struct LodReference {
    pub candidates: Vec<CullCandidate>,
    pub draws: Vec<ClusterDraw>,
    pub feedback: Vec<FeedbackCandidate>,
    pub selected: usize,
    pub triangles: u64,
    /// Минимальный относительный запас решения уточнения по слотам (для пограничных случаев).
    pub margins: Vec<f32>,
    /// Нарушения корректности разреза (уточнён источник, но не потребитель). Должно быть 0.
    pub cut_violations: usize,
    pub lod_hash: String,
}

fn fnv(h: &mut u64, v: u32) {
    for b in v.to_le_bytes() {
        *h ^= u64::from(b);
        *h = h.wrapping_mul(0x0100_0000_01b3);
    }
}

/// Хэш разреза в раскладке слотов (одинаков для CPU и GPU).
pub fn lod_slots_hash(candidates: &[CullCandidate]) -> String {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for (k, c) in candidates.iter().enumerate() {
        if c.meta[2] != 0 {
            fnv(&mut h, k as u32);
            fnv(&mut h, c.meta[3]);
        }
    }
    format!("{h:016x}")
}

impl GpuLodData {
    /// Собрать иерархии, раскладку слотов и записи для GPU.
    /// `draw_table`: для каждого (ассет, кластер) — (смещение вершин, смещение индексов) в общем пуле.
    pub fn build(
        assets: &[ClusterDag],
        instances: &[VgInstance],
        draw_table: &[Vec<(u32, u32)>],
        slots: &PageSlots,
    ) -> Result<Self, RenderError> {
        if instances.is_empty() {
            return Err(invalid("GPU-LOD: нет экземпляров"));
        }
        let hierarchies = assets.iter().map(LodHierarchy::build).collect::<Result<Vec<_>, _>>()?;
        let mut node_base = Vec::new();
        let mut list_base = Vec::new();
        let mut cluster_base = Vec::new();
        let mut group_base = Vec::new();
        let (mut nn, mut nl, mut nc, mut ngr) = (0u32, 0u32, 0u32, 0u32);
        for (h, dag) in hierarchies.iter().zip(assets) {
            node_base.push(nn);
            list_base.push(nl);
            cluster_base.push(nc);
            group_base.push(ngr);
            nn += h.nodes.len() as u32;
            nl += h.leaf_clusters.len() as u32;
            nc += dag.clusters.len() as u32;
            ngr += dag.groups.len() as u32;
        }
        let lists_vec4 = nl.div_ceil(4);
        let off_nodes = 0u32;
        let off_lists = off_nodes + 3 * nn;
        let off_clusters = off_lists + lists_vec4;
        let off_instances = off_clusters + 5 * nc;
        let total = off_instances + 2 * instances.len() as u32;
        let mut data = vec![[0u32; 4]; total as usize];
        let fb = f32::to_bits;
        for (a, h) in hierarchies.iter().enumerate() {
            for (i, n) in h.nodes.iter().enumerate() {
                let o = (off_nodes + 3 * (node_base[a] + i as u32)) as usize;
                data[o] = n.sphere.map(fb);
                let leaf_first = list_base[a] + n.leaf_first;
                data[o + 1] = [node_base[a] + n.first_child, n.child_count, leaf_first, n.leaf_count];
                data[o + 2] = [n.max_error.to_bits(), u32::from(n.has_root), 0, 0];
            }
            for (k, &c) in h.leaf_clusters.iter().enumerate() {
                let e = (list_base[a] + k as u32) as usize;
                data[off_lists as usize + e / 4][e % 4] = c;
            }
            let dag = &assets[a];
            let table = draw_table.get(a).ok_or_else(|| invalid("GPU-LOD: нет таблицы пула ассета"))?;
            for (ci, c) in dag.clusters.iter().enumerate() {
                let o = (off_clusters + 5 * (cluster_base[a] + ci as u32)) as usize;
                data[o] = c.bounds.map(fb);
                let (self_s, self_e, prod) = match c.producer {
                    Some(p) => (h.group_sphere[p], h.group_error[p], p as u32),
                    None => ([0.0; 4], 0.0, LOD_NONE),
                };
                let (par_s, par_e, cons) = match c.consumer {
                    Some(g) => (h.group_sphere[g], h.group_error[g], g as u32),
                    None => ([0.0; 4], 0.0, LOD_NONE),
                };
                data[o + 1] = self_s.map(fb);
                data[o + 2] = par_s.map(fb);
                data[o + 3] = [self_e.to_bits(), par_e.to_bits(), prod, cons];
                let (vo, io) = table.get(ci).copied().ok_or_else(|| invalid("GPU-LOD: кластер вне таблицы пула"))?;
                data[o + 4] = [c.triangle_count, vo, io, 0];
            }
        }
        let mut cand_base = Vec::new();
        let mut models = Vec::new();
        let mut scales = Vec::new();
        let mut instance_asset = Vec::new();
        let (mut cap, mut qcap, mut levels) = (0u32, 0usize, 0u32);
        for (i, inst) in instances.iter().enumerate() {
            let a = inst.asset;
            let dag = assets.get(a).ok_or_else(|| invalid("GPU-LOD: ассет экземпляра вне диапазона"))?;
            let o = (off_instances + 2 * i as u32) as usize;
            let s = model_scale(inst.model);
            data[o] = [node_base[a], cluster_base[a], group_base[a], cap];
            data[o + 1] = [s.to_bits(), a as u32, 0, 0];
            cand_base.push(cap);
            cap = cap
                .checked_add(dag.clusters.len() as u32)
                .ok_or_else(|| invalid("GPU-LOD: переполнение слотов"))?;
            qcap += hierarchies[a].nodes.len();
            levels = levels.max(hierarchies[a].depth + 1);
            models.push(inst.model);
            scales.push(s);
            instance_asset.push(a);
        }
        if cap >= (1 << 25) {
            return Err(invalid("GPU-LOD: слишком много слотов для идентификатора VisBuffer"));
        }
        let mut groups = Vec::with_capacity(ngr as usize);
        for (a, dag) in assets.iter().enumerate() {
            for g in &dag.groups {
                groups.push([slots.slot(a, g.page).unwrap_or(NO_PAGE_SLOT), 1]);
            }
        }
        Ok(Self {
            hierarchies,
            models,
            scales,
            capacity: cap as usize,
            queue_capacity: qcap,
            levels,
            data,
            layout: [off_nodes, off_lists, off_clusters, off_instances, qcap as u32],
            groups,
            group_base,
            instance_asset,
            cand_base,
            cluster_base,
            assets: assets.to_vec(),
            pool: PagePool::default(),
        })
    }

    /// Обновить флаги резидентности групп по резидентности страниц (замыкание зависимостей).
    pub fn set_residency(&mut self, page_resident: &dyn Fn(usize, usize) -> bool) {
        for (a, dag) in self.assets.iter().enumerate() {
            let res = residency_closure(dag, &|p| page_resident(a, p));
            let base = self.group_base[a] as usize;
            for (g, r) in res.into_iter().enumerate() {
                self.groups[base + g][1] = u32::from(r);
            }
        }
    }

    pub fn resident_groups(&self) -> usize {
        self.groups.iter().filter(|g| g[1] & 1 != 0).count()
    }

    pub fn total_groups(&self) -> usize {
        self.groups.len()
    }

    pub fn gpu_bytes(&self) -> usize {
        self.data.len() * 16 + self.groups.len() * 8 + self.models.len() * 64 + (QUEUE_BASE + 4 * self.queue_capacity) * 4
    }

    fn cluster_word(&self, a: usize, c: usize, k: usize) -> [u32; 4] {
        self.data[self.cluster_word_index(a, c, k)]
    }

    fn cluster_word_index(&self, a: usize, c: usize, k: usize) -> usize {
        self.layout[2] as usize + 5 * (self.cluster_base[a] as usize + c) + k
    }

    /// Побитовый CPU-эталон правила выбора (полный перебор без BVH).
    pub fn reference(&self, view: &LodView) -> LodReference {
        let thr = view.error_threshold;
        let near = view.near;
        let focal = focal_px(view);
        let cam = view.camera_position;
        let n = self.capacity;
        let mut out = LodReference {
            candidates: vec![CullCandidate { bounds: [0.0; 4], meta: [0; 4] }; n],
            draws: vec![ClusterDraw { vertex_offset: 0, index_offset: 0, triangle_count: 0, instance: 0 }; n],
            feedback: vec![FeedbackCandidate { bounds: [0.0; 4], info: [NO_PAGE_SLOT, 0, 0, 0] }; n],
            margins: vec![f32::INFINITY; n],
            ..LodReference::default()
        };
        let mut cluster_bases = Vec::new();
        let mut acc = 0usize;
        for d in &self.assets {
            cluster_bases.push(acc);
            acc += d.clusters.len();
        }
        for (i, &a) in self.instance_asset.iter().enumerate() {
            let dag = &self.assets[a];
            let m = self.models[i].to_cols_array_2d();
            let scale = self.scales[i];
            let gb = self.group_base[a] as usize;
            let proj = |s: [f32; 4], err: f32| -> f32 {
                let c = [
                    m[0][0] * s[0] + m[1][0] * s[1] + m[2][0] * s[2] + m[3][0],
                    m[0][1] * s[0] + m[1][1] * s[1] + m[2][1] * s[2] + m[3][1],
                    m[0][2] * s[0] + m[1][2] * s[1] + m[2][2] * s[2] + m[3][2],
                ];
                let v = [c[0] - cam[0], c[1] - cam[1], c[2] - cam[2]];
                let d = ((v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt() - s[3] * scale).max(near);
                err * scale * focal / d
            };
            let h = &self.hierarchies[a];
            let refine: Vec<(bool, f32)> = (0..dag.groups.len())
                .map(|g| {
                    let p = proj(h.group_sphere[g], h.group_error[g]);
                    let margin = ((p - thr) / thr.abs().max(1e-12)).abs();
                    (self.groups[gb + g][1] & 1 != 0 && p > thr, margin)
                })
                .collect();
            for (p, grp) in dag.groups.iter().enumerate() {
                if !refine[p].0 {
                    continue;
                }
                for &c in &grp.parents {
                    if let Some(g) = dag.clusters[c].consumer
                        && !refine[g].0
                    {
                        out.cut_violations += 1;
                    }
                }
            }
            for (ci, c) in dag.clusters.iter().enumerate() {
                let slot = self.cand_base[i] as usize + ci;
                let mut margin = f32::INFINITY;
                let parent_ok = match c.consumer {
                    Some(g) => {
                        margin = margin.min(refine[g].1);
                        refine[g].0
                    }
                    None => true,
                };
                let self_ref = match c.producer {
                    Some(p) => {
                        margin = margin.min(refine[p].1);
                        refine[p].0
                    }
                    None => false,
                };
                out.margins[slot] = margin;
                if !parent_ok || self_ref {
                    continue;
                }
                let w = self.cluster_word(a, ci, 4);
                let _ = cluster_bases[a];
                out.candidates[slot] = CullCandidate {
                    bounds: c.bounds,
                    meta: [i as u32, w[0], 1, ci as u32],
                };
                out.draws[slot] = ClusterDraw {
                    vertex_offset: w[1],
                    index_offset: w[2],
                    triangle_count: w[0],
                    instance: i as u32,
                };
                if let Some(p) = c.producer
                    && self.groups[gb + p][1] & 1 == 0
                {
                    out.feedback[slot] = FeedbackCandidate {
                        bounds: h.group_sphere[p],
                        info: [self.groups[gb + p][0], h.group_error[p].to_bits(), scale.to_bits(), 0],
                    };
                }
                out.selected += 1;
                out.triangles += u64::from(w[0]);
            }
        }
        out.lod_hash = lod_slots_hash(&out.candidates);
        out
    }
}

/// Сравнение GPU-разреза с CPU-эталоном.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuLodCheck {
    pub capacity: usize,
    pub levels: u32,
    pub gpu_selected: u32,
    pub gpu_triangles: u32,
    pub cpu_selected: usize,
    pub cpu_triangles: u64,
    /// Слоты, где GPU и CPU разошлись (кандидат, отрисовка или обратная связь).
    pub mismatched_slots: usize,
    /// Из них — пограничные решения (|ошибка − порог| / порог < 1e-4).
    pub borderline_slots: usize,
    pub cut_violations: usize,
    pub exact: bool,
    pub gpu_lod_hash: String,
    pub cpu_lod_hash: String,
}

impl GpuLodCheck {
    pub fn ok(&self) -> bool {
        self.mismatched_slots == self.borderline_slots && self.cut_violations == 0
    }
}

/// GPU-ресурсы выбора LOD внутри GPU-driven кадра.
pub struct GpuLodStage {
    pub data: GpuLodData,
    params: wgpu::Buffer,
    groups: wgpu::Buffer,
    pub(super) work: wgpu::Buffer,
    data_buf: wgpu::Buffer,
    indirect: wgpu::Buffer,
    bind: wgpu::BindGroup,
    clear: wgpu::ComputePipeline,
    seed: wgpu::ComputePipeline,
    prepare: wgpu::ComputePipeline,
    traverse: wgpu::ComputePipeline,
}

impl GpuLodStage {
    pub(super) fn new(
        r: &GpuDrivenRenderer,
        data: GpuLodData,
        candidates: &wgpu::Buffer,
        draws: &wgpu::Buffer,
        feedback: &wgpu::Buffer,
    ) -> Result<Self, RenderError> {
        let device = &r.device;
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("gera-gpu-lod-bgl"),
            entries: &[
                layout_entry(0, buf_ty(wgpu::BufferBindingType::Uniform, false)),
                layout_entry(1, buf_ty(wgpu::BufferBindingType::Uniform, true)),
                layout_entry(2, buf_ty(ro, false)),
                layout_entry(3, buf_ty(ro, false)),
                layout_entry(4, buf_ty(ro, false)),
                layout_entry(5, buf_ty(rw, false)),
                layout_entry(6, buf_ty(rw, false)),
                layout_entry(7, buf_ty(rw, false)),
                layout_entry(8, buf_ty(rw, false)),
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gera-gpu-lod"),
            source: wgpu::ShaderSource::Wgsl(GPU_LOD_WGSL.into()),
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gera-gpu-lod"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let make = |e: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(e),
                layout: Some(&pl),
                module: &module,
                entry_point: Some(e),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-gpu-lod-params"),
            size: std::mem::size_of::<LodParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut lv = vec![0u32; data.levels as usize * (LEVEL_STRIDE as usize / 4)];
        for l in 0..data.levels as usize {
            lv[l * (LEVEL_STRIDE as usize / 4)] = (l % 2) as u32;
        }
        let level = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("gera-gpu-lod-levels"),
            contents: bytemuck::cast_slice(&lv),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let models: Vec<[[f32; 4]; 4]> = data.models.iter().map(Mat4::to_cols_array_2d).collect();
        let data_buf = r.storage("gera-gpu-lod-data", bytemuck::cast_slice(&data.data), wgpu::BufferUsages::COPY_DST)?;
        let models_buf = r.storage("gera-gpu-lod-models", bytemuck::cast_slice(&models), wgpu::BufferUsages::empty())?;
        let groups = r.storage("gera-gpu-lod-groups", bytemuck::cast_slice(&data.groups), wgpu::BufferUsages::COPY_DST)?;
        let work = r.storage(
            "gera-gpu-lod-work",
            bytemuck::cast_slice(&vec![0u32; QUEUE_BASE + 4 * data.queue_capacity.max(1)]),
            wgpu::BufferUsages::COPY_SRC,
        )?;
        let indirect = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gera-gpu-lod-indirect"),
            size: 16,
            usage: wgpu::BufferUsages::INDIRECT | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        fn entry(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }
        }
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gera-gpu-lod-bind"),
            layout: &layout,
            entries: &[
                entry(0, &params),
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &level,
                        offset: 0,
                        size: std::num::NonZeroU64::new(LEVEL_STRIDE),
                    }),
                },
                entry(2, &data_buf),
                entry(3, &models_buf),
                entry(4, &groups),
                entry(5, &work),
                entry(6, candidates),
                entry(7, draws),
                entry(8, feedback),
            ],
        });
        Ok(Self {
            clear: make("cs_clear"),
            seed: make("cs_seed"),
            prepare: make("cs_prepare"),
            traverse: make("cs_traverse"),
            data,
            params,
            groups,
            work,
            data_buf,
            indirect,
            bind,
        })
    }

    /// Загрузить флаги резидентности групп (после изменения набора страниц).
    pub(super) fn upload_residency(&self, r: &GpuDrivenRenderer) {
        r.queue.write_buffer(&self.groups, 0, bytemuck::cast_slice(&self.data.groups));
    }

    /// Записать uniform камеры и все проходы обхода в кодировщик кадра.
    pub(super) fn encode(&self, r: &GpuDrivenRenderer, encoder: &mut wgpu::CommandEncoder, view: &LodView) {
        let cam = view.camera_position;
        let p = LodParams {
            camera: [cam[0], cam[1], cam[2], focal_px(view)],
            counts: [
                view.error_threshold.to_bits(),
                view.near.to_bits(),
                self.data.models.len() as u32,
                self.data.capacity as u32,
            ],
            layout_a: [self.data.layout[4], self.data.layout[0], self.data.layout[1], self.data.layout[2]],
            layout_b: [self.data.layout[3], 0, 0, 0],
        };
        r.queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&p));
        let groups_for = |n: usize| (n as u32).div_ceil(64).clamp(1, 65535);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gera-gpu-lod-clear-seed"),
                timestamp_writes: None,
            });
            pass.set_bind_group(0, &self.bind, &[0]);
            pass.set_pipeline(&self.clear);
            pass.dispatch_workgroups(groups_for(self.data.capacity), 1, 1);
            pass.set_pipeline(&self.seed);
            pass.dispatch_workgroups(groups_for(self.data.models.len()), 1, 1);
        }
        for l in 0..self.data.levels {
            let off = (u64::from(l) * LEVEL_STRIDE) as u32;
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("gera-gpu-lod-prepare"),
                    timestamp_writes: None,
                });
                pass.set_bind_group(0, &self.bind, &[off]);
                pass.set_pipeline(&self.prepare);
                pass.dispatch_workgroups(1, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&self.work, 16, &self.indirect, 0, 12);
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("gera-gpu-lod-traverse"),
                    timestamp_writes: None,
                });
                pass.set_bind_group(0, &self.bind, &[off]);
                pass.set_pipeline(&self.traverse);
                pass.dispatch_workgroups_indirect(&self.indirect, 0);
            }
        }
    }

    pub fn pass_names(&self) -> Vec<String> {
        let mut v = vec!["lod_clear".to_owned(), "lod_seed".to_owned()];
        for l in 0..self.data.levels {
            v.push(format!("lod_level{l}(prepare+dispatch_indirect)"));
        }
        v
    }
}

impl GpuLodData {
    /// Сравнить буферы, записанные GPU, с CPU-эталоном (слот за слотом, побитно).
    pub fn compare(&self, rf: &LodReference, cand: &[u32], draws: &[u32], fb: &[u32], work: &[u32]) -> GpuLodCheck {
        let cw: &[u32] = bytemuck::cast_slice(&rf.candidates);
        let dw: &[u32] = bytemuck::cast_slice(&rf.draws);
        let fw: &[u32] = bytemuck::cast_slice(&rf.feedback);
        let mut out = GpuLodCheck {
            capacity: self.capacity,
            levels: self.levels,
            gpu_selected: work.get(2).copied().unwrap_or(0),
            gpu_triangles: work.get(3).copied().unwrap_or(0),
            cpu_selected: rf.selected,
            cpu_triangles: rf.triangles,
            cut_violations: rf.cut_violations,
            cpu_lod_hash: rf.lod_hash.clone(),
            ..GpuLodCheck::default()
        };
        let mut gpu_cands = Vec::with_capacity(self.capacity);
        for k in 0..self.capacity {
            let g = cand.get(8 * k..8 * k + 8);
            let same = g == cw.get(8 * k..8 * k + 8)
                && draws.get(4 * k..4 * k + 4) == dw.get(4 * k..4 * k + 4)
                && fb.get(8 * k..8 * k + 8) == fw.get(8 * k..8 * k + 8);
            if let Some(g) = g {
                gpu_cands.push(CullCandidate {
                    bounds: [g[0], g[1], g[2], g[3]].map(f32::from_bits),
                    meta: [g[4], g[5], g[6], g[7]],
                });
            }
            if !same {
                out.mismatched_slots += 1;
                if rf.margins.get(k).is_some_and(|&m| m < BORDERLINE_EPS) {
                    out.borderline_slots += 1;
                }
            }
        }
        out.gpu_lod_hash = lod_slots_hash(&gpu_cands);
        out.exact = out.mismatched_slots == 0
            && out.gpu_selected as usize == rf.selected
            && u64::from(out.gpu_triangles) == rf.triangles;
        out
    }
}


/// Отчёт прогона мира с GPU-выбором LOD.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuLodWorldReport {
    pub ok: bool,
    pub backend: String,
    pub assets: usize,
    pub instances: usize,
    pub capacity: usize,
    pub levels: u32,
    pub bvh_nodes: usize,
    pub dag_build_ms: f64,
    pub setup_ms: f64,
    pub frames: Vec<GpuLodWorldFrame>,
    pub all_lod_exact: bool,
    pub total_mismatched: usize,
    pub total_borderline: usize,
    pub total_cut_violations: usize,
    pub total_missing_on_gpu: usize,
    pub pages_loaded: usize,
    /// Байты страниц, прочитанные стримером (из памяти или с диска, в закодированном виде).
    pub loaded_bytes: usize,
    pub pages_evicted: usize,
    pub gpu_pages_uploaded: usize,
    pub gpu_upload_bytes: usize,
    pub gpu_pages_deferred: usize,
    pub gpu_slots: usize,
    pub gpu_slots_used: usize,
    pub gpu_slot_bytes: usize,
    pub cpu_budget_bytes: usize,
    pub max_cpu_resident_bytes: usize,
    pub resident_groups: usize,
    pub total_groups: usize,
    /// CPU-время подготовки кадра (только uniform + запись команд), медиана, мс.
    pub cpu_encode_ms: f64,
    /// GPU-время полного кадра (GPU-LOD + отсечение + растеризация + Hi-Z) без чтения, медиана, мс.
    pub no_readback_frame_ms: f64,
    pub no_readback_frames: u32,
    pub no_readback_bytes: u64,
    /// Хэши разреза двух одинаковых проверочных кадров (детерминизм).
    pub determinism_hashes: [String; 2],
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuLodWorldFrame {
    pub camera_x: f32,
    pub lod: GpuLodCheck,
    pub early: usize,
    pub late: usize,
    pub visible_triangles: u64,
    pub feedback_requests: usize,
    pub loaded_pages: usize,
    pub gpu_frame_ms: f64,
}

/// Большой мир с GPU-выбором LOD (DAG в памяти).
pub fn run_gpu_lod_world(cfg: &super::LargeWorldConfig, gpu_page_slots: usize) -> Result<GpuLodWorldReport, RenderError> {
    let t = std::time::Instant::now();
    let (assets, instances, view) = super::build_large_world(cfg)?;
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    run_gpu_lod_world_with(&assets, &instances, view, cfg, gpu_page_slots, ms)
}

/// Прогон GPU-LOD над готовыми ассетами (в том числе открытыми из .gpk на диске):
/// кадры с проверкой против CPU → обратная связь → CPU-стример (бюджет) → слоты GPU-пула;
/// затем кадры без чтения GPU для замера.
pub fn run_gpu_lod_world_with(
    assets: &[ClusterDag],
    instances: &[VgInstance],
    mut view: LodView,
    cfg: &super::LargeWorldConfig,
    gpu_page_slots: usize,
    dag_build_ms: f64,
) -> Result<GpuLodWorldReport, RenderError> {
    use super::{GpuDrivenScene, GpuFrameOptions};
    use crate::virtual_geometry::feedback::FeedbackStreamConfig;
    use crate::virtual_geometry::{GeometryStreamer, StreamConfig};
    let r = GpuDrivenRenderer::new_headless()?;
    let mut streamer = GeometryStreamer::new(
        assets,
        StreamConfig {
            memory_bytes: cfg.memory_bytes,
            ..StreamConfig::default()
        },
    )?;
    let fcfg = FeedbackStreamConfig {
        batch_bytes: cfg.batch_bytes,
        max_batches_per_frame: cfg.max_batches_per_frame,
    };
    let t = std::time::Instant::now();
    let mut scene = GpuDrivenScene::new(&r, view.width, view.height)?;
    scene.set_gpu_lod(&r, assets, instances, gpu_page_slots)?;
    let setup_ms = t.elapsed().as_secs_f64() * 1000.0;
    let data = scene.gpu_lod().ok_or_else(|| invalid("GPU-LOD не включён"))?;
    let mut report = GpuLodWorldReport {
        backend: format!("gpu:{}", r.adapter_name()),
        assets: assets.len(),
        instances: instances.len(),
        capacity: data.capacity,
        levels: data.levels,
        bvh_nodes: data.hierarchies.iter().map(|h| h.nodes.len()).sum(),
        dag_build_ms,
        setup_ms,
        all_lod_exact: true,
        total_groups: data.total_groups(),
        gpu_slots: data.pool.slots,
        gpu_slot_bytes: data.pool.slot_bytes(),
        cpu_budget_bytes: cfg.memory_bytes,
        ..GpuLodWorldReport::default()
    };
    let sync = |scene: &mut GpuDrivenScene, streamer: &GeometryStreamer, report: &mut GpuLodWorldReport| -> Result<(), RenderError> {
        let mut fetch = |a: usize, p: usize| -> Result<Vec<crate::virtual_geometry::ClusterGeometry>, RenderError> {
            let dag = assets.get(a).ok_or_else(|| invalid("ассет вне диапазона"))?;
            let page = dag.pages.get(p).ok_or_else(|| invalid("страница вне диапазона"))?;
            page.clusters
                .iter()
                .map(|&c| streamer.cluster(dag, a, c).cloned().ok_or_else(|| invalid("кластер не резидентен в стримере")))
                .collect()
        };
        let st = scene.sync_gpu_lod_pages(&r, &|a, p| streamer.is_resident(a, p), &mut fetch)?;
        report.gpu_pages_uploaded += st.uploaded_pages;
        report.gpu_upload_bytes += st.uploaded_bytes;
        report.gpu_pages_deferred = st.deferred_pages;
        report.gpu_slots_used = st.slots_used;
        report.resident_groups = st.resident_groups;
        Ok(())
    };
    sync(&mut scene, &streamer, &mut report)?;
    for f in 0..cfg.frames.max(1) {
        view.camera_position[0] = cfg.camera_step * f as f32;
        view.camera_target[0] = cfg.camera_step * f as f32;
        let fr = scene.frame(&r, &view, GpuFrameOptions { validate: true, feedback_readback: false })?;
        let lod = fr.lod.clone().unwrap_or_default();
        let v = fr.validation.clone().unwrap_or_default();
        report.all_lod_exact &= lod.exact;
        report.total_mismatched += lod.mismatched_slots;
        report.total_borderline += lod.borderline_slots;
        report.total_cut_violations += lod.cut_violations;
        report.total_missing_on_gpu += v.comparison.missing_on_gpu;
        let stream = streamer.stream_feedback(assets, &fr.feedback_requests, &fcfg)?;
        report.pages_loaded += stream.loaded_pages;
        report.loaded_bytes += stream.loaded_bytes;
        report.pages_evicted += stream.evicted_pages;
        report.max_cpu_resident_bytes = report.max_cpu_resident_bytes.max(stream.resident_bytes);
        sync(&mut scene, &streamer, &mut report)?;
        report.frames.push(GpuLodWorldFrame {
            camera_x: view.camera_position[0],
            lod,
            early: v.early,
            late: v.late,
            visible_triangles: v.visible_triangles,
            feedback_requests: fr.feedback_requests.len(),
            loaded_pages: stream.loaded_pages,
            gpu_frame_ms: fr.gpu_frame_ms,
        });
    }
    for k in 0..2 {
        let fr = scene.frame(&r, &view, GpuFrameOptions { validate: true, feedback_readback: false })?;
        let lod = fr.lod.unwrap_or_default();
        report.all_lod_exact &= lod.exact;
        report.total_mismatched += lod.mismatched_slots;
        report.total_borderline += lod.borderline_slots;
        report.determinism_hashes[k] = lod.gpu_lod_hash;
    }
    let mut times = Vec::new();
    let mut enc = Vec::new();
    for _ in 0..cfg.timed_frames {
        let f = scene.frame(&r, &view, GpuFrameOptions::default())?;
        report.no_readback_bytes += f.readback_bytes;
        times.push(f.gpu_frame_ms);
        enc.push(f.encode_ms);
    }
    times.sort_by(f64::total_cmp);
    enc.sort_by(f64::total_cmp);
    report.no_readback_frames = cfg.timed_frames;
    report.no_readback_frame_ms = times.get(times.len() / 2).copied().unwrap_or(0.0);
    report.cpu_encode_ms = enc.get(enc.len() / 2).copied().unwrap_or(0.0);
    report.ok = report.total_mismatched == report.total_borderline
        && report.total_cut_violations == 0
        && report.total_missing_on_gpu == 0
        && report.no_readback_bytes == 0
        && report.max_cpu_resident_bytes <= report.cpu_budget_bytes
        && report.determinism_hashes[0] == report.determinism_hashes[1];
    Ok(report)
}

/// Слоты фиксированного размера для потоковых страниц в GPU-пуле геометрии.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PagePool {
    pub slots: usize,
    /// Вершин на слот (верхняя граница по метаданным: min(3·треугольники, 255) на кластер).
    pub vertex_cap: usize,
    pub index_cap: usize,
    pub pinned_vertices: usize,
    pub pinned_indices: usize,
    /// (ассет, страница) → слот.
    #[serde(skip)]
    pub slot_of: BTreeMap<(usize, usize), usize>,
    #[serde(skip)]
    pub free: Vec<usize>,
}

impl PagePool {
    pub fn new(assets: &[ClusterDag], slots: usize) -> Result<Self, RenderError> {
        let (mut vc, mut ic) = (0usize, 0usize);
        for dag in assets {
            for p in dag.pages.iter().filter(|p| !p.pinned) {
                let mut v = 0usize;
                let mut i = 0usize;
                for &c in &p.clusters {
                    let t = dag.clusters.get(c).ok_or_else(|| invalid("кластер страницы вне диапазона"))?.triangle_count as usize;
                    v += (3 * t).min(255);
                    i += 3 * t;
                }
                vc = vc.max(v);
                ic = ic.max(i);
            }
        }
        Ok(Self {
            slots,
            vertex_cap: vc,
            index_cap: ic,
            free: (0..slots).rev().collect(),
            ..Self::default()
        })
    }

    pub fn has_slot(&self, a: usize, p: usize) -> bool {
        self.slot_of.contains_key(&(a, p))
    }

    pub fn used(&self) -> usize {
        self.slot_of.len()
    }

    /// Байты GPU-пула под слоты (позиции vec4<f32> + индексы u32).
    pub fn slot_bytes(&self) -> usize {
        self.slots * (self.vertex_cap * 16 + self.index_cap * 4)
    }
}

/// Итог синхронизации GPU-пула со стримером.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PageSyncStats {
    pub uploaded_pages: usize,
    pub uploaded_bytes: usize,
    pub evicted_pages: usize,
    /// Резидентные на CPU страницы, которым не хватило GPU-слотов.
    pub deferred_pages: usize,
    pub slots_used: usize,
    pub slots_total: usize,
    pub resident_groups: usize,
}

impl GpuLodStage {
    pub(super) fn sync_pages(
        &mut self,
        r: &GpuDrivenRenderer,
        positions: &wgpu::Buffer,
        indices: &wgpu::Buffer,
        resident: &dyn Fn(usize, usize) -> bool,
        fetch: &mut dyn FnMut(usize, usize) -> Result<Vec<crate::virtual_geometry::ClusterGeometry>, RenderError>,
    ) -> Result<PageSyncStats, RenderError> {
        let mut st = PageSyncStats::default();
        let keys: Vec<(usize, usize)> = self.data.pool.slot_of.keys().copied().collect();
        for k in keys {
            if !resident(k.0, k.1)
                && let Some(s) = self.data.pool.slot_of.remove(&k)
            {
                self.data.pool.free.push(s);
                st.evicted_pages += 1;
            }
        }
        let mut wanted = Vec::new();
        for (a, dag) in self.data.assets.iter().enumerate() {
            for (p, info) in dag.pages.iter().enumerate() {
                if !info.pinned && resident(a, p) && !self.data.pool.has_slot(a, p) {
                    wanted.push((a, p));
                }
            }
        }
        for (a, p) in wanted {
            let Some(slot) = self.data.pool.free.pop() else {
                st.deferred_pages += 1;
                continue;
            };
            let geoms = fetch(a, p)?;
            let pool = &self.data.pool;
            let vbase = pool.pinned_vertices + slot * pool.vertex_cap;
            let ibase = pool.pinned_indices + slot * pool.index_cap;
            let mut pos: Vec<[f32; 4]> = Vec::new();
            let mut idx: Vec<u32> = Vec::new();
            let mut words = Vec::new();
            for g in &geoms {
                let tris = (g.indices.len() / 3) as u32;
                if tris > super::MAX_CLUSTER_TRIANGLES {
                    return Err(invalid("кластер превышает лимит треугольников"));
                }
                words.push((g.cluster, [tris, (vbase + pos.len()) as u32, (ibase + idx.len()) as u32, 0]));
                pos.extend(g.vertices.iter().map(|v| [v.position[0], v.position[1], v.position[2], 1.0]));
                idx.extend_from_slice(&g.indices);
            }
            if pos.len() > pool.vertex_cap || idx.len() > pool.index_cap {
                return Err(invalid("страница не помещается в слот GPU-пула"));
            }
            r.queue.write_buffer(positions, (vbase * 16) as u64, bytemuck::cast_slice(&pos));
            r.queue.write_buffer(indices, (ibase * 4) as u64, bytemuck::cast_slice(&idx));
            for (c, w) in words {
                let wi = self.data.cluster_word_index(a, c, 4);
                self.data.data[wi] = w;
                r.queue.write_buffer(&self.data_buf, (wi * 16) as u64, bytemuck::cast_slice(&[w]));
            }
            st.uploaded_pages += 1;
            st.uploaded_bytes += pos.len() * 16 + idx.len() * 4;
            self.data.pool.slot_of.insert((a, p), slot);
        }
        let pool = self.data.pool.clone();
        self.data.set_residency(&|a, p| resident(a, p) && pool.has_slot(a, p));
        self.upload_residency(r);
        st.slots_used = pool.used();
        st.slots_total = pool.slots;
        st.resident_groups = self.data.resident_groups();
        Ok(st)
    }
}
