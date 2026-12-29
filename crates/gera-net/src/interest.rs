use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::bitpack::EntityNetState;

/// 2D horizontal chunk coordinate for spatial interest management.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChunkCoord {
    pub x: i32,
    pub z: i32,
}

/// Configuration for chunk-based spatial interest management.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InterestConfig {
    pub chunk_size: f32,
    pub view_radius_chunks: i32,
    pub enabled: bool,
}

impl Default for InterestConfig {
    fn default() -> Self {
        Self {
            chunk_size: 16.0,
            view_radius_chunks: 4,
            enabled: true,
        }
    }
}

/// Filters replicated entities per client based on chunk distance.
#[derive(Debug, Clone, Copy)]
pub struct InterestManager {
    config: InterestConfig,
}

impl InterestManager {
    pub fn new(config: InterestConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> InterestConfig {
        self.config
    }

    pub fn chunk_of(&self, position: [f32; 3]) -> ChunkCoord {
        let size = self.config.chunk_size.max(0.1);
        ChunkCoord {
            x: (position[0] / size).floor() as i32,
            z: (position[2] / size).floor() as i32,
        }
    }

    pub fn is_visible(&self, focus: [f32; 3], entity_pos: [f32; 3]) -> bool {
        if !self.config.enabled {
            return true;
        }
        let fc = self.chunk_of(focus);
        let ec = self.chunk_of(entity_pos);
        let dx = (fc.x - ec.x).abs();
        let dz = (fc.z - ec.z).abs();
        dx.max(dz) <= self.config.view_radius_chunks
    }

    pub fn filter_entities(
        &self,
        focus: [f32; 3],
        entities: &BTreeMap<u64, EntityNetState>,
    ) -> BTreeMap<u64, EntityNetState> {
        if !self.config.enabled {
            return entities.clone();
        }
        entities
            .iter()
            .filter(|(_, st)| self.is_visible(focus, st.position))
            .map(|(&id, &st)| (id, st))
            .collect()
    }
}
