//! Deterministic frame-budgeted asset streaming queue.

use std::collections::VecDeque;

use gera_stream::ChunkCoord;
use serde::{Deserialize, Serialize};

use crate::format::AssetId;

/// Per-tick streaming budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamBudget {
    pub max_bytes_per_tick: usize,
    pub max_assets_per_tick: usize,
}

impl Default for StreamBudget {
    fn default() -> Self {
        Self {
            max_bytes_per_tick: 4 * 1024 * 1024,
            max_assets_per_tick: 16,
        }
    }
}

/// One queued asset load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamRequest {
    pub asset_id: AssetId,
    pub name: String,
    pub byte_len: usize,
    /// Higher priority is served first.
    pub priority: i32,
    /// Optional world chunk this asset belongs to (compatible with `gera-stream`).
    pub chunk: Option<ChunkCoord>,
    /// Monotonic enqueue sequence (tie-breaker).
    pub sequence: u64,
}

/// Result of one budgeted tick.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamTick {
    pub loaded: Vec<StreamRequest>,
    pub bytes_loaded: usize,
    pub remaining: usize,
}

/// Queue of pending asset loads served under a deterministic per-tick budget.
#[derive(Debug, Clone)]
pub struct AssetStreamQueue {
    budget: StreamBudget,
    pending: Vec<StreamRequest>,
    next_sequence: u64,
    completed: VecDeque<AssetId>,
}

impl AssetStreamQueue {
    pub fn new(budget: StreamBudget) -> Self {
        Self {
            budget,
            pending: Vec::new(),
            next_sequence: 0,
            completed: VecDeque::new(),
        }
    }

    pub fn budget(&self) -> StreamBudget {
        self.budget
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Enqueue a load. Duplicate pending ids are ignored.
    pub fn enqueue(
        &mut self,
        asset_id: AssetId,
        name: impl Into<String>,
        byte_len: usize,
        priority: i32,
        chunk: Option<ChunkCoord>,
    ) {
        if self.pending.iter().any(|r| r.asset_id == asset_id) {
            return;
        }
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        self.pending.push(StreamRequest {
            asset_id,
            name: name.into(),
            byte_len,
            priority,
            chunk,
            sequence,
        });
    }

    /// Serve as many requests as the budget allows this tick.
    ///
    /// Order: priority descending, then enqueue sequence ascending. A request that does not fit
    /// the remaining byte budget is skipped for this tick unless nothing has been loaded yet and
    /// it is the first candidate, which guarantees forward progress for oversized assets.
    pub fn tick(&mut self) -> StreamTick {
        self.pending
            .sort_by(|a, b| b.priority.cmp(&a.priority).then(a.sequence.cmp(&b.sequence)));
        let mut loaded = Vec::new();
        let mut bytes = 0usize;
        let mut rest = Vec::new();
        for req in self.pending.drain(..) {
            let fits_count = loaded.len() < self.budget.max_assets_per_tick;
            let fits_bytes = bytes + req.byte_len <= self.budget.max_bytes_per_tick;
            if fits_count && (fits_bytes || loaded.is_empty()) {
                bytes += req.byte_len;
                self.completed.push_back(req.asset_id);
                loaded.push(req);
            } else {
                rest.push(req);
            }
        }
        self.pending = rest;
        StreamTick {
            loaded,
            bytes_loaded: bytes,
            remaining: self.pending.len(),
        }
    }

    /// Ids completed so far, in completion order.
    pub fn completed(&self) -> impl Iterator<Item = AssetId> + '_ {
        self.completed.iter().copied()
    }
}
