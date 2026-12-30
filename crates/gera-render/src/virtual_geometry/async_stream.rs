//! Асинхронная загрузка страниц DAG рабочим потоком.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use super::{
    Arc, BTreeMap, BTreeSet, ClusterDag, ClusterGeometry, Deserialize, GeometryStreamer,
    LodSelection, RenderError, Resident, Serialize, StreamConfig, VgInstance, invalid,
};

struct Request {
    asset: usize,
    page: usize,
}

struct Response {
    asset: usize,
    page: usize,
    result: Result<Vec<ClusterGeometry>, RenderError>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncStreamStats {
    pub frame: u64,
    pub requested_pages: usize,
    pub installed_pages: usize,
    pub in_flight_pages: usize,
    pub evicted_pages: usize,
    pub resident_pages: usize,
    pub resident_bytes: usize,
    pub total_loads: u64,
    pub total_evictions: u64,
    /// Число страниц, прочитанных рабочим потоком.
    pub worker_reads: u64,
}

/// Неблокирующий стример. Публикация страниц выполняется на вызывающем потоке
/// в порядке запросов.
pub struct AsyncGeometryStreamer {
    assets: Arc<Vec<ClusterDag>>,
    inner: GeometryStreamer,
    tx: Option<Sender<Request>>,
    rx: Receiver<Response>,
    worker: Option<JoinHandle<()>>,
    /// Очередь запросов в порядке отправки.
    pending: std::collections::VecDeque<(usize, usize)>,
    completed: BTreeMap<(usize, usize), Result<Vec<ClusterGeometry>, RenderError>>,
    reserved_bytes: usize,
    stats: AsyncStreamStats,
}

impl AsyncGeometryStreamer {
    pub fn new(assets: Arc<Vec<ClusterDag>>, config: StreamConfig) -> Result<Self, RenderError> {
        let inner = GeometryStreamer::new(&assets, config)?;
        let (tx, requests) = mpsc::channel::<Request>();
        let (responses, rx) = mpsc::channel::<Response>();
        let shared = Arc::clone(&assets);
        let worker = std::thread::Builder::new()
            .name("gera-vg-pages".to_owned())
            .spawn(move || {
                while let Ok(req) = requests.recv() {
                    let result = match shared.get(req.asset) {
                        Some(d) => d.load_page(req.page),
                        None => Err(invalid("ассет асинхронной загрузки вне диапазона")),
                    };
                    if responses
                        .send(Response {
                            asset: req.asset,
                            page: req.page,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| invalid(format!("не удалось запустить поток загрузки: {e}")))?;
        let mut stats = AsyncStreamStats::default();
        stats.resident_pages = inner.stats.resident_pages;
        stats.resident_bytes = inner.stats.resident_bytes;
        Ok(Self {
            assets,
            inner,
            tx: Some(tx),
            rx,
            worker: Some(worker),
            pending: std::collections::VecDeque::new(),
            completed: BTreeMap::new(),
            reserved_bytes: 0,
            stats,
        })
    }

    pub fn assets(&self) -> &[ClusterDag] {
        &self.assets
    }

    pub fn streamer(&self) -> &GeometryStreamer {
        &self.inner
    }

    pub fn stats(&self) -> &AsyncStreamStats {
        &self.stats
    }

    /// Отправить запросы на страницы желаемого разреза, не ожидая чтения.
    pub fn request(
        &mut self,
        instances: &[VgInstance],
        desired: &LodSelection,
    ) -> Result<usize, RenderError> {
        self.inner.stats.frame += 1;
        let frame = self.inner.stats.frame;
        self.stats.frame = frame;
        self.stats.requested_pages = 0;
        self.stats.evicted_pages = 0;

        let mut requests = Vec::new();
        let mut protected = BTreeSet::new();
        for &(i, g) in &desired.refinement_order {
            let inst = instances
                .get(i)
                .ok_or_else(|| invalid("экземпляр разреза вне диапазона"))?;
            let page = self
                .assets
                .get(inst.asset)
                .and_then(|d| d.groups.get(g))
                .map(|g| g.page)
                .ok_or_else(|| invalid("группа разреза вне диапазона"))?;
            if protected.insert((inst.asset, page)) {
                requests.push((inst.asset, page));
            }
        }
        for &(a, p) in &requests {
            if let Some(r) = self.inner.resident[a].get_mut(&p) {
                r.last_used = frame;
            }
        }

        let cfg = self.inner.config;
        let mut sent_bytes = 0usize;
        for (a, p) in requests {
            if self.inner.is_resident(a, p) || self.pending.contains(&(a, p)) {
                continue;
            }
            let info = &self.assets[a].pages[p];
            if self.stats.requested_pages >= cfg.max_pages_per_frame
                || (self.stats.requested_pages > 0
                    && sent_bytes.saturating_add(info.encoded_bytes) > cfg.max_bytes_per_frame)
            {
                break;
            }
            if self.inner.resident_bytes + self.reserved_bytes + info.decoded_bytes
                > cfg.memory_bytes
            {
                let mut victims = Vec::new();
                for (va, map) in self.inner.resident.iter().enumerate() {
                    for (&vp, r) in map {
                        if !self.assets[va].pages[vp].pinned && !protected.contains(&(va, vp)) {
                            victims.push((r.last_used, va, vp));
                        }
                    }
                }
                victims.sort_unstable();
                for (_, va, vp) in victims {
                    if self.inner.resident_bytes + self.reserved_bytes + info.decoded_bytes
                        <= cfg.memory_bytes
                    {
                        break;
                    }
                    self.inner.resident[va].remove(&vp);
                    self.inner.resident_bytes -= self.assets[va].pages[vp].decoded_bytes;
                    self.stats.evicted_pages += 1;
                    self.stats.total_evictions += 1;
                }
            }
            if self.inner.resident_bytes + self.reserved_bytes + info.decoded_bytes
                > cfg.memory_bytes
            {
                continue;
            }
            let tx = self
                .tx
                .as_ref()
                .ok_or_else(|| invalid("поток загрузки остановлен"))?;
            tx.send(Request { asset: a, page: p })
                .map_err(|_| invalid("поток загрузки остановлен"))?;
            self.reserved_bytes += info.decoded_bytes;
            self.pending.push_back((a, p));
            self.stats.requested_pages += 1;
            sent_bytes += info.encoded_bytes;
        }
        self.refresh();
        Ok(self.stats.requested_pages)
    }

    /// Опубликовать готовые страницы. При wait=true дождаться всех запрошенных страниц.
    pub fn poll(&mut self, wait: bool) -> Result<AsyncStreamStats, RenderError> {
        self.stats.installed_pages = 0;
        if wait {
            while self.completed.len() < self.pending.len() {
                let msg = self
                    .rx
                    .recv()
                    .map_err(|_| invalid("поток загрузки завершился неожиданно"))?;
                self.receive(msg);
            }
        } else {
            while let Ok(msg) = self.rx.try_recv() {
                self.receive(msg);
            }
        }
        let mut first_error = None;
        while let Some(&key) = self.pending.front() {
            let Some(result) = self.completed.remove(&key) else {
                break;
            };
            self.pending.pop_front();
            let (a, p) = key;
            let size = self.assets[a].pages[p].decoded_bytes;
            self.reserved_bytes -= size;
            match result {
                Ok(data) => {
                    self.inner.resident[a].insert(
                        p,
                        Resident {
                            data,
                            last_used: self.inner.stats.frame,
                            priority: 0.0,
                        },
                    );
                    self.inner.resident_bytes += size;
                    self.inner.stats.total_loads += 1;
                    self.stats.installed_pages += 1;
                    self.stats.total_loads += 1;
                }
                Err(e) => {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
        self.refresh();
        match first_error {
            Some(e) => Err(e),
            None => Ok(self.stats.clone()),
        }
    }

    fn receive(&mut self, msg: Response) {
        self.stats.worker_reads += 1;
        self.completed.insert((msg.asset, msg.page), msg.result);
    }

    fn refresh(&mut self) {
        self.inner.refresh();
        self.inner.stats.pending_pages = self.pending.len();
        self.stats.in_flight_pages = self.pending.len();
        self.stats.resident_pages = self.inner.stats.resident_pages;
        self.stats.resident_bytes = self.inner.stats.resident_bytes;
    }

    pub fn is_resident(&self, asset: usize, page: usize) -> bool {
        self.inner.is_resident(asset, page)
    }
}

impl Drop for AsyncGeometryStreamer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}
