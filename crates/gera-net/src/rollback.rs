//! GGPO-подобный rollback единого рантайма по подтверждённым кадрам ввода.

use std::collections::BTreeMap;

use gera_core::{GeraApp, InputEvent, WorldCheckpoint};
use serde::{Deserialize, Serialize};

use crate::NetError;
use crate::transport::{NetTransport, PeerId};

const MAGIC: &[u8; 4] = b"GRB1";

/// Подтверждённый сервером кадр.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedFrame {
    pub tick: u64,
    pub inputs: Vec<InputEvent>,
    /// Изменения ассетов, которые сервер применил перед этим тиком.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_changes: Vec<serde_json::Value>,
    /// Хэш полного состояния после выполнения тика.
    pub state_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackPacket {
    pub frames: Vec<ConfirmedFrame>,
}

pub fn encode_rollback_packet(packet: &RollbackPacket) -> Result<Vec<u8>, NetError> {
    let mut bytes = MAGIC.to_vec();
    serde_json::to_writer(&mut bytes, packet)
        .map_err(|e| NetError::MalformedPacket(e.to_string()))?;
    Ok(bytes)
}

pub fn decode_rollback_packet(bytes: &[u8]) -> Result<RollbackPacket, NetError> {
    if bytes.len() < 4 || &bytes[..4] != MAGIC {
        return Err(NetError::MalformedPacket(
            "неверная сигнатура пакета rollback".to_owned(),
        ));
    }
    let p: RollbackPacket = serde_json::from_slice(&bytes[4..])
        .map_err(|e| NetError::MalformedPacket(e.to_string()))?;
    if p.frames.len() > 1024 {
        return Err(NetError::MalformedPacket(
            "слишком много кадров rollback".to_owned(),
        ));
    }
    for f in &p.frames {
        if f.inputs.iter().any(|i| i.tick != f.tick) {
            return Err(NetError::MalformedPacket(format!(
                "ввод не соответствует тику {}",
                f.tick
            )));
        }
    }
    Ok(p)
}

/// Канонический порядок вводов одного тика.
pub fn canonical_inputs(tick: u64, inputs: &[InputEvent]) -> Vec<InputEvent> {
    let mut out: Vec<InputEvent> = inputs
        .iter()
        .cloned()
        .map(|mut i| {
            i.tick = tick;
            i
        })
        .collect();
    out.sort_by(|a, b| {
        a.client_id
            .cmp(&b.client_id)
            .then_with(|| a.action.cmp(&b.action))
            .then_with(|| a.pressed.cmp(&b.pressed))
    });
    out
}

/// Авторитетная сторона: хранит недавние кадры и рассылает их с избыточностью.
pub struct RollbackServer {
    app: GeraApp,
    window: usize,
    frames: BTreeMap<u64, ConfirmedFrame>,
    peers: Vec<PeerId>,
}

impl RollbackServer {
    pub fn new(app: GeraApp, window: usize) -> Self {
        Self {
            app,
            window: window.clamp(2, 1024),
            frames: BTreeMap::new(),
            peers: Vec::new(),
        }
    }
    pub fn add_peer(&mut self, peer: PeerId) {
        if !self.peers.contains(&peer) {
            self.peers.push(peer);
        }
    }
    pub fn app(&self) -> &GeraApp {
        &self.app
    }
    pub fn app_mut(&mut self) -> &mut GeraApp {
        &mut self.app
    }

    pub fn step(&mut self, inputs: &[InputEvent]) -> Result<ConfirmedFrame, NetError> {
        let tick = self.app.clock().tick;
        let inputs = canonical_inputs(tick, inputs);
        let asset_changes = self
            .app
            .extension_changes(tick)
            .map_err(|e| NetError::MalformedPacket(e.to_string()))?;
        for i in &inputs {
            self.app.inject_input(i.clone());
        }
        self.app.step_tick();
        let frame = ConfirmedFrame {
            tick,
            inputs,
            asset_changes,
            state_hash: self.app.unified_state_hash(),
        };
        self.frames.insert(tick, frame.clone());
        while self.frames.len() > self.window {
            self.frames.pop_first();
        }
        Ok(frame)
    }

    /// Отправить окно последних кадров. Потеря отдельного пакета компенсируется следующим.
    pub fn broadcast<T: NetTransport>(&self, transport: &mut T) -> Result<usize, NetError> {
        self.broadcast_from(transport, 0)
    }

    /// Отправить только кадры, начиная с первого неподтверждённого получателем.
    pub fn broadcast_from<T: NetTransport>(
        &self,
        transport: &mut T,
        first: u64,
    ) -> Result<usize, NetError> {
        let packet = RollbackPacket {
            frames: self.frames.range(first..).map(|(_, f)| f.clone()).collect(),
        };
        let bytes = encode_rollback_packet(&packet)?;
        for &p in &self.peers {
            transport.send(p, bytes.clone())?;
        }
        Ok(bytes.len())
    }
}

struct ClientFrame {
    before: WorldCheckpoint,
    inputs: Vec<InputEvent>,
    asset_changes: Vec<serde_json::Value>,
    hash_after: u64,
    confirmed: bool,
    expected_hash: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackStats {
    pub rollbacks: u64,
    pub resimulated_ticks: u64,
    pub confirmed_frames: u64,
    pub received_packets: u64,
    pub verified_hashes: u64,
    pub desyncs: u64,
    pub ignored_old_frames: u64,
}

/// Клиент с предсказанием и пересимуляцией.
pub struct RollbackClient {
    app: GeraApp,
    window: usize,
    frames: BTreeMap<u64, ClientFrame>,
    future: BTreeMap<u64, ConfirmedFrame>,
    confirmed_until: u64,
    stats: RollbackStats,
    desync: Option<String>,
}

impl RollbackClient {
    pub fn new(app: GeraApp, window: usize) -> Self {
        let tick = app.clock().tick;
        Self {
            app,
            window: window.clamp(2, 1024),
            frames: BTreeMap::new(),
            future: BTreeMap::new(),
            confirmed_until: tick,
            stats: RollbackStats::default(),
            desync: None,
        }
    }
    pub fn app(&self) -> &GeraApp {
        &self.app
    }
    pub fn app_mut(&mut self) -> &mut GeraApp {
        &mut self.app
    }
    pub fn stats(&self) -> &RollbackStats {
        &self.stats
    }
    pub fn confirmed_until(&self) -> u64 {
        self.confirmed_until
    }

    fn apply_changes(
        app: &mut GeraApp,
        tick: u64,
        changes: &[serde_json::Value],
    ) -> Result<Vec<serde_json::Value>, NetError> {
        let existing = app.extension_changes(tick)?;
        if !changes.is_empty() && existing != changes {
            // Изменения могут уже находиться в очереди клиента.
            let mut missing = Vec::new();
            for c in changes {
                if !existing.contains(c) {
                    missing.push(c.clone());
                }
            }
            app.apply_extension_changes(tick, &missing)?;
        }
        Ok(app.extension_changes(tick)?)
    }

    /// Выполнить тик с локальным предсказанием ввода.
    pub fn predict(&mut self, predicted: &[InputEvent]) -> Result<(), NetError> {
        let tick = self.app.clock().tick;
        if tick.saturating_sub(self.confirmed_until) >= self.window as u64 {
            return Err(NetError::MalformedPacket(format!(
                "окно предсказания {} тиков исчерпано",
                self.window
            )));
        }
        let before = self.app.save_checkpoint();
        let future = self.future.remove(&tick);
        let inputs = match &future {
            Some(f) => canonical_inputs(tick, &f.inputs),
            None => canonical_inputs(tick, predicted),
        };
        let changes = future
            .as_ref()
            .map(|f| f.asset_changes.clone())
            .unwrap_or_default();
        let asset_changes = Self::apply_changes(&mut self.app, tick, &changes)?;
        for i in &inputs {
            self.app.inject_input(i.clone());
        }
        self.app.step_tick();
        let hash_after = self.app.unified_state_hash();
        let confirmed = future.is_some();
        self.frames.insert(
            tick,
            ClientFrame {
                before,
                inputs,
                asset_changes,
                hash_after,
                expected_hash: None,
                confirmed,
            },
        );
        if let Some(f) = future {
            self.stats.confirmed_frames += 1;
            self.verify(tick, f.state_hash);
        }
        self.advance_confirmed();
        Ok(())
    }

    pub fn receive<T: NetTransport>(&mut self, transport: &mut T) -> Result<(), NetError> {
        let packets = transport.recv()?;
        let mut frames = Vec::new();
        for (_, bytes) in packets {
            let p = decode_rollback_packet(&bytes)?;
            self.stats.received_packets += 1;
            frames.extend(p.frames);
        }
        self.confirm(&frames)
    }

    /// Принять подтверждённые кадры и при необходимости пересимулировать мир.
    pub fn confirm(&mut self, frames: &[ConfirmedFrame]) -> Result<(), NetError> {
        let now = self.app.clock().tick;
        let mut sorted: Vec<ConfirmedFrame> = frames.to_vec();
        sorted.sort_by_key(|f| f.tick);

        let mut corrections: BTreeMap<u64, ConfirmedFrame> = BTreeMap::new();
        let mut verify: Vec<(u64, u64)> = Vec::new();

        for mut f in sorted {
            f.inputs = canonical_inputs(f.tick, &f.inputs);
            if f.tick >= now {
                if f.tick - now < (self.window as u64) * 4 {
                    self.future.insert(f.tick, f);
                }
                continue;
            }
            let Some(local) = self.frames.get_mut(&f.tick) else {
                self.stats.ignored_old_frames += 1;
                continue;
            };
            if local.confirmed {
                continue;
            }
            let same_changes = f.asset_changes.is_empty()
                || f.asset_changes == local.asset_changes
                || f.asset_changes
                    .iter()
                    .all(|c| local.asset_changes.contains(c));
            if local.inputs == f.inputs && same_changes {
                local.confirmed = true;
                self.stats.confirmed_frames += 1;
                verify.push((f.tick, f.state_hash));
            } else {
                corrections.insert(f.tick, f);
            }
        }

        if let Some(&first) = corrections.keys().next() {
            let before = self
                .frames
                .get(&first)
                .map(|f| f.before.clone())
                .ok_or_else(|| NetError::MalformedPacket("нет контрольной точки".to_owned()))?;
            self.app.restore_for_resimulation(&before)?;
            self.stats.rollbacks += 1;
            for tick in first..now {
                let cp = self.app.save_checkpoint();
                let Some(frame) = self.frames.get_mut(&tick) else {
                    return Err(NetError::MalformedPacket(format!(
                        "пропущен кадр rollback {tick}"
                    )));
                };
                frame.before = cp;
                if let Some(c) = corrections.remove(&tick) {
                    frame.inputs = c.inputs;
                    frame.asset_changes =
                        Self::apply_changes(&mut self.app, tick, &c.asset_changes)?;
                    frame.confirmed = true;
                    self.stats.confirmed_frames += 1;
                    verify.push((tick, c.state_hash));
                }
                for i in &frame.inputs {
                    self.app.inject_input(i.clone());
                }
                self.app.step_tick();
                frame.hash_after = self.app.unified_state_hash();
                self.stats.resimulated_ticks += 1;
            }
        }
        for (tick, expected) in verify {
            self.verify(tick, expected);
        }
        self.advance_confirmed();
        if let Some(e) = &self.desync {
            return Err(NetError::MalformedPacket(e.clone()));
        }
        Ok(())
    }

    fn verify(&mut self, tick: u64, expected: u64) {
        if let Some(f) = self.frames.get_mut(&tick) {
            f.expected_hash = Some(expected);
        }
    }

    fn advance_confirmed(&mut self) {
        while let Some(f) = self.frames.get(&self.confirmed_until) {
            if !f.confirmed {
                break;
            }
            let tick = self.confirmed_until;
            if let Some(expected) = f.expected_hash {
                self.stats.verified_hashes += 1;
                if f.hash_after != expected {
                    self.stats.desyncs += 1;
                    self.desync = Some(format!(
                        "рассинхронизация на тике {tick}: клиент {:016x}, сервер {expected:016x}",
                        f.hash_after
                    ));
                }
            }
            self.frames.remove(&tick);
            self.confirmed_until += 1;
        }
    }
}
