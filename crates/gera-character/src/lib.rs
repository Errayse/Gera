//! `gera-character` — детерминированный игровой персонаж для единого рантайма Gera (Этап 15).
//!
//! - Кинематический контроллер-капсула `gera_physics::step_character` (скольжение,
//!   уклоны, ступени, прилипание к земле, прыжок) против статических сущностей сцены.
//! - Анимационный граф `gera_anim::AnimGraph` (idle ↔ locomotion-blend ↔ jump ↔ ragdoll).
//! - Ragdoll на твёрдых телах XPBD со swing/twist-лимитами (`gera_physics::RigidRagdoll`, Этап 16),
//!   инициализируемый из позы скелета, с обратной записью позы; IK ног; толкание динамических тел.
//! - Расширение `AppExtension`: состояние входит в `WorldCheckpoint`, бинарную точку
//!   `GCP1`, хэш единого состояния и сетевой rollback GRB1.

pub mod runtime;
pub mod scenario;

pub use runtime::{
    CharacterRuntime, CharacterRuntimeConfig, CharacterRuntimeState, CharacterSlot, CharacterSpec,
    Phase16Stats,
    decode_state, encode_state,
};
pub use scenario::{
    CharacterRunReport, CharacterScenario, LevelBox, ScenarioInput, create_app, demo_scenario,
    run_scenario, scenario_inputs,
};
