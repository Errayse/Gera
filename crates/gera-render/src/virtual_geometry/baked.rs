//! Запечённый DAG кластеров (POD-секция GCD1). Загрузка не перестраивает иерархию.

use super::{
    Arc, Backing, ClusterDag, Hash64, LodCluster, LodGroup, Mutex, PageInfo, Path, Read,
    RenderError, Seek, SeekFrom, invalid,
};
use bytemuck::{Pod, Zeroable};

pub const DAG_MAGIC: [u8; 4] = *b"GCD1";
pub const DAG_FORMAT_VERSION: u32 = 1;
const NONE: u32 = u32::MAX;

/// Заголовок запечённого DAG, 96 байт.
#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct DagHeaderPod {
    pub magic: [u8; 4],
    pub version: u32,
    pub levels: u32,
    pub original_triangles: u32,
    pub cluster_count: u32,
    pub group_count: u32,
    pub page_count: u32,
    pub link_count: u32,
    pub bounds: [f32; 4],
    pub build_hash: [u8; 16],
    pub metadata_len: u64,
    pub total_len: u64,
    pub metadata_checksum: u64,
    pub reserved: u64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct ClusterPod {
    pub level: u32,
    pub producer: u32,
    pub consumer: u32,
    pub triangle_count: u32,
    pub bounds: [f32; 4],
    pub page: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct GroupPod {
    pub level: u32,
    pub page: u32,
    pub error: f32,
    pub child_triangles: u32,
    pub parent_triangles: u32,
    pub child_start: u32,
    pub child_count: u32,
    pub parent_start: u32,
    pub parent_count: u32,
    pub bounds: [f32; 4],
    pub reserved: [u32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct PagePod {
    pub offset: u64,
    pub encoded_bytes: u64,
    pub decoded_bytes: u64,
    pub checksum: u64,
    pub cluster_start: u32,
    pub cluster_count: u32,
    pub pinned: u32,
    pub reserved: u32,
}

const _: () = {
    assert!(std::mem::size_of::<DagHeaderPod>() == 96);
    assert!(std::mem::size_of::<ClusterPod>() == 40);
    assert!(std::mem::size_of::<GroupPod>() == 64);
    assert!(std::mem::size_of::<PagePod>() == 48);
};

fn u32_of(v: usize) -> Result<u32, RenderError> {
    u32::try_from(v)
        .ok()
        .filter(|&x| x != NONE)
        .ok_or_else(|| invalid("слишком большой DAG для формата GCD1"))
}

fn align(v: usize) -> usize {
    (v + 63) & !63
}

fn checksum(bytes: &[u8]) -> u64 {
    let mut h = Hash64::new();
    h.bytes(bytes);
    h.0
}

/// Абстрактный источник диапазонов байтов.
struct Source<'a> {
    kind: SourceKind<'a>,
}
enum SourceKind<'a> {
    Bytes(&'a [u8]),
    File {
        file: &'a Arc<Mutex<std::fs::File>>,
        base: u64,
        len: u64,
    },
}
impl Source<'_> {
    fn read(&self, offset: usize, len: usize) -> Result<Vec<u8>, RenderError> {
        match &self.kind {
            SourceKind::Bytes(b) => {
                let end = offset
                    .checked_add(len)
                    .ok_or_else(|| invalid("переполнение смещения GCD1"))?;
                b.get(offset..end)
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| invalid("GCD1 обрезан"))
            }
            SourceKind::File {
                file,
                base,
                len: total,
            } => {
                let end = (offset as u64)
                    .checked_add(len as u64)
                    .ok_or_else(|| invalid("переполнение смещения GCD1"))?;
                if end > *total {
                    return Err(invalid("GCD1 обрезан"));
                }
                let mut f = file
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut out = vec![0u8; len];
                f.seek(SeekFrom::Start(base + offset as u64))
                    .and_then(|_| f.read_exact(&mut out))
                    .map_err(|e| invalid(format!("чтение GCD1: {e}")))?;
                Ok(out)
            }
        }
    }
}

struct TableReader<'a> {
    b: &'a [u8],
    at: usize,
}
impl TableReader<'_> {
    fn one<T: Pod>(&mut self) -> Result<T, RenderError> {
        let n = std::mem::size_of::<T>();
        let end = self
            .at
            .checked_add(n)
            .ok_or_else(|| invalid("переполнение метаданных GCD1"))?;
        let s = self
            .b
            .get(self.at..end)
            .ok_or_else(|| invalid("метаданные GCD1 обрезаны"))?;
        self.at = end;
        Ok(bytemuck::pod_read_unaligned(s))
    }
}

fn opt(v: u32) -> Option<usize> {
    (v != NONE).then_some(v as usize)
}

fn valid_sphere(s: [f32; 4]) -> bool {
    s.iter().all(|v| v.is_finite()) && s[3] >= 0.0
}

impl ClusterDag {
    /// Запечь построенный DAG в детерминированные байты GCD1.
    pub fn bake_bytes(&self) -> Result<Vec<u8>, RenderError> {
        let mut clusters = Vec::with_capacity(self.clusters.len());
        let mut groups = Vec::with_capacity(self.groups.len());
        let mut pages = Vec::with_capacity(self.pages.len());
        let mut links: Vec<u32> = Vec::new();

        let push_links =
            |links: &mut Vec<u32>, values: &[usize]| -> Result<(u32, u32), RenderError> {
                let start = u32_of(links.len())?;
                for &v in values {
                    links.push(u32_of(v)?);
                }
                Ok((start, u32_of(values.len())?))
            };
        for c in &self.clusters {
            clusters.push(ClusterPod {
                level: c.level,
                producer: match c.producer {
                    Some(v) => u32_of(v)?,
                    None => NONE,
                },
                consumer: match c.consumer {
                    Some(v) => u32_of(v)?,
                    None => NONE,
                },
                triangle_count: c.triangle_count,
                bounds: c.bounds,
                page: u32_of(c.page)?,
                reserved: 0,
            });
        }
        for g in &self.groups {
            let (child_start, child_count) = push_links(&mut links, &g.children)?;
            let (parent_start, parent_count) = push_links(&mut links, &g.parents)?;
            groups.push(GroupPod {
                level: g.level,
                page: u32_of(g.page)?,
                error: g.error,
                child_triangles: g.child_triangles,
                parent_triangles: g.parent_triangles,
                child_start,
                child_count,
                parent_start,
                parent_count,
                bounds: g.bounds,
                reserved: [0; 3],
            });
        }
        for p in &self.pages {
            let (cluster_start, cluster_count) = push_links(&mut links, &p.clusters)?;
            pages.push(PagePod {
                offset: 0,
                encoded_bytes: p.encoded_bytes as u64,
                decoded_bytes: p.decoded_bytes as u64,
                checksum: p.checksum,
                cluster_start,
                cluster_count,
                pinned: u32::from(p.pinned),
                reserved: 0,
            });
        }
        let hsize = std::mem::size_of::<DagHeaderPod>();
        let meta_len = hsize
            + clusters.len() * std::mem::size_of::<ClusterPod>()
            + groups.len() * std::mem::size_of::<GroupPod>()
            + pages.len() * std::mem::size_of::<PagePod>()
            + links.len() * 4;
        let mut cursor = align(meta_len);
        for p in &mut pages {
            p.offset = cursor as u64;
            cursor = align(cursor + p.encoded_bytes as usize);
        }
        let mut build_hash = [0u8; 16];
        if self.build_hash.len() != 16 {
            return Err(invalid("некорректный build_hash DAG"));
        }
        build_hash.copy_from_slice(self.build_hash.as_bytes());
        let mut header = DagHeaderPod {
            magic: DAG_MAGIC,
            version: DAG_FORMAT_VERSION,
            levels: self.levels,
            original_triangles: self.original_triangles,
            cluster_count: u32_of(clusters.len())?,
            group_count: u32_of(groups.len())?,
            page_count: u32_of(pages.len())?,
            link_count: u32_of(links.len())?,
            bounds: self.bounds,
            build_hash,
            metadata_len: meta_len as u64,
            total_len: cursor as u64,
            metadata_checksum: 0,
            reserved: 0,
        };
        let mut out = Vec::with_capacity(cursor);
        out.extend_from_slice(bytemuck::bytes_of(&header));
        out.extend_from_slice(bytemuck::cast_slice(&clusters));
        out.extend_from_slice(bytemuck::cast_slice(&groups));
        out.extend_from_slice(bytemuck::cast_slice(&pages));
        out.extend_from_slice(bytemuck::cast_slice(&links));
        let sum_offset = std::mem::offset_of!(DagHeaderPod, metadata_checksum);
        header.metadata_checksum = checksum(&out);
        out[sum_offset..sum_offset + 8].copy_from_slice(&header.metadata_checksum.to_le_bytes());
        for (i, p) in pages.iter().enumerate() {
            out.resize(p.offset as usize, 0);
            out.extend_from_slice(&self.read_encoded(i)?);
        }
        out.resize(cursor, 0);
        Ok(out)
    }

    /// Загрузить GCD1 из памяти без повторного построения DAG.
    pub fn from_baked_bytes(bytes: &[u8]) -> Result<Self, RenderError> {
        let src = Source {
            kind: SourceKind::Bytes(bytes),
        };
        let (mut dag, ranges) = Self::parse_baked(&src)?;
        let mut pages = Vec::with_capacity(ranges.len());
        for (o, n) in ranges {
            pages.push(src.read(o as usize, n as usize)?);
        }
        dag.backing = Backing::Memory(Arc::new(pages));
        Ok(dag)
    }

    /// Открыть GCD1 внутри файла: читаются только метаданные, страницы остаются на диске.
    pub fn open_baked_file(path: &Path, base: u64, len: u64) -> Result<Self, RenderError> {
        let file = std::fs::File::open(path)
            .map_err(|e| invalid(format!("открытие {}: {e}", path.display())))?;
        let file_len = file
            .metadata()
            .map_err(|e| invalid(format!("{}: {e}", path.display())))?
            .len();
        if base.checked_add(len).is_none_or(|end| end > file_len) {
            return Err(invalid("диапазон GCD1 выходит за пределы файла"));
        }
        let file = Arc::new(Mutex::new(file));
        let src = Source {
            kind: SourceKind::File {
                file: &file,
                base,
                len,
            },
        };
        let (mut dag, ranges) = Self::parse_baked(&src)?;
        dag.backing = Backing::File {
            path: path.to_path_buf(),
            ranges: ranges.into_iter().map(|(o, n)| (base + o, n)).collect(),
            file: Arc::clone(&file),
        };
        Ok(dag)
    }

    fn parse_baked(src: &Source<'_>) -> Result<(Self, Vec<(u64, u64)>), RenderError> {
        let hs = std::mem::size_of::<DagHeaderPod>();
        let hb = src.read(0, hs)?;
        let h: DagHeaderPod = bytemuck::pod_read_unaligned(&hb);
        if h.magic != DAG_MAGIC {
            return Err(invalid("неверная сигнатура GCD1"));
        }
        if h.version != DAG_FORMAT_VERSION {
            return Err(invalid(format!(
                "неподдерживаемая версия GCD1: {}",
                h.version
            )));
        }
        let expected = hs as u64
            + u64::from(h.cluster_count) * std::mem::size_of::<ClusterPod>() as u64
            + u64::from(h.group_count) * std::mem::size_of::<GroupPod>() as u64
            + u64::from(h.page_count) * std::mem::size_of::<PagePod>() as u64
            + u64::from(h.link_count) * 4;
        if h.metadata_len != expected || expected > h.total_len {
            return Err(invalid("некорректные размеры метаданных GCD1"));
        }
        let meta_len =
            usize::try_from(expected).map_err(|_| invalid("метаданные GCD1 слишком велики"))?;
        let mut meta = src.read(0, meta_len)?;
        let sum_offset = std::mem::offset_of!(DagHeaderPod, metadata_checksum);
        meta[sum_offset..sum_offset + 8].fill(0);
        if checksum(&meta) != h.metadata_checksum {
            return Err(invalid("контрольная сумма метаданных GCD1 не совпадает"));
        }
        let mut r = TableReader { b: &meta, at: hs };
        let mut clusters = Vec::with_capacity(h.cluster_count as usize);
        for id in 0..h.cluster_count as usize {
            let c: ClusterPod = r.one()?;
            clusters.push(LodCluster {
                id,
                level: c.level,
                producer: opt(c.producer),
                consumer: opt(c.consumer),
                triangle_count: c.triangle_count,
                bounds: c.bounds,
                page: c.page as usize,
            });
        }
        let mut raw_groups = Vec::with_capacity(h.group_count as usize);
        for _ in 0..h.group_count {
            raw_groups.push(r.one::<GroupPod>()?);
        }
        let mut raw_pages = Vec::with_capacity(h.page_count as usize);
        for _ in 0..h.page_count {
            raw_pages.push(r.one::<PagePod>()?);
        }
        let mut links = Vec::with_capacity(h.link_count as usize);
        for _ in 0..h.link_count {
            links.push(r.one::<u32>()? as usize);
        }
        let get_links = |start: u32, count: u32| -> Result<Vec<usize>, RenderError> {
            let a = start as usize;
            let b = a + count as usize;
            links
                .get(a..b)
                .map(<[usize]>::to_vec)
                .ok_or_else(|| invalid("ссылки GCD1 вне диапазона"))
        };
        let mut groups = Vec::with_capacity(raw_groups.len());
        for (id, g) in raw_groups.iter().enumerate() {
            groups.push(LodGroup {
                id,
                level: g.level,
                children: get_links(g.child_start, g.child_count)?,
                parents: get_links(g.parent_start, g.parent_count)?,
                bounds: g.bounds,
                error: g.error,
                child_triangles: g.child_triangles,
                parent_triangles: g.parent_triangles,
                page: g.page as usize,
            });
        }
        let mut pages = Vec::with_capacity(raw_pages.len());
        let mut ranges = Vec::with_capacity(raw_pages.len());
        let mut previous_end = expected;
        for (id, p) in raw_pages.iter().enumerate() {
            let end = p
                .offset
                .checked_add(p.encoded_bytes)
                .ok_or_else(|| invalid("переполнение страницы GCD1"))?;
            if p.offset < previous_end
                || end > h.total_len
                || p.encoded_bytes < 16
                || p.encoded_bytes > 64 * 1024 * 1024
                || p.pinned > 1
            {
                return Err(invalid(format!("некорректный диапазон страницы {id} GCD1")));
            }
            previous_end = end;
            ranges.push((p.offset, p.encoded_bytes));
            pages.push(PageInfo {
                id,
                clusters: get_links(p.cluster_start, p.cluster_count)?,
                encoded_bytes: p.encoded_bytes as usize,
                decoded_bytes: usize::try_from(p.decoded_bytes)
                    .map_err(|_| invalid("размер страницы GCD1"))?,
                pinned: p.pinned == 1,
                checksum: p.checksum,
            });
        }
        let roots: Vec<usize> = clusters
            .iter()
            .filter(|c| c.consumer.is_none())
            .map(|c| c.id)
            .collect();
        let build_hash = String::from_utf8(h.build_hash.to_vec())
            .map_err(|_| invalid("некорректный build_hash GCD1"))?;
        let dag = Self {
            clusters,
            groups,
            roots,
            pages,
            bounds: h.bounds,
            original_triangles: h.original_triangles,
            levels: h.levels,
            build_hash,
            backing: Backing::Memory(Arc::new(Vec::new())),
        };
        dag.validate_baked()?;
        Ok((dag, ranges))
    }

    fn validate_baked(&self) -> Result<(), RenderError> {
        let fail = |m: &str| Err(invalid(format!("повреждённый GCD1: {m}")));
        if self.clusters.is_empty()
            || self.roots.is_empty()
            || self.levels == 0
            || self.levels > 128
            || !valid_sphere(self.bounds)
        {
            return fail("пустая или некорректная иерархия");
        }
        let mut seen = vec![false; self.clusters.len()];
        for p in &self.pages {
            for &c in &p.clusters {
                let Some(cl) = self.clusters.get(c) else {
                    return fail("страница ссылается на отсутствующий кластер");
                };
                if seen[c] || cl.page != p.id {
                    return fail("кластер страницы повторяется или не совпадает");
                }
                seen[c] = true;
            }
        }
        if seen.iter().any(|v| !v) {
            return fail("кластер без страницы");
        }
        for c in &self.clusters {
            if c.level >= self.levels || !valid_sphere(c.bounds) || c.triangle_count == 0 {
                return fail("некорректный кластер");
            }
            if let Some(p) = c.producer
                && self
                    .groups
                    .get(p)
                    .is_none_or(|g| !g.parents.contains(&c.id))
            {
                return fail("некорректный producer");
            }
            if let Some(g) = c.consumer
                && self
                    .groups
                    .get(g)
                    .is_none_or(|g| !g.children.contains(&c.id))
            {
                return fail("некорректный consumer");
            }
        }
        for g in &self.groups {
            if g.page >= self.pages.len()
                || !g.error.is_finite()
                || g.error < 0.0
                || !valid_sphere(g.bounds)
                || g.children.is_empty()
                || g.parents.is_empty()
            {
                return fail("некорректная группа");
            }
            for &c in &g.children {
                if self
                    .clusters
                    .get(c)
                    .is_none_or(|c| c.consumer != Some(g.id) || c.page != g.page)
                {
                    return fail("некорректные дочерние кластеры");
                }
            }
            for &p in &g.parents {
                if self
                    .clusters
                    .get(p)
                    .is_none_or(|c| c.producer != Some(g.id))
                {
                    return fail("некорректные родительские кластеры");
                }
            }
            let child_t: u64 = g
                .children
                .iter()
                .map(|&c| u64::from(self.clusters[c].triangle_count))
                .sum();
            let parent_t: u64 = g
                .parents
                .iter()
                .map(|&c| u64::from(self.clusters[c].triangle_count))
                .sum();
            if child_t != u64::from(g.child_triangles) || parent_t != u64::from(g.parent_triangles)
            {
                return fail("число треугольников группы не совпадает");
            }
            if let Some(&first) = g.parents.first() {
                let level = self.clusters[first].level;
                if g.parents.iter().any(|&p| self.clusters[p].level != level)
                    || g.children.iter().any(|&c| self.clusters[c].level >= level)
                {
                    return fail("нарушен порядок уровней DAG");
                }
            }
        }
        for &r in &self.roots {
            if !self.pages[self.clusters[r].page].pinned {
                return fail("корневой кластер находится на незакреплённой странице");
            }
        }
        Ok(())
    }
}
