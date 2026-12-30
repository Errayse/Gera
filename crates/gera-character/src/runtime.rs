//! Расширение `CharacterRuntime` для `GeraApp`.

use std::any::Any;
use std::collections::BTreeMap;

use gera_anim::{
    AnimClip, AnimGraph, AnimGraphSpec, AnimGraphState, Skeleton, compute_model_poses,
    default_character_graph, pose_hash, procedural_humanoid, procedural_walk_clip,
    procedural_wave_clip,
};
use gera_core::binary::{BinReader, BinWriter, fnv64};
use gera_core::unified::{AppExtension, ExtensionCheckpoint, ExtensionState, SimulationAccess};
use gera_core::{ContactRecord, EmittedEvent, EntityCheckpoint, GeraApp, GeraError};
use gera_math::{Quat, Vec3};
use gera_physics::{
    BodyDesc, BodyType, CharacterConfig, CharacterInput, CharacterState, ColliderShape, Joint,
    JointKind, PhysicsWorld, Ragdoll, RagdollConfig, step_character,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

fn err(s: impl Into<String>) -> GeraError {
    GeraError::Unified(format!("персонаж: {}", s.into()))
}

/// Персонаж: сущность сцены и префикс действий ввода (`{prefix}.move` с осью, `.jump`, `.ragdoll`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CharacterSpec {
    pub entity: String,
    pub input_prefix: String,
}

/// Конфигурация расширения (JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterRuntimeConfig {
    /// Параметры капсулы: radius, half_height, max_slope_deg, step_height, snap_distance,
    /// move_speed, jump_speed, air_control, gravity, max_iterations.
    #[schemars(with = "serde_json::Value")]
    pub controller: CharacterConfig,
    /// Параметры ragdoll: substeps, gravity, friction, damping.
    #[schemars(with = "serde_json::Value")]
    pub ragdoll: RagdollConfig,
    /// Анимационный граф; по умолчанию `default_character_graph()`.
    pub graph: Option<AnimGraphSpec>,
    pub characters: Vec<CharacterSpec>,
}

impl Default for CharacterRuntimeConfig {
    fn default() -> Self {
        Self {
            controller: CharacterConfig::default(),
            ragdoll: RagdollConfig::default(),
            graph: None,
            characters: vec![CharacterSpec {
                entity: "hero".to_owned(),
                input_prefix: "hero".to_owned(),
            }],
        }
    }
}

/// Состояние одного персонажа.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CharacterSlot {
    pub entity: u64,
    pub name: String,
    pub prefix: String,
    pub controller: CharacterState,
    pub anim: AnimGraphState,
    pub ragdoll: Option<Ragdoll>,
    pub pose_hash: u64,
    pub jumps: u32,
    pub landings: u32,
    pub ragdoll_ticks: u32,
}

/// Полное состояние расширения (входит в контрольные точки).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CharacterRuntimeState {
    pub slots: Vec<CharacterSlot>,
    pub ticks: u64,
}

impl ExtensionState for CharacterRuntimeState {
    fn checksum(&self) -> u64 {
        fnv64(&encode_state(self))
    }
}

const STATE_MAGIC: &[u8; 4] = b"GCH1";

fn put_anim(w: &mut BinWriter, a: &AnimGraphState) {
    w.uv(u64::from(a.current));
    match a.previous {
        Some(p) => {
            w.u8(1);
            w.uv(u64::from(p));
        }
        None => w.u8(0),
    }
    w.uv(u64::from(a.fade_tick));
    w.uv(u64::from(a.fade_len));
    w.uv(a.time_milli);
    w.uv(a.previous_time_milli);
    w.uv(a.params.len() as u64);
    for p in &a.params {
        w.f32(*p);
    }
    w.uv(a.transitions_taken);
}

fn get_anim(r: &mut BinReader<'_>) -> Result<AnimGraphState, GeraError> {
    let u32v = |v: u64| u32::try_from(v).map_err(|_| err("значение вне u32"));
    let current = u32v(r.uv()?)?;
    let previous = match r.u8()? {
        0 => None,
        1 => Some(u32v(r.uv()?)?),
        _ => return Err(err("некорректный флаг")),
    };
    let fade_tick = u32v(r.uv()?)?;
    let fade_len = u32v(r.uv()?)?;
    let time_milli = r.uv()?;
    let previous_time_milli = r.uv()?;
    let n = r.len(4)?;
    let mut params = Vec::with_capacity(n);
    for _ in 0..n {
        params.push(r.f32()?);
    }
    Ok(AnimGraphState {
        current,
        previous,
        fade_tick,
        fade_len,
        time_milli,
        previous_time_milli,
        params,
        transitions_taken: r.uv()?,
    })
}

fn put_ragdoll(w: &mut BinWriter, g: &Ragdoll) {
    w.uv(g.positions.len() as u64);
    for i in 0..g.positions.len() {
        w.f32s(&g.positions[i]);
        w.f32s(&g.velocities[i]);
        w.f32(g.radii[i]);
        w.f32(g.inv_masses[i]);
    }
    w.uv(g.joints.len() as u64);
    for j in &g.joints {
        w.uv(j.a as u64);
        w.uv(j.b as u64);
        w.f32(j.compliance);
        match j.kind {
            JointKind::BallSocket { rest } => {
                w.u8(0);
                w.f32(rest);
            }
            JointKind::DistanceRange { min, max } => {
                w.u8(1);
                w.f32(min);
                w.f32(max);
            }
        }
    }
}

fn get_ragdoll(r: &mut BinReader<'_>) -> Result<Ragdoll, GeraError> {
    let n = r.len(32)?;
    let mut g = Ragdoll {
        positions: Vec::with_capacity(n),
        velocities: Vec::with_capacity(n),
        radii: Vec::with_capacity(n),
        inv_masses: Vec::with_capacity(n),
        joints: Vec::new(),
    };
    for _ in 0..n {
        g.positions.push(r.f32s()?);
        g.velocities.push(r.f32s()?);
        g.radii.push(r.f32()?);
        g.inv_masses.push(r.f32()?);
    }
    let nj = r.len(7)?;
    for _ in 0..nj {
        let a = r.uv()? as usize;
        let b = r.uv()? as usize;
        if a >= n || b >= n {
            return Err(err("индекс сустава ragdoll вне диапазона"));
        }
        let compliance = r.f32()?;
        let kind = match r.u8()? {
            0 => JointKind::BallSocket { rest: r.f32()? },
            1 => JointKind::DistanceRange {
                min: r.f32()?,
                max: r.f32()?,
            },
            _ => return Err(err("неизвестный тип соединения")),
        };
        g.joints.push(Joint {
            a,
            b,
            kind,
            compliance,
        });
    }
    Ok(g)
}

/// Бинарное состояние персонажей `GCH1`.
pub fn encode_state(s: &CharacterRuntimeState) -> Vec<u8> {
    let mut w = BinWriter::default();
    w.0.extend_from_slice(STATE_MAGIC);
    w.uv(s.ticks);
    w.uv(s.slots.len() as u64);
    for c in &s.slots {
        w.uv(c.entity);
        w.str(&c.name);
        w.str(&c.prefix);
        let k = &c.controller;
        w.f32s(&k.position);
        w.f32s(&k.velocity);
        w.bool(k.grounded);
        w.f32s(&k.ground_normal);
        w.uv(u64::from(k.air_ticks));
        put_anim(&mut w, &c.anim);
        match &c.ragdoll {
            Some(g) => {
                w.u8(1);
                put_ragdoll(&mut w, g);
            }
            None => w.u8(0),
        }
        w.u64(c.pose_hash);
        w.uv(u64::from(c.jumps));
        w.uv(u64::from(c.landings));
        w.uv(u64::from(c.ragdoll_ticks));
    }
    w.0
}

pub fn decode_state(bytes: &[u8]) -> Result<CharacterRuntimeState, GeraError> {
    if bytes.len() < 4 || &bytes[..4] != STATE_MAGIC {
        return Err(err("неверная сигнатура GCH1"));
    }
    let mut r = BinReader::new(&bytes[4..]);
    let ticks = r.uv()?;
    let n = r.len(40)?;
    let u32v = |v: u64| u32::try_from(v).map_err(|_| err("значение вне u32"));
    let mut slots = Vec::with_capacity(n);
    for _ in 0..n {
        let entity = r.uv()?;
        let name = r.str()?;
        let prefix = r.str()?;
        let controller = CharacterState {
            position: r.f32s()?,
            velocity: r.f32s()?,
            grounded: r.bool()?,
            ground_normal: r.f32s()?,
            air_ticks: u32v(r.uv()?)?,
        };
        let anim = get_anim(&mut r)?;
        let ragdoll = match r.u8()? {
            0 => None,
            1 => Some(get_ragdoll(&mut r)?),
            _ => return Err(err("некорректный флаг ragdoll")),
        };
        slots.push(CharacterSlot {
            entity,
            name,
            prefix,
            controller,
            anim,
            ragdoll,
            pose_hash: r.u64()?,
            jumps: u32v(r.uv()?)?,
            landings: u32v(r.uv()?)?,
            ragdoll_ticks: u32v(r.uv()?)?,
        });
    }
    if r.remaining() != 0 {
        return Err(err("лишние байты состояния"));
    }
    Ok(CharacterRuntimeState { slots, ticks })
}

/// Расширение единого рантайма.
pub struct CharacterRuntime {
    config: CharacterRuntimeConfig,
    graph: AnimGraph,
    skeleton: Skeleton,
    clips: Vec<AnimClip>,
    state: CharacterRuntimeState,
    static_cache: Option<(u64, PhysicsWorld)>,
}

fn static_world(entities: &[EntityCheckpoint], skip: &[u64]) -> (u64, PhysicsWorld) {
    let mut w = PhysicsWorld::default();
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for e in entities {
        if e.dynamic || skip.contains(&e.id.0) {
            continue;
        }
        let s = Vec3::from_array(e.transform.scale).abs();
        let min = Vec3::from_array(e.local_aabb.min) * s;
        let max = Vec3::from_array(e.local_aabb.max) * s;
        let center = Vec3::from_array(e.transform.position) + (min + max) * 0.5;
        let half = ((max - min) * 0.5).max(Vec3::splat(1e-4));
        for v in center.to_array().iter().chain(half.to_array().iter()) {
            for b in v.to_bits().to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        w.add_body(BodyDesc {
            position: center,
            rotation: Quat::IDENTITY,
            shape: ColliderShape::Aabb { half_extents: half },
            body_type: BodyType::Static,
            mass: 0.0,
            user_id: e.id.0,
            ..BodyDesc::default()
        });
    }
    w.update_world_aabbs(&gera_jobs::JobPool::new(gera_jobs::JobMode::DeterministicSingleThread));
    (h, w)
}

impl CharacterRuntime {
    pub fn new(config: CharacterRuntimeConfig) -> Result<Self, GeraError> {
        config.controller.validate().map_err(err)?;
        let skeleton = procedural_humanoid();
        let clips = vec![procedural_walk_clip(&skeleton), procedural_wave_clip(&skeleton)];
        let spec = config.graph.clone().unwrap_or_else(default_character_graph);
        let graph = AnimGraph::compile(&spec, &clips).map_err(|e| err(e.to_string()))?;
        Ok(Self {
            config,
            graph,
            skeleton,
            clips,
            state: CharacterRuntimeState::default(),
            static_cache: None,
        })
    }

    /// Подключить к приложению: персонажи берут начальные позиции своих сущностей.
    pub fn attach(app: &mut GeraApp, config: CharacterRuntimeConfig) -> Result<(), GeraError> {
        let mut rt = Self::new(config)?;
        let entities = app.entity_states();
        for c in &rt.config.characters {
            let e = entities
                .iter()
                .find(|e| e.name == c.entity)
                .ok_or_else(|| err(format!("нет сущности '{}'", c.entity)))?;
            if e.dynamic {
                return Err(err(format!("сущность '{}' должна быть кинематической", c.entity)));
            }
            rt.state.slots.push(CharacterSlot {
                entity: e.id.0,
                name: e.name.clone(),
                prefix: c.input_prefix.clone(),
                controller: CharacterState::at(e.transform.position),
                anim: rt.graph.initial_state(),
                ragdoll: None,
                pose_hash: 0,
                jumps: 0,
                landings: 0,
                ragdoll_ticks: 0,
            });
        }
        app.attach_extension(Box::new(rt))
    }

    pub fn get(app: &GeraApp) -> Option<&Self> {
        app.extension::<Self>()
    }

    pub fn state(&self) -> &CharacterRuntimeState {
        &self.state
    }

    pub fn graph(&self) -> &AnimGraph {
        &self.graph
    }

    /// Имя текущего состояния анимационного графа персонажа.
    pub fn anim_state_name(&self, slot: usize) -> &str {
        self.state
            .slots
            .get(slot)
            .map_or("", |s| self.graph.state_name(&s.anim))
    }

    fn ragdoll_from_pose(&self, slot: &CharacterSlot) -> Option<Ragdoll> {
        let pose = self.graph.evaluate(&self.skeleton, &self.clips, &slot.anim, 60).ok()?;
        let models = compute_model_poses(&self.skeleton, &pose).ok()?;
        let cfg = &self.config.controller;
        let base = Vec3::from_array(slot.controller.position) - Vec3::new(0.0, cfg.half_height + cfg.radius, 0.0);
        let points: Vec<[f32; 3]> = models.iter().map(|m| (base + m.w_axis.truncate()).to_array()).collect();
        let parents: Vec<Option<usize>> = self
            .skeleton
            .parents
            .iter()
            .map(|&p| usize::try_from(p).ok())
            .collect();
        let mut g = Ragdoll::from_skeleton(&points, &parents, 0.06).ok()?;
        g.add_velocity(slot.controller.velocity);
        Some(g)
    }
}

impl AppExtension for CharacterRuntime {
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn before_physics(&mut self, ctx: &mut dyn SimulationAccess) {
        let clock = ctx.clock();
        let dt = clock.dt_secs;
        let tick = clock.tick;
        let entities = ctx.entities();
        let skip: Vec<u64> = self.state.slots.iter().map(|s| s.entity).collect();
        let (hash, world) = static_world(&entities, &skip);
        if self.static_cache.as_ref().is_none_or(|(h, _)| *h != hash) {
            self.static_cache = Some((hash, world));
        }
        let Some((_, world)) = &self.static_cache else {
            return;
        };
        let inputs = ctx.active_inputs();
        let by_id: BTreeMap<u64, &EntityCheckpoint> = entities.iter().map(|e| (e.id.0, e)).collect();
        let mut events = Vec::new();
        let mut updates = Vec::new();
        for i in 0..self.state.slots.len() {
            let mut slot = self.state.slots[i].clone();
            let action = |s: &str| format!("{}.{s}", slot.prefix);
            let axis = inputs
                .get(&action("move"))
                .and_then(|e| e.axis)
                .unwrap_or([0.0, 0.0]);
            let input = CharacterInput {
                move_xz: axis,
                jump: inputs.contains_key(&action("jump")),
            };
            let want_ragdoll = inputs.contains_key(&action("ragdoll"));
            if slot.ragdoll.is_none() {
                let rep = step_character(world, &self.config.controller, &mut slot.controller, &input, dt);
                if rep.jumped {
                    slot.jumps += 1;
                    events.push(("character.jumped".to_owned(), slot.name.clone()));
                }
                if rep.landed {
                    slot.landings += 1;
                    events.push(("character.landed".to_owned(), slot.name.clone()));
                }
                if want_ragdoll {
                    slot.ragdoll = self.ragdoll_from_pose(&slot);
                    events.push(("character.ragdoll".to_owned(), slot.name.clone()));
                }
            } else if let Some(g) = slot.ragdoll.as_mut() {
                g.step(world, &self.config.ragdoll, dt);
                slot.ragdoll_ticks += 1;
                let root = g.positions[0];
                let cfg = &self.config.controller;
                slot.controller.position = [root[0], root[1] + cfg.half_height + cfg.radius * 0.5, root[2]];
                slot.controller.velocity = g.velocities[0];
                slot.controller.grounded = false;
            }
            let v = slot.controller.velocity;
            let speed = (v[0] * v[0] + v[2] * v[2]).sqrt();
            self.graph.set_param(&mut slot.anim, "speed", speed);
            self.graph.set_param(&mut slot.anim, "grounded", if slot.controller.grounded { 1.0 } else { 0.0 });
            self.graph.set_param(&mut slot.anim, "ragdoll", if slot.ragdoll.is_some() { 1.0 } else { 0.0 });
            if self.graph.step(&mut slot.anim).is_ok() {
                slot.pose_hash = match &slot.ragdoll {
                    Some(g) => g.state_hash(),
                    None => self
                        .graph
                        .evaluate(&self.skeleton, &self.clips, &slot.anim, clock.fixed_hz)
                        .ok()
                        .and_then(|p| u64::from_str_radix(&pose_hash(&p), 16).ok())
                        .unwrap_or(0),
                };
            }
            if let Some(e) = by_id.get(&slot.entity) {
                let mut e = (*e).clone();
                e.transform.position = slot.controller.position;
                e.velocity = None;
                updates.push(e);
            }
            self.state.slots[i] = slot;
        }
        for e in updates {
            let _ = ctx.update_entity(e);
        }
        for (name, who) in events {
            ctx.emit(EmittedEvent {
                tick,
                name,
                payload: Some(serde_json::json!({ "entity": who })),
            });
        }
        self.state.ticks += 1;
    }

    fn after_physics(&mut self, _ctx: &mut dyn SimulationAccess, _contacts: &[ContactRecord]) {}

    fn xpbd(&self) -> bool {
        false
    }

    fn checkpoint(&self) -> ExtensionCheckpoint {
        ExtensionCheckpoint::new(self.state.clone(), false)
    }

    fn restore(&mut self, checkpoint: &ExtensionCheckpoint) -> Result<(), GeraError> {
        let s = checkpoint
            .get::<CharacterRuntimeState>()
            .ok_or_else(|| err("контрольная точка другого расширения"))?;
        self.state = s.clone();
        Ok(())
    }

    fn encode_checkpoint(&self, checkpoint: &ExtensionCheckpoint) -> Result<Vec<u8>, GeraError> {
        let s = checkpoint
            .get::<CharacterRuntimeState>()
            .ok_or_else(|| err("контрольная точка другого расширения"))?;
        Ok(encode_state(s))
    }

    fn decode_checkpoint(&self, bytes: &[u8]) -> Result<ExtensionCheckpoint, GeraError> {
        Ok(ExtensionCheckpoint::new(decode_state(bytes)?, false))
    }
}
