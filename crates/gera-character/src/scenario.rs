//! Демонстрационный сценарий персонажа: уровень, ввод, двойной прогон, реплей, точки GCP1.

use gera_core::replay::{ReplayRecorder, decode_replay, encode_replay, verify_replay};
use gera_core::{Aabb3d, EntitySpawn, GeraApp, GeraConfig, GeraError, InputEvent, Transform3d};
use gera_schema::{AudioSpec, MechanicSpec};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::runtime::{CharacterRuntime, CharacterRuntimeConfig, CharacterSpec};

/// Статический блок уровня (пол, ступень, стена).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LevelBox {
    pub name: String,
    pub center: [f32; 3],
    pub half_extents: [f32; 3],
    /// Динамическое тело (персонаж может его толкать, Этап 16).
    #[serde(default)]
    pub dynamic: bool,
    /// Масса динамического тела, кг (по умолчанию — объём × 200 кг/м³).
    #[serde(default)]
    pub mass: Option<f32>,
}

/// Событие ввода сценария (`axis` = [x, z] для `*.move`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScenarioInput {
    pub tick: u64,
    pub action: String,
    #[serde(default = "yes")]
    pub pressed: bool,
    #[serde(default)]
    pub axis: Option<[f32; 2]>,
}

fn yes() -> bool {
    true
}

/// Сценарий `gera character` (JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CharacterScenario {
    #[serde(default)]
    pub seed: u64,
    #[serde(default = "hz")]
    pub fixed_hz: u16,
    pub ticks: u64,
    pub level: Vec<LevelBox>,
    /// Персонажи: имя сущности → начальная позиция центра капсулы.
    pub spawns: Vec<(String, [f32; 3])>,
    #[serde(default)]
    pub runtime: CharacterRuntimeConfig,
    #[serde(default)]
    pub inputs: Vec<ScenarioInput>,
    /// Звук (полное состояние аудио входит в GCP1).
    #[serde(default)]
    pub audio: Option<AudioSpec>,
    #[serde(default)]
    pub mechanics: Vec<MechanicSpec>,
}

fn hz() -> u16 {
    60
}

/// Встроенный демонстрационный сценарий: ходьба через ступень, прыжок, поворот, ragdoll.
pub fn demo_scenario() -> CharacterScenario {
    let b = |name: &str, center: [f32; 3], half: [f32; 3]| LevelBox {
        name: name.to_owned(),
        center,
        half_extents: half,
        dynamic: false,
        mass: None,
    };
    let i = |tick: u64, action: &str, pressed: bool, axis: Option<[f32; 2]>| ScenarioInput {
        tick,
        action: action.to_owned(),
        pressed,
        axis,
    };
    let audio: Option<AudioSpec> = serde_json::from_value(serde_json::json!({
        "sfx": [
            { "name": "jump", "layers": [ { "generator": "triangle", "frequency": 330.0, "duration": 0.35 } ] },
            { "name": "fall", "layers": [ { "generator": "saw", "frequency": 110.0, "duration": 0.6 } ] }
        ]
    }))
    .ok();
    let mechanics: Vec<MechanicSpec> = serde_json::from_value(serde_json::json!([
        { "name": "jump_sfx", "trigger": { "kind": "on_input", "action": "hero.jump" },
          "actions": [ { "kind": "play_sfx", "sfx": "jump" } ] },
        { "name": "ragdoll_sfx", "trigger": { "kind": "on_input", "action": "hero.ragdoll" },
          "actions": [ { "kind": "play_sfx", "sfx": "fall", "once": true } ] }
    ]))
    .unwrap_or_default();
    let mut runtime = CharacterRuntimeConfig::default();
    runtime.characters.push(CharacterSpec {
        entity: "npc".to_owned(),
        input_prefix: "npc".to_owned(),
    });
    CharacterScenario {
        seed: 15,
        fixed_hz: 60,
        ticks: 420,
        level: vec![
            b("floor", [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]),
            b("step", [0.0, 0.15, -3.0], [2.0, 0.15, 0.5]),
            b("ramp_block", [3.0, 0.3, -6.0], [1.0, 0.3, 1.0]),
            b("wall", [0.0, 1.0, -9.0], [4.0, 1.0, 0.5]),
            LevelBox {
                name: "crate".to_owned(),
                center: [2.4, 0.3, 2.0],
                half_extents: [0.3, 0.3, 0.3],
                dynamic: true,
                mass: Some(12.0),
            },
        ],
        spawns: vec![
            ("hero".to_owned(), [0.0, 0.9, 0.0]),
            ("npc".to_owned(), [4.0, 0.9, 2.0]),
        ],
        runtime,
        inputs: vec![
            i(10, "hero.move", true, Some([0.0, -1.0])),
            i(30, "npc.move", true, Some([-0.5, 0.0])),
            i(70, "npc.move", false, None),
            i(110, "hero.jump", true, None),
            i(112, "hero.jump", false, None),
            i(150, "hero.move", true, Some([1.0, -0.2])),
            i(230, "hero.move", false, None),
            i(260, "hero.move", true, Some([-0.4, 0.0])),
            i(300, "hero.ragdoll", true, None),
        ],
        audio,
        mechanics,
    }
}

/// Собрать приложение сценария с подключённым `CharacterRuntime`.
pub fn create_app(s: &CharacterScenario) -> Result<GeraApp, GeraError> {
    let mut app = GeraApp::headless(GeraConfig {
        fixed_hz: s.fixed_hz,
        seed: s.seed,
        ..GeraConfig::default()
    })?;
    for b in &s.level {
        let mut components = std::collections::BTreeMap::new();
        if let Some(m) = b.mass {
            components.insert("mass".to_owned(), serde_json::json!(m));
        }
        app.spawn_entity(EntitySpawn {
            name: b.name.clone(),
            tags: vec![if b.dynamic { "prop" } else { "level" }.to_owned()],
            dynamic: b.dynamic,
            // Простой реквизит: без гравитации (опору даёт пол), движется только от толчков.
            gravity_scale: if b.dynamic { 0.0 } else { 1.0 },
            components,
            transform: Transform3d {
                position: b.center,
                ..Transform3d::default()
            },
            local_aabb: Aabb3d {
                min: b.half_extents.map(|v| -v),
                max: b.half_extents,
            },
            ..EntitySpawn::new(String::new())
        })?;
    }
    let c = &s.runtime.controller;
    let h = [c.radius, c.half_height + c.radius, c.radius];
    for (name, pos) in &s.spawns {
        app.spawn_entity(EntitySpawn {
            name: name.clone(),
            tags: vec!["character".to_owned()],
            transform: Transform3d {
                position: *pos,
                ..Transform3d::default()
            },
            local_aabb: Aabb3d {
                min: h.map(|v| -v),
                max: h,
            },
            ..EntitySpawn::new(String::new())
        })?;
    }
    if s.audio.is_some() {
        app.configure_audio(s.audio.as_ref());
    }
    for m in &s.mechanics {
        app.register_mechanic(m.clone());
    }
    CharacterRuntime::attach(&mut app, s.runtime.clone())?;
    Ok(app)
}

/// Ввод сценария для тика `tick`.
pub fn scenario_inputs(s: &CharacterScenario, tick: u64) -> Vec<InputEvent> {
    s.inputs
        .iter()
        .filter(|i| i.tick == tick)
        .map(|i| InputEvent {
            tick,
            action: i.action.clone(),
            pressed: i.pressed,
            axis: i.axis,
            client_id: None,
        })
        .collect()
}

/// Отчёт прогона сценария (`gera character`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CharacterRunReport {
    pub ticks: u64,
    pub characters: usize,
    /// Итоговый хэш единого состояния (FNV-64, hex).
    pub final_hash: String,
    /// SHA-256 итоговой бинарной контрольной точки GCP1.
    pub state_sha256: String,
    /// SHA-256 цепочки хэшей всех тиков.
    pub hash_chain_sha256: String,
    pub jumps: u32,
    pub landings: u32,
    pub ragdoll_ticks: u32,
    pub anim_transitions: u64,
    pub anim_states_visited: Vec<String>,
    pub final_anim_state: String,
    pub final_position: [f32; 3],
    pub pose_hash: String,
    pub events: usize,
    pub audio_events: usize,
    pub checkpoint_bytes: usize,
    pub checkpoint_has_audio: bool,
    pub replay_bytes: usize,
    pub replay_matched: bool,
    /// Возобновление из бинарной точки середины прогона дало тот же итоговый хэш.
    pub mid_resume_matched: bool,
    pub mid_checkpoint_tick: u64,
    /// IK ног, обратная запись позы ragdoll и толкание тел (Этап 16).
    #[serde(default)]
    pub phase16: crate::runtime::Phase16Stats,
}

/// Артефакты прогона: итоговая точка GCP1 и реплей GRP1.
#[derive(Debug, Clone, Default)]
pub struct CharacterArtifacts {
    pub checkpoint: Vec<u8>,
    pub replay: Vec<u8>,
}

/// Прогнать сценарий: запись реплея, проверка реплея в новом приложении и
/// возобновление из бинарной точки середины прогона.
pub fn run_scenario(s: &CharacterScenario) -> Result<(CharacterRunReport, CharacterArtifacts), GeraError> {
    let mut app = create_app(s)?;
    let mut rec = ReplayRecorder::start(&app)?;
    let mid_tick = s.ticks / 2;
    let mut mid = Vec::new();
    let mut chain = Vec::with_capacity(s.ticks as usize * 8);
    let mut visited: Vec<String> = Vec::new();
    for _ in 0..s.ticks {
        let tick = app.clock().tick;
        if tick == mid_tick {
            mid = app.save_binary_checkpoint()?;
        }
        rec.step(&mut app, &scenario_inputs(s, tick));
        chain.extend_from_slice(&app.unified_state_hash().to_le_bytes());
        if let Some(rt) = CharacterRuntime::get(&app) {
            for i in 0..rt.state().slots.len() {
                let n = rt.anim_state_name(i).to_owned();
                if !visited.contains(&n) {
                    visited.push(n);
                }
            }
        }
    }
    let replay = rec.finish();
    let replay_bytes = encode_replay(&replay);
    let final_hash = app.unified_state_hash();
    let checkpoint = app.save_binary_checkpoint()?;
    let decoded = app.decode_binary_checkpoint(&checkpoint)?;

    let mut rep = CharacterRunReport {
        ticks: s.ticks,
        final_hash: format!("{final_hash:016x}"),
        state_sha256: gera_assets::format::sha256_hex(&checkpoint),
        hash_chain_sha256: gera_assets::format::sha256_hex(&chain),
        events: app.emitted_events().len(),
        checkpoint_bytes: checkpoint.len(),
        checkpoint_has_audio: decoded.audio.is_some(),
        replay_bytes: replay_bytes.len(),
        mid_checkpoint_tick: mid_tick,
        ..CharacterRunReport::default()
    };
    rep.audio_events = app
        .emitted_events()
        .iter()
        .filter(|e| e.name.contains("sfx") || e.name.contains("audio"))
        .count();
    if let Some(rt) = CharacterRuntime::get(&app) {
        let st = rt.state();
        rep.phase16 = rt.stats;
        rep.characters = st.slots.len();
        for sl in &st.slots {
            rep.jumps += sl.jumps;
            rep.landings += sl.landings;
            rep.ragdoll_ticks += sl.ragdoll_ticks;
            rep.anim_transitions += sl.anim.transitions_taken;
        }
        if let Some(h) = st.slots.first() {
            rep.final_position = h.controller.position;
            rep.pose_hash = format!("{:016x}", h.pose_hash);
            rep.final_anim_state = rt.anim_state_name(0).to_owned();
        }
    }
    rep.anim_states_visited = visited;

    // Реплей: новое приложение, декодирование GRP1 и сверка каждого тика.
    let mut fresh = create_app(s)?;
    let back = decode_replay(&replay_bytes)?;
    let vr = verify_replay(&mut fresh, &back)?;
    rep.replay_matched = vr.matched && vr.final_hash == rep.final_hash;

    // Возобновление из середины.
    if !mid.is_empty() {
        let mut resumed = create_app(s)?;
        resumed.restore_binary_checkpoint(&mid)?;
        for f in back.frames.iter().filter(|f| f.tick >= mid_tick) {
            for i in &f.inputs {
                resumed.inject_input(i.clone());
            }
            resumed.step_tick();
        }
        rep.mid_resume_matched = resumed.unified_state_hash() == final_hash;
    }
    Ok((
        rep,
        CharacterArtifacts {
            checkpoint,
            replay: replay_bytes,
        },
    ))
}
