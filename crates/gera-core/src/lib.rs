mod bevy_adapter;
pub mod clock;
pub mod registry;
pub mod rng;
pub mod types;

use std::collections::BTreeMap;

use gera_schema::{MechanicSpec, Selector};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::bevy_adapter::BevyHeadlessAdapter;

pub use clock::FixedClock;
pub use registry::SemanticRegistry;
pub use rng::WorldRng;
pub use types::{
    Aabb3d, CameraSnapshot, EmittedEvent, EntityCheckpoint, EntityId, EntitySnapshot, EntitySpawn,
    InputEvent, LightSnapshot, Transform3d, WorldCheckpoint, WorldSnapshot,
};

/// Configuration for a headless deterministic `GeraApp`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeraConfig {
    pub fixed_hz: u16,
    pub seed: u64,
    pub gravity: [f32; 3],
    /// Optional Bevy 0.20.1 `ScheduleBuildSettings::shuffle_seed` for schedule randomization tests.
    #[serde(default)]
    pub schedule_shuffle_seed: Option<u64>,
}

impl Default for GeraConfig {
    fn default() -> Self {
        Self {
            fixed_hz: 60,
            seed: 0,
            gravity: [0.0, -9.81, 0.0],
            schedule_shuffle_seed: None,
        }
    }
}

/// Errors returned by `gera-core`.
#[derive(Debug, Error)]
pub enum GeraError {
    #[error("invalid GeraApp configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid entity name '{0}'")]
    InvalidEntityName(String),
    #[error("duplicate entity name '{0}'")]
    DuplicateEntityName(String),
    #[error("duplicate camera name '{0}'")]
    DuplicateCameraName(String),
    #[error("duplicate light name '{0}'")]
    DuplicateLightName(String),
    #[error("entity not found: {0}")]
    EntityNotFound(EntityId),
}

/// Stable facade over the internal headless Bevy 0.20.1 runtime.
pub struct GeraApp {
    adapter: BevyHeadlessAdapter,
}

impl GeraApp {
    /// Create a headless deterministic Gera runtime with the given configuration.
    pub fn headless(config: GeraConfig) -> Result<Self, GeraError> {
        let adapter = BevyHeadlessAdapter::new(config)?;
        Ok(Self { adapter })
    }

    /// Create a headless runtime with default settings (60 Hz, seed 0, Earth gravity).
    pub fn headless_default() -> Result<Self, GeraError> {
        Self::headless(GeraConfig::default())
    }

    pub fn config(&self) -> &GeraConfig {
        self.adapter.config()
    }

    pub fn spawn_entity(&mut self, spawn: EntitySpawn) -> Result<EntityId, GeraError> {
        self.adapter.spawn_entity(spawn)
    }

    pub fn despawn_entity(&mut self, id: EntityId) -> Result<(), GeraError> {
        self.adapter.despawn_entity(id)
    }

    pub fn set_entity_transform(
        &mut self,
        id: EntityId,
        transform: Transform3d,
    ) -> Result<(), GeraError> {
        self.adapter.set_entity_transform(id, transform)
    }

    pub fn set_entity_velocity(
        &mut self,
        id: EntityId,
        velocity: Option<[f32; 3]>,
    ) -> Result<(), GeraError> {
        self.adapter.set_entity_velocity(id, velocity)
    }

    pub fn set_entity_component(
        &mut self,
        id: EntityId,
        key: impl Into<String>,
        value: serde_json::Value,
    ) -> Result<(), GeraError> {
        self.adapter.set_entity_component(id, key.into(), value)
    }

    pub fn spawn_camera(&mut self, camera: CameraSnapshot) -> Result<(), GeraError> {
        self.adapter.spawn_camera(camera)
    }

    pub fn spawn_light(&mut self, light: LightSnapshot) -> Result<(), GeraError> {
        self.adapter.spawn_light(light)
    }

    /// Register a declarative gameplay mechanic rule to execute during `FixedUpdate`.
    pub fn register_mechanic(&mut self, mechanic: MechanicSpec) {
        self.adapter.register_mechanic(mechanic);
    }

    pub fn mechanics(&self) -> &[MechanicSpec] {
        self.adapter.mechanics()
    }

    /// Inject a deterministic input event. If `event.tick <= current_tick`, it activates immediately;
    /// otherwise it is queued and activated when the simulation reaches `event.tick`.
    pub fn inject_input(&mut self, event: InputEvent) {
        self.adapter.inject_input(event);
    }

    /// Currently active input states keyed by action name.
    pub fn active_inputs(&self) -> &BTreeMap<String, InputEvent> {
        self.adapter.active_inputs()
    }

    /// Full chronological log of activated input events.
    pub fn input_log(&self) -> &[InputEvent] {
        self.adapter.input_log()
    }

    /// Gameplay events emitted by mechanics.
    pub fn emitted_events(&self) -> &[EmittedEvent] {
        self.adapter.emitted_events()
    }

    /// Advance the simulation by exactly one deterministic fixed tick.
    pub fn step_tick(&mut self) {
        self.adapter.step_tick();
    }

    /// Advance the simulation by `n` deterministic fixed ticks.
    pub fn step_ticks(&mut self, n: u64) {
        for _ in 0..n {
            self.adapter.step_tick();
        }
    }

    pub fn query_selector(&self, selector: &Selector) -> Vec<EntityId> {
        self.adapter.registry().query(selector)
    }

    pub fn entity_by_name(&self, name: &str) -> Option<EntityId> {
        self.adapter.registry().entity_by_name(name)
    }

    pub fn entity_snapshot(&self, id: EntityId) -> Option<EntitySnapshot> {
        self.adapter.entity_snapshot(id)
    }

    pub fn snapshot(&self) -> WorldSnapshot {
        self.adapter.world_snapshot()
    }

    /// Save a complete transactional checkpoint of the world state.
    pub fn save_checkpoint(&self) -> WorldCheckpoint {
        self.adapter.save_checkpoint()
    }

    /// Restore the world state from a previously saved checkpoint.
    pub fn restore_checkpoint(&mut self, cp: &WorldCheckpoint) -> Result<(), GeraError> {
        self.adapter.restore_checkpoint(cp)
    }

    pub fn clock(&self) -> &FixedClock {
        self.adapter.clock()
    }

    pub fn rng(&mut self) -> &mut WorldRng {
        self.adapter.rng()
    }

    pub fn entity_count(&self) -> usize {
        self.adapter.registry().len()
    }
}
