//! `gera-stream` — Chunked open-world streaming with 64-bit `WorldPos` and Floating Origin.
//!
//! Zero Bevy dependencies, `unsafe_code = "forbid"`, 100% deterministic load/unload ordering,
//! hysteresis (`unload_radius > load_radius`), LOD ring transitions, and frame-budgeted queues.

use std::collections::{BTreeMap, BTreeSet};

use gera_math::{DVec3, Vec3, WorldPos};
use serde::{Deserialize, Serialize};

pub mod tiles;
pub use tiles::{PrecisionReport, TileConfig, TileInstance, TileTick, WorldTiles};

/// Discrete 3D chunk coordinate in world chunk space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChunkCoord {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl ChunkCoord {
    #[inline]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Squared Euclidean distance in chunk units.
    #[inline]
    pub fn dist_sq(self, other: Self) -> i64 {
        let dx = i64::from(self.x) - i64::from(other.x);
        let dy = i64::from(self.y) - i64::from(other.y);
        let dz = i64::from(self.z) - i64::from(other.z);
        dx * dx + dy * dy + dz * dz
    }
}

/// Level-of-detail tier for an active streamed chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LodLevel {
    Full,
    Medium,
    Impostor,
}

impl LodLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Medium => "medium",
            Self::Impostor => "impostor",
        }
    }
}

/// Lifecycle state of a chunk tracked by `WorldStreamer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChunkState {
    Unloaded,
    Queued,
    Active(LodLevel),
}

/// Configuration for `WorldStreamer`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StreamConfig {
    /// Edge length of a single chunk in meters (f64).
    pub chunk_size: f64,
    /// Radius (in chunks) within which unloaded chunks are queued for loading.
    pub load_radius: i32,
    /// Radius (in chunks) beyond which active chunks are queued for unloading (`> load_radius` for hysteresis).
    pub unload_radius: i32,
    /// Maximum chunk distance for `LodLevel::Full`.
    pub lod_full_radius: i32,
    /// Maximum chunk distance for `LodLevel::Medium` (farther active chunks use `LodLevel::Impostor`).
    pub lod_medium_radius: i32,
    /// Maximum number of chunks loaded per `update()` tick.
    pub max_loads_per_tick: usize,
    /// Maximum number of chunks unloaded per `update()` tick.
    pub max_unloads_per_tick: usize,
    /// Distance (meters) from local origin before Floating Origin rebases to a chunk-aligned multiple.
    pub origin_shift_threshold: f64,
    /// If true, streams a 2D XZ grid at `y = 0`; if false, streams full 3D XYZ chunks.
    pub is_2d_xz: bool,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            chunk_size: 64.0,
            load_radius: 3,
            unload_radius: 5,
            lod_full_radius: 1,
            lod_medium_radius: 2,
            max_loads_per_tick: 4,
            max_unloads_per_tick: 8,
            origin_shift_threshold: 512.0,
            is_2d_xz: true,
        }
    }
}

/// Loaded payload for a single streamed chunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunkData {
    pub coord: ChunkCoord,
    pub lod: LodLevel,
    pub seed: u64,
    pub height_samples: Vec<f32>,
    pub entity_count: usize,
    pub byte_size: usize,
    #[serde(default)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

/// Source of chunk payloads for `WorldStreamer`.
pub trait ChunkProvider {
    fn load_chunk(&self, coord: ChunkCoord, lod: LodLevel) -> ChunkData;
}

/// In-memory chunk store backed by a deterministic `BTreeMap`.
#[derive(Debug, Clone, Default)]
pub struct MemoryChunkStore {
    chunks: BTreeMap<ChunkCoord, ChunkData>,
}

impl MemoryChunkStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, data: ChunkData) {
        self.chunks.insert(data.coord, data);
    }

    pub fn get(&self, coord: ChunkCoord) -> Option<&ChunkData> {
        self.chunks.get(&coord)
    }

    pub fn len(&self) -> usize {
        self.chunks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }
}

impl ChunkProvider for MemoryChunkStore {
    fn load_chunk(&self, coord: ChunkCoord, lod: LodLevel) -> ChunkData {
        if let Some(existing) = self.chunks.get(&coord) {
            let mut copy = existing.clone();
            copy.lod = lod;
            return copy;
        }
        ChunkData {
            coord,
            lod,
            seed: 0,
            height_samples: Vec::new(),
            entity_count: 0,
            byte_size: 64,
            metadata: BTreeMap::new(),
        }
    }
}

/// Deterministic procedural chunk generator using SplitMix64 hashing.
#[derive(Debug, Clone, Copy)]
pub struct ProceduralChunkProvider {
    world_seed: u64,
}

impl Default for ProceduralChunkProvider {
    fn default() -> Self {
        Self::new(0x5EED_6E7A_2026)
    }
}

impl ProceduralChunkProvider {
    pub fn new(world_seed: u64) -> Self {
        Self { world_seed }
    }

    fn chunk_seed(&self, coord: ChunkCoord) -> u64 {
        let mut h = self.world_seed;
        h ^= (coord.x as i64 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h = splitmix64(h);
        h ^= (coord.y as i64 as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h = splitmix64(h);
        h ^= (coord.z as i64 as u64).wrapping_mul(0x94d0_49bb_1331_11eb);
        splitmix64(h)
    }
}

impl ChunkProvider for ProceduralChunkProvider {
    fn load_chunk(&self, coord: ChunkCoord, lod: LodLevel) -> ChunkData {
        let seed = self.chunk_seed(coord);
        let grid_res: usize = match lod {
            LodLevel::Full => 8,
            LodLevel::Medium => 4,
            LodLevel::Impostor => 2,
        };
        let sample_count = grid_res * grid_res;
        let mut height_samples = Vec::with_capacity(sample_count);
        let mut s = seed;
        for _ in 0..sample_count {
            s = splitmix64(s);
            let unit = ((s >> 40) as f32) / ((1_u32 << 24) as f32);
            height_samples.push(unit * 24.0 - 4.0);
        }
        let entity_count = match lod {
            LodLevel::Full => ((seed % 16) + 4) as usize,
            LodLevel::Medium => ((seed % 6) + 1) as usize,
            LodLevel::Impostor => 0,
        };
        let byte_size = sample_count * 4 + entity_count * 128 + 64;
        ChunkData {
            coord,
            lod,
            seed,
            height_samples,
            entity_count,
            byte_size,
            metadata: BTreeMap::new(),
        }
    }
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Floating Origin rebase event emitted when the focus exceeds `origin_shift_threshold`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OriginShift {
    pub old_origin: WorldPos,
    pub new_origin: WorldPos,
    /// `new_origin - old_origin`: subtract `delta.as_vec3()` from existing local f32 positions.
    pub delta: DVec3,
}

/// Per-tick report returned by `WorldStreamer::update`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamTickReport {
    pub focus_chunk: ChunkCoord,
    pub origin_shift: Option<OriginShift>,
    pub loaded: Vec<(ChunkCoord, LodLevel)>,
    pub unloaded: Vec<ChunkCoord>,
    pub lod_changed: Vec<(ChunkCoord, LodLevel, LodLevel)>,
    pub pending_loads: usize,
    pub pending_unloads: usize,
    pub active_count: usize,
}

/// AI-native JSON-serializable summary of the current streaming state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamSummary {
    pub origin: [f64; 3],
    pub focus_chunk: ChunkCoord,
    pub active_chunks: usize,
    pub queued_loads: usize,
    pub queued_unloads: usize,
    pub lod_counts: BTreeMap<String, usize>,
    pub memory_bytes: usize,
    pub origin_shifts_total: u64,
}

/// Deterministic chunked open-world streamer with Floating Origin rebasing.
#[derive(Debug, Clone)]
pub struct WorldStreamer {
    config: StreamConfig,
    origin: WorldPos,
    last_focus_chunk: ChunkCoord,
    active: BTreeMap<ChunkCoord, ChunkData>,
    queued_loads: BTreeSet<ChunkCoord>,
    queued_unloads: BTreeSet<ChunkCoord>,
    origin_shifts_total: u64,
}

impl WorldStreamer {
    pub fn new(config: StreamConfig) -> Self {
        let mut normalized = config;
        normalized.chunk_size = normalized.chunk_size.max(1.0);
        normalized.load_radius = normalized.load_radius.max(0);
        normalized.unload_radius = normalized.unload_radius.max(normalized.load_radius);
        normalized.lod_full_radius = normalized.lod_full_radius.max(0);
        normalized.lod_medium_radius = normalized.lod_medium_radius.max(normalized.lod_full_radius);
        Self {
            config: normalized,
            origin: WorldPos::ZERO,
            last_focus_chunk: ChunkCoord::default(),
            active: BTreeMap::new(),
            queued_loads: BTreeSet::new(),
            queued_unloads: BTreeSet::new(),
            origin_shifts_total: 0,
        }
    }

    pub fn config(&self) -> &StreamConfig {
        &self.config
    }

    pub fn origin(&self) -> WorldPos {
        self.origin
    }

    /// Convert a 64-bit world coordinate to camera/origin-relative f32 local space.
    #[inline]
    pub fn world_to_local(&self, pos: WorldPos) -> Vec3 {
        pos.to_local_f32(self.origin)
    }

    /// Convert an origin-relative f32 local coordinate back to 64-bit world space.
    #[inline]
    pub fn local_to_world(&self, local: Vec3) -> WorldPos {
        self.origin.translate(local)
    }

    /// Map a 64-bit world position to its discrete `ChunkCoord`.
    #[inline]
    pub fn world_to_chunk(&self, pos: WorldPos) -> ChunkCoord {
        let inv = 1.0 / self.config.chunk_size;
        let x = (pos.0.x * inv).floor() as i32;
        let y = if self.config.is_2d_xz {
            0
        } else {
            (pos.0.y * inv).floor() as i32
        };
        let z = (pos.0.z * inv).floor() as i32;
        ChunkCoord::new(x, y, z)
    }

    /// World-space center of `coord`.
    #[inline]
    pub fn chunk_center_world(&self, coord: ChunkCoord) -> WorldPos {
        let s = self.config.chunk_size;
        WorldPos::new(
            (f64::from(coord.x) + 0.5) * s,
            if self.config.is_2d_xz {
                0.0
            } else {
                (f64::from(coord.y) + 0.5) * s
            },
            (f64::from(coord.z) + 0.5) * s,
        )
    }

    pub fn active_chunks(&self) -> &BTreeMap<ChunkCoord, ChunkData> {
        &self.active
    }

    pub fn chunk_state(&self, coord: ChunkCoord) -> ChunkState {
        if let Some(chunk) = self.active.get(&coord) {
            ChunkState::Active(chunk.lod)
        } else if self.queued_loads.contains(&coord) {
            ChunkState::Queued
        } else {
            ChunkState::Unloaded
        }
    }

    fn lod_for_dist_sq(&self, dist_sq: i64) -> LodLevel {
        let r_full = i64::from(self.config.lod_full_radius);
        let r_med = i64::from(self.config.lod_medium_radius);
        if dist_sq <= r_full * r_full {
            LodLevel::Full
        } else if dist_sq <= r_med * r_med {
            LodLevel::Medium
        } else {
            LodLevel::Impostor
        }
    }

    /// Advance streaming by one deterministic tick for `focus`.
    pub fn update(
        &mut self,
        focus: WorldPos,
        provider: &dyn ChunkProvider,
    ) -> StreamTickReport {
        // 1. Floating Origin check
        let mut origin_shift = None;
        let dist_from_origin = if self.config.is_2d_xz {
            let dx = focus.0.x - self.origin.0.x;
            let dz = focus.0.z - self.origin.0.z;
            (dx * dx + dz * dz).sqrt()
        } else {
            focus.distance_to(self.origin)
        };

        if dist_from_origin >= self.config.origin_shift_threshold {
            let s = self.config.chunk_size;
            let new_x = (focus.0.x / s).round() * s;
            let new_y = if self.config.is_2d_xz {
                0.0
            } else {
                (focus.0.y / s).round() * s
            };
            let new_z = (focus.0.z / s).round() * s;
            let new_origin = WorldPos::new(new_x, new_y, new_z);
            if new_origin != self.origin {
                let delta = new_origin.0 - self.origin.0;
                origin_shift = Some(OriginShift {
                    old_origin: self.origin,
                    new_origin,
                    delta,
                });
                self.origin = new_origin;
                self.origin_shifts_total += 1;
            }
        }

        let focus_chunk = self.world_to_chunk(focus);
        self.last_focus_chunk = focus_chunk;

        let load_r = self.config.load_radius;
        let load_r_sq = i64::from(load_r) * i64::from(load_r);
        let unload_r_sq =
            i64::from(self.config.unload_radius) * i64::from(self.config.unload_radius);

        // 2. Discover desired chunks within load_radius
        self.queued_loads.clear();
        let y_range = if self.config.is_2d_xz {
            0..=0
        } else {
            (focus_chunk.y - load_r)..=(focus_chunk.y + load_r)
        };

        for dx in -load_r..=load_r {
            for dz in -load_r..=load_r {
                for cy in y_range.clone() {
                    let coord = ChunkCoord::new(focus_chunk.x + dx, cy, focus_chunk.z + dz);
                    if coord.dist_sq(focus_chunk) <= load_r_sq && !self.active.contains_key(&coord)
                    {
                        self.queued_loads.insert(coord);
                    }
                }
            }
        }

        // 3. Identify active chunks beyond unload_radius (hysteresis)
        self.queued_unloads.clear();
        for &coord in self.active.keys() {
            if coord.dist_sq(focus_chunk) > unload_r_sq {
                self.queued_unloads.insert(coord);
            }
        }

        // 4. Deterministic unload batch (farthest first, tie-broken by coord)
        let mut unload_candidates: Vec<(i64, ChunkCoord)> = self
            .queued_unloads
            .iter()
            .map(|&c| (c.dist_sq(focus_chunk), c))
            .collect();
        unload_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

        let mut unloaded = Vec::new();
        for (_, coord) in unload_candidates
            .into_iter()
            .take(self.config.max_unloads_per_tick)
        {
            self.active.remove(&coord);
            self.queued_unloads.remove(&coord);
            unloaded.push(coord);
        }

        // 5. Update LODs on remaining active chunks
        let mut lod_changed = Vec::new();
        let active_coords: Vec<ChunkCoord> = self.active.keys().copied().collect();
        for coord in active_coords {
            let target_lod = self.lod_for_dist_sq(coord.dist_sq(focus_chunk));
            let current_lod = self.active.get(&coord).map(|c| c.lod);
            if let Some(old_lod) = current_lod
                && old_lod != target_lod
            {
                let updated = provider.load_chunk(coord, target_lod);
                self.active.insert(coord, updated);
                lod_changed.push((coord, old_lod, target_lod));
            }
        }

        // 6. Deterministic load batch (closest first, sorted by (dist_sq, x, y, z))
        let mut load_candidates: Vec<(i64, ChunkCoord)> = self
            .queued_loads
            .iter()
            .map(|&c| (c.dist_sq(focus_chunk), c))
            .collect();
        load_candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut loaded = Vec::new();
        for (dist_sq, coord) in load_candidates
            .into_iter()
            .take(self.config.max_loads_per_tick)
        {
            let lod = self.lod_for_dist_sq(dist_sq);
            let data = provider.load_chunk(coord, lod);
            self.active.insert(coord, data);
            self.queued_loads.remove(&coord);
            loaded.push((coord, lod));
        }

        StreamTickReport {
            focus_chunk,
            origin_shift,
            loaded,
            unloaded,
            lod_changed,
            pending_loads: self.queued_loads.len(),
            pending_unloads: self.queued_unloads.len(),
            active_count: self.active.len(),
        }
    }

    /// Produce a JSON-serializable summary of the streamer state.
    pub fn summary(&self) -> StreamSummary {
        let mut lod_counts = BTreeMap::new();
        lod_counts.insert("full".to_string(), 0);
        lod_counts.insert("medium".to_string(), 0);
        lod_counts.insert("impostor".to_string(), 0);

        let mut memory_bytes = 0usize;
        for chunk in self.active.values() {
            memory_bytes += chunk.byte_size;
            *lod_counts
                .entry(chunk.lod.as_str().to_string())
                .or_insert(0) += 1;
        }

        StreamSummary {
            origin: [self.origin.0.x, self.origin.0.y, self.origin.0.z],
            focus_chunk: self.last_focus_chunk,
            active_chunks: self.active.len(),
            queued_loads: self.queued_loads.len(),
            queued_unloads: self.queued_unloads.len(),
            lod_counts,
            memory_bytes,
            origin_shifts_total: self.origin_shifts_total,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_budget_and_deterministic_loading() {
        let cfg = StreamConfig {
            chunk_size: 64.0,
            load_radius: 2,
            unload_radius: 4,
            lod_full_radius: 1,
            lod_medium_radius: 2,
            max_loads_per_tick: 3,
            max_unloads_per_tick: 4,
            origin_shift_threshold: 512.0,
            is_2d_xz: true,
        };
        let provider = ProceduralChunkProvider::new(42);
        let mut s1 = WorldStreamer::new(cfg);
        let mut s2 = WorldStreamer::new(cfg);

        let focus = WorldPos::new(10.0, 0.0, 10.0);
        let r1 = s1.update(focus, &provider);
        let r2 = s2.update(focus, &provider);

        assert_eq!(r1, r2, "two independent streamers must be 100% identical");
        assert_eq!(r1.loaded.len(), 3, "must respect max_loads_per_tick");
        assert_eq!(r1.loaded[0].0, ChunkCoord::new(0, 0, 0));
        assert_eq!(r1.loaded[0].1, LodLevel::Full);
        assert!(r1.pending_loads > 0);
    }

    #[test]
    fn hysteresis_prevents_boundary_thrashing() {
        let cfg = StreamConfig {
            chunk_size: 10.0,
            load_radius: 1,
            unload_radius: 3,
            lod_full_radius: 1,
            lod_medium_radius: 2,
            max_loads_per_tick: 100,
            max_unloads_per_tick: 100,
            origin_shift_threshold: 500.0,
            is_2d_xz: true,
        };
        let provider = ProceduralChunkProvider::default();
        let mut streamer = WorldStreamer::new(cfg);

        // Load around (0, 0, 0)
        streamer.update(WorldPos::new(5.0, 0.0, 5.0), &provider);
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(0, 0, 0)),
            ChunkState::Active(LodLevel::Full)
        );

        // Move focus 2 chunks away: beyond load_radius (1) but within unload_radius (3)
        let r_mid = streamer.update(WorldPos::new(25.0, 0.0, 5.0), &provider);
        assert!(r_mid.unloaded.is_empty(), "hysteresis must keep chunk (0,0,0) loaded");
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(0, 0, 0)),
            ChunkState::Active(LodLevel::Medium)
        );

        // Move focus 4 chunks away: beyond unload_radius (3) -> now unloads
        let r_far = streamer.update(WorldPos::new(45.0, 0.0, 5.0), &provider);
        assert!(r_far.unloaded.contains(&ChunkCoord::new(0, 0, 0)));
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(0, 0, 0)),
            ChunkState::Unloaded
        );
    }

    #[test]
    fn lod_ring_transitions_work() {
        let cfg = StreamConfig {
            chunk_size: 16.0,
            load_radius: 3,
            unload_radius: 5,
            lod_full_radius: 1,
            lod_medium_radius: 2,
            max_loads_per_tick: 200,
            max_unloads_per_tick: 200,
            origin_shift_threshold: 1000.0,
            is_2d_xz: true,
        };
        let provider = ProceduralChunkProvider::default();
        let mut streamer = WorldStreamer::new(cfg);

        streamer.update(WorldPos::new(8.0, 0.0, 8.0), &provider);
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(0, 0, 0)),
            ChunkState::Active(LodLevel::Full)
        );
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(2, 0, 0)),
            ChunkState::Active(LodLevel::Medium)
        );
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(3, 0, 0)),
            ChunkState::Active(LodLevel::Impostor)
        );

        // Move to chunk (3, 0, 0): chunk (3,0,0) upgrades Impostor -> Full
        let r = streamer.update(WorldPos::new(3.5 * 16.0, 0.0, 8.0), &provider);
        assert!(
            r.lod_changed
                .contains(&(ChunkCoord::new(3, 0, 0), LodLevel::Impostor, LodLevel::Full))
        );
        assert_eq!(
            streamer.chunk_state(ChunkCoord::new(3, 0, 0)),
            ChunkState::Active(LodLevel::Full)
        );
    }

    #[test]
    fn floating_origin_preserves_submillimeter_precision_at_100km() {
        let cfg = StreamConfig {
            chunk_size: 64.0,
            load_radius: 2,
            unload_radius: 4,
            origin_shift_threshold: 512.0,
            is_2d_xz: true,
            ..StreamConfig::default()
        };
        let provider = ProceduralChunkProvider::default();
        let mut streamer = WorldStreamer::new(cfg);

        let far_pos = WorldPos::new(123_456.789, 12.345, -98_765.432);
        let report = streamer.update(far_pos, &provider);
        assert!(report.origin_shift.is_some(), "should trigger floating origin rebase");

        let local = streamer.world_to_local(far_pos);
        assert!(
            local.x.abs() <= 64.0 && local.z.abs() <= 64.0,
            "local coordinates after rebase must stay small: {local:?}"
        );

        let roundtrip = streamer.local_to_world(local);
        let err = roundtrip.distance_to(far_pos);
        assert!(
            err < 1e-4,
            "roundtrip precision at 100km+ must be sub-millimeter, got {err}"
        );

        let summary = streamer.summary();
        assert_eq!(summary.origin_shifts_total, 1);
        let json = serde_json::to_string(&summary);
        assert!(json.is_ok());
    }
}
