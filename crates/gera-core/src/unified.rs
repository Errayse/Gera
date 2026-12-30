//! Точка расширения `GeraApp` для единого рантайма со скриптами и hot-reload.
//!
//! `gera-script` зависит от `gera-scene`, поэтому подключается через этот trait,
//! не создавая цикла зависимостей между крейтами.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use crate::clock::FixedClock;
use crate::types::{
    CameraSnapshot, ContactRecord, EmittedEvent, EntityCheckpoint, EntityId, EntitySpawn,
    InputEvent, LightSnapshot, WorldCheckpoint,
};
use crate::{GeraConfig, GeraError};

/// Неизменяемый снимок состояния расширения.
pub trait ExtensionState: Any + Send + Sync + 'static {
    fn checksum(&self) -> u64;
}

/// Снимок расширения внутри `WorldCheckpoint`.
#[derive(Clone)]
pub struct ExtensionCheckpoint {
    pub(crate) state: Arc<dyn ExtensionState>,
    pub xpbd: bool,
}

impl std::fmt::Debug for ExtensionCheckpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionCheckpoint")
            .field("checksum", &self.state.checksum())
            .field("xpbd", &self.xpbd)
            .finish()
    }
}

impl ExtensionCheckpoint {
    pub fn new<T: ExtensionState>(state: T, xpbd: bool) -> Self {
        Self {
            state: Arc::new(state),
            xpbd,
        }
    }
    pub fn get<T: 'static>(&self) -> Option<&T> {
        (self.state.as_ref() as &dyn Any).downcast_ref::<T>()
    }
    pub fn checksum(&self) -> u64 {
        self.state.checksum()
    }
}

/// Параметры окружения, заменяемые при перезагрузке сцены.
#[derive(Debug, Clone, Default)]
pub struct EnvironmentUpdate {
    pub gravity: Option<[f32; 3]>,
    pub cameras: Option<Vec<CameraSnapshot>>,
    pub lights: Option<Vec<LightSnapshot>>,
    pub mechanics: Option<Vec<gera_schema::MechanicSpec>>,
    pub audio: Option<Option<gera_schema::AudioSpec>>,
}

/// Доступ расширения к миру `GeraApp` внутри фиксированного тика.
pub trait SimulationAccess {
    fn clock(&self) -> FixedClock;
    fn config(&self) -> GeraConfig;
    fn gravity(&self) -> [f32; 3];
    fn entities(&self) -> Vec<EntityCheckpoint>;
    fn entity(&self, id: EntityId) -> Option<EntityCheckpoint>;
    fn active_inputs(&self) -> BTreeMap<String, InputEvent>;
    fn contacts(&self) -> Vec<ContactRecord>;
    /// Обновить существующую сущность. Имя и id не должны изменяться.
    fn update_entity(&mut self, entity: EntityCheckpoint) -> Result<(), GeraError>;
    fn spawn(&mut self, spawn: EntitySpawn) -> Result<EntityId, GeraError>;
    fn despawn(&mut self, id: EntityId) -> Result<(), GeraError>;
    fn emit(&mut self, event: EmittedEvent);
    fn set_environment(&mut self, env: EnvironmentUpdate);
    /// Заменить мир свежей сценой, сохранив текущий тик и ввод.
    fn reset_world(&mut self, fresh: &WorldCheckpoint);
    fn fresh_rng(&mut self);
}

/// Расширение симуляции, выполняемое в расписании `GeraApp`.
pub trait AppExtension: Any + Send + Sync + 'static {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    /// Перед интеграцией физики: применить hot-reload и выполнить скрипты.
    fn before_physics(&mut self, ctx: &mut dyn SimulationAccess);
    /// После физики: обработать контакты завершившегося тика.
    fn after_physics(&mut self, ctx: &mut dyn SimulationAccess, contacts: &[ContactRecord]);
    /// Использовать XPBD-солвер вместо простой кинематической интеграции.
    fn xpbd(&self) -> bool;
    fn checkpoint(&self) -> ExtensionCheckpoint;
    fn restore(&mut self, checkpoint: &ExtensionCheckpoint) -> Result<(), GeraError>;

    /// Сохранить журнал внешних изменений текущей линии времени перед пересимуляцией.
    fn timeline(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        None
    }
    /// Перенести изменения, поставленные в очередь после восстанавливаемой точки.
    /// Изменения ассетов, назначенные на указанный тик, для передачи по сети.
    fn changes_for_tick(&self, _tick: u64) -> Result<Vec<serde_json::Value>, GeraError> {
        Ok(Vec::new())
    }
    fn apply_changes(
        &mut self,
        _tick: u64,
        _changes: &[serde_json::Value],
    ) -> Result<(), GeraError> {
        Err(GeraError::Unified(
            "расширение не поддерживает сетевые изменения ассетов".to_owned(),
        ))
    }
    /// Закодировать состояние расширения для бинарной контрольной точки GCP1.
    fn encode_checkpoint(&self, _checkpoint: &ExtensionCheckpoint) -> Result<Vec<u8>, GeraError> {
        Err(GeraError::Unified(
            "расширение не поддерживает бинарные контрольные точки".to_owned(),
        ))
    }
    /// Декодировать состояние расширения из GCP1.
    fn decode_checkpoint(&self, _bytes: &[u8]) -> Result<ExtensionCheckpoint, GeraError> {
        Err(GeraError::Unified(
            "расширение не поддерживает бинарные контрольные точки".to_owned(),
        ))
    }
    fn carry_timeline(
        &mut self,
        _later: Arc<dyn Any + Send + Sync>,
        _current_tick: u64,
    ) -> Result<(), GeraError> {
        Ok(())
    }
}

/// Детерминированный FNV-1a для контрольных точек.
#[derive(Debug, Clone, Copy)]
pub struct StateHasher(pub u64);

impl Default for StateHasher {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl StateHasher {
    pub fn bytes(&mut self, data: &[u8]) {
        for b in (data.len() as u64).to_le_bytes().iter().chain(data.iter()) {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    pub fn json<T: serde::Serialize + ?Sized>(&mut self, value: &T) {
        match serde_json::to_vec(value) {
            Ok(v) => self.bytes(&v),
            Err(_) => self.bytes(b"<serialization-error>"),
        }
    }
}

/// Удалить служебные поля, которые существуют только внутри контрольной точки.
pub const ANGULAR_VELOCITY_COMPONENT: &str = "$physics.angular_velocity";
