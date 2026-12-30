pub mod audio;
pub mod binary;
pub mod clock;
mod native_runtime;
pub mod registry;
pub mod replay;
pub mod rng;
pub mod types;
pub mod unified;

use std::collections::BTreeMap;

use gera_schema::{MechanicSpec, Selector};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::native_runtime::NativeEcsRuntime;

pub use clock::FixedClock;
pub use gera_audio;
pub use gera_jobs::{JobMode, JobPool};
pub use gera_math;
pub use gera_physics;
pub use registry::SemanticRegistry;
pub use rng::WorldRng;
pub use types::{
    Aabb3d, CameraSnapshot, ContactRecord, EmittedEvent, EntityCheckpoint, EntityId,
    EntitySnapshot, EntitySpawn, InputEvent, LightSnapshot, Transform3d, WorldCheckpoint,
    WorldSnapshot,
};

/// Configuration for a headless deterministic `GeraApp`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeraConfig {
    pub fixed_hz: u16,
    pub seed: u64,
    pub gravity: [f32; 3],
    /// Optional deterministic `gera-ecs` DAG `Schedule` shuffle seed for schedule randomization tests.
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
    #[error("unified runtime: {0}")]
    Unified(String),
}

/// Deterministic headless runtime powered natively by `gera-ecs` (zero Bevy dependencies).
pub struct GeraApp {
    runtime: NativeEcsRuntime,
    job_pool: JobPool,
}

impl GeraApp {
    /// Create a headless deterministic Gera runtime with the given configuration.
    pub fn headless(config: GeraConfig) -> Result<Self, GeraError> {
        let runtime = NativeEcsRuntime::new(config)?;
        Ok(Self {
            runtime,
            job_pool: JobPool::deterministic(),
        })
    }

    /// Create a headless runtime with default settings (60 Hz, seed 0, Earth gravity).
    pub fn headless_default() -> Result<Self, GeraError> {
        Self::headless(GeraConfig::default())
    }

    pub fn config(&self) -> &GeraConfig {
        self.runtime.config()
    }

    /// Access the deterministic/parallel job pool owned by this runtime.
    pub fn job_pool(&self) -> &JobPool {
        &self.job_pool
    }

    /// Direct read-only access to the underlying `gera-ecs` SoA `World`.
    pub fn ecs_world(&self) -> &gera_ecs::World {
        self.runtime.world()
    }

    pub fn spawn_entity(&mut self, spawn: EntitySpawn) -> Result<EntityId, GeraError> {
        self.runtime.spawn_entity(spawn)
    }

    pub fn despawn_entity(&mut self, id: EntityId) -> Result<(), GeraError> {
        self.runtime.despawn_entity(id)
    }

    pub fn set_entity_transform(
        &mut self,
        id: EntityId,
        transform: Transform3d,
    ) -> Result<(), GeraError> {
        self.runtime.set_entity_transform(id, transform)
    }

    pub fn set_entity_velocity(
        &mut self,
        id: EntityId,
        velocity: Option<[f32; 3]>,
    ) -> Result<(), GeraError> {
        self.runtime.set_entity_velocity(id, velocity)
    }

    pub fn set_entity_component(
        &mut self,
        id: EntityId,
        key: impl Into<String>,
        value: serde_json::Value,
    ) -> Result<(), GeraError> {
        self.runtime.set_entity_component(id, key.into(), value)
    }

    pub fn spawn_camera(&mut self, camera: CameraSnapshot) -> Result<(), GeraError> {
        self.runtime.spawn_camera(camera)
    }

    pub fn spawn_light(&mut self, light: LightSnapshot) -> Result<(), GeraError> {
        self.runtime.spawn_light(light)
    }

    /// Register a declarative gameplay mechanic rule to execute during fixed simulation ticks.
    pub fn register_mechanic(&mut self, mechanic: MechanicSpec) {
        self.runtime.register_mechanic(mechanic);
    }

    pub fn mechanics(&self) -> &[MechanicSpec] {
        self.runtime.mechanics()
    }

    /// Inject a deterministic input event. If `event.tick <= current_tick`, it activates immediately;
    /// otherwise it is queued and activated when the simulation reaches `event.tick`.
    pub fn inject_input(&mut self, event: InputEvent) {
        self.runtime.inject_input(event);
    }

    /// Currently active input states keyed by action name.
    pub fn active_inputs(&self) -> &BTreeMap<String, InputEvent> {
        self.runtime.active_inputs()
    }

    /// Full chronological log of activated input events.
    pub fn input_log(&self) -> &[InputEvent] {
        self.runtime.input_log()
    }

    /// Gameplay events emitted by mechanics.
    pub fn emitted_events(&self) -> &[EmittedEvent] {
        self.runtime.emitted_events()
    }

    /// Configure the headless audio engine from a scene's declarative audio section.
    pub fn configure_audio(&mut self, spec: Option<&gera_schema::AudioSpec>) {
        self.runtime.configure_audio(spec);
    }

    /// AI-native audio inspection (voices, per-bus levels, clipping, event log).
    pub fn audio_inspection(&self) -> gera_audio::AudioInspection {
        self.runtime.audio_inspection()
    }

    /// All audio rendered so far, encoded as 16-bit stereo WAV.
    pub fn audio_wav(&self) -> Vec<u8> {
        self.runtime.audio_wav()
    }

    /// Real physics contacts detected by `gera-physics` during the latest tick.
    pub fn contacts(&self) -> Vec<ContactRecord> {
        self.runtime.contacts()
    }

    /// Advance the simulation by exactly one deterministic fixed tick.
    pub fn step_tick(&mut self) {
        self.runtime.step_tick();
    }

    /// Advance the simulation by `n` deterministic fixed ticks.
    pub fn step_ticks(&mut self, n: u64) {
        for _ in 0..n {
            self.runtime.step_tick();
        }
    }

    pub fn query_selector(&self, selector: &Selector) -> Vec<EntityId> {
        self.runtime.registry().query(selector)
    }

    pub fn entity_by_name(&self, name: &str) -> Option<EntityId> {
        self.runtime.registry().entity_by_name(name)
    }

    pub fn entity_snapshot(&self, id: EntityId) -> Option<EntitySnapshot> {
        self.runtime.entity_snapshot(id)
    }

    pub fn snapshot(&self) -> WorldSnapshot {
        self.runtime.world_snapshot()
    }

    /// Save a complete transactional checkpoint of the world state.
    pub fn save_checkpoint(&self) -> WorldCheckpoint {
        self.runtime.save_checkpoint()
    }

    /// Restore the world state from a previously saved checkpoint.
    pub fn restore_checkpoint(&mut self, cp: &WorldCheckpoint) -> Result<(), GeraError> {
        self.runtime.restore_checkpoint(cp)
    }

    pub fn clock(&self) -> &FixedClock {
        self.runtime.clock()
    }

    pub fn rng(&mut self) -> &mut WorldRng {
        self.runtime.rng()
    }

    pub fn entity_count(&self) -> usize {
        self.runtime.registry().len()
    }
}

impl GeraApp {
    /// Подключить расширение единого рантайма (например, скрипты gera-script).
    pub fn attach_extension(
        &mut self,
        extension: Box<dyn unified::AppExtension>,
    ) -> Result<(), GeraError> {
        self.runtime.attach_extension(extension)
    }

    /// Прочитать подключённое расширение указанного типа.
    pub fn extension<T: 'static>(&self) -> Option<&T> {
        let e = self.runtime.extension()?;
        (e.as_any()).downcast_ref::<T>()
    }

    /// Изменить подключённое расширение указанного типа.
    pub fn extension_mut<T: 'static>(&mut self) -> Option<&mut T> {
        let e = self.runtime.extension_mut()?;
        e.as_any_mut().downcast_mut::<T>()
    }

    /// Восстановить контрольную точку, сохранив hot-reload, поставленные в очередь позже.
    pub fn restore_for_resimulation(&mut self, cp: &WorldCheckpoint) -> Result<(), GeraError> {
        let later = self.runtime.extension().and_then(|e| e.timeline());
        self.runtime.restore_checkpoint(cp)?;
        let tick = self.clock().tick;
        if let Some(later) = later
            && let Some(e) = self.runtime.extension_mut()
        {
            e.carry_timeline(later, tick)?;
        }
        Ok(())
    }

    /// Получить изменения ассетов единого рантайма для заданного тика.
    pub fn extension_changes(&self, tick: u64) -> Result<Vec<serde_json::Value>, GeraError> {
        match self.runtime.extension() {
            Some(e) => e.changes_for_tick(tick),
            None => Ok(Vec::new()),
        }
    }

    /// Принять изменения ассетов из сети.
    pub fn apply_extension_changes(
        &mut self,
        tick: u64,
        changes: &[serde_json::Value],
    ) -> Result<(), GeraError> {
        let e = self
            .runtime
            .extension_mut()
            .ok_or_else(|| GeraError::Unified("к GeraApp не подключено расширение".into()))?;
        e.apply_changes(tick, changes)
    }

    /// Полные данные всех сущностей в порядке их идентификаторов.
    pub fn entity_states(&self) -> Vec<EntityCheckpoint> {
        self.runtime.all_entities()
    }

    /// Компактная бинарная контрольная точка GCP1 текущего состояния (включая аудио).
    pub fn save_binary_checkpoint(&self) -> Result<Vec<u8>, GeraError> {
        self.encode_binary_checkpoint(&self.save_checkpoint())
    }

    /// Закодировать контрольную точку в GCP1 с помощью подключённого расширения.
    pub fn encode_binary_checkpoint(&self, cp: &WorldCheckpoint) -> Result<Vec<u8>, GeraError> {
        binary::encode_checkpoint(cp, self.runtime.extension())
    }

    /// Декодировать GCP1; расширение того же типа должно быть подключено заранее.
    pub fn decode_binary_checkpoint(&self, bytes: &[u8]) -> Result<WorldCheckpoint, GeraError> {
        binary::decode_checkpoint(bytes, self.runtime.extension())
    }

    /// Восстановить состояние из GCP1.
    pub fn restore_binary_checkpoint(&mut self, bytes: &[u8]) -> Result<(), GeraError> {
        let cp = self.decode_binary_checkpoint(bytes)?;
        self.restore_checkpoint(&cp)
    }

    /// Детерминированный хэш мира, скриптов и версий ассетов.
    pub fn unified_state_hash(&self) -> u64 {
        let mut h = unified::StateHasher::default();
        h.bytes(b"gera-unified-v1");
        h.json(&self.snapshot());
        h.json(self.emitted_events());
        h.json(self.active_inputs());
        if let Some(e) = self.runtime.extension() {
            h.json(&e.checkpoint().checksum());
        }
        h.0
    }
}
