//! Приоритетный стриминг страниц DAG по обратной связи GPU (Этап 15).
//!
//! GPU-отсечение пишет в буфер обратной связи по одному слову на страницу:
//! `atomicMax` от битов положительного приоритета (экранной ошибки в пикселях).
//! Запросы оставляют только видимые кластеры, поэтому закрытые объекты не тратят бюджет.
//! CPU разворачивает зависимости страниц (родительские кластеры групп), собирает
//! пакеты из страниц нескольких DAG и загружает их в пределах единого бюджета памяти,
//! вытесняя страницы с наименьшим приоритетом и давним использованием.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{ClusterDag, GeometryStreamer, Resident};
use crate::error::RenderError;

fn invalid(s: impl Into<String>) -> RenderError {
    RenderError::InvalidScene(s.into())
}

/// Слот страницы, не требующей запроса.
pub const NO_PAGE_SLOT: u32 = u32::MAX;

/// Глобальная нумерация незакреплённых страниц всех DAG для буфера обратной связи.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSlots {
    /// Слот -> (ассет, страница).
    pub slots: Vec<(usize, usize)>,
    #[serde(skip)]
    index: BTreeMap<(usize, usize), u32>,
}

impl PageSlots {
    pub fn new(assets: &[ClusterDag]) -> Self {
        let mut s = Self::default();
        for (a, dag) in assets.iter().enumerate() {
            for p in &dag.pages {
                if !p.pinned {
                    s.index.insert((a, p.id), s.slots.len() as u32);
                    s.slots.push((a, p.id));
                }
            }
        }
        s
    }
    pub fn len(&self) -> usize {
        self.slots.len()
    }
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    pub fn slot(&self, asset: usize, page: usize) -> Option<u32> {
        self.index.get(&(asset, page)).copied()
    }
}

/// Запрос страницы с приоритетом (экранная ошибка, пиксели).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageRequest {
    pub asset: usize,
    pub page: usize,
    pub priority: f32,
}

/// Декодировать буфер обратной связи GPU в детерминированно упорядоченные запросы.
pub fn decode_feedback(slots: &PageSlots, words: &[u32]) -> Result<Vec<PageRequest>, RenderError> {
    if words.len() < slots.len() {
        return Err(invalid("буфер обратной связи короче числа слотов"));
    }
    let mut out = Vec::new();
    for (i, &(asset, page)) in slots.slots.iter().enumerate() {
        let w = words[i];
        if w == 0 {
            continue;
        }
        let priority = f32::from_bits(w);
        if !priority.is_finite() || priority <= 0.0 {
            return Err(invalid(format!("некорректный приоритет в слоте {i}")));
        }
        out.push(PageRequest {
            asset,
            page,
            priority,
        });
    }
    sort_requests(&mut out);
    Ok(out)
}

fn sort_requests(r: &mut [PageRequest]) {
    r.sort_by(|a, b| {
        b.priority
            .total_cmp(&a.priority)
            .then(a.asset.cmp(&b.asset))
            .then(a.page.cmp(&b.page))
    });
}

/// Единый бюджет памяти и пакетирование загрузок.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FeedbackStreamConfig {
    /// Максимум закодированных байт в одном пакете (минимум одна страница).
    pub batch_bytes: usize,
    /// Максимум пакетов за кадр.
    pub max_batches_per_frame: usize,
}

impl Default for FeedbackStreamConfig {
    fn default() -> Self {
        Self {
            batch_bytes: 256 * 1024,
            max_batches_per_frame: 4,
        }
    }
}

/// Пакет страниц, возможно из нескольких DAG, загружаемый одной операцией.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PageBatch {
    pub pages: Vec<(usize, usize)>,
    pub encoded_bytes: usize,
    pub decoded_bytes: usize,
    pub assets: usize,
    pub max_priority: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FeedbackStreamStats {
    pub frame: u64,
    pub requests: usize,
    /// Запросы после добавления зависимостей.
    pub expanded: usize,
    pub already_resident: usize,
    pub batches: Vec<PageBatch>,
    pub loaded_pages: usize,
    pub loaded_bytes: usize,
    pub evicted_pages: usize,
    pub deferred_pages: usize,
    pub resident_pages: usize,
    pub resident_bytes: usize,
    pub budget_bytes: usize,
    pub multi_dag_batches: usize,
}

/// Страницы, от которых зависит страница: родительские кластеры групп, чьи дети лежат в ней.
pub fn page_dependencies(dag: &ClusterDag, page: usize) -> Vec<usize> {
    let mut deps = BTreeSet::new();
    for g in &dag.groups {
        if g.page == page {
            for &p in &g.parents {
                if let Some(c) = dag.clusters.get(p)
                    && c.page != page
                {
                    deps.insert(c.page);
                }
            }
        }
    }
    deps.into_iter().collect()
}

/// Упаковать упорядоченный список страниц в пакеты.
pub fn build_batches(
    assets: &[ClusterDag],
    ordered: &[PageRequest],
    batch_bytes: usize,
) -> Vec<PageBatch> {
    let mut out: Vec<PageBatch> = Vec::new();
    let mut cur = PageBatch::default();
    let mut cur_assets = BTreeSet::new();
    for r in ordered {
        let Some(info) = assets.get(r.asset).and_then(|d| d.pages.get(r.page)) else {
            continue;
        };
        if !cur.pages.is_empty() && cur.encoded_bytes + info.encoded_bytes > batch_bytes {
            cur.assets = cur_assets.len();
            out.push(std::mem::take(&mut cur));
            cur_assets.clear();
        }
        cur.pages.push((r.asset, r.page));
        cur.encoded_bytes += info.encoded_bytes;
        cur.decoded_bytes += info.decoded_bytes;
        cur.max_priority = cur.max_priority.max(r.priority);
        cur_assets.insert(r.asset);
    }
    if !cur.pages.is_empty() {
        cur.assets = cur_assets.len();
        out.push(cur);
    }
    out
}

impl GeometryStreamer {
    /// Резидентные страницы всех DAG: (ассет, страница, приоритет, последний кадр).
    pub fn resident_pages(&self) -> Vec<(usize, usize, f32, u64)> {
        let mut v = Vec::new();
        for (a, m) in self.resident.iter().enumerate() {
            for (&p, r) in m {
                v.push((a, p, r.priority, r.last_used));
            }
        }
        v
    }

    /// Загрузить страницы по запросам обратной связи GPU в пределах единого бюджета.
    pub fn stream_feedback(
        &mut self,
        assets: &[ClusterDag],
        requests: &[PageRequest],
        config: &FeedbackStreamConfig,
    ) -> Result<FeedbackStreamStats, RenderError> {
        if assets.len() != self.resident.len() {
            return Err(invalid("число ассетов стримера изменилось"));
        }
        self.stats.frame += 1;
        let frame = self.stats.frame;
        let mut st = FeedbackStreamStats {
            frame,
            requests: requests.len(),
            budget_bytes: self.config.memory_bytes,
            ..FeedbackStreamStats::default()
        };
        // Развернуть зависимости: зависимость наследует максимальный приоритет зависимой.
        let mut prio: BTreeMap<(usize, usize), f32> = BTreeMap::new();
        let mut stack: Vec<(usize, usize, f32)> = Vec::new();
        for r in requests {
            let dag = assets
                .get(r.asset)
                .ok_or_else(|| invalid("запрос к несуществующему ассету"))?;
            if r.page >= dag.pages.len() || !r.priority.is_finite() {
                return Err(invalid("некорректный запрос страницы"));
            }
            stack.push((r.asset, r.page, r.priority));
        }
        while let Some((a, p, pr)) = stack.pop() {
            let e = prio.entry((a, p)).or_insert(f32::NEG_INFINITY);
            if *e >= pr {
                continue;
            }
            *e = pr;
            for d in page_dependencies(&assets[a], p) {
                stack.push((a, d, pr));
            }
        }
        st.expanded = prio.len();
        // Обновить приоритет и время использования резидентных страниц.
        let mut wanted: Vec<PageRequest> = Vec::new();
        for (&(a, p), &pr) in &prio {
            if let Some(r) = self.resident[a].get_mut(&p) {
                r.last_used = frame;
                r.priority = pr;
                st.already_resident += 1;
            } else {
                wanted.push(PageRequest {
                    asset: a,
                    page: p,
                    priority: pr,
                });
            }
        }
        // Зависимости раньше зависимых: при равном приоритете — более грубый уровень.
        let level = |a: usize, p: usize| -> u32 {
            assets[a].pages[p]
                .clusters
                .iter()
                .filter_map(|&c| assets[a].clusters.get(c).map(|c| c.level))
                .max()
                .unwrap_or(0)
        };
        wanted.sort_by(|x, y| {
            y.priority
                .total_cmp(&x.priority)
                .then(level(y.asset, y.page).cmp(&level(x.asset, x.page)))
                .then(x.asset.cmp(&y.asset))
                .then(x.page.cmp(&y.page))
        });
        let protected: BTreeSet<(usize, usize)> = prio.keys().copied().collect();
        let batches = build_batches(assets, &wanted, config.batch_bytes.max(1));
        for (bi, batch) in batches.into_iter().enumerate() {
            if bi >= config.max_batches_per_frame.max(1) {
                st.deferred_pages += batch.pages.len();
                continue;
            }
            if batch.assets > 1 {
                st.multi_dag_batches += 1;
            }
            for &(a, p) in &batch.pages {
                if self.is_resident(a, p) {
                    continue;
                }
                let deps_ok = page_dependencies(&assets[a], p)
                    .iter()
                    .all(|&d| self.is_resident(a, d));
                if !deps_ok {
                    st.deferred_pages += 1;
                    continue;
                }
                let info = &assets[a].pages[p];
                let pr = prio.get(&(a, p)).copied().unwrap_or(0.0);
                if self.resident_bytes + info.decoded_bytes > self.config.memory_bytes {
                    st.evicted_pages += self.evict_for(assets, info.decoded_bytes, pr, &protected);
                }
                if self.resident_bytes + info.decoded_bytes > self.config.memory_bytes {
                    st.deferred_pages += 1;
                    continue;
                }
                let data = assets[a].load_page(p)?;
                self.resident_bytes += info.decoded_bytes;
                self.resident[a].insert(
                    p,
                    Resident {
                        data,
                        last_used: frame,
                        priority: pr,
                    },
                );
                st.loaded_pages += 1;
                st.loaded_bytes += info.encoded_bytes;
                self.stats.total_loads += 1;
            }
            st.batches.push(batch);
        }
        self.stats.loaded_pages = st.loaded_pages;
        self.stats.loaded_bytes = st.loaded_bytes;
        self.stats.evicted_pages = st.evicted_pages;
        self.stats.pending_pages = st.deferred_pages;
        self.refresh();
        st.resident_pages = self.stats.resident_pages;
        st.resident_bytes = self.stats.resident_bytes;
        Ok(st)
    }

    /// Вытеснить страницы с меньшим приоритетом, чем у загружаемой.
    /// Страница, от которой зависят другие резидентные страницы, не вытесняется.
    fn evict_for(
        &mut self,
        assets: &[ClusterDag],
        need: usize,
        incoming: f32,
        protected: &BTreeSet<(usize, usize)>,
    ) -> usize {
        let mut evicted = 0;
        loop {
            if self.resident_bytes + need <= self.config.memory_bytes {
                return evicted;
            }
            let mut best: Option<(f32, u64, usize, usize)> = None;
            for (a, m) in self.resident.iter().enumerate() {
                for (&p, r) in m {
                    if assets[a].pages[p].pinned || protected.contains(&(a, p)) {
                        continue;
                    }
                    if r.priority >= incoming && r.last_used == self.stats.frame {
                        continue;
                    }
                    let needed_by_other = m.keys().any(|&q| {
                        q != p && page_dependencies(&assets[a], q).contains(&p)
                    });
                    if needed_by_other {
                        continue;
                    }
                    let key = (r.priority, r.last_used, a, p);
                    let better = best.is_none_or(|b| {
                        key.0
                            .total_cmp(&b.0)
                            .then(key.1.cmp(&b.1))
                            .then(b.2.cmp(&key.2))
                            .then(b.3.cmp(&key.3))
                            .is_lt()
                    });
                    if better {
                        best = Some(key);
                    }
                }
            }
            let Some((_, _, a, p)) = best else {
                return evicted;
            };
            self.resident[a].remove(&p);
            self.resident_bytes -= assets[a].pages[p].decoded_bytes;
            self.stats.total_evictions += 1;
            evicted += 1;
        }
    }
}
