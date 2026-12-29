use std::collections::{BTreeMap, BTreeSet};

use gera_core::{GeraApp, InputEvent};

use crate::bitpack::{
    DeltaStats, EntityNetState, PacketHeader, decode_client_input, encode_server_snapshot,
};
use crate::interest::{InterestConfig, InterestManager};
use crate::transport::{NetTransport, PeerId};
use crate::{NetError, world_state_hash};

const MAX_HISTORY_TICKS: usize = 256;

#[derive(Debug, Default)]
struct ClientSession {
    seq: u16,
    last_recv_seq: u16,
    ack_bits: u32,
    last_acked_server_tick: Option<u32>,
    focus_pos: [f32; 3],
    seen_inputs: BTreeSet<(u64, String, bool, Option<u8>)>,
}

/// Authoritative multiplayer server running a deterministic `GeraApp`.
pub struct NetServer<T: NetTransport> {
    app: GeraApp,
    transport: T,
    interest: InterestManager,
    clients: BTreeMap<PeerId, ClientSession>,
    history: BTreeMap<u32, BTreeMap<u64, EntityNetState>>,
    total_raw_bytes: u64,
    total_compressed_bytes: u64,
    snapshots_sent: u64,
}

impl<T: NetTransport> NetServer<T> {
    pub fn new(app: GeraApp, transport: T, interest_config: InterestConfig) -> Self {
        Self {
            app,
            transport,
            interest: InterestManager::new(interest_config),
            clients: BTreeMap::new(),
            history: BTreeMap::new(),
            total_raw_bytes: 0,
            total_compressed_bytes: 0,
            snapshots_sent: 0,
        }
    }

    pub fn register_client(&mut self, peer: PeerId) {
        self.clients.entry(peer).or_default();
    }

    pub fn app(&self) -> &GeraApp {
        &self.app
    }

    pub fn app_mut(&mut self) -> &mut GeraApp {
        &mut self.app
    }

    pub fn state_hash(&self) -> u64 {
        world_state_hash(&self.app.snapshot())
    }

    pub fn delta_compression_ratio(&self) -> f64 {
        if self.total_compressed_bytes == 0 {
            1.0
        } else {
            self.total_raw_bytes as f64 / self.total_compressed_bytes as f64
        }
    }

    pub fn snapshots_sent(&self) -> u64 {
        self.snapshots_sent
    }

    /// Poll incoming client inputs, advance authoritative simulation by 1 tick, and broadcast delta snapshots.
    pub fn step_and_broadcast(&mut self) -> Result<DeltaStats, NetError> {
        let incoming = self.transport.recv()?;
        for (peer, bytes) in incoming {
            let pkt = decode_client_input(&bytes)?;
            let session = self.clients.entry(peer).or_default();
            update_ack(&mut session.last_recv_seq, &mut session.ack_bits, pkt.header.seq);
            if let Some(acked) = pkt.acked_server_tick {
                session.last_acked_server_tick = Some(
                    session
                        .last_acked_server_tick
                        .map_or(acked, |prev| prev.max(acked)),
                );
            }
            session.focus_pos = pkt.focus_pos;
            for inp in pkt.inputs {
                let key = (inp.tick, inp.action.clone(), inp.pressed, inp.client_id);
                if session.seen_inputs.insert(key) {
                    self.app.inject_input(InputEvent {
                        tick: inp.tick,
                        action: inp.action,
                        pressed: inp.pressed,
                        axis: inp.axis,
                        client_id: inp.client_id,
                    });
                }
            }
        }

        self.app.step_tick();

        let snap = self.app.snapshot();
        let tick = snap.clock.tick as u32;
        let hash = world_state_hash(&snap);
        let full_entities = EntityNetState::from_world_snapshot(&snap);
        self.history.insert(tick, full_entities.clone());
        while self.history.len() > MAX_HISTORY_TICKS {
            if let Some(&oldest) = self.history.keys().next() {
                self.history.remove(&oldest);
            } else {
                break;
            }
        }

        let mut agg = DeltaStats::default();
        let peers: Vec<PeerId> = self.clients.keys().copied().collect();
        for peer in peers {
            let Some(session) = self.clients.get_mut(&peer) else {
                continue;
            };
            session.seq = session.seq.wrapping_add(1);
            let header = PacketHeader {
                tick,
                seq: session.seq,
                ack: session.last_recv_seq,
                ack_bits: session.ack_bits,
            };
            let visible = self.interest.filter_entities(session.focus_pos, &full_entities);
            let baseline_tick = session.last_acked_server_tick;
            let baseline = baseline_tick.and_then(|bt| self.history.get(&bt));
            let (bytes, stats) =
                encode_server_snapshot(header, baseline_tick, baseline, &visible, hash);
            self.transport.send(peer, bytes)?;

            self.total_raw_bytes += stats.raw_bytes as u64;
            self.total_compressed_bytes += stats.compressed_bytes as u64;
            self.snapshots_sent += 1;

            agg.raw_bytes += stats.raw_bytes;
            agg.compressed_bytes += stats.compressed_bytes;
            agg.changed_entities += stats.changed_entities;
            agg.total_entities += stats.total_entities;
        }
        if agg.compressed_bytes > 0 {
            agg.compression_ratio = agg.raw_bytes as f64 / agg.compressed_bytes as f64;
        }
        Ok(agg)
    }
}

pub(crate) fn update_ack(last_seq: &mut u16, ack_bits: &mut u32, incoming_seq: u16) {
    if *last_seq == 0 {
        *last_seq = incoming_seq;
        *ack_bits = 1;
        return;
    }
    let diff = incoming_seq.wrapping_sub(*last_seq);
    if diff > 0 && diff < 32768 {
        if diff < 32 {
            *ack_bits = (*ack_bits << diff) | 1;
        } else {
            *ack_bits = 1;
        }
        *last_seq = incoming_seq;
    } else {
        let back = (*last_seq).wrapping_sub(incoming_seq);
        if back < 32 {
            *ack_bits |= 1u32 << back;
        }
    }
}
