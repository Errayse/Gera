use std::collections::{BTreeMap, VecDeque};

use gera_core::{EntityId, GeraApp, InputEvent, Transform3d, WorldCheckpoint};

use crate::bitpack::{
    ClientInputPacket, EntityNetState, PacketHeader, apply_delta_snapshot, decode_server_snapshot,
    encode_client_input,
};
use crate::server::update_ack;
use crate::transport::{NetTransport, SERVER_PEER};
use crate::{NetError, world_state_hash};

const MAX_ROLLBACK_TICKS: usize = 256;
const MAX_REDUNDANT_INPUTS: usize = 24;

/// Interpolates remote entity positions between the two latest authoritative snapshots.
#[derive(Debug, Default, Clone)]
pub struct SnapshotInterpolator {
    prev: Option<(u32, BTreeMap<u64, EntityNetState>)>,
    curr: Option<(u32, BTreeMap<u64, EntityNetState>)>,
}

impl SnapshotInterpolator {
    pub fn push(&mut self, tick: u32, snapshot: BTreeMap<u64, EntityNetState>) {
        if let Some((curr_tick, _)) = &self.curr
            && tick <= *curr_tick
        {
            return;
        }
        self.prev = self.curr.take();
        self.curr = Some((tick, snapshot));
    }

    /// Linearly interpolate an entity's position for `alpha` in `[0.0, 1.0]`.
    pub fn interpolate_position(&self, entity_id: u64, alpha: f32) -> Option<[f32; 3]> {
        let t = alpha.clamp(0.0, 1.0);
        let curr_map = &self.curr.as_ref()?.1;
        let curr_st = curr_map.get(&entity_id)?;
        let Some((_, prev_map)) = &self.prev else {
            return Some(curr_st.position);
        };
        let Some(prev_st) = prev_map.get(&entity_id) else {
            return Some(curr_st.position);
        };
        Some([
            prev_st.position[0] + (curr_st.position[0] - prev_st.position[0]) * t,
            prev_st.position[1] + (curr_st.position[1] - prev_st.position[1]) * t,
            prev_st.position[2] + (curr_st.position[2] - prev_st.position[2]) * t,
        ])
    }
}

/// Ring buffer storing predicted checkpoints and inputs for rollback & reconciliation.
#[derive(Debug, Clone)]
struct RollbackEntry {
    checkpoint: WorldCheckpoint,
    predicted_entities: BTreeMap<u64, EntityNetState>,
    inputs: Vec<InputEvent>,
}

/// Client with local prediction, rollback/reconciliation ring buffer, and remote snapshot interpolation.
pub struct NetClient<T: NetTransport> {
    client_id: u8,
    app: GeraApp,
    transport: T,
    seq: u16,
    last_server_seq: u16,
    ack_bits: u32,
    last_acked_server_tick: Option<u32>,
    focus_pos: [f32; 3],
    reconcile_threshold: f32,
    auth_history: BTreeMap<u32, BTreeMap<u64, EntityNetState>>,
    rollback_ring: BTreeMap<u64, RollbackEntry>,
    recent_inputs: VecDeque<InputEvent>,
    interpolator: SnapshotInterpolator,
    rollback_count: u64,
    max_position_error: f32,
}

impl<T: NetTransport> NetClient<T> {
    pub fn new(client_id: u8, app: GeraApp, transport: T) -> Self {
        Self {
            client_id,
            app,
            transport,
            seq: 0,
            last_server_seq: 0,
            ack_bits: 0,
            last_acked_server_tick: None,
            focus_pos: [0.0; 3],
            reconcile_threshold: 0.002,
            auth_history: BTreeMap::new(),
            rollback_ring: BTreeMap::new(),
            recent_inputs: VecDeque::new(),
            interpolator: SnapshotInterpolator::default(),
            rollback_count: 0,
            max_position_error: 0.0,
        }
    }

    pub fn set_focus_pos(&mut self, focus: [f32; 3]) {
        self.focus_pos = focus;
    }

    pub fn set_reconcile_threshold(&mut self, threshold: f32) {
        self.reconcile_threshold = threshold.max(0.0);
    }

    pub fn client_id(&self) -> u8 {
        self.client_id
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

    pub fn rollback_count(&self) -> u64 {
        self.rollback_count
    }

    pub fn max_position_error(&self) -> f32 {
        self.max_position_error
    }

    pub fn interpolator(&self) -> &SnapshotInterpolator {
        &self.interpolator
    }

    /// Submit local inputs, predict 1 tick locally, and reconcile against any arrived server snapshots.
    pub fn step_and_sync(&mut self, local_inputs: &[InputEvent]) -> Result<(), NetError> {
        let current_tick = self.app.clock().tick;

        for inp in local_inputs {
            self.recent_inputs.push_back(inp.clone());
            while self.recent_inputs.len() > MAX_REDUNDANT_INPUTS {
                self.recent_inputs.pop_front();
            }
        }

        // Send redundant recent inputs + acked server tick to server.
        self.seq = self.seq.wrapping_add(1);
        let pkt = ClientInputPacket {
            header: PacketHeader {
                tick: current_tick as u32,
                seq: self.seq,
                ack: self.last_server_seq,
                ack_bits: self.ack_bits,
            },
            client_id: self.client_id,
            acked_server_tick: self.last_acked_server_tick,
            focus_pos: self.focus_pos,
            inputs: self.recent_inputs.iter().cloned().collect(),
        };
        self.transport.send(SERVER_PEER, encode_client_input(&pkt))?;

        // Client-side prediction: inject local inputs and advance 1 tick.
        for inp in local_inputs {
            self.app.inject_input(inp.clone());
        }
        self.app.step_tick();

        let post_tick = self.app.clock().tick;
        let snap = self.app.snapshot();
        let predicted_entities = EntityNetState::from_world_snapshot(&snap);
        let checkpoint = self.app.save_checkpoint();
        self.rollback_ring.insert(
            post_tick,
            RollbackEntry {
                checkpoint,
                predicted_entities,
                inputs: local_inputs.to_vec(),
            },
        );
        while self.rollback_ring.len() > MAX_ROLLBACK_TICKS {
            if let Some(&oldest) = self.rollback_ring.keys().next() {
                self.rollback_ring.remove(&oldest);
            } else {
                break;
            }
        }

        // Poll and process authoritative snapshots from server.
        self.reconcile_incoming()
    }

    /// Process any arrived server snapshots without advancing local prediction.
    pub fn reconcile_incoming(&mut self) -> Result<(), NetError> {
        let incoming = self.transport.recv()?;
        let mut latest_auth: Option<(u32, BTreeMap<u64, EntityNetState>)> = None;

        for (_peer, bytes) in incoming {
            let delta = decode_server_snapshot(&bytes)?;
            update_ack(&mut self.last_server_seq, &mut self.ack_bits, delta.header.seq);
            let baseline = delta
                .baseline_tick
                .and_then(|bt| self.auth_history.get(&bt));
            let decoded = match apply_delta_snapshot(&delta, baseline) {
                Ok(map) => map,
                Err(NetError::MissingBaseline { .. }) => {
                    // Baseline not yet received (reordered/dropped); wait for server to resend.
                    continue;
                }
                Err(err) => return Err(err),
            };
            let snap_tick = delta.header.tick;
            self.auth_history.insert(snap_tick, decoded.clone());
            while self.auth_history.len() > MAX_ROLLBACK_TICKS {
                if let Some(&oldest) = self.auth_history.keys().next() {
                    self.auth_history.remove(&oldest);
                } else {
                    break;
                }
            }
            self.last_acked_server_tick = Some(
                self.last_acked_server_tick
                    .map_or(snap_tick, |prev| prev.max(snap_tick)),
            );
            self.interpolator.push(snap_tick, decoded.clone());

            let is_newer = latest_auth
                .as_ref()
                .is_none_or(|(best_tick, _)| snap_tick > *best_tick);
            if is_newer {
                latest_auth = Some((snap_tick, decoded));
            }
        }

        if let Some((auth_tick, auth_entities)) = latest_auth {
            self.reconcile_to(u64::from(auth_tick), &auth_entities)?;
        }
        Ok(())
    }

    fn reconcile_to(
        &mut self,
        auth_tick: u64,
        auth_entities: &BTreeMap<u64, EntityNetState>,
    ) -> Result<(), NetError> {
        let local_tick = self.app.clock().tick;
        let predicted_at_auth = self
            .rollback_ring
            .get(&auth_tick)
            .map(|e| &e.predicted_entities);

        let pos_err = match predicted_at_auth {
            Some(pred) => max_entity_position_error(pred, auth_entities),
            None => {
                let cur = EntityNetState::from_world_snapshot(&self.app.snapshot());
                max_entity_position_error(&cur, auth_entities)
            }
        };
        if pos_err > self.max_position_error {
            self.max_position_error = pos_err;
        }

        let vel_mismatch = match predicted_at_auth {
            Some(pred) => has_velocity_mismatch(pred, auth_entities, 0.01),
            None => true,
        };

        if pos_err <= self.reconcile_threshold && !vel_mismatch {
            return Ok(());
        }

        self.rollback_count += 1;

        if let Some(entry) = self.rollback_ring.get(&auth_tick).cloned() {
            // Rollback to checkpoint at auth_tick, overwrite with authoritative state, and replay inputs.
            self.app.restore_checkpoint(&entry.checkpoint)?;
            apply_entities_to_app(&mut self.app, auth_entities)?;

            // Collect buffered inputs for ticks (auth_tick + 1)..=local_tick.
            let replay_ticks: Vec<(u64, Vec<InputEvent>)> = self
                .rollback_ring
                .range((auth_tick + 1)..=local_tick)
                .map(|(&t, e)| (t, e.inputs.clone()))
                .collect();

            // Update checkpoint at auth_tick.
            let auth_cp = self.app.save_checkpoint();
            let auth_pred = EntityNetState::from_world_snapshot(&self.app.snapshot());
            if let Some(slot) = self.rollback_ring.get_mut(&auth_tick) {
                slot.checkpoint = auth_cp;
                slot.predicted_entities = auth_pred;
            }

            for (t, inputs) in replay_ticks {
                for inp in &inputs {
                    self.app.inject_input(inp.clone());
                }
                self.app.step_tick();
                let cp = self.app.save_checkpoint();
                let pred = EntityNetState::from_world_snapshot(&self.app.snapshot());
                if let Some(slot) = self.rollback_ring.get_mut(&t) {
                    slot.checkpoint = cp;
                    slot.predicted_entities = pred;
                }
            }
        } else {
            // Fallback when auth_tick is outside ring buffer: directly snap entities to authoritative state.
            apply_entities_to_app(&mut self.app, auth_entities)?;
        }

        Ok(())
    }
}

fn apply_entities_to_app(
    app: &mut GeraApp,
    entities: &BTreeMap<u64, EntityNetState>,
) -> Result<(), NetError> {
    let snap = app.snapshot();
    let scales: BTreeMap<u64, [f32; 3]> = snap
        .entities
        .iter()
        .map(|e| (e.id.0, e.transform.scale))
        .collect();
    for (&id, st) in entities {
        let Some(&scale) = scales.get(&id) else {
            continue;
        };
        app.set_entity_transform(
            EntityId(id),
            Transform3d {
                position: st.position,
                rotation_deg: st.rotation_deg,
                scale,
            },
        )?;
        app.set_entity_velocity(EntityId(id), st.velocity)?;
    }
    Ok(())
}

pub(crate) fn max_entity_position_error(
    a: &BTreeMap<u64, EntityNetState>,
    b: &BTreeMap<u64, EntityNetState>,
) -> f32 {
    let mut max_err = 0.0_f32;
    for (&id, sb) in b {
        if let Some(sa) = a.get(&id) {
            let dx = sa.position[0] - sb.position[0];
            let dy = sa.position[1] - sb.position[1];
            let dz = sa.position[2] - sb.position[2];
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            if dist > max_err {
                max_err = dist;
            }
        }
    }
    max_err
}

fn has_velocity_mismatch(
    a: &BTreeMap<u64, EntityNetState>,
    b: &BTreeMap<u64, EntityNetState>,
    eps: f32,
) -> bool {
    for (&id, sb) in b {
        if let Some(sa) = a.get(&id) {
            match (sa.velocity, sb.velocity) {
                (Some(va), Some(vb)) => {
                    if (va[0] - vb[0]).abs() > eps
                        || (va[1] - vb[1]).abs() > eps
                        || (va[2] - vb[2]).abs() > eps
                    {
                        return true;
                    }
                }
                (None, None) => {}
                _ => return true,
            }
        }
    }
    false
}
