//! Сетевой сеанс единого rollback (Этап 15): поздний вход по бинарному снимку `GLJ1`,
//! фрагментация датаграмм `GFR1` с запросом пропусков `GNK1`, пакеты ввода клиентов
//! `GIN1` и прогон по реальному UDP (loopback).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use gera_core::binary::{BinReader, BinWriter, decode_inputs, encode_inputs, fnv64};
use gera_core::{GeraApp, GeraError, InputEvent};
use serde::{Deserialize, Serialize};

use crate::NetError;
use crate::rollback::{RollbackClient, RollbackServer, RollbackStats};
use crate::transport::{NetTransport, PeerId, SERVER_PEER, UdpTransport};

pub const LATE_JOIN_MAGIC: &[u8; 4] = b"GLJ1";
pub const FRAGMENT_MAGIC: &[u8; 4] = b"GFR1";
pub const NACK_MAGIC: &[u8; 4] = b"GNK1";
pub const INPUT_MAGIC: &[u8; 4] = b"GIN1";
/// Полезная нагрузка фрагмента: с заголовком помещается в типичный MTU 1280 байт.
pub const DEFAULT_FRAGMENT_PAYLOAD: usize = 1100;
/// Предел запросов GNK1 на одну незавершённую сборку.
pub const MAX_NACKS: u16 = 48;
const MAX_FRAGMENTS: usize = 4096;

fn bad(s: impl Into<String>) -> NetError {
    NetError::MalformedPacket(s.into())
}

fn core(e: GeraError) -> NetError {
    NetError::Core(e)
}

/// Снимок для позднего входа: бинарная контрольная точка GCP1 и ожидаемый хэш.
#[derive(Debug, Clone, PartialEq)]
pub struct LateJoinSnapshot {
    pub tick: u64,
    pub state_hash: u64,
    pub checkpoint: Vec<u8>,
}

pub fn encode_late_join(s: &LateJoinSnapshot) -> Vec<u8> {
    let mut w = BinWriter::default();
    w.0.extend_from_slice(LATE_JOIN_MAGIC);
    w.uv(s.tick);
    w.u64(s.state_hash);
    w.bytes(&s.checkpoint);
    let sum = fnv64(&w.0);
    w.u64(sum);
    w.0
}

pub fn decode_late_join(bytes: &[u8]) -> Result<LateJoinSnapshot, NetError> {
    if bytes.len() < 12 || &bytes[..4] != LATE_JOIN_MAGIC {
        return Err(bad("неверная сигнатура GLJ1"));
    }
    let (body, tail) = bytes.split_at(bytes.len() - 8);
    let mut t = [0u8; 8];
    t.copy_from_slice(tail);
    if fnv64(body) != u64::from_le_bytes(t) {
        return Err(bad("контрольная сумма GLJ1 не совпала"));
    }
    let mut r = BinReader::new(&body[4..]);
    let tick = r.uv().map_err(core)?;
    let state_hash = r.u64().map_err(core)?;
    let checkpoint = r.bytes().map_err(core)?.to_vec();
    if r.remaining() != 0 {
        return Err(bad("лишние байты GLJ1"));
    }
    Ok(LateJoinSnapshot {
        tick,
        state_hash,
        checkpoint,
    })
}

impl RollbackServer {
    /// Снимок текущего авторитетного состояния для подключающегося клиента.
    pub fn late_join_snapshot(&self) -> Result<LateJoinSnapshot, NetError> {
        Ok(LateJoinSnapshot {
            tick: self.app().clock().tick,
            state_hash: self.app().unified_state_hash(),
            checkpoint: self.app().save_binary_checkpoint()?,
        })
    }
}

impl RollbackClient {
    /// Создать клиента из снимка позднего входа. `app` должен быть собран так же, как на
    /// сервере (те же расширения); хэш после восстановления сверяется со снимком.
    pub fn join(mut app: GeraApp, snapshot: &LateJoinSnapshot, window: usize) -> Result<Self, NetError> {
        app.restore_binary_checkpoint(&snapshot.checkpoint)?;
        if app.clock().tick != snapshot.tick {
            return Err(bad("тик снимка не совпал"));
        }
        let h = app.unified_state_hash();
        if h != snapshot.state_hash {
            return Err(bad(format!(
                "хэш после позднего входа {h:016x} ≠ {:016x}",
                snapshot.state_hash
            )));
        }
        Ok(Self::new(app, window))
    }
}

/// Пакет ввода клиента `GIN1`.
#[derive(Debug, Clone, PartialEq)]
pub struct InputPacket {
    pub client_tick: u64,
    pub inputs: Vec<InputEvent>,
}

pub fn encode_input_packet(p: &InputPacket) -> Vec<u8> {
    let mut w = BinWriter::default();
    w.0.extend_from_slice(INPUT_MAGIC);
    w.uv(p.client_tick);
    let refs: Vec<&InputEvent> = p.inputs.iter().collect();
    encode_inputs(&mut w, &refs);
    w.0
}

pub fn decode_input_packet(bytes: &[u8]) -> Result<InputPacket, NetError> {
    if bytes.len() < 4 || &bytes[..4] != INPUT_MAGIC {
        return Err(bad("неверная сигнатура GIN1"));
    }
    let mut r = BinReader::new(&bytes[4..]);
    let client_tick = r.uv().map_err(core)?;
    let inputs = decode_inputs(&mut r).map_err(core)?;
    if r.remaining() != 0 {
        return Err(bad("лишние байты GIN1"));
    }
    Ok(InputPacket { client_tick, inputs })
}

/// Статистика фрагментирующего транспорта.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FragmentStats {
    pub messages_sent: u64,
    pub fragmented_messages: u64,
    pub fragments_sent: u64,
    pub fragments_received: u64,
    pub messages_reassembled: u64,
    pub nacks_sent: u64,
    pub fragments_resent: u64,
    pub fragments_dropped_by_test: u64,
    pub bytes_sent: u64,
}

struct Partial {
    count: u16,
    /// Сколько раз уже запрашивались пропуски (после MAX_NACKS сборка бросается).
    nacked: u16,
    parts: BTreeMap<u16, Vec<u8>>,
}

/// Обёртка над транспортом: сообщения больше `payload` байт режутся на фрагменты GFR1,
/// получатель собирает их и запрашивает пропуски GNK1; отправитель хранит последние
/// фрагментированные сообщения для повторной отправки.
pub struct FragmentingTransport<T: NetTransport> {
    inner: T,
    payload: usize,
    next_id: u32,
    sent: VecDeque<(PeerId, u32, Vec<Vec<u8>>)>,
    partial: BTreeMap<(PeerId, u32), Partial>,
    drop_once: BTreeSet<u16>,
    stats: FragmentStats,
    nack_interval: u16,
}

impl<T: NetTransport> FragmentingTransport<T> {
    pub fn new(inner: T, payload: usize) -> Self {
        Self {
            inner,
            payload: payload.clamp(64, 60_000),
            next_id: 1,
            sent: VecDeque::new(),
            partial: BTreeMap::new(),
            drop_once: BTreeSet::new(),
            stats: FragmentStats::default(),
            nack_interval: 1,
        }
    }

    /// Запрашивать пропуски сборки раз в `n` вызовов request_missing (по умолчанию 1 — каждый
    /// вызов). Для сети с задержкой разумно n ≈ RTT в тиках, чтобы не дублировать досылку.
    pub fn set_nack_interval(&mut self, n: u16) {
        self.nack_interval = n.clamp(1, 64);
    }
    pub fn inner(&self) -> &T {
        &self.inner
    }
    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }
    pub fn stats(&self) -> &FragmentStats {
        &self.stats
    }
    /// Тест потерь: в следующем фрагментированном сообщении не передавать фрагмент
    /// с этим индексом (восстанавливается через GNK1).
    pub fn drop_fragment_once(&mut self, index: u16) {
        self.drop_once.insert(index);
    }

    fn raw_send(&mut self, to: PeerId, bytes: Vec<u8>) -> Result<(), NetError> {
        self.stats.bytes_sent += bytes.len() as u64;
        self.inner.send(to, bytes)
    }

    /// Незавершённые сборки: отправить GNK1 с недостающими индексами.
    pub fn request_missing(&mut self) -> Result<usize, NetError> {
        let mut out = Vec::new();
        // Сборки, которые не завершились за MAX_NACKS запросов (отправитель уже вытеснил их
        // из кэша), бросаются — иначе GNK1 шёл бы каждый тик бесконечно.
        let every = self.nack_interval;
        let limit = MAX_NACKS.saturating_mul(every);
        self.partial.retain(|_, p| p.nacked < limit);
        for p in self.partial.values_mut() {
            p.nacked += 1;
        }
        for ((peer, id), p) in &self.partial {
            if !p.nacked.is_multiple_of(every) {
                continue;
            }
            let missing: Vec<u16> = (0..p.count).filter(|i| !p.parts.contains_key(i)).collect();
            if !missing.is_empty() {
                out.push((*peer, *id, missing));
            }
        }
        let n = out.len();
        for (peer, id, missing) in out {
            let mut w = BinWriter::default();
            w.0.extend_from_slice(NACK_MAGIC);
            w.uv(u64::from(id));
            w.uv(missing.len() as u64);
            for m in missing {
                w.uv(u64::from(m));
            }
            self.stats.nacks_sent += 1;
            self.raw_send(peer, w.0)?;
        }
        Ok(n)
    }

    fn sent_bytes(&self) -> usize {
        self.sent.iter().map(|(_, _, f)| f.iter().map(Vec::len).sum::<usize>()).sum()
    }

    pub fn pending_transfers(&self) -> usize {
        self.partial.len()
    }

    fn on_nack(&mut self, from: PeerId, bytes: &[u8]) -> Result<(), NetError> {
        let mut r = BinReader::new(&bytes[4..]);
        let id = u32::try_from(r.uv().map_err(core)?).map_err(|_| bad("id GNK1"))?;
        let n = r.len(1).map_err(core)?;
        let mut idx = Vec::with_capacity(n);
        for _ in 0..n {
            idx.push(r.uv().map_err(core)? as usize);
        }
        let frags: Vec<Vec<u8>> = self
            .sent
            .iter()
            .find(|(p, i, _)| *p == from && *i == id)
            .map(|(_, _, f)| idx.iter().filter_map(|&k| f.get(k).cloned()).collect())
            .unwrap_or_default();
        for f in frags {
            self.stats.fragments_resent += 1;
            self.raw_send(from, f)?;
        }
        Ok(())
    }

    fn on_fragment(&mut self, from: PeerId, bytes: &[u8]) -> Result<Option<Vec<u8>>, NetError> {
        let mut r = BinReader::new(&bytes[4..]);
        let id = u32::try_from(r.uv().map_err(core)?).map_err(|_| bad("id GFR1"))?;
        let index = r.u16().map_err(core)?;
        let count = r.u16().map_err(core)?;
        if count == 0 || index >= count || usize::from(count) > MAX_FRAGMENTS {
            return Err(bad("некорректный заголовок GFR1"));
        }
        let data = r.bytes().map_err(core)?.to_vec();
        self.stats.fragments_received += 1;
        // Старые незавершённые сборки (потерянные избыточные пакеты) отбрасываются.
        self.partial
            .retain(|(p, i), _| {
                // Удаляются только сборки, которые СТАРШЕ входящей на ≥ 64 сообщения; повторный
                // фрагмент старого сообщения не должен стирать более новые сборки (Этап 16).
                let age = id.wrapping_sub(*i);
                *p != from || !(64..=u32::MAX / 2).contains(&age)
            });
        let entry = self.partial.entry((from, id)).or_insert(Partial {
            count,
            nacked: 0,
            parts: BTreeMap::new(),
        });
        if entry.count != count {
            return Err(bad("число фрагментов изменилось"));
        }
        entry.parts.insert(index, data);
        if entry.parts.len() == usize::from(count) {
            let done = self.partial.remove(&(from, id)).map(|p| p.parts.into_values().flatten().collect());
            self.stats.messages_reassembled += 1;
            return Ok(done);
        }
        Ok(None)
    }
}

impl<T: NetTransport> NetTransport for FragmentingTransport<T> {
    fn local_peer(&self) -> PeerId {
        self.inner.local_peer()
    }

    fn send(&mut self, to: PeerId, payload: Vec<u8>) -> Result<(), NetError> {
        self.stats.messages_sent += 1;
        if payload.len() <= self.payload {
            return self.raw_send(to, payload);
        }
        let chunks: Vec<&[u8]> = payload.chunks(self.payload).collect();
        if chunks.len() > MAX_FRAGMENTS {
            return Err(bad("сообщение слишком велико для фрагментации"));
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let count = chunks.len() as u16;
        let mut frags = Vec::with_capacity(chunks.len());
        for (i, c) in chunks.iter().enumerate() {
            let mut w = BinWriter::default();
            w.0.extend_from_slice(FRAGMENT_MAGIC);
            w.uv(u64::from(id));
            w.u16(i as u16);
            w.u16(count);
            w.bytes(c);
            frags.push(w.0);
        }
        self.stats.fragmented_messages += 1;
        for (i, f) in frags.iter().enumerate() {
            self.stats.fragments_sent += 1;
            if self.drop_once.remove(&(i as u16)) {
                self.stats.fragments_dropped_by_test += 1;
                continue;
            }
            self.raw_send(to, f.clone())?;
        }
        self.drop_once.clear();
        self.sent.push_back((to, id, frags));
        // Кэш повторной отправки: до 64 сообщений и не более 4 МБ (Этап 16: снимки ресинка
        // ~50 КБ не должны вытесняться потоком фрагментированных GRB1).
        while self.sent.len() > 64 || (self.sent.len() > 1 && self.sent_bytes() > 4 << 20) {
            self.sent.pop_front();
        }
        Ok(())
    }

    fn recv(&mut self) -> Result<Vec<(PeerId, Vec<u8>)>, NetError> {
        let mut out = Vec::new();
        for (from, bytes) in self.inner.recv()? {
            if bytes.len() >= 4 && &bytes[..4] == FRAGMENT_MAGIC {
                if let Some(m) = self.on_fragment(from, &bytes)? {
                    out.push((from, m));
                }
            } else if bytes.len() >= 4 && &bytes[..4] == NACK_MAGIC {
                self.on_nack(from, &bytes)?;
            } else {
                out.push((from, bytes));
            }
        }
        Ok(out)
    }
}

/// Принять GRB1-пакеты из уже полученных сообщений.
fn confirm_messages(client: &mut RollbackClient, msgs: &[(PeerId, Vec<u8>)]) -> Result<usize, NetError> {
    let mut frames = Vec::new();
    let mut n = 0;
    for (_, m) in msgs {
        if m.len() >= 4 && &m[..4] == b"GRB1" {
            frames.extend(crate::rollback::decode_rollback_packet(m)?.frames);
            n += 1;
        }
    }
    if !frames.is_empty() {
        client.confirm(&frames)?;
    }
    Ok(n)
}

/// Параметры прогона позднего входа по UDP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LateJoinConfig {
    pub ticks: u64,
    /// Тик сервера, на котором подключается второй клиент.
    pub join_tick: u64,
    pub window: usize,
    pub fragment_payload: usize,
    /// Потерять при первой отправке фрагмент снимка с этим индексом (проверка GNK1).
    pub drop_snapshot_fragment: Option<u16>,
    /// Сколько последних подтверждённых кадров повторять в каждом GRB1-пакете.
    pub redundancy: u64,
    /// Предел ожидания подтверждений в конце, мс.
    pub drain_timeout_ms: u64,
}

impl Default for LateJoinConfig {
    fn default() -> Self {
        Self {
            ticks: 240,
            join_tick: 120,
            window: 64,
            fragment_payload: DEFAULT_FRAGMENT_PAYLOAD,
            drop_snapshot_fragment: Some(1),
            redundancy: 8,
            drain_timeout_ms: 3000,
        }
    }
}

/// Итог клиента.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LateJoinClientReport {
    pub peer: u32,
    pub joined_at_tick: u64,
    pub final_tick: u64,
    pub final_hash: String,
    #[schemars(with = "serde_json::Value")]
    pub stats: RollbackStats,
}

/// Отчёт `gera late-join`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LateJoinReport {
    pub transport: String,
    pub ticks: u64,
    pub join_tick: u64,
    pub snapshot_tick: u64,
    pub snapshot_bytes: usize,
    pub snapshot_fragments: u64,
    pub nacks: u64,
    pub fragments_resent: u64,
    pub server_hash: String,
    pub clients: Vec<LateJoinClientReport>,
    pub inputs_forwarded: u64,
    pub desyncs: u64,
    pub synced: bool,
    #[schemars(with = "serde_json::Value")]
    pub server_transport: FragmentStats,
    pub elapsed_ms: f64,
}

fn udp(peer: PeerId, payload: usize) -> Result<FragmentingTransport<UdpTransport>, NetError> {
    Ok(FragmentingTransport::new(UdpTransport::bind(peer, "127.0.0.1:0")?, payload))
}

fn tag(mut v: Vec<InputEvent>, client: u8) -> Vec<InputEvent> {
    for i in &mut v {
        i.client_id = Some(client);
    }
    v
}

/// Прогон по UDP loopback: сервер, клиент A с тика 0 и клиент B с позднего входа.
/// `make_app` собирает одинаковое приложение (с расширениями), `inputs(tick)` даёт ввод
/// клиента A. Ввод A идёт на сервер пакетами GIN1, сервер подтверждает кадры GRB1.
pub fn run_udp_late_join(
    cfg: &LateJoinConfig,
    make_app: &dyn Fn() -> Result<GeraApp, GeraError>,
    inputs: &dyn Fn(u64) -> Vec<InputEvent>,
) -> Result<LateJoinReport, NetError> {
    let t0 = Instant::now();
    let a_peer = PeerId(1);
    let b_peer = PeerId(2);
    let mut st = udp(SERVER_PEER, cfg.fragment_payload)?;
    let mut ta = udp(a_peer, cfg.fragment_payload)?;
    let mut tb = udp(b_peer, cfg.fragment_payload)?;
    let (sa, aa, ba) = (
        st.inner().local_addr()?,
        ta.inner().local_addr()?,
        tb.inner().local_addr()?,
    );
    st.inner_mut().register_peer(a_peer, aa);
    st.inner_mut().register_peer(b_peer, ba);
    ta.inner_mut().register_peer(SERVER_PEER, sa);
    tb.inner_mut().register_peer(SERVER_PEER, sa);

    let mut server = RollbackServer::new(make_app()?, cfg.window);
    server.add_peer(a_peer);
    let mut a = RollbackClient::new(make_app()?, cfg.window);
    let mut b: Option<RollbackClient> = None;
    let mut b_joined_at = 0;
    let mut rep = LateJoinReport {
        transport: "udp-loopback".to_owned(),
        ticks: cfg.ticks,
        join_tick: cfg.join_tick,
        ..LateJoinReport::default()
    };
    let mut queued: Vec<InputEvent> = Vec::new();
    let mut sent_snapshot = false;
    let mut last_confirmed_b = 0;

    let sleep = || std::thread::sleep(Duration::from_micros(200));
    for _ in 0..cfg.ticks {
        // Клиент A: предсказание со своим вводом и отправка его на сервер.
        let tick_a = a.app().clock().tick;
        let my = tag(inputs(tick_a), 1);
        if !my.is_empty() {
            ta.send(SERVER_PEER, encode_input_packet(&InputPacket { client_tick: tick_a, inputs: my.clone() }))?;
        }
        a.predict(&my)?;
        sleep();
        // Сервер: собрать ввод, выполнить тик, разослать окно.
        for (_, m) in st.recv()? {
            if m.len() >= 4 && &m[..4] == INPUT_MAGIC {
                let p = decode_input_packet(&m)?;
                rep.inputs_forwarded += p.inputs.len() as u64;
                queued.extend(p.inputs);
            }
        }
        let tick_s = server.app().clock().tick;
        let now: Vec<InputEvent> = std::mem::take(&mut queued);
        server.step(&now)?;
        if tick_s + 1 == cfg.join_tick && !sent_snapshot {
            let snap = server.late_join_snapshot()?;
            rep.snapshot_tick = snap.tick;
            let bytes = encode_late_join(&snap);
            rep.snapshot_bytes = bytes.len();
            rep.snapshot_fragments = bytes.len().div_ceil(cfg.fragment_payload.clamp(64, 60_000)) as u64;
            if let Some(k) = cfg.drop_snapshot_fragment {
                st.drop_fragment_once(k);
            }
            st.send(b_peer, bytes)?;
            server.add_peer(b_peer);
            sent_snapshot = true;
        }
        server.broadcast_from(&mut st, server.app().clock().tick.saturating_sub(cfg.redundancy.max(1)))?;
        sleep();
        let msgs = ta.recv()?;
        confirm_messages(&mut a, &msgs)?;
        // Клиент B: ждёт снимок (с запросом пропусков), затем идёт в ногу.
        if sent_snapshot {
            match b.as_mut() {
                None => {
                    for (_, m) in tb.recv()? {
                        if m.len() >= 4 && &m[..4] == LATE_JOIN_MAGIC {
                            let snap = decode_late_join(&m)?;
                            let mut c = RollbackClient::join(make_app()?, &snap, cfg.window)?;
                            b_joined_at = snap.tick;
                            // Догнать текущий тик сервера по уже подтверждённым кадрам.
                            while c.app().clock().tick < server.app().clock().tick.saturating_sub(1) {
                                c.predict(&[])?;
                            }
                            b = Some(c);
                        }
                    }
                    if b.is_none() && tb.pending_transfers() > 0 {
                        tb.request_missing()?;
                    }
                }
                Some(c) => {
                    c.predict(&[])?;
                    let msgs = tb.recv()?;
                    confirm_messages(c, &msgs)?;
                    last_confirmed_b = c.confirmed_until();
                }
            }
        }
    }
    let _ = last_confirmed_b;
    // Дождаться подтверждения всех кадров.
    let target = server.app().clock().tick;
    let deadline = Instant::now() + Duration::from_millis(cfg.drain_timeout_ms);
    loop {
        if b.is_none() {
            for (_, m) in tb.recv()? {
                if m.len() >= 4 && &m[..4] == LATE_JOIN_MAGIC {
                    let snap = decode_late_join(&m)?;
                    b_joined_at = snap.tick;
                    b = Some(RollbackClient::join(make_app()?, &snap, cfg.window)?);
                }
            }
            if b.is_none() && tb.pending_transfers() > 0 {
                tb.request_missing()?;
            }
        }
        if let Some(c) = b.as_mut() {
            while c.app().clock().tick < target {
                c.predict(&[])?;
            }
        }
        server.broadcast_from(&mut st, target.saturating_sub(cfg.redundancy.max(1)))?;
        st.recv()?;
        sleep();
        let ma = ta.recv()?;
        confirm_messages(&mut a, &ma)?;
        if let Some(c) = b.as_mut() {
            let mb = tb.recv()?;
            confirm_messages(c, &mb)?;
        }
        let done_a = a.confirmed_until() >= target;
        let done_b = b.as_ref().is_some_and(|c| c.confirmed_until() >= target);
        if (done_a && done_b) || Instant::now() > deadline {
            break;
        }
    }
    let sh = server.app().unified_state_hash();
    rep.server_hash = format!("{sh:016x}");
    let mut all = true;
    for (peer, c, joined) in [(1u32, Some(&a), 0u64), (2, b.as_ref(), b_joined_at)] {
        let Some(c) = c else {
            all = false;
            continue;
        };
        let h = c.app().unified_state_hash();
        all &= h == sh && c.confirmed_until() >= target && c.stats().desyncs == 0;
        rep.desyncs += c.stats().desyncs;
        rep.clients.push(LateJoinClientReport {
            peer,
            joined_at_tick: joined,
            final_tick: c.app().clock().tick,
            final_hash: format!("{h:016x}"),
            stats: c.stats().clone(),
        });
    }
    rep.synced = all && rep.clients.len() == 2;
    rep.nacks = tb.stats().nacks_sent;
    rep.fragments_resent = st.stats().fragments_resent;
    rep.server_transport = st.stats().clone();
    rep.elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    Ok(rep)
}
