//! Расширение `CharacterRuntime` для `GeraApp`.

use std::any::Any;
use std::collections::BTreeMap;

use gera_anim::{
    AnimClip, AnimGraph, AnimGraphSpec, AnimGraphState, Skeleton, compute_model_poses,
    LocalPose, TwoBoneChain, default_character_graph, humanoid_leg_chains, pose_hash,
    procedural_humanoid, procedural_walk_clip, procedural_wave_clip, solve_two_bone_ik,
};
use gera_core::binary::{BinReader, BinWriter, fnv64};
use gera_core::unified::{AppExtension, ExtensionCheckpoint, ExtensionState, SimulationAccess};
use gera_core::{ContactRecord, EmittedEvent, EntityCheckpoint, GeraApp, GeraError};
use gera_math::{Quat, Vec3};
use gera_physics::{
    BodyDesc, BodyType, CharacterConfig, CharacterInput, CharacterState, ColliderShape,
    DynamicProxy, PhysicsWorld, RagdollBone, RagdollConfig, RigidRagdoll, SwingTwistJoint,
    push_dynamic_bodies, step_character,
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
    /// IK ног по лучу вниз на статическую геометрию (Этап 16).
    pub foot_ik: bool,
    /// Масса персонажа для толкания динамических тел, кг (0 — не толкать).
    pub push_mass: f32,
}

impl Default for CharacterRuntimeConfig {
    fn default() -> Self {
        Self {
            controller: CharacterConfig::default(),
            ragdoll: RagdollConfig::default(),
            foot_ik: true,
            push_mass: 80.0,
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
    pub ragdoll: Option<RigidRagdoll>,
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

fn put_ragdoll(w: &mut BinWriter, g: &RigidRagdoll) {
    w.uv(g.bones.len() as u64);
    for b in &g.bones {
        w.f32s(&b.position);
        w.f32s(&b.rotation);
        w.f32s(&b.velocity);
        w.f32s(&b.angular_velocity);
        w.f32(b.inv_mass);
        w.f32(b.inv_inertia);
        w.f32(b.radius);
    }
    w.uv(g.joints.len() as u64);
    for j in &g.joints {
        w.uv(j.parent as u64);
        w.uv(j.child as u64);
        w.f32s(&j.anchor);
        w.f32s(&j.axis_parent);
        w.f32s(&j.axis_child);
        w.f32s(&j.ref_parent);
        w.f32s(&j.ref_child);
        w.f32(j.swing);
        w.f32(j.twist);
    }
}

fn get_ragdoll(r: &mut BinReader<'_>) -> Result<RigidRagdoll, GeraError> {
    let n = r.len(68)?;
    let mut g = RigidRagdoll {
        bones: Vec::with_capacity(n),
        joints: Vec::new(),
    };
    for _ in 0..n {
        g.bones.push(RagdollBone {
            position: r.f32s()?,
            rotation: r.f32s()?,
            velocity: r.f32s()?,
            angular_velocity: r.f32s()?,
            inv_mass: r.f32()?,
            inv_inertia: r.f32()?,
            radius: r.f32()?,
        });
    }
    let nj = r.len(70)?;
    for _ in 0..nj {
        let parent = r.uv()? as usize;
        let child = r.uv()? as usize;
        if parent >= n || child >= n {
            return Err(err("индекс сустава ragdoll вне диапазона"));
        }
        g.joints.push(SwingTwistJoint {
            parent,
            child,
            anchor: r.f32s()?,
            axis_parent: r.f32s()?,
            axis_child: r.f32s()?,
            ref_parent: r.f32s()?,
            ref_child: r.f32s()?,
            swing: r.f32()?,
            twist: r.f32()?,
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
    legs: Option<[TwoBoneChain; 2]>,
    parents: Vec<Option<usize>>,
    /// Диагностика Этапа 16 (не входит в контрольные точки).
    pub stats: Phase16Stats,
}

/// Диагностика IK, ragdoll и толкания (накапливается за прогон).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Phase16Stats {
    pub ik_solves: u64,
    /// Максимальная ошибка эффектора IK, м.
    pub ik_max_error: f32,
    /// Максимальная коррекция стопы по высоте, м.
    pub ik_max_offset: f32,
    pub writeback_frames: u64,
    /// Максимальное расхождение FK записанной позы с телами ragdoll, м.
    pub writeback_max_error: f32,
    pub ragdoll_max_swing_excess: f32,
    pub ragdoll_max_twist_excess: f32,
    /// Максимальное расхождение шарниров ragdoll, м.
    pub ragdoll_max_anchor_error: f32,
    pub pushes: u64,
    pub push_impulse: f32,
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
            clips,
            state: CharacterRuntimeState::default(),
            static_cache: None,
            legs: humanoid_leg_chains(&skeleton),
            parents: skeleton.parents.iter().map(|&p| usize::try_from(p).ok()).collect(),
            stats: Phase16Stats::default(),
            skeleton,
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

    fn ragdoll_from_pose(&self, slot: &CharacterSlot) -> Option<RigidRagdoll> {
        let pose = self.graph.evaluate(&self.skeleton, &self.clips, &slot.anim, 60).ok()?;
        let models = compute_model_poses(&self.skeleton, &pose).ok()?;
        let base = self.base(slot);
        let mut pos = Vec::with_capacity(models.len());
        let mut rot = Vec::with_capacity(models.len());
        for m in &models {
            let (_, r, t) = m.to_scale_rotation_translation();
            pos.push((base + t).to_array());
            rot.push(r.normalize().to_array());
        }
        let rc = &self.config.ragdoll;
        let mut g = RigidRagdoll::from_pose(&pos, &rot, &self.parents, 0.06, rc.swing_deg, rc.twist_deg).ok()?;
        g.add_velocity(slot.controller.velocity);
        Some(g)
    }

    fn base(&self, slot: &CharacterSlot) -> Vec3 {
        let cfg = &self.config.controller;
        Vec3::from_array(slot.controller.position) - Vec3::new(0.0, cfg.half_height + cfg.radius, 0.0)
    }

    /// Обратная запись позы: локальные повороты из тел ragdoll, длины костей — из скелета.
    fn pose_from_ragdoll(&mut self, g: &RigidRagdoll) -> LocalPose {
        let mut pose = LocalPose::from_bind_pose(&self.skeleton);
        let lr = g.local_rotations(&self.parents);
        for (i, q) in lr.iter().enumerate() {
            pose.rotations[i] = Quat::from_array(*q);
        }
        // Смещение ребёнка в системе родителя = точка крепления шарнира.
        for j in &g.joints {
            pose.translations[j.child] = Vec3::from_array(j.anchor);
        }
        if let Some(b0) = g.bones.first() {
            // Корень в модельном пространстве = позиция тела корня относительно его же (поза центрирована).
            pose.translations[0] = Vec3::ZERO;
            if let Ok(models) = compute_model_poses(&self.skeleton, &pose) {
                let origin = Vec3::from_array(b0.position);
                let mut e = 0.0_f32;
                for (m, b) in models.iter().zip(&g.bones) {
                    e = e.max((origin + m.w_axis.truncate()).distance(Vec3::from_array(b.position)));
                }
                self.stats.writeback_frames += 1;
                self.stats.writeback_max_error = self.stats.writeback_max_error.max(e);
            }
        }
        let m = g.metrics();
        self.stats.ragdoll_max_swing_excess = self.stats.ragdoll_max_swing_excess.max(m.max_swing_excess);
        self.stats.ragdoll_max_twist_excess = self.stats.ragdoll_max_twist_excess.max(m.max_twist_excess);
        self.stats.ragdoll_max_anchor_error = self.stats.ragdoll_max_anchor_error.max(m.max_anchor_error);
        pose
    }

    /// IK ног: луч вниз из каждой стопы на статическую геометрию.
    fn apply_foot_ik(&mut self, world: &PhysicsWorld, slot: &CharacterSlot, pose: &mut LocalPose) {
        let Some(legs) = self.legs else { return };
        if !self.config.foot_ik || !slot.controller.grounded {
            return;
        }
        let base = self.base(slot);
        for leg in legs {
            let Ok(foot) = gera_anim::chain_end(&self.skeleton, pose, &leg) else { continue };
            let wf = base + foot;
            let Some(hit) = world.raycast(wf + Vec3::new(0.0, 0.5, 0.0), Vec3::new(0.0, -1.0, 0.0), 1.0) else {
                continue;
            };
            let dy = hit.point.y - wf.y;
            if dy.abs() < 1e-4 || dy.abs() > 0.45 {
                continue;
            }
            let target = foot + Vec3::new(0.0, dy, 0.0);
            if let Ok(r) = solve_two_bone_ik(&self.skeleton, pose, &leg, target) {
                self.stats.ik_solves += 1;
                if !r.clamped {
                    self.stats.ik_max_error = self.stats.ik_max_error.max(r.error);
                }
                self.stats.ik_max_offset = self.stats.ik_max_offset.max(dy.abs());
            }
        }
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
        let Some(cache) = self.static_cache.take() else {
            return;
        };
        let world = &cache.1;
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
                if self.config.push_mass > 0.0 {
                    let mut proxies: Vec<DynamicProxy> = entities
                        .iter()
                        .filter(|e| e.dynamic && !skip.contains(&e.id.0))
                        .map(|e| {
                            let sc = Vec3::from_array(e.transform.scale).abs();
                            let min = Vec3::from_array(e.local_aabb.min) * sc;
                            let max = Vec3::from_array(e.local_aabb.max) * sc;
                            let half = ((max - min) * 0.5).max(Vec3::splat(1e-3));
                            let vol = 8.0 * half.x * half.y * half.z;
                            let mass = e
                                .components
                                .get("mass")
                                .and_then(serde_json::Value::as_f64)
                                .map_or(vol * 200.0, |m| m as f32);
                            DynamicProxy {
                                id: e.id.0,
                                center: (Vec3::from_array(e.transform.position) + (min + max) * 0.5).to_array(),
                                half_extents: half.to_array(),
                                velocity: e.velocity.unwrap_or([0.0; 3]),
                                mass,
                            }
                        })
                        .collect();
                    let before = proxies.clone();
                    let pr = push_dynamic_bodies(&self.config.controller, &mut slot.controller, self.config.push_mass, &mut proxies);
                    if pr.pushed > 0 {
                        self.stats.pushes += u64::from(pr.pushed);
                        self.stats.push_impulse += pr.impulse;
                        events.push(("character.pushed".to_owned(), slot.name.clone()));
                        for (p, b) in proxies.iter().zip(&before) {
                            if p != b
                                && let Some(e) = by_id.get(&p.id)
                            {
                                let mut e = (*e).clone();
                                let d = Vec3::from_array(p.center) - Vec3::from_array(b.center);
                                e.transform.position = (Vec3::from_array(e.transform.position) + d).to_array();
                                e.velocity = Some(p.velocity);
                                updates.push(e);
                            }
                        }
                    }
                }
                if want_ragdoll {
                    slot.ragdoll = self.ragdoll_from_pose(&slot);
                    events.push(("character.ragdoll".to_owned(), slot.name.clone()));
                }
            } else if let Some(g) = slot.ragdoll.as_mut() {
                g.step(world, &self.config.ragdoll, dt);
                slot.ragdoll_ticks += 1;
                let root = g.bones[0].position;
                let cfg = &self.config.controller;
                slot.controller.position = [root[0], root[1] + cfg.half_height + cfg.radius * 0.5, root[2]];
                slot.controller.velocity = g.bones[0].velocity;
                slot.controller.grounded = false;
            }
            let v = slot.controller.velocity;
            let speed = (v[0] * v[0] + v[2] * v[2]).sqrt();
            self.graph.set_param(&mut slot.anim, "speed", speed);
            self.graph.set_param(&mut slot.anim, "grounded", if slot.controller.grounded { 1.0 } else { 0.0 });
            self.graph.set_param(&mut slot.anim, "ragdoll", if slot.ragdoll.is_some() { 1.0 } else { 0.0 });
            if self.graph.step(&mut slot.anim).is_ok() {
                let pose = match slot.ragdoll.clone() {
                    Some(g) => Some(self.pose_from_ragdoll(&g)),
                    None => self
                        .graph
                        .evaluate(&self.skeleton, &self.clips, &slot.anim, clock.fixed_hz)
                        .ok()
                        .map(|mut p| {
                            self.apply_foot_ik(world, &slot, &mut p);
                            p
                        }),
                };
                slot.pose_hash = pose
                    .and_then(|p| u64::from_str_radix(&pose_hash(&p), 16).ok())
                    .unwrap_or(0);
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
        self.static_cache = Some(cache);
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
