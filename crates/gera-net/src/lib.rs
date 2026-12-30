pub mod bitpack;
pub mod client;
pub mod crypto;
pub mod interest;
pub mod net_character;
pub mod rollback;
pub mod secure;
pub mod server;
pub mod session;
pub mod sim;
pub mod transport;

use gera_core::{GeraError, WorldSnapshot};
use gera_scene::SceneError;
use thiserror::Error;

pub use bitpack::{
    BitReader, BitWriter, ClientInputPacket, DeltaEntityPatch, DeltaSnapshot, DeltaStats,
    EntityNetState, PacketHeader, PacketKind, apply_delta_snapshot, decode_client_input,
    decode_server_snapshot, dequantize_f32, encode_client_input, encode_server_snapshot,
    quantize_f32,
};
pub use client::{NetClient, SnapshotInterpolator};
pub use interest::{ChunkCoord, InterestConfig, InterestManager};
pub use server::NetServer;
pub use sim::{NetSimConfig, NetSimReport, run_net_simulation};
pub use transport::{
    InMemoryTransport, NetTransport, NetworkProfile, NetworkStats, PeerId, SERVER_PEER,
    SimulatedNetwork, UdpTransport,
};

/// Errors produced by `gera-net`.
#[derive(Debug, Error)]
pub enum NetError {
    #[error("malformed packet: {0}")]
    MalformedPacket(String),
    #[error("missing baseline snapshot for tick {baseline_tick}")]
    MissingBaseline { baseline_tick: u32 },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("core runtime error: {0}")]
    Core(#[from] GeraError),
    #[error("scene load error: {0}")]
    Scene(#[from] SceneError),
}

/// Deterministic FNV-1a 64-bit state hash over sorted entities (quantized to 2 mm / 0.01 m/s
/// so wire-quantized client snapshots match the authoritative server hash identically).
pub fn world_state_hash(snapshot: &WorldSnapshot) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    let mut mix_u64 = |v: u64| {
        for b in v.to_le_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };

    let mut entities: Vec<_> = snapshot.entities.iter().collect();
    entities.sort_by_key(|e| e.id.0);

    mix_u64(entities.len() as u64);
    for e in entities {
        mix_u64(e.id.0);
        for c in e.transform.position {
            let q = (c * 500.0).round() as i64;
            mix_u64(q as u64);
        }
        for c in e.transform.rotation_deg {
            let q = (c * 10.0).round() as i64;
            mix_u64(q as u64);
        }
        match e.velocity {
            Some(vel) => {
                mix_u64(1);
                for c in vel {
                    let q = (c * 100.0).round() as i64;
                    mix_u64(q as u64);
                }
            }
            None => mix_u64(0),
        }
    }
    hash
}
