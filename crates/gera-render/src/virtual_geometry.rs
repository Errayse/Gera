//! Детерминированный DAG кластерных LOD, стриминг страниц и выбор разреза по бюджету.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gera_math::{Frustum, Mat4, Vec3};
use serde::{Deserialize, Serialize};

use crate::error::RenderError;
use crate::meshlet::{
    DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES, MeshData, PbrVertex,
    PrimitiveMesh, build_meshlets,
};
use crate::renderer::{
    CameraSpec, GeraRenderer, RenderInstance, RenderLight, RenderMaterial, RenderSceneInput,
};
use crate::visbuffer::{VisBufferOptions, VisBufferRenderedTarget};

fn invalid(msg: impl Into<String>) -> RenderError {
    RenderError::InvalidScene(msg.into())
}

#[derive(Clone, Copy)]
struct Hash64(u64);

impl Hash64 {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn u(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn f(&mut self, v: f32) {
        self.u(u64::from(v.to_bits()));
    }
    fn hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

/// Параметры построения DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DagBuildOptions {
    /// Число соседних кластеров в группе упрощения.
    pub group_size: usize,
}

impl Default for DagBuildOptions {
    fn default() -> Self {
        Self { group_size: 4 }
    }
}

/// Кластер DAG. Геометрия хранится отдельно в странице `page`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LodCluster {
    pub id: usize,
    pub level: u32,
    /// Группа, упростившая более детальные кластеры в этот (None — исходный meshlet).
    pub producer: Option<usize>,
    /// Группа, упрощающая этот кластер на следующем уровне (None — корень).
    pub consumer: Option<usize>,
    pub triangle_count: u32,
    pub bounds: [f32; 4],
    pub page: usize,
}

/// Атомарная единица замены: все `parents` заменяются всеми `children`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LodGroup {
    pub id: usize,
    pub level: u32,
    pub children: Vec<usize>,
    pub parents: Vec<usize>,
    pub bounds: [f32; 4],
    /// Объектная ошибка замены `children` на `parents`.
    pub error: f32,
    pub child_triangles: u32,
    pub parent_triangles: u32,
    /// Страница с детальными кластерами `children`.
    pub page: usize,
}

/// Декодированная геометрия одного кластера.
#[derive(Debug, Clone, PartialEq)]
pub struct ClusterGeometry {
    pub cluster: usize,
    pub vertices: Vec<PbrVertex>,
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageInfo {
    pub id: usize,
    pub clusters: Vec<usize>,
    pub encoded_bytes: usize,
    pub decoded_bytes: usize,
    pub pinned: bool,
    pub checksum: u64,
}

#[derive(Debug, Clone)]
enum Backing {
    Memory(Arc<Vec<Vec<u8>>>),
    File {
        path: PathBuf,
        ranges: Vec<(u64, u64)>,
        file: Arc<Mutex<std::fs::File>>,
    },
}

/// Иерархия кластеров: метаданные DAG и закодированное хранилище страниц.
#[derive(Debug, Clone)]
pub struct ClusterDag {
    pub clusters: Vec<LodCluster>,
    pub groups: Vec<LodGroup>,
    pub roots: Vec<usize>,
    pub pages: Vec<PageInfo>,
    pub bounds: [f32; 4],
    pub original_triangles: u32,
    pub levels: u32,
    pub build_hash: String,
    backing: Backing,
}

type Tri = [u32; 3];

fn pos_key(p: [f32; 3]) -> [u32; 3] {
    p.map(|v| if v == 0.0 { 0 } else { v.to_bits() })
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f64 {
    let x = f64::from(a[0]) - f64::from(b[0]);
    let y = f64::from(a[1]) - f64::from(b[1]);
    let z = f64::from(a[2]) - f64::from(b[2]);
    (x * x + y * y + z * z).sqrt()
}

fn sphere_of(points: &[[f32; 3]], inner: &[[f32; 4]]) -> [f32; 4] {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    let mut add = |p: [f32; 3], r: f32| {
        for k in 0..3 {
            min[k] = min[k].min(f64::from(p[k]) - f64::from(r));
            max[k] = max[k].max(f64::from(p[k]) + f64::from(r));
        }
    };
    for &p in points {
        add(p, 0.0);
    }
    for s in inner {
        add([s[0], s[1], s[2]], s[3]);
    }
    if !min[0].is_finite() {
        return [0.0; 4];
    }
    let c = [
        ((min[0] + max[0]) * 0.5) as f32,
        ((min[1] + max[1]) * 0.5) as f32,
        ((min[2] + max[2]) * 0.5) as f32,
    ];
    let mut r = 0.0_f64;
    for &p in points {
        r = r.max(dist(c, p));
    }
    for s in inner {
        r = r.max(dist(c, [s[0], s[1], s[2]]) + f64::from(s[3]));
    }
    let rf = r as f32;
    [
        c[0],
        c[1],
        c[2],
        if rf > 0.0 { rf * 1.000_01 + 1e-6 } else { 0.0 },
    ]
}

#[derive(Debug, Clone, Copy, Default)]
struct Quadric {
    // Симметричная 4x4 матрица: xx, xy, xz, xw, yy, yz, yw, zz, zw, ww.
    m: [f64; 10],
    area: f64,
}

impl Quadric {
    fn add_plane(&mut self, a: [f64; 3], b: [f64; 3], c: [f64; 3]) {
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len <= 1e-20 {
            return;
        }
        let p = [
            n[0] / len,
            n[1] / len,
            n[2] / len,
            -(n[0] * a[0] + n[1] * a[1] + n[2] * a[2]) / len,
        ];
        let w = len * 0.5;
        let pairs = [
            (0, 0),
            (0, 1),
            (0, 2),
            (0, 3),
            (1, 1),
            (1, 2),
            (1, 3),
            (2, 2),
            (2, 3),
            (3, 3),
        ];
        for (i, (x, y)) in pairs.iter().enumerate() {
            self.m[i] += w * p[*x] * p[*y];
        }
        self.area += w;
    }

    fn merge(&mut self, o: &Self) {
        for i in 0..10 {
            self.m[i] += o.m[i];
        }
        self.area += o.area;
    }

    fn eval(&self, p: [f32; 3]) -> f64 {
        let (x, y, z) = (f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
        let m = &self.m;
        let e = m[0] * x * x
            + 2.0 * m[1] * x * y
            + 2.0 * m[2] * x * z
            + 2.0 * m[3] * x
            + m[4] * y * y
            + 2.0 * m[5] * y * z
            + 2.0 * m[6] * y
            + m[7] * z * z
            + 2.0 * m[8] * z
            + m[9];
        e.max(0.0)
    }
}

#[derive(Clone, Copy, Debug)]
struct Collapse {
    cost: f64,
    u: usize,
    v: usize,
    version_u: u32,
    version_v: u32,
}

impl PartialEq for Collapse {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Collapse {}
impl PartialOrd for Collapse {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Collapse {
    fn cmp(&self, o: &Self) -> Ordering {
        // BinaryHeap — max-heap; инвертируем, чтобы брать минимальную стоимость.
        o.cost
            .total_cmp(&self.cost)
            .then(o.u.cmp(&self.u))
            .then(o.v.cmp(&self.v))
    }
}

struct Topo {
    canon: Vec<u32>,
    positions: Vec<[f32; 3]>,
    members: Vec<Vec<u32>>,
}

impl Topo {
    fn new(mesh: &MeshData) -> Self {
        let mut exact: BTreeMap<[u32; 3], u32> = BTreeMap::new();
        let mut grid: BTreeMap<[i64; 3], Vec<u32>> = BTreeMap::new();
        let mut canon = Vec::with_capacity(mesh.vertices.len());
        let mut positions: Vec<[f32; 3]> = Vec::new();
        let mut members: Vec<Vec<u32>> = Vec::new();
        let mut extent = 0.0_f64;
        for v in &mesh.vertices {
            for x in v.position {
                extent = extent.max(f64::from(x.abs()));
            }
        }
        // Склеиваем почти совпадающие позиции (например, полюса UV-сферы).
        let eps = (extent * 1e-6).max(1e-12);
        let cell = |p: [f32; 3]| p.map(|x| (f64::from(x) / eps).floor() as i64);
        for (i, v) in mesh.vertices.iter().enumerate() {
            let k = pos_key(v.position);
            let mut found = exact.get(&k).copied();
            let gc = cell(v.position);
            if found.is_none() {
                'search: for x in -1..=1 {
                    for y in -1..=1 {
                        for z in -1..=1 {
                            let key = [
                                gc[0].saturating_add(x),
                                gc[1].saturating_add(y),
                                gc[2].saturating_add(z),
                            ];
                            if let Some(list) = grid.get(&key) {
                                for &c in list {
                                    if dist(positions[c as usize], v.position) <= eps {
                                        found = Some(c);
                                        break 'search;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let c = found.unwrap_or_else(|| {
                positions.push(v.position);
                members.push(Vec::new());
                let c = (positions.len() - 1) as u32;
                grid.entry(gc).or_default().push(c);
                c
            });
            exact.entry(k).or_insert(c);
            members[c as usize].push(i as u32);
            canon.push(c);
        }
        Self {
            canon,
            positions,
            members,
        }
    }
}

struct Simplifier<'a> {
    topo: &'a Topo,
    local: Vec<u32>,
    tris: Vec<[usize; 3]>,
    alive: Vec<bool>,
    incident: Vec<Vec<usize>>,
    locked: Vec<bool>,
    boundary: Vec<bool>,
    quadrics: Vec<Quadric>,
    versions: Vec<u32>,
    removed: Vec<Option<usize>>,
    heap: BinaryHeap<Collapse>,
}

impl<'a> Simplifier<'a> {
    fn p(&self, i: usize) -> [f32; 3] {
        self.topo.positions[self.local[i] as usize]
    }

    fn neighbors(&self, i: usize) -> Vec<usize> {
        let mut out = Vec::new();
        for &t in &self.incident[i] {
            if self.alive[t] {
                for &v in &self.tris[t] {
                    if v != i && !out.contains(&v) {
                        out.push(v);
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }

    fn edge_faces(&self, u: usize, v: usize) -> usize {
        self.incident[u]
            .iter()
            .filter(|&&t| self.alive[t] && self.tris[t].contains(&v))
            .count()
    }

    fn push_candidates(&mut self, u: usize) {
        if self.removed[u].is_some() {
            return;
        }
        for v in self.neighbors(u) {
            for (a, b) in [(u, v), (v, u)] {
                if self.locked[a] || self.removed[a].is_some() || self.removed[b].is_some() {
                    continue;
                }
                if self.boundary[a] && self.edge_faces(a, b) != 1 {
                    continue;
                }
                let mut q = self.quadrics[a];
                let qa = q;
                q.merge(&self.quadrics[b]);
                let len2 = dist(self.p(a), self.p(b)).powi(2);
                // Малый штраф длины ребра стабилизирует выбор на плоских участках.
                let scale = q.area.max(1e-20);
                let cost = q.eval(self.p(b)) / scale + len2 * 1e-4;
                let _ = qa;
                self.heap.push(Collapse {
                    cost,
                    u: a,
                    v: b,
                    version_u: self.versions[a],
                    version_v: self.versions[b],
                });
            }
        }
    }

    fn normal(&self, a: usize, b: usize, c: usize) -> [f64; 3] {
        let (a, b, c) = (self.p(a), self.p(b), self.p(c));
        let u = [
            f64::from(b[0] - a[0]),
            f64::from(b[1] - a[1]),
            f64::from(b[2] - a[2]),
        ];
        let v = [
            f64::from(c[0] - a[0]),
            f64::from(c[1] - a[1]),
            f64::from(c[2] - a[2]),
        ];
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    }

    fn valid(&self, u: usize, v: usize) -> bool {
        let nu = self.neighbors(u);
        let nv = self.neighbors(v);
        if !nu.contains(&v) {
            return false;
        }
        let mut opposites = Vec::new();
        let mut shared = 0;
        for &t in &self.incident[u] {
            if !self.alive[t] {
                continue;
            }
            let tr = self.tris[t];
            if tr.contains(&v) {
                shared += 1;
                for x in tr {
                    if x != u && x != v {
                        opposites.push(x);
                    }
                }
            }
        }
        if shared == 0 || shared > 2 {
            return false;
        }
        opposites.sort_unstable();
        opposites.dedup();
        let common: Vec<usize> = nu
            .iter()
            .copied()
            .filter(|x| nv.binary_search(x).is_ok())
            .collect();
        if common != opposites {
            return false;
        }
        if self.boundary[u] && self.boundary[v] && shared != 1 {
            return false;
        }
        for &t in &self.incident[u] {
            if !self.alive[t] || self.tris[t].contains(&v) {
                continue;
            }
            let old = self.tris[t];
            let new = old.map(|x| if x == u { v } else { x });
            let a = self.normal(old[0], old[1], old[2]);
            let b = self.normal(new[0], new[1], new[2]);
            let la = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            let lb = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2]).sqrt();
            if lb <= 1e-20 {
                return false;
            }
            let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            if la > 1e-20 && dot <= 0.2 * la * lb {
                return false;
            }
        }
        true
    }
}

struct Simplified {
    triangles: Vec<Tri>,
    error: f64,
}

fn simplify_group(
    topo: &Topo,
    vertices: &[PbrVertex],
    input: &[Tri],
    locked_global: &BTreeSet<u32>,
    boundary_edges: &BTreeSet<(u32, u32)>,
    accumulated: &mut [f64],
) -> Simplified {
    let mut map: BTreeMap<u32, usize> = BTreeMap::new();
    let mut local = Vec::new();
    let mut tris = Vec::with_capacity(input.len());
    for t in input {
        let mut out = [0usize; 3];
        for k in 0..3 {
            let c = topo.canon[t[k] as usize];
            out[k] = *map.entry(c).or_insert_with(|| {
                local.push(c);
                local.len() - 1
            });
        }
        tris.push(out);
    }
    let n = local.len();
    let mut s = Simplifier {
        topo,
        locked: local.iter().map(|c| locked_global.contains(c)).collect(),
        boundary: vec![false; n],
        local,
        alive: vec![true; tris.len()],
        incident: vec![Vec::new(); n],
        quadrics: vec![Quadric::default(); n],
        versions: vec![0; n],
        removed: vec![None; n],
        heap: BinaryHeap::new(),
        tris,
    };
    for t in 0..s.tris.len() {
        let tr = s.tris[t];
        for k in 0..3 {
            if !s.incident[tr[k]].contains(&t) {
                s.incident[tr[k]].push(t);
            }
            let a = tr[k];
            let b = tr[(k + 1) % 3];
            let (ga, gb) = (s.local[a], s.local[b]);
            if boundary_edges.contains(&(ga.min(gb), ga.max(gb))) {
                s.boundary[a] = true;
                s.boundary[b] = true;
            }
        }
        let conv = |i: usize| s.p(i).map(f64::from);
        let (a, b, c) = (conv(tr[0]), conv(tr[1]), conv(tr[2]));
        let mut seen = [usize::MAX; 3];
        for k in 0..3 {
            if !seen[..k].contains(&tr[k]) {
                s.quadrics[tr[k]].add_plane(a, b, c);
            }
            seen[k] = tr[k];
        }
    }
    // Накопленные квадратики предыдущих уровней не нужны: ошибка вершин передаётся через accumulated.
    for i in 0..n {
        s.push_candidates(i);
    }

    let mut alive_count = s.tris.len();
    let target = (alive_count / 2).max(1);
    let mut error = 0.0_f64;
    let mut local_acc: Vec<f64> = s.local.iter().map(|&c| accumulated[c as usize]).collect();

    while alive_count > target {
        let Some(c) = s.heap.pop() else { break };
        let (u, v) = (c.u, c.v);
        if s.removed[u].is_some()
            || s.removed[v].is_some()
            || c.version_u != s.versions[u]
            || c.version_v != s.versions[v]
        {
            continue;
        }
        if !s.valid(u, v) {
            continue;
        }
        let area = s.quadrics[u].area;
        let deviation = if area > 1e-20 {
            (s.quadrics[u].eval(s.p(v)) / area).sqrt()
        } else {
            0.0
        };
        // Суммарная оценка: предыдущая ошибка + отклонение от исходных плоскостей группы.
        let moved = local_acc[u] + deviation;
        local_acc[v] = local_acc[v].max(moved);
        error = error.max(local_acc[v]);

        let inc = std::mem::take(&mut s.incident[u]);
        for t in inc {
            if !s.alive[t] {
                continue;
            }
            if s.tris[t].contains(&v) {
                s.alive[t] = false;
                alive_count -= 1;
            } else {
                for index in &mut s.tris[t] {
                    if *index == u {
                        *index = v;
                    }
                }
                s.incident[v].push(t);
            }
        }
        s.removed[u] = Some(v);
        let qu = s.quadrics[u];
        s.quadrics[v].merge(&qu);
        let bv = s.boundary[v] || s.boundary[u];
        s.boundary[v] = bv;
        s.incident[v].retain(|&t| s.alive[t]);
        let mut dirty = s.neighbors(v);
        dirty.push(v);
        for &d in &dirty {
            s.versions[d] = s.versions[d].wrapping_add(1);
        }
        // Перегенерируем рёбра окрестности; устаревшие записи отбрасываются по версиям.
        for &d in &dirty {
            if d == v {
                s.push_candidates(d);
            } else {
                push_edge(&mut s, d, v);
            }
        }
    }

    for i in 0..n {
        if s.removed[i].is_none() {
            accumulated[s.local[i] as usize] = local_acc[i];
        }
    }

    let final_of = |mut i: usize| {
        while let Some(next) = s.removed[i] {
            i = next;
        }
        i
    };

    let mut out = Vec::with_capacity(alive_count);
    for (ti, t) in input.iter().enumerate() {
        if !s.alive[ti] {
            continue;
        }
        let mut nt = [0u32; 3];
        for k in 0..3 {
            let orig = t[k];
            let c = topo.canon[orig as usize];
            let li = map.get(&c).copied().unwrap_or(0);
            let fi = final_of(li);
            if fi == li {
                nt[k] = orig;
            } else {
                let fc = s.local[fi];
                let n0 = vertices[orig as usize].normal;
                let mut best = topo.members[fc as usize][0];
                let mut best_dot = f32::NEG_INFINITY;
                for &m in &topo.members[fc as usize] {
                    let n1 = vertices[m as usize].normal;
                    let d = n0[0] * n1[0] + n0[1] * n1[1] + n0[2] * n1[2];
                    if d > best_dot {
                        best_dot = d;
                        best = m;
                    }
                }
                nt[k] = best;
            }
        }
        out.push(nt);
    }
    Simplified {
        triangles: out,
        error,
    }
}

fn push_edge(s: &mut Simplifier<'_>, u: usize, v: usize) {
    if s.removed[u].is_some() || s.removed[v].is_some() {
        return;
    }
    for (a, b) in [(u, v), (v, u)] {
        if s.locked[a] {
            continue;
        }
        if s.boundary[a] && s.edge_faces(a, b) != 1 {
            continue;
        }
        let mut q = s.quadrics[a];
        q.merge(&s.quadrics[b]);
        let len2 = dist(s.p(a), s.p(b)).powi(2);
        let cost = q.eval(s.p(b)) / q.area.max(1e-20) + len2 * 1e-4;
        s.heap.push(Collapse {
            cost,
            u: a,
            v: b,
            version_u: s.versions[a],
            version_v: s.versions[b],
        });
    }
}

struct Builder {
    clusters: Vec<LodCluster>,
    groups: Vec<LodGroup>,
    triangles: Vec<Vec<Tri>>,
}

impl Builder {
    fn add_clusters(
        &mut self,
        mesh: &MeshData,
        tris: &[Tri],
        level: u32,
        producer: Option<usize>,
    ) -> Vec<usize> {
        let indices: Vec<u32> = tris.iter().flatten().copied().collect();
        let ml = build_meshlets(
            &mesh.vertices,
            &indices,
            DEFAULT_MAX_MESHLET_VERTICES,
            DEFAULT_MAX_MESHLET_TRIANGLES,
        );
        let mut out = Vec::new();
        for m in &ml.meshlets {
            let mut ct = Vec::with_capacity(m.triangle_count as usize);
            for t in 0..m.triangle_count as usize {
                let base = m.triangle_offset as usize + t * 3;
                let mut tri = [0u32; 3];
                for (k, slot) in tri.iter_mut().enumerate() {
                    let local = ml.meshlet_triangles[base + k] as usize;
                    *slot = ml.meshlet_vertices[m.vertex_offset as usize + local];
                }
                ct.push(tri);
            }
            let id = self.clusters.len();
            self.clusters.push(LodCluster {
                id,
                level,
                producer,
                consumer: None,
                triangle_count: ct.len() as u32,
                bounds: m.bounding_sphere,
                page: 0,
            });
            self.triangles.push(ct);
            out.push(id);
        }
        out
    }

    fn partition(&self, topo: &Topo, current: &[usize], group_size: usize) -> Vec<Vec<usize>> {
        if current.len() <= group_size + 1 {
            return vec![current.to_vec()];
        }
        let mut owners: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (i, &c) in current.iter().enumerate() {
            for t in &self.triangles[c] {
                for &v in t {
                    let list = owners.entry(topo.canon[v as usize]).or_default();
                    if list.last() != Some(&i) && !list.contains(&i) {
                        list.push(i);
                    }
                }
            }
        }
        let mut adj: Vec<BTreeMap<usize, u32>> = vec![BTreeMap::new(); current.len()];
        for list in owners.values() {
            for x in 0..list.len() {
                for y in x + 1..list.len() {
                    let (a, b) = (list[x], list[y]);
                    *adj[a].entry(b).or_default() += 1;
                    *adj[b].entry(a).or_default() += 1;
                }
            }
        }
        let mut used = vec![false; current.len()];
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for seed in 0..current.len() {
            if used[seed] {
                continue;
            }
            used[seed] = true;
            let mut g = vec![seed];
            while g.len() < group_size {
                let mut scores: BTreeMap<usize, u32> = BTreeMap::new();
                for &a in &g {
                    for (&b, &w) in &adj[a] {
                        if !used[b] {
                            let pa = self.clusters[current[a]].producer;
                            let pb = self.clusters[current[b]].producer;
                            // Предпочитаем объединять кластеры разных прежних групп,
                            // чтобы освободить ранее зафиксированные границы.
                            let bonus = if pa != pb && pa.is_some() { 2 } else { 0 };
                            *scores.entry(b).or_default() += w * 2 + bonus;
                        }
                    }
                }
                let mut best: Option<(usize, u32)> = None;
                for (b, score) in scores {
                    if best.is_none_or(|(_, bs)| score > bs) {
                        best = Some((b, score));
                    }
                }
                match best {
                    Some((b, _)) => {
                        used[b] = true;
                        g.push(b);
                    }
                    None => break,
                }
            }
            groups.push(g);
        }
        // Маленькие остатки присоединяем к соседней группе.
        let mut group_of = vec![0usize; current.len()];
        for (gi, g) in groups.iter().enumerate() {
            for &c in g {
                group_of[c] = gi;
            }
        }
        for gi in 0..groups.len() {
            if groups[gi].is_empty() || groups[gi].len() >= 2 {
                continue;
            }
            let c = groups[gi][0];
            let mut best: Option<(usize, u32)> = None;
            let mut scores: BTreeMap<usize, u32> = BTreeMap::new();
            for (&n, &w) in &adj[c] {
                if group_of[n] != gi {
                    *scores.entry(group_of[n]).or_default() += w;
                }
            }
            for (target, score) in scores {
                if groups[target].len() < group_size * 2 && best.is_none_or(|(_, b)| score > b) {
                    best = Some((target, score));
                }
            }
            if let Some((target, _)) = best {
                groups[target].push(c);
                groups[gi].clear();
                group_of[c] = target;
            }
        }
        groups
            .into_iter()
            .filter(|g| !g.is_empty())
            .map(|g| g.into_iter().map(|i| current[i]).collect())
            .collect()
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn encode_page(geoms: &[ClusterGeometry]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GVGP");
    put_u32(&mut out, geoms.len() as u32);
    for g in geoms {
        put_u32(&mut out, g.cluster as u32);
        put_u32(&mut out, g.vertices.len() as u32);
        put_u32(&mut out, g.indices.len() as u32);
        out.extend_from_slice(bytemuck::cast_slice(&g.vertices));
        for &i in &g.indices {
            // Meshlet: не более 64 вершин, индекс укладывается в u8.
            out.push(i as u8);
        }
    }
    let mut h = Hash64::new();
    h.bytes(&out);
    out.extend_from_slice(&h.0.to_le_bytes());
    out
}

struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], RenderError> {
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| invalid("переполнение смещения страницы"))?;
        let s = self
            .b
            .get(self.at..end)
            .ok_or_else(|| invalid("страница виртуальной геометрии обрезана"))?;
        self.at = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, RenderError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn f32(&mut self) -> Result<f32, RenderError> {
        Ok(f32::from_bits(self.u32()?))
    }
}

fn decode_page(bytes: &[u8], info: &PageInfo) -> Result<Vec<ClusterGeometry>, RenderError> {
    if bytes.len() < 16 {
        return Err(invalid(format!("страница {} слишком короткая", info.id)));
    }
    let (body, tail) = bytes.split_at(bytes.len() - 8);
    let mut h = Hash64::new();
    h.bytes(body);
    let mut stored = [0u8; 8];
    stored.copy_from_slice(tail);
    if h.0 != u64::from_le_bytes(stored) || h.0 != info.checksum {
        return Err(invalid(format!(
            "контрольная сумма страницы {} не совпадает",
            info.id
        )));
    }
    let mut c = Cursor { b: body, at: 0 };
    if c.take(4)? != b"GVGP" {
        return Err(invalid("неверная сигнатура страницы VG"));
    }
    let count = c.u32()? as usize;
    if count != info.clusters.len() {
        return Err(invalid("число кластеров страницы не совпадает"));
    }
    let mut out = Vec::with_capacity(count);
    for &expected_cluster in &info.clusters {
        let cluster = c.u32()? as usize;
        let vc = c.u32()? as usize;
        let ic = c.u32()? as usize;
        if cluster != expected_cluster || vc > 255 || !ic.is_multiple_of(3) {
            return Err(invalid("повреждённый кластер страницы VG"));
        }
        let mut vertices = Vec::with_capacity(vc);
        for _ in 0..vc {
            vertices.push(PbrVertex {
                position: [c.f32()?, c.f32()?, c.f32()?],
                normal: [c.f32()?, c.f32()?, c.f32()?],
                uv: [c.f32()?, c.f32()?],
                tangent: [c.f32()?, c.f32()?, c.f32()?, c.f32()?],
            });
        }
        let mut indices = Vec::with_capacity(ic);
        for &i in c.take(ic)? {
            if usize::from(i) >= vc {
                return Err(invalid("индекс страницы VG вне диапазона"));
            }
            indices.push(u32::from(i));
        }
        out.push(ClusterGeometry {
            cluster,
            vertices,
            indices,
        });
    }
    if c.at != body.len() {
        return Err(invalid("лишние данные в странице VG"));
    }
    Ok(out)
}

impl ClusterDag {
    pub fn build(mesh: &MeshData, options: DagBuildOptions) -> Result<Self, RenderError> {
        if !(2..=32).contains(&options.group_size) {
            return Err(invalid("group_size должен быть в диапазоне 2..=32"));
        }
        if mesh.indices.is_empty() || !mesh.indices.len().is_multiple_of(3) {
            return Err(invalid(
                "меш должен содержать непустой список треугольных индексов",
            ));
        }
        if mesh.vertices.len() > u32::MAX as usize || mesh.indices.len() / 3 > u32::MAX as usize / 2
        {
            return Err(invalid("меш слишком большой для виртуальной геометрии"));
        }
        if mesh
            .indices
            .iter()
            .any(|&i| i as usize >= mesh.vertices.len())
        {
            return Err(invalid("индекс меша вне диапазона вершин"));
        }
        for v in &mesh.vertices {
            if v.position
                .iter()
                .chain(v.normal.iter())
                .chain(v.uv.iter())
                .chain(v.tangent.iter())
                .any(|x| !x.is_finite())
            {
                return Err(invalid("вершина меша содержит NaN или бесконечность"));
            }
        }
        let topo = Topo::new(mesh);
        let mut input: Vec<Tri> = Vec::new();
        for t in mesh.indices.as_chunks::<3>().0 {
            let a = topo.canon[t[0] as usize];
            let b = topo.canon[t[1] as usize];
            let c = topo.canon[t[2] as usize];
            if a != b && b != c && a != c {
                input.push(*t);
            }
        }
        if input.is_empty() {
            return Err(invalid("меш не содержит невырожденных треугольников"));
        }
        let mut edge_count: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for t in &input {
            for k in 0..3 {
                let a = topo.canon[t[k] as usize];
                let b = topo.canon[t[(k + 1) % 3] as usize];
                *edge_count.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        let boundary_edges: BTreeSet<(u32, u32)> = edge_count
            .into_iter()
            .filter(|&(_, n)| n == 1)
            .map(|(e, _)| e)
            .collect();

        let mut b = Builder {
            clusters: Vec::new(),
            groups: Vec::new(),
            triangles: Vec::new(),
        };
        let mut current = b.add_clusters(mesh, &input, 0, None);
        let mut accumulated = vec![0.0_f64; topo.positions.len()];
        let mut level = 0u32;
        let mut force_single = false;

        while current.len() > 1 && level < 64 {
            let partitions = if force_single {
                vec![current.clone()]
            } else {
                b.partition(&topo, &current, options.group_size)
            };
            let mut owners: BTreeMap<u32, usize> = BTreeMap::new();
            let mut locked = BTreeSet::new();
            for (gi, g) in partitions.iter().enumerate() {
                for &c in g {
                    for t in &b.triangles[c] {
                        for &v in t {
                            let cv = topo.canon[v as usize];
                            match owners.get(&cv) {
                                Some(&prev) if prev != gi => {
                                    locked.insert(cv);
                                }
                                Some(_) => {}
                                None => {
                                    owners.insert(cv, gi);
                                }
                            }
                        }
                    }
                }
            }

            let mut next = Vec::new();
            let mut progress = false;
            for g in partitions {
                let tris: Vec<Tri> = g
                    .iter()
                    .flat_map(|&c| b.triangles[c].iter().copied())
                    .collect();
                let saved: Vec<(usize, f64)> = {
                    let mut set = BTreeSet::new();
                    for t in &tris {
                        for &v in t {
                            set.insert(topo.canon[v as usize] as usize);
                        }
                    }
                    set.into_iter().map(|i| (i, accumulated[i])).collect()
                };
                let simp = simplify_group(
                    &topo,
                    &mesh.vertices,
                    &tris,
                    &locked,
                    &boundary_edges,
                    &mut accumulated,
                );
                let before = tris.len();
                // Отбрасываем вариант без заметного сокращения и переносим кластеры дальше.
                if simp.triangles.is_empty() || simp.triangles.len() * 10 > before * 9 {
                    for (i, e) in saved {
                        accumulated[i] = e;
                    }
                    next.extend(g);
                    continue;
                }
                let mut inner = Vec::new();
                let mut error = simp.error;
                let mut points = Vec::new();
                for &c in &g {
                    inner.push(b.clusters[c].bounds);
                    if let Some(p) = b.clusters[c].producer {
                        inner.push(b.groups[p].bounds);
                        error = error.max(f64::from(b.groups[p].error));
                    }
                    for t in &b.triangles[c] {
                        for &v in t {
                            points.push(mesh.vertices[v as usize].position);
                        }
                    }
                }
                let bounds = sphere_of(&points, &inner);
                let mut err32 = error as f32;
                for &c in &g {
                    if let Some(p) = b.clusters[c].producer {
                        err32 = err32.max(b.groups[p].error);
                    }
                }
                let gid = b.groups.len();
                let parents = b.add_clusters(mesh, &simp.triangles, level + 1, Some(gid));
                for &c in &g {
                    b.clusters[c].consumer = Some(gid);
                }
                b.groups.push(LodGroup {
                    id: gid,
                    level,
                    children: g,
                    parents: parents.clone(),
                    bounds,
                    error: err32,
                    child_triangles: before as u32,
                    parent_triangles: simp.triangles.len() as u32,
                    page: 0,
                });
                next.extend(parents);
                progress = true;
            }
            current = next;
            level += 1;
            if !progress {
                if force_single || partitions_single_impossible(&current) {
                    break;
                }
                force_single = true;
            } else {
                force_single = false;
            }
        }

        // Страницы: детальные потомки каждой группы лежат в одной странице.
        let roots: Vec<usize> = b
            .clusters
            .iter()
            .filter(|c| c.consumer.is_none())
            .map(|c| c.id)
            .collect();
        let mut page_sets: Vec<(Vec<usize>, bool)> = Vec::new();
        for chunk in roots.chunks(options.group_size) {
            page_sets.push((chunk.to_vec(), true));
        }
        for g in &mut b.groups {
            g.page = page_sets.len();
            page_sets.push((g.children.clone(), false));
        }

        let mut pages = Vec::new();
        let mut encoded = Vec::new();
        for (pid, (set, pinned)) in page_sets.into_iter().enumerate() {
            let mut geoms = Vec::new();
            let mut decoded_bytes = 0;
            for &cid in &set {
                b.clusters[cid].page = pid;
                let mut remap: BTreeMap<u32, u32> = BTreeMap::new();
                let mut vertices = Vec::new();
                let mut indices = Vec::new();
                for t in &b.triangles[cid] {
                    for &v in t {
                        let idx = *remap.entry(v).or_insert_with(|| {
                            let mut vertex = mesh.vertices[v as usize];
                            vertex.position = topo.positions[topo.canon[v as usize] as usize];
                            vertices.push(vertex);
                            (vertices.len() - 1) as u32
                        });
                        indices.push(idx);
                    }
                }
                decoded_bytes +=
                    vertices.len() * std::mem::size_of::<PbrVertex>() + indices.len() * 4;
                geoms.push(ClusterGeometry {
                    cluster: cid,
                    vertices,
                    indices,
                });
            }
            let bytes = encode_page(&geoms);
            let mut h = Hash64::new();
            h.bytes(&bytes[..bytes.len() - 8]);
            pages.push(PageInfo {
                id: pid,
                clusters: set,
                encoded_bytes: bytes.len(),
                decoded_bytes,
                pinned,
                checksum: h.0,
            });
            encoded.push(bytes);
        }

        let all_points: Vec<[f32; 3]> = input
            .iter()
            .flat_map(|t| t.iter().map(|&v| mesh.vertices[v as usize].position))
            .collect();
        let inner: Vec<[f32; 4]> = b.groups.iter().map(|g| g.bounds).collect();
        let bounds = sphere_of(&all_points, &inner);
        let levels = b.clusters.iter().map(|c| c.level + 1).max().unwrap_or(0);
        let mut h = Hash64::new();
        h.bytes(b"gera-cluster-dag-v1");
        for p in &pages {
            h.u(p.checksum);
        }
        for g in &b.groups {
            h.u(g.id as u64);
            h.f(g.error);
            for &x in &g.bounds {
                h.f(x);
            }
            for &c in g.children.iter().chain(g.parents.iter()) {
                h.u(c as u64);
            }
        }
        Ok(Self {
            clusters: b.clusters,
            groups: b.groups,
            roots,
            pages,
            bounds,
            original_triangles: (mesh.indices.len() / 3) as u32,
            levels,
            build_hash: h.hex(),
            backing: Backing::Memory(Arc::new(encoded)),
        })
    }

    /// Перенести закодированные страницы в файл; дальнейший стриминг читает их с диска.
    pub fn spill_to_file(&mut self, path: &Path) -> Result<(), RenderError> {
        let mut data = Vec::new();
        data.extend_from_slice(b"GVG1");
        let mut ranges = Vec::new();
        for p in 0..self.pages.len() {
            let bytes = self.read_encoded(p)?;
            while data.len() % 16 != 0 {
                data.push(0);
            }
            ranges.push((data.len() as u64, bytes.len() as u64));
            data.extend_from_slice(&bytes);
        }
        std::fs::write(path, &data)
            .map_err(|e| invalid(format!("запись {}: {e}", path.display())))?;
        let file = std::fs::File::open(path)
            .map_err(|e| invalid(format!("открытие {}: {e}", path.display())))?;
        self.backing = Backing::File {
            path: path.to_path_buf(),
            ranges,
            file: Arc::new(Mutex::new(file)),
        };
        Ok(())
    }

    pub fn is_file_backed(&self) -> bool {
        matches!(self.backing, Backing::File { .. })
    }

    fn read_encoded(&self, page: usize) -> Result<Vec<u8>, RenderError> {
        match &self.backing {
            Backing::Memory(v) => v
                .get(page)
                .cloned()
                .ok_or_else(|| invalid(format!("нет страницы {page}"))),
            Backing::File { path, ranges, file } => {
                let &(off, len) = ranges
                    .get(page)
                    .ok_or_else(|| invalid(format!("нет страницы {page}")))?;
                let mut f = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut out = vec![0u8; len as usize];
                f.seek(SeekFrom::Start(off))
                    .and_then(|_| f.read_exact(&mut out))
                    .map_err(|e| invalid(format!("чтение {}: {e}", path.display())))?;
                Ok(out)
            }
        }
    }

    /// Прочитать и проверить страницу напрямую из хранилища, минуя кеш.
    pub fn load_page(&self, page: usize) -> Result<Vec<ClusterGeometry>, RenderError> {
        let info = self
            .pages
            .get(page)
            .ok_or_else(|| invalid(format!("нет страницы {page}")))?;
        let raw = compress::decompress_page(&self.read_encoded(page)?)
            .map_err(|e| invalid(format!("страница {page}: {e}")))?;
        decode_page(&raw, info)
    }

    /// Сжать страницы в памяти кодеком GVGZ (Этап 16). Хэш страниц не меняется:
    /// он считается по распакованным байтам. Возвращает (байты до, байты после).
    pub fn compress_pages(&mut self) -> Result<(usize, usize), RenderError> {
        let mut pages = Vec::with_capacity(self.pages.len());
        let (mut before, mut after) = (0usize, 0usize);
        for p in 0..self.pages.len() {
            let enc = self.read_encoded(p)?;
            let raw = compress::decompress_page(&enc).map_err(|e| invalid(format!("страница {p}: {e}")))?;
            let c = compress::compress_page(&raw);
            before += raw.len();
            after += c.len();
            self.pages[p].encoded_bytes = c.len();
            pages.push(c);
        }
        self.backing = Backing::Memory(Arc::new(pages));
        Ok((before, after))
    }

    /// Сколько страниц хранится в сжатом виде.
    pub fn compressed_pages(&self) -> usize {
        (0..self.pages.len())
            .filter(|&p| self.read_encoded(p).is_ok_and(|b| compress::is_compressed(&b)))
            .count()
    }

    pub fn root_triangles(&self) -> u32 {
        self.roots
            .iter()
            .map(|&c| self.clusters[c].triangle_count)
            .sum()
    }

    pub fn pinned_bytes(&self) -> usize {
        self.pages
            .iter()
            .filter(|p| p.pinned)
            .map(|p| p.decoded_bytes)
            .sum()
    }

    pub fn total_page_bytes(&self) -> usize {
        self.pages.iter().map(|p| p.encoded_bytes).sum()
    }

    pub fn summary(&self) -> DagSummary {
        let mut level_clusters = vec![0usize; self.levels as usize];
        let mut level_triangles = vec![0u32; self.levels as usize];
        for c in &self.clusters {
            level_clusters[c.level as usize] += 1;
            level_triangles[c.level as usize] += c.triangle_count;
        }
        DagSummary {
            original_triangles: self.original_triangles,
            root_triangles: self.root_triangles(),
            clusters: self.clusters.len(),
            groups: self.groups.len(),
            levels: self.levels,
            pages: self.pages.len(),
            encoded_bytes: self.total_page_bytes(),
            level_clusters,
            level_triangles,
            build_hash: self.build_hash.clone(),
        }
    }
}

fn partitions_single_impossible(current: &[usize]) -> bool {
    current.len() <= 1
}

/// Краткая JSON-сводка DAG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DagSummary {
    pub original_triangles: u32,
    pub root_triangles: u32,
    pub clusters: usize,
    pub groups: usize,
    pub levels: u32,
    pub pages: usize,
    pub encoded_bytes: usize,
    pub level_clusters: Vec<usize>,
    pub level_triangles: Vec<u32>,
    pub build_hash: String,
}

/// Параметры выбора разреза DAG для кадра.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LodView {
    pub camera_position: [f32; 3],
    pub camera_target: [f32; 3],
    pub camera_up: [f32; 3],
    pub fov_deg: f32,
    pub near: f32,
    pub far: f32,
    pub width: u32,
    pub height: u32,
    /// Допустимая экранная ошибка в пикселях.
    pub error_threshold: f32,
    /// Жёсткий бюджет треугольников на весь кадр.
    pub triangle_budget: u32,
    pub frustum_culling: bool,
}

impl Default for LodView {
    fn default() -> Self {
        Self {
            camera_position: [0.0, 0.0, 8.0],
            camera_target: [0.0; 3],
            camera_up: [0.0, 1.0, 0.0],
            fov_deg: 50.0,
            near: 0.05,
            far: 500.0,
            width: 320,
            height: 240,
            error_threshold: 1.0,
            triangle_budget: 10_000,
            frustum_culling: true,
        }
    }
}

impl LodView {
    pub fn set_camera(&mut self, c: &CameraSpec) {
        self.camera_position = c.position.to_array();
        self.camera_target = c.target.to_array();
        self.camera_up = c.up.to_array();
        self.fov_deg = c.fov_deg;
        self.near = c.near;
        self.far = c.far;
    }

    pub fn camera(&self) -> CameraSpec {
        CameraSpec {
            position: Vec3::from_array(self.camera_position),
            target: Vec3::from_array(self.camera_target),
            up: Vec3::from_array(self.camera_up),
            fov_deg: self.fov_deg,
            near: self.near,
            far: self.far,
        }
    }

    pub(crate) fn validate_for_culling(&self) -> Result<(), RenderError> {
        self.validate()
    }

    fn validate(&self) -> Result<(), RenderError> {
        let finite = self
            .camera_position
            .iter()
            .chain(self.camera_target.iter())
            .chain(self.camera_up.iter())
            .all(|x| x.is_finite());
        if !finite
            || !self.fov_deg.is_finite()
            || self.fov_deg <= 0.0
            || self.fov_deg >= 180.0
            || !self.near.is_finite()
            || self.near <= 0.0
            || !self.far.is_finite()
            || self.far <= self.near
            || !self.error_threshold.is_finite()
            || self.error_threshold < 0.0
            || self.width == 0
            || self.height == 0
        {
            return Err(invalid("некорректные параметры камеры или LOD"));
        }
        Ok(())
    }
}

/// Экземпляр виртуализированного меша.
#[derive(Debug, Clone, Copy)]
pub struct VgInstance {
    pub asset: usize,
    pub model: Mat4,
    pub material_id: u32,
    pub entity_id: u32,
}

/// Выбранный разрез DAG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LodSelection {
    /// Выбранные кластеры для каждого экземпляра.
    pub clusters: Vec<Vec<usize>>,
    pub refined_groups: Vec<Vec<usize>>,
    pub triangles: u32,
    pub triangle_budget: u32,
    pub culled_instances: u32,
    pub budget_limited: bool,
    /// Максимальная экранная ошибка среди ещё не уточнённых доступных групп.
    pub max_remaining_error: f32,
    pub missing_pages: usize,
    pub lod_hash: String,
    #[serde(skip)]
    pub refinement_order: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Debug)]
struct Refine {
    priority: f64,
    instance: usize,
    group: usize,
}
impl PartialEq for Refine {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}
impl Eq for Refine {}
impl PartialOrd for Refine {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Refine {
    fn cmp(&self, o: &Self) -> Ordering {
        self.priority
            .total_cmp(&o.priority)
            .then(o.instance.cmp(&self.instance))
            .then(o.group.cmp(&self.group))
    }
}

fn model_scale(m: Mat4) -> f32 {
    m.x_axis
        .truncate()
        .length()
        .max(m.y_axis.truncate().length())
        .max(m.z_axis.truncate().length())
}

/// Экранная ошибка группы в пикселях.
pub fn projected_error(group: &LodGroup, model: Mat4, view: &LodView) -> f32 {
    let scale = model_scale(model);
    let center =
        model.transform_point3(Vec3::new(group.bounds[0], group.bounds[1], group.bounds[2]));
    let camera = Vec3::from_array(view.camera_position);
    let d = (center.distance(camera) - group.bounds[3] * scale).max(view.near);
    let focal = view.height as f32 / (2.0 * (view.fov_deg.to_radians() * 0.5).tan());
    group.error * scale * focal / d
}

/// Ограничения стриминга.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamConfig {
    /// Максимум декодированных байт в резидентном кеше.
    pub memory_bytes: usize,
    /// Мягкий лимит загруженных байт за кадр; минимум одна страница для продвижения.
    pub max_bytes_per_frame: usize,
    pub max_pages_per_frame: usize,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            memory_bytes: 64 * 1024 * 1024,
            max_bytes_per_frame: 4 * 1024 * 1024,
            max_pages_per_frame: 256,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamStats {
    pub frame: u64,
    pub loaded_pages: usize,
    pub loaded_bytes: usize,
    pub evicted_pages: usize,
    pub resident_pages: usize,
    pub resident_bytes: usize,
    pub pending_pages: usize,
    pub total_loads: u64,
    pub total_evictions: u64,
}

#[derive(Debug, Clone)]
struct Resident {
    data: Vec<ClusterGeometry>,
    last_used: u64,
    /// Последний приоритет из обратной связи GPU (0 — запрошено CPU-разрезом).
    priority: f32,
}

/// Кеш страниц кластеров для нескольких DAG с LRU-вытеснением.
#[derive(Debug, Clone)]
pub struct GeometryStreamer {
    config: StreamConfig,
    resident: Vec<BTreeMap<usize, Resident>>,
    resident_bytes: usize,
    stats: StreamStats,
}

impl GeometryStreamer {
    pub fn new(assets: &[ClusterDag], config: StreamConfig) -> Result<Self, RenderError> {
        let required: usize = assets.iter().map(ClusterDag::pinned_bytes).sum();
        if required > config.memory_bytes {
            return Err(invalid(format!(
                "память стриминга {} байт меньше корневых страниц: требуется {required}",
                config.memory_bytes
            )));
        }
        let mut s = Self {
            config,
            resident: vec![BTreeMap::new(); assets.len()],
            resident_bytes: 0,
            stats: StreamStats::default(),
        };
        for (a, dag) in assets.iter().enumerate() {
            for p in &dag.pages {
                if p.pinned {
                    let data = dag.load_page(p.id)?;
                    s.resident_bytes += p.decoded_bytes;
                    s.resident[a].insert(
                        p.id,
                        Resident {
                            data,
                            last_used: 0,
                            priority: 0.0,
                        },
                    );
                }
            }
        }
        s.refresh();
        Ok(s)
    }

    fn refresh(&mut self) {
        self.stats.resident_pages = self.resident.iter().map(BTreeMap::len).sum();
        self.stats.resident_bytes = self.resident_bytes;
    }

    pub fn is_resident(&self, asset: usize, page: usize) -> bool {
        self.resident
            .get(asset)
            .is_some_and(|m| m.contains_key(&page))
    }

    pub fn cluster(
        &self,
        dag: &ClusterDag,
        asset: usize,
        cluster: usize,
    ) -> Option<&ClusterGeometry> {
        let page = dag.clusters.get(cluster)?.page;
        self.resident
            .get(asset)?
            .get(&page)?
            .data
            .iter()
            .find(|g| g.cluster == cluster)
    }

    pub fn stats(&self) -> &StreamStats {
        &self.stats
    }

    /// Загрузить страницы, необходимые желаемому разрезу, от грубых уровней к детальным.
    pub fn stream(
        &mut self,
        assets: &[ClusterDag],
        instances: &[VgInstance],
        desired: &LodSelection,
    ) -> Result<StreamStats, RenderError> {
        if assets.len() != self.resident.len() {
            return Err(invalid("число ассетов стримера изменилось"));
        }
        self.stats.frame += 1;
        let frame = self.stats.frame;
        self.stats.loaded_pages = 0;
        self.stats.loaded_bytes = 0;
        self.stats.evicted_pages = 0;
        self.stats.pending_pages = 0;

        let mut requests: Vec<(usize, usize)> = Vec::new();
        let mut protected: BTreeSet<(usize, usize)> = BTreeSet::new();
        for &(i, g) in &desired.refinement_order {
            let inst = instances
                .get(i)
                .ok_or_else(|| invalid("экземпляр разреза вне диапазона"))?;
            let a = inst.asset;
            let page = assets
                .get(a)
                .and_then(|d| d.groups.get(g))
                .map(|g| g.page)
                .ok_or_else(|| invalid("группа разреза вне диапазона"))?;
            if protected.insert((a, page)) {
                requests.push((a, page));
            }
        }
        for &(a, p) in &requests {
            if let Some(r) = self.resident[a].get_mut(&p) {
                r.last_used = frame;
            }
        }

        let mut limit_reached = false;
        for (ri, &(a, p)) in requests.iter().enumerate() {
            if self.is_resident(a, p) {
                continue;
            }
            let info = &assets[a].pages[p];
            if self.stats.loaded_pages >= self.config.max_pages_per_frame
                || (self.stats.loaded_pages > 0
                    && self.stats.loaded_bytes.saturating_add(info.encoded_bytes)
                        > self.config.max_bytes_per_frame)
            {
                limit_reached = true;
                self.stats.pending_pages += requests[ri..]
                    .iter()
                    .filter(|&&(x, y)| !self.is_resident(x, y))
                    .count();
                break;
            }
            if self.resident_bytes + info.decoded_bytes > self.config.memory_bytes {
                let mut victims: Vec<(u64, usize, usize)> = Vec::new();
                for (va, map) in self.resident.iter().enumerate() {
                    for (&vp, r) in map {
                        if !assets[va].pages[vp].pinned && !protected.contains(&(va, vp)) {
                            victims.push((r.last_used, va, vp));
                        }
                    }
                }
                victims.sort_unstable();
                for (_, va, vp) in victims {
                    if self.resident_bytes + info.decoded_bytes <= self.config.memory_bytes {
                        break;
                    }
                    self.resident[va].remove(&vp);
                    self.resident_bytes -= assets[va].pages[vp].decoded_bytes;
                    self.stats.evicted_pages += 1;
                    self.stats.total_evictions += 1;
                }
            }
            if self.resident_bytes + info.decoded_bytes > self.config.memory_bytes {
                self.stats.pending_pages += 1;
                continue;
            }
            let data = assets[a].load_page(p)?;
            self.resident_bytes += info.decoded_bytes;
            self.resident[a].insert(
                p,
                Resident {
                    data,
                    last_used: frame,
                    priority: 0.0,
                },
            );
            self.stats.loaded_pages += 1;
            self.stats.loaded_bytes += info.encoded_bytes;
            self.stats.total_loads += 1;
        }
        let _ = limit_reached;
        self.refresh();
        Ok(self.stats.clone())
    }
}

/// Выбрать разрез DAG для всех экземпляров с общим бюджетом треугольников.
/// Если передан стример, уточняются только группы с резидентными страницами.
pub fn select_lod(
    assets: &[ClusterDag],
    instances: &[VgInstance],
    view: &LodView,
    streamer: Option<&GeometryStreamer>,
) -> Result<LodSelection, RenderError> {
    view.validate()?;
    let camera = view.camera();
    let proj = crate::csm::perspective_rh_z01(
        camera.fov_deg.to_radians(),
        view.width as f32 / view.height as f32,
        camera.near,
        camera.far,
    );
    let vp = proj * crate::csm::look_at_rh_mat4(camera.position, camera.target, camera.up);
    let frustum = Frustum::from_view_proj(vp);

    let mut selected: Vec<Vec<bool>> = Vec::with_capacity(instances.len());
    let mut refined: Vec<Vec<bool>> = Vec::with_capacity(instances.len());
    let mut queued: Vec<Vec<bool>> = Vec::with_capacity(instances.len());
    let mut triangles = 0u64;
    let mut culled = 0u32;
    let mut heap = BinaryHeap::new();

    let try_queue = |i: usize,
                     g: usize,
                     sel: &[bool],
                     refd: &[bool],
                     q: &mut [bool],
                     heap: &mut BinaryHeap<Refine>| {
        if refd[g] || q[g] {
            return;
        }
        let inst = &instances[i];
        let group = &assets[inst.asset].groups[g];
        if group.parents.iter().all(|&p| sel[p]) {
            q[g] = true;
            heap.push(Refine {
                priority: f64::from(projected_error(group, inst.model, view)),
                instance: i,
                group: g,
            });
        }
    };

    for (i, inst) in instances.iter().enumerate() {
        let dag = assets
            .get(inst.asset)
            .ok_or_else(|| invalid(format!("экземпляр {i}: нет ассета {}", inst.asset)))?;
        if !inst.model.is_finite() {
            return Err(invalid(format!("экземпляр {i}: некорректная матрица")));
        }
        let mut sel = vec![false; dag.clusters.len()];
        let refd = vec![false; dag.groups.len()];
        let mut q = vec![false; dag.groups.len()];
        let c = inst
            .model
            .transform_point3(Vec3::new(dag.bounds[0], dag.bounds[1], dag.bounds[2]));
        let r = dag.bounds[3] * model_scale(inst.model);
        let visible = !view.frustum_culling
            || frustum.intersects_aabb(&gera_math::Aabb::from_center_half_extents(
                c,
                Vec3::splat(r),
            ));
        if visible {
            for &root in &dag.roots {
                sel[root] = true;
                triangles += u64::from(dag.clusters[root].triangle_count);
            }
            for g in 0..dag.groups.len() {
                try_queue(i, g, &sel, &refd, &mut q, &mut heap);
            }
        } else {
            culled += 1;
        }
        selected.push(sel);
        refined.push(refd);
        queued.push(q);
    }

    if triangles > u64::from(view.triangle_budget) {
        return Err(invalid(format!(
            "бюджет {} треугольников меньше минимального корневого разреза: требуется {triangles}",
            view.triangle_budget
        )));
    }

    let mut budget_limited = false;
    let mut max_remaining = 0.0_f32;
    let mut missing = BTreeSet::new();
    let mut order = Vec::new();

    while let Some(c) = heap.pop() {
        if c.priority <= f64::from(view.error_threshold) {
            max_remaining = max_remaining.max(c.priority as f32);
            break;
        }
        let i = c.instance;
        let a = instances[i].asset;
        let dag = &assets[a];
        let g = &dag.groups[c.group];
        if let Some(s) = streamer
            && !s.is_resident(a, g.page)
        {
            missing.insert((a, g.page));
            max_remaining = max_remaining.max(c.priority as f32);
            continue;
        }
        let next = triangles + u64::from(g.child_triangles) - u64::from(g.parent_triangles);
        if next > u64::from(view.triangle_budget) {
            budget_limited = true;
            max_remaining = max_remaining.max(c.priority as f32);
            continue;
        }
        triangles = next;
        refined[i][c.group] = true;
        for &p in &g.parents {
            selected[i][p] = false;
        }
        for &ch in &g.children {
            selected[i][ch] = true;
        }
        order.push((i, c.group));
        for &ch in &g.children {
            if let Some(producer) = dag.clusters[ch].producer {
                try_queue(
                    i,
                    producer,
                    &selected[i],
                    &refined[i],
                    &mut queued[i],
                    &mut heap,
                );
            }
        }
    }

    let mut h = Hash64::new();
    h.bytes(b"gera-lod-cut-v1");
    let mut clusters = Vec::with_capacity(instances.len());
    let mut refined_groups = Vec::with_capacity(instances.len());
    for (i, inst) in instances.iter().enumerate() {
        let dag = &assets[inst.asset];
        h.bytes(dag.build_hash.as_bytes());
        h.u(u64::from(inst.entity_id));
        let cs: Vec<usize> = selected[i]
            .iter()
            .enumerate()
            .filter_map(|(k, &v)| v.then_some(k))
            .collect();
        h.u(cs.len() as u64);
        for &c in &cs {
            h.u(c as u64);
        }
        clusters.push(cs);
        refined_groups.push(
            refined[i]
                .iter()
                .enumerate()
                .filter_map(|(k, &v)| v.then_some(k))
                .collect(),
        );
    }

    Ok(LodSelection {
        clusters,
        refined_groups,
        triangles: triangles as u32,
        triangle_budget: view.triangle_budget,
        culled_instances: culled,
        budget_limited,
        max_remaining_error: max_remaining,
        missing_pages: missing.len(),
        lod_hash: h.hex(),
        refinement_order: order,
    })
}

/// Отчёт кадра виртуальной геометрии.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VgFrameStats {
    pub triangles: u32,
    pub original_triangles: u64,
    pub triangle_budget: u32,
    pub clusters: usize,
    pub level_triangles: BTreeMap<u32, u32>,
    pub culled_instances: u32,
    pub budget_limited: bool,
    pub max_remaining_error: f32,
    pub stream: StreamStats,
    pub select_ms: f64,
    pub stream_ms: f64,
    pub render_ms: f64,
    pub total_ms: f64,
    pub lod_hash: String,
    pub adapter_name: String,
    pub backend: String,
}

/// Кадр Visibility Buffer с виртуальной геометрией.
#[derive(Debug, Clone)]
pub struct VgFrame {
    pub image: VisBufferRenderedTarget,
    pub selection: LodSelection,
    pub stats: VgFrameStats,
}

/// Сцена виртуальной геометрии с собственным резидентным кешем.
pub struct VirtualGeometryScene {
    pub assets: Vec<ClusterDag>,
    pub instances: Vec<VgInstance>,
    pub materials: Vec<RenderMaterial>,
    pub lights: Vec<RenderLight>,
    pub streamer: GeometryStreamer,
}

impl VirtualGeometryScene {
    pub fn new(
        assets: Vec<ClusterDag>,
        instances: Vec<VgInstance>,
        materials: Vec<RenderMaterial>,
        lights: Vec<RenderLight>,
        stream: StreamConfig,
    ) -> Result<Self, RenderError> {
        let streamer = GeometryStreamer::new(&assets, stream)?;
        Ok(Self {
            assets,
            instances,
            materials,
            lights,
            streamer,
        })
    }

    /// Вычислить желаемый разрез, подгрузить страницы и вернуть резидентный разрез.
    pub fn prepare(
        &mut self,
        view: &LodView,
    ) -> Result<(LodSelection, StreamStats, f64, f64), RenderError> {
        let t0 = Instant::now();
        let desired = select_lod(&self.assets, &self.instances, view, None)?;
        let t1 = Instant::now();
        let stream = self
            .streamer
            .stream(&self.assets, &self.instances, &desired)?;
        let t2 = Instant::now();
        let actual = select_lod(&self.assets, &self.instances, view, Some(&self.streamer))?;
        let t3 = Instant::now();
        Ok((
            actual,
            stream,
            ((t1 - t0) + (t3 - t2)).as_secs_f64() * 1000.0,
            (t2 - t1).as_secs_f64() * 1000.0,
        ))
    }

    /// Собрать меши выбранного разреза только из резидентных страниц.
    pub fn assemble(&self, selection: &LodSelection) -> Result<Vec<MeshData>, RenderError> {
        if selection.clusters.len() != self.instances.len() {
            return Err(invalid("разрез не соответствует числу экземпляров"));
        }
        let mut meshes = Vec::with_capacity(self.instances.len());
        for (i, inst) in self.instances.iter().enumerate() {
            let dag = &self.assets[inst.asset];
            let mut mesh = MeshData {
                vertices: Vec::new(),
                indices: Vec::new(),
                bounding_sphere: dag.bounds,
            };
            for &c in &selection.clusters[i] {
                let g = self.streamer.cluster(dag, inst.asset, c).ok_or_else(|| {
                    invalid(format!("кластер {c} ассета {} не загружен", inst.asset))
                })?;
                let base = mesh.vertices.len() as u32;
                mesh.vertices.extend_from_slice(&g.vertices);
                mesh.indices.extend(g.indices.iter().map(|&x| base + x));
            }
            meshes.push(mesh);
        }
        Ok(meshes)
    }

    /// Отрендерить кадр через Visibility Buffer. Временные меши освобождаются после кадра.
    pub fn render(
        &mut self,
        renderer: &mut GeraRenderer,
        view: &LodView,
        options: VisBufferOptions,
    ) -> Result<VgFrame, RenderError> {
        let total = Instant::now();
        let (selection, stream, select_ms, stream_ms) = self.prepare(view)?;
        let r0 = Instant::now();
        let meshes = self.assemble(&selection)?;
        let mark = renderer.dynamic_mesh_mark();
        let mut render_instances = Vec::new();
        let mut active_meshes = Vec::new();
        for (i, mesh) in meshes.into_iter().enumerate() {
            if mesh.indices.is_empty() {
                continue;
            }
            if mesh.indices.len() / 3 >= (1 << 18) {
                renderer.restore_dynamic_meshes(mark);
                return Err(invalid(format!(
                    "экземпляр {i}: больше 262143 треугольников; уменьшите --tri-budget"
                )));
            }
            let id = renderer.register_mesh(&mesh);
            let inst = self.instances[i];
            let c = inst.model.transform_point3(Vec3::new(
                mesh.bounding_sphere[0],
                mesh.bounding_sphere[1],
                mesh.bounding_sphere[2],
            ));
            render_instances.push(RenderInstance {
                model: inst.model,
                bounds_sphere: [
                    c.x,
                    c.y,
                    c.z,
                    (mesh.bounding_sphere[3] * model_scale(inst.model)).max(1e-4),
                ],
                mesh: PrimitiveMesh::Sphere,
                mesh_id: Some(id),
                material_id: inst.material_id,
                entity_id: inst.entity_id,
                flags: 0,
            });
            active_meshes.push(mesh);
        }
        let scene = RenderSceneInput {
            instances: render_instances,
            materials: self.materials.clone(),
            lights: self.lights.clone(),
            camera: view.camera(),
            clear_color: [0.12, 0.16, 0.24, 1.0],
        };
        let mut opts = options;
        opts.render.width = view.width;
        opts.render.height = view.height;
        opts.render.enable_frustum_culling = view.frustum_culling;
        let rendered = renderer.render_scene_visbuffer(&scene, opts, &active_meshes);
        renderer.restore_dynamic_meshes(mark);
        let image = rendered?;
        let render_ms = r0.elapsed().as_secs_f64() * 1000.0;
        let mut level_triangles: BTreeMap<u32, u32> = BTreeMap::new();
        let mut clusters = 0;
        for (i, cs) in selection.clusters.iter().enumerate() {
            let dag = &self.assets[self.instances[i].asset];
            for &c in cs {
                clusters += 1;
                *level_triangles.entry(dag.clusters[c].level).or_default() +=
                    dag.clusters[c].triangle_count;
            }
        }
        let original_triangles = self
            .instances
            .iter()
            .map(|i| u64::from(self.assets[i.asset].original_triangles))
            .sum();
        let stats = VgFrameStats {
            triangles: selection.triangles,
            original_triangles,
            triangle_budget: view.triangle_budget,
            clusters,
            level_triangles,
            culled_instances: selection.culled_instances,
            budget_limited: selection.budget_limited,
            max_remaining_error: selection.max_remaining_error,
            stream,
            select_ms,
            stream_ms,
            render_ms,
            total_ms: total.elapsed().as_secs_f64() * 1000.0,
            lod_hash: selection.lod_hash.clone(),
            adapter_name: image.stats.adapter_name.clone(),
            backend: image.stats.backend.clone(),
        };
        Ok(VgFrame {
            image,
            selection,
            stats,
        })
    }
}

/// Процедурная демонстрационная сцена: три детализированные сферы на разной глубине.
pub fn demo_virtual_geometry(stream: StreamConfig) -> Result<VirtualGeometryScene, RenderError> {
    let mesh = crate::meshlet::unit_sphere(128, 64);
    let dag = ClusterDag::build(&mesh, DagBuildOptions::default())?;
    demo_from_dag(dag, stream)
}

/// Разместить один DAG в демонстрационной расстановке.
pub fn demo_from_dag(
    dag: ClusterDag,
    stream: StreamConfig,
) -> Result<VirtualGeometryScene, RenderError> {
    let radius = dag.bounds[3].max(1e-4);
    let center = Vec3::new(dag.bounds[0], dag.bounds[1], dag.bounds[2]);
    let placements = [
        (Vec3::new(-1.55, -0.45, 1.2), 2.1_f32),
        (Vec3::new(0.65, 0.25, -1.8), 2.4),
        (Vec3::new(2.15, 0.85, -6.0), 2.4),
    ];
    let instances = placements
        .iter()
        .enumerate()
        .map(|(i, (p, size))| {
            let s = size / radius;
            VgInstance {
                asset: 0,
                model: Mat4::from_translation(*p)
                    * Mat4::from_scale(Vec3::splat(s))
                    * Mat4::from_translation(-center),
                material_id: i as u32,
                entity_id: i as u32 + 1,
            }
        })
        .collect();
    let materials = [
        [0.95, 0.62, 0.18, 1.0],
        [0.18, 0.55, 0.90, 1.0],
        [0.35, 0.82, 0.48, 1.0],
    ]
    .into_iter()
    .map(|base_color| RenderMaterial {
        base_color,
        roughness: 0.45,
        ..Default::default()
    })
    .collect();
    let lights = vec![RenderLight {
        pos_or_dir: [-0.45, -0.65, -0.60, 0.0],
        color: [1.0, 0.96, 0.90],
        intensity: 3.2,
    }];
    VirtualGeometryScene::new(vec![dag], instances, materials, lights, stream)
}

pub mod baked;

pub mod async_stream;

pub mod feedback;

pub mod compress;
