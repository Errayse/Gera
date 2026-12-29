use std::collections::BTreeMap;

use gera_core::{InputEvent, WorldSnapshot};
use serde::{Deserialize, Serialize};

use crate::NetError;

/// Position quantization bounds and bit width (22 bits over [-512, 512] => ~0.000244 m step).
pub const POS_MIN: f32 = -512.0;
pub const POS_MAX: f32 = 512.0;
pub const POS_BITS: u8 = 22;

/// Rotation quantization bounds and bit width (16 bits over [-360, 360] => ~0.011 deg step).
pub const ROT_MIN: f32 = -360.0;
pub const ROT_MAX: f32 = 360.0;
pub const ROT_BITS: u8 = 16;

/// Velocity quantization bounds and bit width (18 bits over [-128, 128] => ~0.000977 m/s step).
pub const VEL_MIN: f32 = -128.0;
pub const VEL_MAX: f32 = 128.0;
pub const VEL_BITS: u8 = 18;

/// Pure-safe bit-level writer (LSB-first within each byte).
#[derive(Debug, Default, Clone)]
pub struct BitWriter {
    bytes: Vec<u8>,
    bit_pos: usize,
}

impl BitWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity_bytes(cap: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(cap),
            bit_pos: 0,
        }
    }

    pub fn write_bool(&mut self, value: bool) {
        self.write_bits(u64::from(value), 1);
    }

    pub fn write_bits(&mut self, value: u64, num_bits: u8) {
        let count = usize::from(num_bits.min(64));
        for i in 0..count {
            let bit = ((value >> i) & 1) as u8;
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            if byte_idx >= self.bytes.len() {
                self.bytes.push(0);
            }
            if bit != 0 {
                self.bytes[byte_idx] |= 1u8 << bit_idx;
            }
            self.bit_pos += 1;
        }
    }

    pub fn write_u8(&mut self, value: u8) {
        self.write_bits(u64::from(value), 8);
    }

    pub fn write_u16(&mut self, value: u16) {
        self.write_bits(u64::from(value), 16);
    }

    pub fn write_u32(&mut self, value: u32) {
        self.write_bits(u64::from(value), 32);
    }

    pub fn write_u64(&mut self, value: u64) {
        self.write_bits(value, 64);
    }

    pub fn write_f32(&mut self, value: f32) {
        self.write_u32(value.to_bits());
    }

    pub fn write_quantized_f32(&mut self, value: f32, min: f32, max: f32, bits: u8) {
        let q = quantize_f32(value, min, max, bits);
        self.write_bits(u64::from(q), bits);
    }

    pub fn write_str(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let len = bytes.len().min(u16::MAX as usize) as u16;
        self.write_u16(len);
        for &b in &bytes[..usize::from(len)] {
            self.write_u8(b);
        }
    }

    pub fn bits_written(&self) -> usize {
        self.bit_pos
    }

    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Pure-safe bit-level reader matching `BitWriter`.
#[derive(Debug, Clone)]
pub struct BitReader<'a> {
    bytes: &'a [u8],
    bit_pos: usize,
    total_bits: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            bit_pos: 0,
            total_bits: bytes.len().saturating_mul(8),
        }
    }

    pub fn read_bool(&mut self) -> Result<bool, NetError> {
        Ok(self.read_bits(1)? != 0)
    }

    pub fn read_bits(&mut self, num_bits: u8) -> Result<u64, NetError> {
        let count = usize::from(num_bits.min(64));
        if self.bit_pos.saturating_add(count) > self.total_bits {
            return Err(NetError::MalformedPacket("unexpected end of bit stream".to_owned()));
        }
        let mut out = 0u64;
        for i in 0..count {
            let byte_idx = self.bit_pos / 8;
            let bit_idx = self.bit_pos % 8;
            let byte = self
                .bytes
                .get(byte_idx)
                .copied()
                .ok_or_else(|| NetError::MalformedPacket("bit index out of bounds".to_owned()))?;
            let bit = u64::from((byte >> bit_idx) & 1);
            out |= bit << i;
            self.bit_pos += 1;
        }
        Ok(out)
    }

    pub fn read_u8(&mut self) -> Result<u8, NetError> {
        Ok(self.read_bits(8)? as u8)
    }

    pub fn read_u16(&mut self) -> Result<u16, NetError> {
        Ok(self.read_bits(16)? as u16)
    }

    pub fn read_u32(&mut self) -> Result<u32, NetError> {
        Ok(self.read_bits(32)? as u32)
    }

    pub fn read_u64(&mut self) -> Result<u64, NetError> {
        self.read_bits(64)
    }

    pub fn read_f32(&mut self) -> Result<f32, NetError> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    pub fn read_quantized_f32(&mut self, min: f32, max: f32, bits: u8) -> Result<f32, NetError> {
        let q = self.read_bits(bits)? as u32;
        Ok(dequantize_f32(q, min, max, bits))
    }

    pub fn read_str(&mut self) -> Result<String, NetError> {
        let len = usize::from(self.read_u16()?);
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            buf.push(self.read_u8()?);
        }
        String::from_utf8(buf)
            .map_err(|_| NetError::MalformedPacket("invalid utf-8 string in packet".to_owned()))
    }
}

/// Quantize `value` in `[min, max]` to an unsigned integer of `bits` width (1..=31).
pub fn quantize_f32(value: f32, min: f32, max: f32, bits: u8) -> u32 {
    let clamped_bits = bits.clamp(1, 31);
    let max_int = (1u32 << clamped_bits) - 1;
    if !matches!(min.partial_cmp(&max), Some(std::cmp::Ordering::Less)) || !value.is_finite() {
        return 0;
    }
    let norm = ((value.clamp(min, max) - min) / (max - min)).clamp(0.0, 1.0);
    (norm * (max_int as f32)).round() as u32
}

/// Reconstruct `f32` from quantized integer produced by `quantize_f32`.
pub fn dequantize_f32(q: u32, min: f32, max: f32, bits: u8) -> f32 {
    let clamped_bits = bits.clamp(1, 31);
    let max_int = (1u32 << clamped_bits) - 1;
    let clamped_q = q.min(max_int);
    min + (clamped_q as f32 / max_int as f32) * (max - min)
}

/// Bit-packed packet header (96 bits = 12 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketHeader {
    pub tick: u32,
    pub seq: u16,
    pub ack: u16,
    pub ack_bits: u32,
}

impl PacketHeader {
    pub fn write(&self, w: &mut BitWriter) {
        w.write_u32(self.tick);
        w.write_u16(self.seq);
        w.write_u16(self.ack);
        w.write_u32(self.ack_bits);
    }

    pub fn read(r: &mut BitReader<'_>) -> Result<Self, NetError> {
        Ok(Self {
            tick: r.read_u32()?,
            seq: r.read_u16()?,
            ack: r.read_u16()?,
            ack_bits: r.read_u32()?,
        })
    }
}

/// Packet discriminator tag (2 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    ClientInput = 0,
    ServerSnapshot = 1,
}

impl PacketKind {
    pub fn from_u8(v: u8) -> Result<Self, NetError> {
        match v {
            0 => Ok(Self::ClientInput),
            1 => Ok(Self::ServerSnapshot),
            _ => Err(NetError::MalformedPacket(format!("unknown packet kind {v}"))),
        }
    }
}

/// Networked state of a single entity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EntityNetState {
    pub id: u64,
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub velocity: Option<[f32; 3]>,
}

impl EntityNetState {
    pub fn from_world_snapshot(snap: &WorldSnapshot) -> BTreeMap<u64, Self> {
        let mut map = BTreeMap::new();
        for e in &snap.entities {
            map.insert(
                e.id.0,
                Self {
                    id: e.id.0,
                    position: e.transform.position,
                    rotation_deg: e.transform.rotation_deg,
                    velocity: e.velocity,
                },
            );
        }
        map
    }

    fn quant_pos(p: [f32; 3]) -> [u32; 3] {
        [
            quantize_f32(p[0], POS_MIN, POS_MAX, POS_BITS),
            quantize_f32(p[1], POS_MIN, POS_MAX, POS_BITS),
            quantize_f32(p[2], POS_MIN, POS_MAX, POS_BITS),
        ]
    }

    fn quant_rot(r: [f32; 3]) -> [u32; 3] {
        [
            quantize_f32(r[0], ROT_MIN, ROT_MAX, ROT_BITS),
            quantize_f32(r[1], ROT_MIN, ROT_MAX, ROT_BITS),
            quantize_f32(r[2], ROT_MIN, ROT_MAX, ROT_BITS),
        ]
    }

    fn quant_vel(v: Option<[f32; 3]>) -> Option<[u32; 3]> {
        v.map(|arr| {
            [
                quantize_f32(arr[0], VEL_MIN, VEL_MAX, VEL_BITS),
                quantize_f32(arr[1], VEL_MIN, VEL_MAX, VEL_BITS),
                quantize_f32(arr[2], VEL_MIN, VEL_MAX, VEL_BITS),
            ]
        })
    }
}

/// Metrics for a single delta-encoded snapshot.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct DeltaStats {
    pub raw_bytes: usize,
    pub compressed_bytes: usize,
    pub compression_ratio: f64,
    pub changed_entities: usize,
    pub total_entities: usize,
}

/// Decoded delta snapshot sent from server to client.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeltaSnapshot {
    pub header: PacketHeader,
    pub baseline_tick: Option<u32>,
    pub server_state_hash: u64,
    pub changed: Vec<DeltaEntityPatch>,
}

/// Per-entity field-masked delta patch.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct DeltaEntityPatch {
    pub id: u64,
    pub position: Option<[f32; 3]>,
    pub rotation_deg: Option<[f32; 3]>,
    pub velocity: Option<Option<[f32; 3]>>,
}

/// Encode a `ServerSnapshot` packet as a bit-packed delta against an optional acked baseline.
pub fn encode_server_snapshot(
    header: PacketHeader,
    baseline_tick: Option<u32>,
    baseline: Option<&BTreeMap<u64, EntityNetState>>,
    current: &BTreeMap<u64, EntityNetState>,
    server_state_hash: u64,
) -> (Vec<u8>, DeltaStats) {
    let mut patches = Vec::new();
    for (&id, state) in current {
        if let Some(base) = baseline.and_then(|b| b.get(&id)) {
            let pos_changed =
                EntityNetState::quant_pos(state.position) != EntityNetState::quant_pos(base.position);
            let rot_changed = EntityNetState::quant_rot(state.rotation_deg)
                != EntityNetState::quant_rot(base.rotation_deg);
            let vel_changed =
                EntityNetState::quant_vel(state.velocity) != EntityNetState::quant_vel(base.velocity);
            if pos_changed || rot_changed || vel_changed {
                patches.push(DeltaEntityPatch {
                    id,
                    position: pos_changed.then_some(state.position),
                    rotation_deg: rot_changed.then_some(state.rotation_deg),
                    velocity: vel_changed.then_some(state.velocity),
                });
            }
        } else {
            patches.push(DeltaEntityPatch {
                id,
                position: Some(state.position),
                rotation_deg: Some(state.rotation_deg),
                velocity: Some(state.velocity),
            });
        }
    }

    let mut w = BitWriter::with_capacity_bytes(32 + patches.len() * 14);
    w.write_bits(PacketKind::ServerSnapshot as u64, 2);
    header.write(&mut w);
    match baseline_tick {
        Some(bt) if baseline.is_some() => {
            w.write_bool(true);
            w.write_u32(bt);
        }
        _ => {
            w.write_bool(false);
        }
    }
    w.write_u64(server_state_hash);
    w.write_u16(patches.len().min(u16::MAX as usize) as u16);

    for p in &patches {
        w.write_u32(p.id as u32);
        w.write_bool(p.position.is_some());
        w.write_bool(p.rotation_deg.is_some());
        w.write_bool(p.velocity.is_some());
        if let Some(pos) = p.position {
            for c in pos {
                w.write_quantized_f32(c, POS_MIN, POS_MAX, POS_BITS);
            }
        }
        if let Some(rot) = p.rotation_deg {
            for c in rot {
                w.write_quantized_f32(c, ROT_MIN, ROT_MAX, ROT_BITS);
            }
        }
        if let Some(vel_opt) = p.velocity {
            match vel_opt {
                Some(vel) => {
                    w.write_bool(true);
                    for c in vel {
                        w.write_quantized_f32(c, VEL_MIN, VEL_MAX, VEL_BITS);
                    }
                }
                None => w.write_bool(false),
            }
        }
    }

    let bytes = w.finish();
    // Uncompressed baseline: 24-byte header + 44 bytes per entity (u64 id + 3*f32 pos + 3*f32 rot + 3*f32 vel)
    let raw_bytes = 24 + current.len() * 44;
    let compressed_bytes = bytes.len();
    let compression_ratio = raw_bytes as f64 / compressed_bytes.max(1) as f64;
    let stats = DeltaStats {
        raw_bytes,
        compressed_bytes,
        compression_ratio,
        changed_entities: patches.len(),
        total_entities: current.len(),
    };
    (bytes, stats)
}

/// Decode a `ServerSnapshot` packet.
pub fn decode_server_snapshot(bytes: &[u8]) -> Result<DeltaSnapshot, NetError> {
    let mut r = BitReader::new(bytes);
    let kind = PacketKind::from_u8(r.read_bits(2)? as u8)?;
    if kind != PacketKind::ServerSnapshot {
        return Err(NetError::MalformedPacket("expected ServerSnapshot packet".to_owned()));
    }
    let header = PacketHeader::read(&mut r)?;
    let has_baseline = r.read_bool()?;
    let baseline_tick = if has_baseline { Some(r.read_u32()?) } else { None };
    let server_state_hash = r.read_u64()?;
    let count = usize::from(r.read_u16()?);
    let mut changed = Vec::with_capacity(count);
    for _ in 0..count {
        let id = u64::from(r.read_u32()?);
        let has_pos = r.read_bool()?;
        let has_rot = r.read_bool()?;
        let has_vel = r.read_bool()?;
        let position = if has_pos {
            Some([
                r.read_quantized_f32(POS_MIN, POS_MAX, POS_BITS)?,
                r.read_quantized_f32(POS_MIN, POS_MAX, POS_BITS)?,
                r.read_quantized_f32(POS_MIN, POS_MAX, POS_BITS)?,
            ])
        } else {
            None
        };
        let rotation_deg = if has_rot {
            Some([
                r.read_quantized_f32(ROT_MIN, ROT_MAX, ROT_BITS)?,
                r.read_quantized_f32(ROT_MIN, ROT_MAX, ROT_BITS)?,
                r.read_quantized_f32(ROT_MIN, ROT_MAX, ROT_BITS)?,
            ])
        } else {
            None
        };
        let velocity = if has_vel {
            let some_vel = r.read_bool()?;
            if some_vel {
                Some(Some([
                    r.read_quantized_f32(VEL_MIN, VEL_MAX, VEL_BITS)?,
                    r.read_quantized_f32(VEL_MIN, VEL_MAX, VEL_BITS)?,
                    r.read_quantized_f32(VEL_MIN, VEL_MAX, VEL_BITS)?,
                ]))
            } else {
                Some(None)
            }
        } else {
            None
        };
        changed.push(DeltaEntityPatch {
            id,
            position,
            rotation_deg,
            velocity,
        });
    }
    Ok(DeltaSnapshot {
        header,
        baseline_tick,
        server_state_hash,
        changed,
    })
}

/// Apply a `DeltaSnapshot` onto an optional baseline to reconstruct the full entity map.
pub fn apply_delta_snapshot(
    delta: &DeltaSnapshot,
    baseline: Option<&BTreeMap<u64, EntityNetState>>,
) -> Result<BTreeMap<u64, EntityNetState>, NetError> {
    let mut state = match delta.baseline_tick {
        Some(bt) => baseline
            .cloned()
            .ok_or(NetError::MissingBaseline { baseline_tick: bt })?,
        None => BTreeMap::new(),
    };
    for patch in &delta.changed {
        let entry = state.entry(patch.id).or_insert(EntityNetState {
            id: patch.id,
            position: [0.0; 3],
            rotation_deg: [0.0; 3],
            velocity: None,
        });
        if let Some(pos) = patch.position {
            entry.position = pos;
        }
        if let Some(rot) = patch.rotation_deg {
            entry.rotation_deg = rot;
        }
        if let Some(vel) = patch.velocity {
            entry.velocity = vel;
        }
    }
    Ok(state)
}

/// Client-to-server input packet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientInputPacket {
    pub header: PacketHeader,
    pub client_id: u8,
    pub acked_server_tick: Option<u32>,
    pub focus_pos: [f32; 3],
    pub inputs: Vec<InputEvent>,
}

/// Bit-pack a `ClientInputPacket`.
pub fn encode_client_input(pkt: &ClientInputPacket) -> Vec<u8> {
    let mut w = BitWriter::with_capacity_bytes(32 + pkt.inputs.len() * 16);
    w.write_bits(PacketKind::ClientInput as u64, 2);
    pkt.header.write(&mut w);
    w.write_u8(pkt.client_id);
    match pkt.acked_server_tick {
        Some(t) => {
            w.write_bool(true);
            w.write_u32(t);
        }
        None => w.write_bool(false),
    }
    for c in pkt.focus_pos {
        w.write_quantized_f32(c, POS_MIN, POS_MAX, POS_BITS);
    }
    let count = pkt.inputs.len().min(u8::MAX as usize) as u8;
    w.write_u8(count);
    for inp in &pkt.inputs[..usize::from(count)] {
        w.write_u32(inp.tick as u32);
        w.write_str(&inp.action);
        w.write_bool(inp.pressed);
        match inp.axis {
            Some(ax) => {
                w.write_bool(true);
                w.write_f32(ax[0]);
                w.write_f32(ax[1]);
            }
            None => w.write_bool(false),
        }
    }
    w.finish()
}

/// Decode a `ClientInputPacket`.
pub fn decode_client_input(bytes: &[u8]) -> Result<ClientInputPacket, NetError> {
    let mut r = BitReader::new(bytes);
    let kind = PacketKind::from_u8(r.read_bits(2)? as u8)?;
    if kind != PacketKind::ClientInput {
        return Err(NetError::MalformedPacket("expected ClientInput packet".to_owned()));
    }
    let header = PacketHeader::read(&mut r)?;
    let client_id = r.read_u8()?;
    let acked_server_tick = if r.read_bool()? {
        Some(r.read_u32()?)
    } else {
        None
    };
    let focus_pos = [
        r.read_quantized_f32(POS_MIN, POS_MAX, POS_BITS)?,
        r.read_quantized_f32(POS_MIN, POS_MAX, POS_BITS)?,
        r.read_quantized_f32(POS_MIN, POS_MAX, POS_BITS)?,
    ];
    let count = usize::from(r.read_u8()?);
    let mut inputs = Vec::with_capacity(count);
    for _ in 0..count {
        let tick = u64::from(r.read_u32()?);
        let action = r.read_str()?;
        let pressed = r.read_bool()?;
        let axis = if r.read_bool()? {
            Some([r.read_f32()?, r.read_f32()?])
        } else {
            None
        };
        inputs.push(InputEvent {
            tick,
            action,
            pressed,
            axis,
            client_id: Some(client_id),
        });
    }
    Ok(ClientInputPacket {
        header,
        client_id,
        acked_server_tick,
        focus_pos,
        inputs,
    })
}
