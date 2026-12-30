//! Сетевой персонаж (Этап 16): два персонажа по сети с потерями без рассинхронизации.
//!
//! Стек: FragmentingTransport<SecureTransport<InMemoryTransport>> поверх SimulatedNetwork.
//! 1. Рукопожатие GSH1/GSW1 и замер RTT пингами GPI1/GPO1 → согласованная задержка ввода
//!    delay = clamp(⌈max RTT/2⌉ + 1, 1, max_input_delay) тиков.
//! 2. Клиент планирует свой ввод на tick + delay и шлёт GNI1 (все неподтверждённые события,
//!    seq), сервер дедуплицирует по seq, подтверждает GIA1 и раскладывает по тикам; опоздавшие
//!    события переносятся на текущий тик и считаются.
//! 3. Сервер авторитетно шагает, рассылает кадры GRB1 (с первого неподтверждённого) и
//!    позиции персонажей GCS1; клиенты предсказывают и откатываются, удалённых персонажей
//!    показывают интерполяцией буфера GCS1 с задержкой.
//! 4. Ресинк: клиент, обнаруживший рассинхронизацию (несовпадение хэша), шлёт GRS1 и получает
//!    снимок GLJ1 (фрагментированный), затем догоняет текущий тик.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use gera_core::{GeraApp, GeraError, InputEvent};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::NetError;
use crate::crypto::{self, Key};
use crate::rollback::{RollbackClient, RollbackServer, decode_rollback_packet};
use crate::secure::{SecureStats, SecureTransport};
use crate::session::{FragmentingTransport, decode_late_join, encode_late_join};
use crate::transport::{InMemoryTransport, NetTransport, NetworkProfile, NetworkStats, PeerId, SERVER_PEER, SimulatedNetwork};

const PING: &[u8; 4] = b"GPI1";
const PONG: &[u8; 4] = b"GPO1";
const INPUTS: &[u8; 4] = b"GNI1";
const INPUT_ACK: &[u8; 4] = b"GIA1";
const CHAR_SNAP: &[u8; 4] = b"GCS1";
const RESYNC: &[u8; 4] = b"GRS1";
const ROLLBACK: &[u8; 4] = b"GRB1";
const LATE_JOIN: &[u8; 4] = b"GLJ1";

type Tx = FragmentingTransport<SecureTransport<InMemoryTransport>>;

fn bad(s: impl Into<String>) -> NetError {
    NetError::MalformedPacket(s.into())
}

fn ge(e: GeraError) -> NetError {
    NetError::MalformedPacket(e.to_string())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct NetCharacterConfig {
    pub ticks: u64,
    pub window: usize,
    pub latency_ticks: u32,
    pub jitter_ticks: u32,
    pub packet_loss_pct: f32,
    pub duplicate_pct: f32,
    pub reorder_pct: f32,
    pub seed: u64,
    /// Число пингов на клиента для согласования задержки.
    pub ping_samples: u32,
    pub max_input_delay: u64,
    /// Имена персонажей; клиент i управляет characters[i].
    pub characters: Vec<String>,
    /// Тик, на котором у второго клиента намеренно портится состояние (проверка ресинка).
    pub corrupt_tick: Option<u64>,
    pub fragment_payload: usize,
    /// Отправить серверу поддельные пакеты от постороннего узла.
    pub forge_packets: bool,
    pub max_drain_ticks: u64,
}

impl Default for NetCharacterConfig {
    fn default() -> Self {
        Self {
            ticks: 360,
            window: 64,
            latency_ticks: 3,
            jitter_ticks: 2,
            packet_loss_pct: 10.0,
            duplicate_pct: 2.0,
            reorder_pct: 2.0,
            seed: 16,
            ping_samples: 8,
            max_input_delay: 10,
            characters: vec!["hero".to_owned(), "npc".to_owned()],
            corrupt_tick: Some(180),
            fragment_payload: 1100,
            forge_packets: true,
            max_drain_ticks: 300,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NetCharacterClientReport {
    pub peer: u32,
    pub character: String,
    pub rtt_samples: Vec<u64>,
    pub input_delay: u64,
    pub interp_delay_ticks: u64,
    pub inputs_sent: u64,
    pub inputs_resent: u64,
    pub late_inputs: u64,
    pub duplicate_inputs: u64,
    pub rollbacks: u64,
    pub resimulated_ticks: u64,
    pub desyncs_detected: u64,
    pub resyncs: u64,
    pub resync_ticks: u64,
    pub snapshot_bytes: u64,
    /// Устаревшие снимки GLJ1 (дошли позже окна предсказания) — отброшены.
    pub stale_snapshots: u64,
    pub interp_samples: u64,
    pub interp_starved: u64,
    pub interp_max_error: f32,
    pub interp_mean_error: f32,
    pub predicted_remote_max_error: f32,
    pub confirmed_until: u64,
    pub final_hash: String,
    pub secure: SecureStats,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NetCharacterReport {
    pub ticks: u64,
    pub end_tick: u64,
    pub latency_ticks: u32,
    pub jitter_ticks: u32,
    pub packet_loss_pct: f32,
    pub handshake_net_ticks: u64,
    pub drain_ticks: u64,
    pub clients: Vec<NetCharacterClientReport>,
    pub server_secure: SecureStats,
    pub forged_rejected: u64,
    pub network_packets_sent: u64,
    pub network_packets_dropped: u64,
    pub network_packets_duplicated: u64,
    pub network_bytes: u64,
    pub nacks: u64,
    pub fragments_resent: u64,
    pub server_hash: String,
    pub injected_desyncs: u64,
    pub unexpected_desyncs: u64,
    pub synced: bool,
    pub wall_ms: f64,
    pub ms_per_tick: f64,
    pub run_hash: String,
}

/// Демонстрационный PSK, выводимый из seed (не секрет: в продакшене PSK выдаёт матчмейкинг).
pub fn demo_session_psk(seed: u64) -> Key {
    let mut l = [0u8; 16];
    l[..8].copy_from_slice(&seed.to_le_bytes());
    l[8..].copy_from_slice(b"demo-psk");
    crypto::hchacha20(&[0x47; 32], &l)
}

#[derive(Serialize, Deserialize)]
struct InputMsg {
    delay: u64,
    ack: u64,
    inputs: Vec<(u64, InputEvent)>,
}

#[derive(Serialize, Deserialize)]
struct CharMsg {
    tick: u64,
    pos: Vec<[f32; 3]>,
}

fn msg(magic: &[u8; 4], body: &impl Serialize) -> Result<Vec<u8>, NetError> {
    let mut v = magic.to_vec();
    serde_json::to_writer(&mut v, body).map_err(|e| bad(e.to_string()))?;
    Ok(v)
}

fn body<T: for<'a> Deserialize<'a>>(m: &[u8]) -> Result<T, NetError> {
    serde_json::from_slice(&m[4..]).map_err(|e| bad(e.to_string()))
}

fn positions(app: &GeraApp, names: &[String]) -> Vec<[f32; 3]> {
    names
        .iter()
        .map(|n| app.entity_by_name(n).and_then(|id| app.entity_snapshot(id)).map(|s| s.world_position).unwrap_or([0.0; 3]))
        .collect()
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn lerp(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Интерполяция буфера позиций в момент rt (в тиках снимков).
fn sample(buf: &BTreeMap<u64, Vec<[f32; 3]>>, rt: f64, k: usize) -> Option<([f32; 3], bool)> {
    let fl = rt.floor() as u64;
    let (&ta, a) = buf.range(..=fl).next_back()?;
    match buf.range(fl + 1..).next() {
        Some((&tb, b)) => {
            let t = ((rt - ta as f64) / (tb - ta) as f64) as f32;
            Some((lerp(a[k], b[k], t.clamp(0.0, 1.0)), false))
        }
        None => Some((a[k], true)),
    }
}

struct Client {
    tx: Tx,
    rb: Option<RollbackClient>,
    rep: NetCharacterClientReport,
    pings: BTreeMap<u64, u64>,
    ping_seq: u64,
    next_seq: u64,
    unacked: BTreeMap<u64, InputEvent>,
    sent_once: BTreeSet<u64>,
    by_tick: BTreeMap<u64, Vec<InputEvent>>,
    snaps: BTreeMap<u64, Vec<[f32; 3]>>,
    resync_since: Option<u64>,
    last_grs: u64,
    last_ack: u64,
    err_sum: f64,
}

struct ServerPeer {
    ack: u64,
    seqs: BTreeSet<u64>,
    contiguous: u64,
    last_snapshot: Option<u64>,
    resyncing: bool,
}

/// Прогон двух сетевых персонажей. inputs(i, tick) — ввод клиента i на тик tick.
pub fn run_net_character(
    cfg: &NetCharacterConfig,
    make_app: &dyn Fn() -> Result<GeraApp, GeraError>,
    inputs: &dyn Fn(usize, u64) -> Vec<InputEvent>,
) -> Result<NetCharacterReport, NetError> {
    let t0 = Instant::now();
    let names = cfg.characters.clone();
    if names.is_empty() || names.len() > 8 {
        return Err(bad("нужно от 1 до 8 персонажей"));
    }
    let window = cfg.window.clamp(8, 1024);
    let net = SimulatedNetwork::new(NetworkProfile {
        latency_ticks: cfg.latency_ticks,
        jitter_ticks: cfg.jitter_ticks,
        packet_loss_pct: cfg.packet_loss_pct,
        duplicate_pct: cfg.duplicate_pct,
        reorder_pct: cfg.reorder_pct,
        seed: cfg.seed,
    });
    let psk = demo_session_psk(cfg.seed);
    let payload = cfg.fragment_payload.clamp(64, 60_000);
    let mut st: Tx = FragmentingTransport::new(SecureTransport::server(net.endpoint(SERVER_PEER), psk, cfg.seed ^ 0x5e), payload);
    let mut server = RollbackServer::new(make_app().map_err(ge)?, window);
    let mut clients: Vec<Client> = Vec::new();
    let mut speers: BTreeMap<PeerId, ServerPeer> = BTreeMap::new();
    for (i, n) in names.iter().enumerate() {
        let peer = PeerId(i as u32 + 1);
        server.add_peer(peer);
        speers.insert(peer, ServerPeer { ack: 0, seqs: BTreeSet::new(), contiguous: 0, last_snapshot: None, resyncing: false });
        clients.push(Client {
            tx: FragmentingTransport::new(SecureTransport::client(net.endpoint(peer), psk, cfg.seed.wrapping_mul(31) + i as u64), payload),
            rb: Some(RollbackClient::new(make_app().map_err(ge)?, window)),
            rep: NetCharacterClientReport { peer: peer.0, character: n.clone(), ..Default::default() },
            pings: BTreeMap::new(),
            ping_seq: 0,
            next_seq: 0,
            unacked: BTreeMap::new(),
            sent_once: BTreeSet::new(),
            by_tick: BTreeMap::new(),
            snaps: BTreeMap::new(),
            resync_since: None,
            last_grs: 0,
            last_ack: 0,
            err_sum: 0.0,
        });
    }
    let mut rep = NetCharacterReport {
        ticks: cfg.ticks,
        latency_ticks: cfg.latency_ticks,
        jitter_ticks: cfg.jitter_ticks,
        packet_loss_pct: cfg.packet_loss_pct,
        ..Default::default()
    };

    // --- 1. Рукопожатие и согласование задержки ---
    let samples = cfg.ping_samples.clamp(1, 64) as usize;
    let mut n = 0u64;
    loop {
        if n > 2000 {
            return Err(bad("рукопожатие/замер RTT не завершились за 2000 сетевых тиков"));
        }
        net.advance_tick();
        n += 1;
        for c in clients.iter_mut() {
            for (_, m) in c.tx.recv()? {
                if m.len() >= 12 && &m[..4] == PONG {
                    let mut b = [0u8; 8];
                    b.copy_from_slice(&m[4..12]);
                    let seq = u64::from_le_bytes(b);
                    if let Some(sent) = c.pings.remove(&seq)
                        && c.rep.rtt_samples.len() < samples
                    {
                        c.rep.rtt_samples.push(n - sent);
                    }
                }
            }
            if c.tx.inner_mut().poll_handshake(SERVER_PEER)? && c.rep.rtt_samples.len() < samples {
                c.ping_seq += 1;
                c.pings.insert(c.ping_seq, n);
                let mut p = PING.to_vec();
                p.extend_from_slice(&c.ping_seq.to_le_bytes());
                c.tx.send(SERVER_PEER, p)?;
            }
        }
        // Обработка пингов на сервере в этом же сетевом тике.
        for (from, m) in st.recv()? {
            if m.len() >= 12 && &m[..4] == PING {
                let mut p = PONG.to_vec();
                p.extend_from_slice(&m[4..12]);
                st.send(from, p)?;
            }
        }
        if clients.iter().all(|c| c.rep.rtt_samples.len() >= samples) {
            break;
        }
    }
    rep.handshake_net_ticks = n;
    for c in clients.iter_mut() {
        let max_rtt = c.rep.rtt_samples.iter().copied().max().unwrap_or(0);
        c.tx.set_nack_interval(u16::try_from(max_rtt.div_ceil(2)).unwrap_or(64));
        c.rep.input_delay = (max_rtt.div_ceil(2) + 1).clamp(1, cfg.max_input_delay.max(1));
        c.rep.interp_delay_ticks = max_rtt.div_ceil(2) + 2;
    }
    let max_delay = clients.iter().map(|c| c.rep.input_delay).max().unwrap_or(1);
    let end = cfg.ticks + max_delay + 1;
    rep.end_tick = end;

    // --- 2. Игровой цикл ---
    let mut truth: BTreeMap<u64, Vec<[f32; 3]>> = BTreeMap::new();
    truth.insert(0, positions(server.app(), &names));
    let mut pending: BTreeMap<u64, Vec<InputEvent>> = BTreeMap::new();
    let mut attacker = net.endpoint(PeerId(99));
    let mut corrupted = false;
    let mut t = 0u64;
    loop {
        net.advance_tick();
        let ts = server.app().clock().tick;
        // Сервер: приём.
        for (from, m) in st.recv()? {
            if m.len() < 4 {
                continue;
            }
            let Some(sp) = speers.get_mut(&from) else { continue };
            let ci = (from.0 - 1) as usize;
            match &m[..4] {
                x if x == PING => {
                    let mut p = PONG.to_vec();
                    p.extend_from_slice(&m[4..]);
                    st.send(from, p)?;
                }
                x if x == INPUTS => {
                    let im: InputMsg = body(&m)?;
                    sp.ack = im.ack;
                    if !sp.resyncing || im.ack > 0 {
                        sp.resyncing = false;
                    }
                    for (seq, mut ev) in im.inputs {
                        if seq <= sp.contiguous || !sp.seqs.insert(seq) {
                            clients[ci].rep.duplicate_inputs += 1;
                            continue;
                        }
                        if ts >= end {
                            continue;
                        }
                        if ev.tick < ts {
                            clients[ci].rep.late_inputs += 1;
                            ev.tick = ts;
                        }
                        pending.entry(ev.tick).or_default().push(ev);
                    }
                    while sp.seqs.contains(&(sp.contiguous + 1)) {
                        sp.contiguous += 1;
                    }
                    let c = sp.contiguous;
                    sp.seqs.retain(|&s| s > c);
                }
                x if x == RESYNC => {
                    sp.resyncing = true;
                    let interval = (u64::from(cfg.latency_ticks) * 2 + u64::from(cfg.jitter_ticks)) * 4 + 4;
                    if sp.last_snapshot.is_none_or(|l| ts >= l + interval) {
                        let snap = server.late_join_snapshot()?;
                        let bytes = encode_late_join(&snap);
                        clients[ci].rep.snapshot_bytes = bytes.len() as u64;
                        sp.last_snapshot = Some(ts);
                        sp.ack = snap.tick;
                        st.send(from, bytes)?;
                    }
                }
                _ => {}
            }
        }
        // Сервер: шаг.
        if ts < end {
            let ins = pending.remove(&ts).unwrap_or_default();
            server.step(&ins)?;
            truth.insert(ts + 1, positions(server.app(), &names));
        }
        let ts = server.app().clock().tick;
        let first = speers
            .values()
            .filter(|p| !p.resyncing)
            .map(|p| p.ack)
            .min()
            .unwrap_or(ts)
            .max(ts.saturating_sub(window as u64 - 1));
        if first < ts {
            server.broadcast_from(&mut st, first)?;
        }
        let cs = msg(CHAR_SNAP, &CharMsg { tick: ts, pos: positions(server.app(), &names) })?;
        for (&p, sp) in &speers {
            st.send(p, cs.clone())?;
            let mut a = INPUT_ACK.to_vec();
            a.extend_from_slice(&sp.contiguous.to_le_bytes());
            st.send(p, a)?;
        }
        // Поддельные пакеты шлются 4 тика подряд: сама сеть теряет часть пакетов.
        if cfg.forge_packets && t >= cfg.ticks / 3 && t < cfg.ticks / 3 + 4 {
            let mut hello = b"GSH1".to_vec();
            hello.extend_from_slice(&99u32.to_le_bytes());
            hello.extend_from_slice(&[7u8; 32]);
            attacker.send(SERVER_PEER, hello)?;
            let mut fake = b"GSE1".to_vec();
            fake.extend_from_slice(&1u64.to_le_bytes());
            fake.extend_from_slice(&[0xAB; 48]);
            attacker.send(SERVER_PEER, fake)?;
        }

        // Клиенты.
        for (i, c) in clients.iter_mut().enumerate() {
            for (_, m) in c.tx.recv()? {
                if m.len() < 4 {
                    continue;
                }
                match &m[..4] {
                    x if x == ROLLBACK => {
                        if let Some(rb) = c.rb.as_mut() {
                            let p = decode_rollback_packet(&m)?;
                            if let Err(e) = rb.confirm(&p.frames) {
                                if rb.stats().desyncs == 0 {
                                    return Err(e);
                                }
                                c.rep.rollbacks += rb.stats().rollbacks;
                                c.rep.resimulated_ticks += rb.stats().resimulated_ticks;
                                c.rep.desyncs_detected += 1;
                                c.rb = None;
                                c.resync_since = Some(t);
                                c.last_grs = 0;
                            }
                        }
                    }
                    x if x == CHAR_SNAP => {
                        let cm: CharMsg = body(&m)?;
                        c.snaps.insert(cm.tick, cm.pos);
                    }
                    x if x == INPUT_ACK && m.len() >= 12 => {
                        let mut b = [0u8; 8];
                        b.copy_from_slice(&m[4..12]);
                        let a = u64::from_le_bytes(b);
                        c.unacked.retain(|&s, _| s > a);
                    }
                    x if x == LATE_JOIN => {
                        if let Some(since) = c.resync_since {
                            let snap = decode_late_join(&m)?;
                            if snap.tick + (window as u64) / 2 < t + 1 {
                                c.rep.stale_snapshots += 1;
                                continue;
                            }
                            c.rb = Some(RollbackClient::join(make_app().map_err(ge)?, &snap, window)?);
                            c.rep.resyncs += 1;
                            c.rep.resync_ticks += t - since;
                            c.resync_since = None;
                        }
                    }
                    _ => {}
                }
            }
            c.tx.request_missing()?;
            if c.resync_since.is_some() && (c.last_grs == 0 || t >= c.last_grs + 2) {
                c.tx.send(SERVER_PEER, RESYNC.to_vec())?;
                c.last_grs = t.max(1);
            }
            // Собственный ввод планируется на tick + delay.
            if t < cfg.ticks {
                for mut ev in inputs(i, t) {
                    ev.tick = t + c.rep.input_delay;
                    ev.client_id = Some(i as u8 + 1);
                    c.next_seq += 1;
                    c.unacked.insert(c.next_seq, ev.clone());
                    c.by_tick.entry(ev.tick).or_default().push(ev);
                }
            }
            if let Some(rb) = c.rb.as_ref() {
                c.last_ack = rb.confirmed_until();
            }
            let list: Vec<(u64, InputEvent)> = c.unacked.iter().take(64).map(|(&s, e)| (s, e.clone())).collect();
            for (s, _) in &list {
                if c.sent_once.insert(*s) {
                    c.rep.inputs_sent += 1;
                } else {
                    c.rep.inputs_resent += 1;
                }
            }
            if c.resync_since.is_none() {
                let m = msg(INPUTS, &InputMsg { delay: c.rep.input_delay, ack: c.last_ack, inputs: list })?;
                c.tx.send(SERVER_PEER, m)?;
            } else if !list.is_empty() {
                let m = msg(INPUTS, &InputMsg { delay: c.rep.input_delay, ack: 0, inputs: list })?;
                c.tx.send(SERVER_PEER, m)?;
            }
            // Предсказание (с догоном после ресинка).
            if let Some(rb) = c.rb.as_mut() {
                let target = (t + 1).min(end);
                while rb.app().clock().tick < target {
                    let k = rb.app().clock().tick;
                    if i == 1 && !corrupted && cfg.corrupt_tick == Some(k) {
                        let id = rb.app().entity_by_name(&names[i]).ok_or_else(|| bad("нет персонажа"))?;
                        rb.app_mut().set_entity_component(id, "desync_probe", serde_json::json!(1)).map_err(ge)?;
                        corrupted = true;
                        rep.injected_desyncs += 1;
                    }
                    let own = c.by_tick.get(&k).cloned().unwrap_or_default();
                    rb.predict(&own)?;
                }
                if t < cfg.ticks {
                    let k = rb.app().clock().tick;
                    if let Some(tp) = truth.get(&k) {
                        let pp = positions(rb.app(), &names);
                        for j in 0..names.len() {
                            if j != i {
                                c.rep.predicted_remote_max_error = c.rep.predicted_remote_max_error.max(dist(pp[j], tp[j]));
                            }
                        }
                    }
                }
            }
            // Интерполяция удалённых персонажей.
            if t < cfg.ticks && t > c.rep.interp_delay_ticks + 1 {
                let rt = (t + 1) as f64 - c.rep.interp_delay_ticks as f64 - 0.5;
                for j in 0..names.len() {
                    if j == i {
                        continue;
                    }
                    if let Some((p, starved)) = sample(&c.snaps, rt, j) {
                        let fl = rt.floor() as u64;
                        if let (Some(a), Some(b)) = (truth.get(&fl), truth.get(&(fl + 1))) {
                            let tr = lerp(a[j], b[j], (rt - fl as f64) as f32);
                            let e = dist(p, tr);
                            c.rep.interp_samples += 1;
                            c.err_sum += f64::from(e);
                            c.rep.interp_max_error = c.rep.interp_max_error.max(e);
                            if starved {
                                c.rep.interp_starved += 1;
                            }
                        }
                    }
                }
                let lo = (t + 1).saturating_sub(c.rep.interp_delay_ticks + 8);
                c.snaps.retain(|&k, _| k >= lo);
            }
        }
        t += 1;
        let done = server.app().clock().tick >= end
            && clients.iter().all(|c| {
                c.resync_since.is_none()
                    && c.rb.as_ref().is_some_and(|rb| rb.app().clock().tick == end && rb.confirmed_until() >= end)
            });
        if done {
            break;
        }
        if t > end + cfg.max_drain_ticks {
            return Err(bad(format!("клиенты не сошлись за {} тиков дренажа", cfg.max_drain_ticks)));
        }
        let keep = t.saturating_sub(window as u64 * 2);
        truth.retain(|&k, _| k + 64 >= keep);
    }
    rep.drain_ticks = t.saturating_sub(cfg.ticks);

    let server_hash = server.app().unified_state_hash();
    rep.server_hash = format!("{server_hash:016x}");
    let mut synced = true;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        for b in v.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    };
    mix(server_hash);
    let mut desyncs = 0;
    for c in clients.iter_mut() {
        if let Some(rb) = c.rb.as_ref() {
            let ch = rb.app().unified_state_hash();
            c.rep.final_hash = format!("{ch:016x}");
            c.rep.confirmed_until = rb.confirmed_until();
            c.rep.rollbacks += rb.stats().rollbacks;
            c.rep.resimulated_ticks += rb.stats().resimulated_ticks;
            synced &= ch == server_hash;
            mix(ch);
        } else {
            synced = false;
        }
        desyncs += c.rep.desyncs_detected;
        c.rep.interp_mean_error = if c.rep.interp_samples > 0 { (c.err_sum / c.rep.interp_samples as f64) as f32 } else { 0.0 };
        c.rep.secure = c.tx.inner().stats();
        rep.nacks += c.tx.stats().nacks_sent;
        mix(c.rep.inputs_sent);
        mix(c.rep.late_inputs);
        mix(c.rep.resyncs);
    }
    rep.unexpected_desyncs = desyncs.saturating_sub(rep.injected_desyncs);
    rep.synced = synced;
    rep.server_secure = st.inner().stats();
    rep.forged_rejected = rep.server_secure.auth_failures + rep.server_secure.no_session_dropped;
    rep.fragments_resent = st.stats().fragments_resent;
    let ns: NetworkStats = net.stats();
    rep.network_packets_sent = ns.packets_sent;
    rep.network_packets_dropped = ns.packets_dropped;
    rep.network_packets_duplicated = ns.packets_duplicated;
    rep.network_bytes = ns.bytes_sent;
    mix(rep.end_tick);
    rep.run_hash = format!("{h:016x}");
    rep.clients = clients.into_iter().map(|c| c.rep).collect();
    rep.wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    rep.ms_per_tick = rep.wall_ms / t.max(1) as f64;
    Ok(rep)
}
