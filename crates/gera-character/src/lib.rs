//! `gera-character` — детерминированный игровой персонаж для единого рантайма Gera (Этап 15).
//!
//! - Кинематический контроллер-капсула `gera_physics::step_character` (скольжение,
//!   уклоны, ступени, прилипание к земле, прыжок) против статических сущностей сцены.
//! - Анимационный граф `gera_anim::AnimGraph` (idle ↔ locomotion-blend ↔ jump ↔ ragdoll).
//! - XPBD-ragdoll `gera_physics::Ragdoll`, инициализируемый из текущей позы скелета.
//! - Расширение `AppExtension`: состояние входит в `WorldCheckpoint`, бинарную точку
//!   `GCP1`, хэш единого состояния и сетевой rollback GRB1.

pub mod runtime;
pub mod scenario;

pub use runtime::{
    CharacterRuntime, CharacterRuntimeConfig, CharacterRuntimeState, CharacterSlot, CharacterSpec,
    decode_state, encode_state,
};
pub use scenario::{
    CharacterRunReport, CharacterScenario, LevelBox, ScenarioInput, create_app, demo_scenario,
    run_scenario, scenario_inputs,
};
