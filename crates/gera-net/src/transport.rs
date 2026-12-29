use std::collections::{BTreeMap, VecDeque};
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};

use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

use crate::NetError;

/// Logical peer identifier (0 is conventionally the server; 1..=N are clients).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PeerId(pub u32);

pub const SERVER_PEER: PeerId = PeerId(0);

/// Transport abstraction for datagram-oriented multiplayer networking.
pub trait NetTransport {
    fn local_peer(&self) -> PeerId;
    fn send(&mut self, to: PeerId, payload: Vec<u8>) -> Result<(), NetError>;
    fn recv(&mut self) -> Result<Vec<(PeerId, Vec<u8>)>, NetError>;
}

/// Deterministic network impairment profile for `SimulatedNetwork`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NetworkProfile {
    pub latency_ticks: u32,
    pub jitter_ticks: u32,
    pub packet_loss_pct: f32,
    pub duplicate_pct: f32,
    pub reorder_pct: f32,
    pub seed: u64,
}

impl Default for NetworkProfile {
    fn default() -> Self {
        Self {
            latency_ticks: 0,
            jitter_ticks: 0,
            packet_loss_pct: 0.0,
            duplicate_pct: 0.0,
            reorder_pct: 0.0,
            seed: 1337,
        }
    }
}

/// Counters collected by `SimulatedNetwork`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct NetworkStats {
    pub packets_sent: u64,
    pub packets_delivered: u64,
    pub packets_dropped: u64,
    pub packets_duplicated: u64,
    pub packets_reordered: u64,
    pub bytes_sent: u64,
}

#[derive(Debug, Clone)]
struct InFlightPacket {
    from: PeerId,
    to: PeerId,
    deliver_at_tick: u64,
    seq_order: u64,
    payload: Vec<u8>,
}

#[derive(Debug)]
struct SimNetInner {
    profile: NetworkProfile,
    rng: ChaCha8Rng,
    current_tick: u64,
    next_order: u64,
    in_flight: Vec<InFlightPacket>,
    inboxes: BTreeMap<PeerId, VecDeque<(PeerId, Vec<u8>)>>,
    stats: NetworkStats,
}

/// Deterministic in-memory network simulator supporting latency, jitter, loss, duplication, and reordering.
#[derive(Debug, Clone)]
pub struct SimulatedNetwork {
    inner: Arc<Mutex<SimNetInner>>,
}

impl SimulatedNetwork {
    pub fn new(profile: NetworkProfile) -> Self {
        let mut seed_bytes = [0u8; 32];
        let mut st = profile.seed ^ 0x9e37_79b9_7f4a_7c15;
        let (chunks, _) = seed_bytes.as_chunks_mut::<8>();
        for chunk in chunks {
            st = st.wrapping_add(0x9e37_79b9_7f4a_7c15);
            st = (st ^ (st >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            st = (st ^ (st >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            *chunk = (st ^ (st >> 31)).to_le_bytes();
        }
        Self {
            inner: Arc::new(Mutex::new(SimNetInner {
                profile,
                rng: ChaCha8Rng::from_seed(seed_bytes),
                current_tick: 0,
                next_order: 0,
                in_flight: Vec::new(),
                inboxes: BTreeMap::new(),
                stats: NetworkStats::default(),
            })),
        }
    }

    pub fn endpoint(&self, peer: PeerId) -> InMemoryTransport {
        if let Ok(mut guard) = self.inner.lock() {
            guard.inboxes.entry(peer).or_default();
        }
        InMemoryTransport {
            peer,
            net: self.clone(),
        }
    }

    /// Advance the network clock by 1 tick and deliver all due packets into peer inboxes.
    pub fn advance_tick(&self) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.current_tick += 1;
        let now = guard.current_tick;
        let mut ready = Vec::new();
        let mut remaining = Vec::with_capacity(guard.in_flight.len());
        for pkt in guard.in_flight.drain(..) {
            if pkt.deliver_at_tick <= now {
                ready.push(pkt);
            } else {
                remaining.push(pkt);
            }
        }
        guard.in_flight = remaining;
        ready.sort_by_key(|p| (p.deliver_at_tick, p.seq_order));
        for pkt in ready {
            guard.stats.packets_delivered += 1;
            guard
                .inboxes
                .entry(pkt.to)
                .or_default()
                .push_back((pkt.from, pkt.payload));
        }
    }

    pub fn stats(&self) -> NetworkStats {
        self.inner
            .lock()
            .map(|g| g.stats)
            .unwrap_or_default()
    }

    fn send_packet(&self, from: PeerId, to: PeerId, payload: Vec<u8>) -> Result<(), NetError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NetError::Transport("simulated network mutex poisoned".to_owned()))?;
        guard.stats.packets_sent += 1;
        guard.stats.bytes_sent += payload.len() as u64;

        let loss_roll = next_f32(&mut guard.rng) * 100.0;
        if loss_roll < guard.profile.packet_loss_pct {
            guard.stats.packets_dropped += 1;
            return Ok(());
        }

        let jitter = if guard.profile.jitter_ticks > 0 {
            u64::from(guard.rng.next_u32() % (guard.profile.jitter_ticks + 1))
        } else {
            0
        };
        let reorder_extra = if guard.profile.reorder_pct > 0.0
            && next_f32(&mut guard.rng) * 100.0 < guard.profile.reorder_pct
        {
            guard.stats.packets_reordered += 1;
            2
        } else {
            0
        };
        let deliver_at = guard.current_tick + u64::from(guard.profile.latency_ticks) + jitter + reorder_extra;
        let order = guard.next_order;
        guard.next_order += 1;

        let dup = guard.profile.duplicate_pct > 0.0
            && next_f32(&mut guard.rng) * 100.0 < guard.profile.duplicate_pct;
        if dup {
            guard.stats.packets_duplicated += 1;
            let dup_order = guard.next_order;
            guard.next_order += 1;
            guard.in_flight.push(InFlightPacket {
                from,
                to,
                deliver_at_tick: deliver_at + 1,
                seq_order: dup_order,
                payload: payload.clone(),
            });
        }

        if deliver_at <= guard.current_tick {
            guard.stats.packets_delivered += 1;
            guard
                .inboxes
                .entry(to)
                .or_default()
                .push_back((from, payload));
        } else {
            guard.in_flight.push(InFlightPacket {
                from,
                to,
                deliver_at_tick: deliver_at,
                seq_order: order,
                payload,
            });
        }
        Ok(())
    }

    fn recv_packets(&self, peer: PeerId) -> Result<Vec<(PeerId, Vec<u8>)>, NetError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| NetError::Transport("simulated network mutex poisoned".to_owned()))?;
        let inbox = guard.inboxes.entry(peer).or_default();
        Ok(inbox.drain(..).collect())
    }
}

fn next_f32(rng: &mut ChaCha8Rng) -> f32 {
    let bits = rng.next_u32() >> 8;
    (bits as f32) * (1.0_f32 / ((1u32 << 24) as f32))
}

/// Endpoint handle on a `SimulatedNetwork`.
#[derive(Debug, Clone)]
pub struct InMemoryTransport {
    peer: PeerId,
    net: SimulatedNetwork,
}

impl NetTransport for InMemoryTransport {
    fn local_peer(&self) -> PeerId {
        self.peer
    }

    fn send(&mut self, to: PeerId, payload: Vec<u8>) -> Result<(), NetError> {
        self.net.send_packet(self.peer, to, payload)
    }

    fn recv(&mut self) -> Result<Vec<(PeerId, Vec<u8>)>, NetError> {
        self.net.recv_packets(self.peer)
    }
}

/// Non-blocking UDP transport built directly on `std::net::UdpSocket` (no async runtime).
pub struct UdpTransport {
    local_peer: PeerId,
    socket: UdpSocket,
    peer_addrs: BTreeMap<PeerId, SocketAddr>,
    addr_peers: BTreeMap<SocketAddr, PeerId>,
    recv_buf: Vec<u8>,
}

impl UdpTransport {
    pub fn bind(local_peer: PeerId, bind_addr: &str) -> Result<Self, NetError> {
        let socket = UdpSocket::bind(bind_addr)
            .map_err(|e| NetError::Transport(format!("failed to bind UDP {bind_addr}: {e}")))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| NetError::Transport(format!("failed to set UDP nonblocking: {e}")))?;
        Ok(Self {
            local_peer,
            socket,
            peer_addrs: BTreeMap::new(),
            addr_peers: BTreeMap::new(),
            recv_buf: vec![0u8; 65_535],
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, NetError> {
        self.socket
            .local_addr()
            .map_err(|e| NetError::Transport(format!("failed to read local UDP addr: {e}")))
    }

    pub fn register_peer(&mut self, peer: PeerId, addr: SocketAddr) {
        self.peer_addrs.insert(peer, addr);
        self.addr_peers.insert(addr, peer);
    }
}

impl NetTransport for UdpTransport {
    fn local_peer(&self) -> PeerId {
        self.local_peer
    }

    fn send(&mut self, to: PeerId, payload: Vec<u8>) -> Result<(), NetError> {
        let addr = self
            .peer_addrs
            .get(&to)
            .copied()
            .ok_or_else(|| NetError::Transport(format!("unknown UDP peer {to:?}")))?;
        self.socket
            .send_to(&payload, addr)
            .map_err(|e| NetError::Transport(format!("UDP send_to {addr} failed: {e}")))?;
        Ok(())
    }

    fn recv(&mut self) -> Result<Vec<(PeerId, Vec<u8>)>, NetError> {
        let mut out = Vec::new();
        loop {
            match self.socket.recv_from(&mut self.recv_buf) {
                Ok((n, addr)) => {
                    let peer = self.addr_peers.get(&addr).copied().unwrap_or(PeerId(u32::MAX));
                    out.push((peer, self.recv_buf[..n].to_vec()));
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) => {
                    return Err(NetError::Transport(format!("UDP recv_from failed: {err}")));
                }
            }
        }
        Ok(out)
    }
}
