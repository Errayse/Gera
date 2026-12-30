//! Тайлы открытого мира поверх Floating Origin (Этап 16).
//!
//! [WorldTiles] использует [crate::WorldStreamer] для загрузки/выгрузки тайлов с гистерезисом
//! и перебазирования начала координат. Содержимое тайла — детерминированный набор
//! экземпляров ассетов виртуальной геометрии с 64-битными мировыми позициями.
//! Рендер получает только локальные f32-координаты относительно текущего начала,
//! поэтому точность не деградирует на расстоянии 10^7 м от нуля мира.

use std::collections::BTreeMap;

use gera_math::{DVec3, WorldPos};
use serde::{Deserialize, Serialize};

use crate::{ChunkCoord, ChunkData, ChunkProvider, LodLevel, OriginShift, StreamConfig, WorldStreamer};

/// Параметры тайлов мира.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TileConfig {
    /// Сторона тайла, м.
    pub tile_size: f64,
    pub load_radius: i32,
    pub unload_radius: i32,
    /// Порог перебазирования начала координат, м.
    pub origin_shift_threshold: f64,
    pub instances_per_tile: u32,
    /// Число различных ассетов (экземпляр выбирает ассет по хэшу).
    pub assets: u32,
    pub seed: u64,
    pub max_loads_per_tick: usize,
}

impl Default for TileConfig {
    fn default() -> Self {
        Self {
            tile_size: 24.0,
            load_radius: 2,
            unload_radius: 3,
            origin_shift_threshold: 48.0,
            instances_per_tile: 4,
            assets: 2,
            seed: 16,
            max_loads_per_tick: 64,
        }
    }
}

/// Экземпляр внутри тайла (мировые координаты f64).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TileInstance {
    pub tile: ChunkCoord,
    pub index: u32,
    pub asset: u32,
    pub world: [f64; 3],
    /// Радиус экземпляра в метрах (масштаб под ассет задаёт рендер).
    pub radius: f32,
    /// Стабильный идентификатор сущности.
    pub entity_id: u32,
}

/// Итог одного тика тайлов.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TileTick {
    pub loaded: usize,
    pub unloaded: usize,
    pub origin_shift: Option<[f64; 3]>,
    /// Набор экземпляров изменился (нужна перестройка раскладки рендера).
    pub changed: bool,
    pub active_tiles: usize,
    pub instances: usize,
}

/// Точность локальных координат относительно точных мировых.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrecisionReport {
    pub origin: [f64; 3],
    pub max_abs_world: f64,
    /// Ошибка Floating Origin: |(local_f32 + origin) − world|, м.
    pub floating_origin_error_m: f64,
    /// Ошибка наивного f32 в мировых координатах: |f32(world) − world|, м.
    pub naive_f32_error_m: f64,
}

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

struct NullProvider;

impl ChunkProvider for NullProvider {
    fn load_chunk(&self, coord: ChunkCoord, lod: LodLevel) -> ChunkData {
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

/// Тайлы мира с Floating Origin.
#[derive(Debug, Clone)]
pub struct WorldTiles {
    cfg: TileConfig,
    streamer: WorldStreamer,
    tiles: BTreeMap<ChunkCoord, Vec<TileInstance>>,
    pub origin_shifts: u64,
}

impl WorldTiles {
    pub fn new(cfg: TileConfig) -> Self {
        let sc = StreamConfig {
            chunk_size: cfg.tile_size.max(1.0),
            load_radius: cfg.load_radius.max(0),
            unload_radius: cfg.unload_radius.max(cfg.load_radius.max(0)),
            lod_full_radius: cfg.load_radius.max(0),
            lod_medium_radius: cfg.load_radius.max(0),
            max_loads_per_tick: cfg.max_loads_per_tick.max(1),
            max_unloads_per_tick: cfg.max_loads_per_tick.max(1),
            origin_shift_threshold: cfg.origin_shift_threshold.max(1.0),
            is_2d_xz: true,
        };
        Self {
            cfg,
            streamer: WorldStreamer::new(sc),
            tiles: BTreeMap::new(),
            origin_shifts: 0,
        }
    }

    pub fn config(&self) -> &TileConfig {
        &self.cfg
    }

    pub fn origin(&self) -> WorldPos {
        self.streamer.origin()
    }

    /// Детерминированное содержимое тайла.
    pub fn generate(&self, coord: ChunkCoord) -> Vec<TileInstance> {
        let s = self.cfg.tile_size;
        let base = self.cfg.seed ^ mix(coord.x as i64 as u64) ^ mix((coord.z as i64 as u64).rotate_left(21));
        (0..self.cfg.instances_per_tile)
            .map(|i| {
                let h = mix(base.wrapping_add(u64::from(i).wrapping_mul(0x1234_5678_9abc_def1)));
                let h2 = mix(h);
                let h3 = mix(h2);
                // Экземпляры в узлах подсетки тайла, без пересечений.
                let side = f64::from(self.cfg.instances_per_tile).sqrt().ceil().max(1.0);
                let gx = f64::from(i) % side;
                let gz = (f64::from(i) / side).floor();
                let cell = s / side;
                let jitter = 0.2 * cell;
                let x = coord.x as f64 * s + (gx + 0.5) * cell + (unit(h) - 0.5) * jitter;
                let z = coord.z as f64 * s + (gz + 0.5) * cell + (unit(h2) - 0.5) * jitter;
                TileInstance {
                    tile: coord,
                    index: i,
                    asset: (h3 % u64::from(self.cfg.assets.max(1))) as u32,
                    world: [x, 0.0, z],
                    radius: (cell * 0.38) as f32,
                    entity_id: (mix(h3) & 0x7fff_ffff) as u32,
                }
            })
            .collect()
    }

    /// Тик: загрузка/выгрузка тайлов и перебазирование начала координат.
    pub fn update(&mut self, focus: WorldPos) -> TileTick {
        let rep = self.streamer.update(focus, &NullProvider);
        let mut t = TileTick::default();
        if let Some(OriginShift { delta, .. }) = rep.origin_shift {
            self.origin_shifts += 1;
            t.origin_shift = Some([delta.x, delta.y, delta.z]);
        }
        for (c, _) in &rep.loaded {
            let v = self.generate(*c);
            self.tiles.insert(*c, v);
            t.loaded += 1;
        }
        for c in &rep.unloaded {
            if self.tiles.remove(c).is_some() {
                t.unloaded += 1;
            }
        }
        t.changed = t.loaded + t.unloaded > 0;
        t.active_tiles = self.tiles.len();
        t.instances = self.tiles.values().map(Vec::len).sum();
        t
    }

    /// Все экземпляры активных тайлов в детерминированном порядке (тайл, индекс).
    pub fn instances(&self) -> Vec<TileInstance> {
        self.tiles.values().flatten().copied().collect()
    }

    /// Локальная f32-позиция относительно текущего начала координат.
    pub fn local(&self, inst: &TileInstance) -> [f32; 3] {
        let o = self.origin().0;
        [
            (inst.world[0] - o.x) as f32,
            (inst.world[1] - o.y) as f32,
            (inst.world[2] - o.z) as f32,
        ]
    }

    /// Локальная позиция произвольной мировой точки (камера).
    pub fn to_local(&self, p: WorldPos) -> [f32; 3] {
        let v = p.to_local_f32(self.origin());
        [v.x, v.y, v.z]
    }

    /// Сравнить точность Floating Origin и наивного f32 для текущих экземпляров.
    pub fn precision(&self) -> PrecisionReport {
        let o = self.origin().0;
        let mut r = PrecisionReport {
            origin: [o.x, o.y, o.z],
            ..PrecisionReport::default()
        };
        for inst in self.tiles.values().flatten() {
            let l = self.local(inst);
            for k in 0..3 {
                let w = inst.world[k];
                let ok = [o.x, o.y, o.z][k];
                r.max_abs_world = r.max_abs_world.max(w.abs());
                r.floating_origin_error_m = r.floating_origin_error_m.max((f64::from(l[k]) + ok - w).abs());
                r.naive_f32_error_m = r.naive_f32_error_m.max((f64::from(w as f32) - w).abs());
            }
        }
        r
    }
}

/// Мировая точка из компонентов.
pub fn world(x: f64, y: f64, z: f64) -> WorldPos {
    WorldPos(DVec3::new(x, y, z))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_world_tiles_keep_precision_and_are_deterministic() {
        let cfg = TileConfig::default();
        let run = || {
            let mut w = WorldTiles::new(cfg);
            let mut log = Vec::new();
            for f in 0..40 {
                let t = w.update(world(10_000_000.0 + f64::from(f) * 7.5, 0.0, -3_000_000.0));
                log.push((t.loaded, t.unloaded, t.origin_shift.is_some(), t.instances));
            }
            (w.instances(), log, w.precision(), w.origin_shifts)
        };
        let (a, la, pa, sa) = run();
        let (b, lb, _, _) = run();
        assert_eq!(a, b);
        assert_eq!(la, lb);
        assert!(sa >= 2, "ожидались перебазирования: {sa}");
        assert!(pa.floating_origin_error_m < 1e-4, "{pa:?}");
        assert!(pa.naive_f32_error_m > 0.01, "{pa:?}");
        assert!(!a.is_empty());
    }
}
