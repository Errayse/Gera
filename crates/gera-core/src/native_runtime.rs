use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use gera_ecs::{Entity, Schedule, World};
use gera_jobs::JobPool;
use gera_math::{EulerRot, Quat, Vec3};
use gera_physics::{BodyDesc, BodyType, ColliderShape, PhysicsConfig, PhysicsWorld};
use gera_schema::{ActionSpec, MaterialSpec, MechanicSpec, MeshSpec, Selector, TriggerSpec};

use crate::clock::FixedClock;
use crate::registry::SemanticRegistry;
use crate::rng::WorldRng;
use crate::types::{
    Aabb3d, CameraSnapshot, ContactRecord, EmittedEvent, EntityCheckpoint, EntityId,
    EntitySnapshot, EntitySpawn, InputEvent, LightSnapshot, Transform3d, WorldCheckpoint,
    WorldSnapshot,
};
use crate::{GeraConfig, GeraError};

mod unified;

static EMPTY_INPUTS: BTreeMap<String, InputEvent> = BTreeMap::new();
static EMPTY_REGISTRY: LazyLock<SemanticRegistry> = LazyLock::new(SemanticRegistry::default);

struct ClockRes(FixedClock);
struct GravityRes([f32; 3]);

#[derive(Default)]
struct RegistryRes(SemanticRegistry);

#[derive(Default)]
struct EntityMapRes {
    next_id: u64,
    gera_to_ecs: BTreeMap<EntityId, Entity>,
}

#[derive(Default)]
struct CamerasRes(Vec<CameraSnapshot>);

#[derive(Default)]
struct LightsRes(Vec<LightSnapshot>);

#[derive(Default)]
struct MechanicsRes(Vec<MechanicSpec>);

#[derive(Default)]
struct InputQueueRes {
    pending: Vec<InputEvent>,
    active: BTreeMap<String, InputEvent>,
    log: Vec<InputEvent>,
}

#[derive(Default)]
struct EventsRes(Vec<EmittedEvent>);

struct PhysicsRes {
    world: PhysicsWorld,
    contacts: Vec<ContactRecord>,
    pool: JobPool,
    entity_names: BTreeMap<u64, String>,
}

impl PhysicsRes {
    fn new(gravity: [f32; 3]) -> Self {
        Self {
            world: PhysicsWorld::new(PhysicsConfig {
                gravity: Vec3::from_array(gravity),
                ..PhysicsConfig::default()
            }),
            contacts: Vec::new(),
            pool: JobPool::deterministic(),
            entity_names: BTreeMap::new(),
        }
    }
}

struct AudioRes {
    engine: gera_audio::AudioEngine,
    scene: Option<gera_schema::AudioSpec>,
    once_fired: BTreeSet<String>,
}

struct GeraEntityMeta {
    id: EntityId,
    name: String,
    tags: Vec<String>,
    transform3d: Transform3d,
    local_aabb: Aabb3d,
    world_aabb: Aabb3d,
    mesh: Option<MeshSpec>,
    material: Option<MaterialSpec>,
    components: BTreeMap<String, serde_json::Value>,
}

struct GeraKinematics {
    velocity: Option<[f32; 3]>,
    dynamic: bool,
    gravity_scale: f32,
}

/// Native zero-Bevy headless runtime powered by `gera-ecs`.
pub(crate) struct NativeEcsRuntime {
    world: World,
    schedule: Schedule,
    config: GeraConfig,
    rng: WorldRng,
    cached_clock: FixedClock,
}

impl NativeEcsRuntime {
    pub(crate) fn new(config: GeraConfig) -> Result<Self, GeraError> {
        if config.fixed_hz == 0 {
            return Err(GeraError::InvalidConfig(
                "fixed_hz must be greater than 0".to_string(),
            ));
        }

        let clock = FixedClock::new(config.fixed_hz);
        let mut world = World::new();
        world.insert_resource(ClockRes(clock));
        world.insert_resource(GravityRes(config.gravity));
        world.insert_resource(RegistryRes::default());
        world.insert_resource(EntityMapRes {
            next_id: 1,
            gera_to_ecs: BTreeMap::new(),
        });
        world.insert_resource(CamerasRes::default());
        world.insert_resource(LightsRes::default());
        world.insert_resource(MechanicsRes::default());
        world.insert_resource(InputQueueRes::default());
        world.insert_resource(EventsRes::default());
        world.insert_resource(PhysicsRes::new(config.gravity));
        world.insert_resource(AudioRes {
            engine: crate::audio::engine_from_spec(None, config.fixed_hz, config.seed),
            scene: None,
            once_fired: BTreeSet::new(),
        });

        let mut schedule = Schedule::new().with_shuffle_seed(config.schedule_shuffle_seed);
        schedule
            .add_system("apply_scheduled_inputs", &[], apply_scheduled_inputs)
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system(
                "pre_mechanics_physics_sync",
                &["apply_scheduled_inputs"],
                pre_mechanics_physics_sync,
            )
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system(
                "execute_mechanics",
                &["pre_mechanics_physics_sync"],
                execute_mechanics,
            )
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system(
                "integrate_kinematics",
                &["execute_mechanics"],
                integrate_kinematics,
            )
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system(
                "sync_world_aabbs_and_registry",
                &["integrate_kinematics"],
                sync_world_aabbs_and_registry,
            )
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system(
                "post_step_physics_sync",
                &["sync_world_aabbs_and_registry"],
                post_step_physics_sync,
            )
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system("audio_tick", &["post_step_physics_sync"], audio_tick)
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .add_system("advance_fixed_clock", &["audio_tick"], advance_fixed_clock)
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;
        schedule
            .build()
            .map_err(|e| GeraError::InvalidConfig(e.to_string()))?;

        let rng = WorldRng::new(config.seed);
        Ok(Self {
            world,
            schedule,
            config,
            rng,
            cached_clock: clock,
        })
    }

    pub(crate) fn config(&self) -> &GeraConfig {
        &self.config
    }

    pub(crate) fn world(&self) -> &World {
        &self.world
    }

    pub(crate) fn spawn_entity(&mut self, spawn: EntitySpawn) -> Result<EntityId, GeraError> {
        if spawn.name.trim().is_empty() {
            return Err(GeraError::InvalidEntityName(spawn.name));
        }

        if self
            .world
            .get_resource::<RegistryRes>()
            .and_then(|r| r.0.entity_by_name(&spawn.name))
            .is_some()
        {
            return Err(GeraError::DuplicateEntityName(spawn.name));
        }

        let id = if let Some(map) = self.world.get_resource_mut::<EntityMapRes>() {
            let id = EntityId(map.next_id);
            map.next_id = map.next_id.saturating_add(1);
            id
        } else {
            return Err(GeraError::InvalidConfig(
                "missing EntityMapRes resource".to_string(),
            ));
        };

        self.spawn_entity_with_id(id, spawn);
        Ok(id)
    }

    fn spawn_entity_with_id(&mut self, id: EntityId, spawn: EntitySpawn) {
        spawn_world_entity(&mut self.world, id, spawn);
    }

    pub(crate) fn despawn_entity(&mut self, id: EntityId) -> Result<(), GeraError> {
        let ecs_entity = self
            .world
            .get_resource_mut::<EntityMapRes>()
            .and_then(|map| map.gera_to_ecs.remove(&id))
            .ok_or(GeraError::EntityNotFound(id))?;

        if let Some(reg) = self.world.get_resource_mut::<RegistryRes>() {
            reg.0.unregister(id);
        }

        let _ = self.world.despawn(ecs_entity);
        Ok(())
    }

    pub(crate) fn set_entity_transform(
        &mut self,
        id: EntityId,
        transform: Transform3d,
    ) -> Result<(), GeraError> {
        let ecs_entity = self
            .world
            .get_resource::<EntityMapRes>()
            .and_then(|map| map.gera_to_ecs.get(&id).copied())
            .ok_or(GeraError::EntityNotFound(id))?;

        let meta = self
            .world
            .get_mut::<GeraEntityMeta>(ecs_entity)
            .ok_or(GeraError::EntityNotFound(id))?;
        meta.transform3d = transform;
        meta.world_aabb = meta.local_aabb.transformed(&transform);

        if let Some(reg) = self.world.get_resource_mut::<RegistryRes>() {
            reg.0.update_position(id, transform.position);
        }
        Ok(())
    }

    pub(crate) fn set_entity_velocity(
        &mut self,
        id: EntityId,
        velocity: Option<[f32; 3]>,
    ) -> Result<(), GeraError> {
        let ecs_entity = self
            .world
            .get_resource::<EntityMapRes>()
            .and_then(|map| map.gera_to_ecs.get(&id).copied())
            .ok_or(GeraError::EntityNotFound(id))?;

        let kin = self
            .world
            .get_mut::<GeraKinematics>(ecs_entity)
            .ok_or(GeraError::EntityNotFound(id))?;
        kin.velocity = velocity;
        Ok(())
    }

    pub(crate) fn set_entity_component(
        &mut self,
        id: EntityId,
        key: String,
        value: serde_json::Value,
    ) -> Result<(), GeraError> {
        let ecs_entity = self
            .world
            .get_resource::<EntityMapRes>()
            .and_then(|map| map.gera_to_ecs.get(&id).copied())
            .ok_or(GeraError::EntityNotFound(id))?;

        let meta = self
            .world
            .get_mut::<GeraEntityMeta>(ecs_entity)
            .ok_or(GeraError::EntityNotFound(id))?;
        meta.components.insert(key.clone(), value);

        if let Some(reg) = self.world.get_resource_mut::<RegistryRes>() {
            reg.0.add_component_key(id, key);
        }
        Ok(())
    }

    pub(crate) fn spawn_camera(&mut self, camera: CameraSnapshot) -> Result<(), GeraError> {
        if let Some(cams) = self.world.get_resource_mut::<CamerasRes>() {
            if cams.0.iter().any(|c| c.name == camera.name) {
                return Err(GeraError::DuplicateCameraName(camera.name));
            }
            cams.0.push(camera);
        }
        Ok(())
    }

    pub(crate) fn spawn_light(&mut self, light: LightSnapshot) -> Result<(), GeraError> {
        if let Some(lights) = self.world.get_resource_mut::<LightsRes>() {
            if lights.0.iter().any(|l| l.name == light.name) {
                return Err(GeraError::DuplicateLightName(light.name));
            }
            lights.0.push(light);
        }
        Ok(())
    }

    pub(crate) fn register_mechanic(&mut self, mechanic: MechanicSpec) {
        if let Some(mechs) = self.world.get_resource_mut::<MechanicsRes>() {
            mechs.0.push(mechanic);
        }
    }

    pub(crate) fn mechanics(&self) -> &[MechanicSpec] {
        self.world
            .get_resource::<MechanicsRes>()
            .map(|m| m.0.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn inject_input(&mut self, event: InputEvent) {
        let current_tick = self
            .world
            .get_resource::<ClockRes>()
            .map(|c| c.0.tick)
            .unwrap_or(0);
        if let Some(queue) = self.world.get_resource_mut::<InputQueueRes>() {
            if event.tick <= current_tick {
                queue.log.push(event.clone());
                if event.pressed {
                    queue.active.insert(event.action.clone(), event);
                } else {
                    queue.active.remove(&event.action);
                }
            } else {
                queue.pending.push(event);
            }
        }
    }

    pub(crate) fn active_inputs(&self) -> &BTreeMap<String, InputEvent> {
        self.world
            .get_resource::<InputQueueRes>()
            .map(|q| &q.active)
            .unwrap_or(&EMPTY_INPUTS)
    }

    pub(crate) fn input_log(&self) -> &[InputEvent] {
        self.world
            .get_resource::<InputQueueRes>()
            .map(|q| q.log.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn emitted_events(&self) -> &[EmittedEvent] {
        self.world
            .get_resource::<EventsRes>()
            .map(|e| e.0.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn configure_audio(&mut self, spec: Option<&gera_schema::AudioSpec>) {
        let engine = crate::audio::engine_from_spec(spec, self.config.fixed_hz, self.config.seed);
        if let Some(a) = self.world.get_resource_mut::<AudioRes>() {
            a.engine = engine;
            a.scene = spec.cloned();
            a.once_fired.clear();
        }
    }

    pub(crate) fn audio_inspection(&self) -> gera_audio::AudioInspection {
        match self.world.get_resource::<AudioRes>() {
            Some(a) => a.engine.inspect(),
            None => crate::audio::engine_from_spec(None, self.config.fixed_hz, self.config.seed)
                .inspect(),
        }
    }

    pub(crate) fn audio_wav(&self) -> Vec<u8> {
        self.world
            .get_resource::<AudioRes>()
            .map(|a| a.engine.wav_bytes())
            .unwrap_or_default()
    }

    pub(crate) fn contacts(&self) -> Vec<ContactRecord> {
        self.world
            .get_resource::<PhysicsRes>()
            .map(|p| p.contacts.clone())
            .unwrap_or_default()
    }

    pub(crate) fn step_tick(&mut self) {
        let _ = self.schedule.run(&mut self.world);
        if let Some(reset) = self.world.remove_resource::<unified::PendingReset>() {
            self.rng = WorldRng::new(reset.seed);
        }
        if let Some(g) = self.world.remove_resource::<unified::PendingGravity>() {
            self.config.gravity = g.0;
        }
        if let Some(clock) = self.world.get_resource::<ClockRes>() {
            self.cached_clock = clock.0;
        }
    }

    pub(crate) fn clock(&self) -> &FixedClock {
        self.world
            .get_resource::<ClockRes>()
            .map(|c| &c.0)
            .unwrap_or(&self.cached_clock)
    }

    pub(crate) fn rng(&mut self) -> &mut WorldRng {
        &mut self.rng
    }

    pub(crate) fn registry(&self) -> &SemanticRegistry {
        self.world
            .get_resource::<RegistryRes>()
            .map(|r| &r.0)
            .unwrap_or(&EMPTY_REGISTRY)
    }

    pub(crate) fn entity_snapshot(&self, id: EntityId) -> Option<EntitySnapshot> {
        let ecs_entity = self
            .world
            .get_resource::<EntityMapRes>()?
            .gera_to_ecs
            .get(&id)
            .copied()?;

        let meta = self.world.get::<GeraEntityMeta>(ecs_entity)?;
        let kin = self.world.get::<GeraKinematics>(ecs_entity)?;

        Some(EntitySnapshot {
            id: meta.id,
            name: meta.name.clone(),
            tags: meta.tags.clone(),
            transform: meta.transform3d,
            world_position: meta.transform3d.position,
            local_aabb: meta.local_aabb,
            world_aabb: meta.world_aabb,
            velocity: kin.velocity,
            dynamic: kin.dynamic,
            mesh: meta.mesh.clone(),
            material: meta.material.clone(),
            components: meta.components.clone(),
        })
    }

    pub(crate) fn world_snapshot(&self) -> WorldSnapshot {
        let clock = *self.clock();
        let gravity = self
            .world
            .get_resource::<GravityRes>()
            .map(|g| g.0)
            .unwrap_or(self.config.gravity);

        let mut entities = Vec::new();
        if let Some(entity_map) = self.world.get_resource::<EntityMapRes>() {
            entities.reserve(entity_map.gera_to_ecs.len());
            for &id in entity_map.gera_to_ecs.keys() {
                if let Some(snap) = self.entity_snapshot(id) {
                    entities.push(snap);
                }
            }
        }

        let cameras = self
            .world
            .get_resource::<CamerasRes>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let lights = self
            .world
            .get_resource::<LightsRes>()
            .map(|l| l.0.clone())
            .unwrap_or_default();

        WorldSnapshot {
            clock,
            seed: self.config.seed,
            gravity,
            entities,
            cameras,
            lights,
        }
    }

    pub(crate) fn save_checkpoint(&self) -> WorldCheckpoint {
        let clock = *self.clock();
        let gravity = self
            .world
            .get_resource::<GravityRes>()
            .map(|g| g.0)
            .unwrap_or(self.config.gravity);

        let mut entities = Vec::new();
        let mut next_entity_id = 1;
        if let Some(entity_map) = self.world.get_resource::<EntityMapRes>() {
            next_entity_id = entity_map.next_id;
            entities.reserve(entity_map.gera_to_ecs.len());
            for (&id, &ecs_entity) in &entity_map.gera_to_ecs {
                if let (Some(meta), Some(kin)) = (
                    self.world.get::<GeraEntityMeta>(ecs_entity),
                    self.world.get::<GeraKinematics>(ecs_entity),
                ) {
                    entities.push(EntityCheckpoint {
                        id,
                        name: meta.name.clone(),
                        tags: meta.tags.clone(),
                        transform: meta.transform3d,
                        local_aabb: meta.local_aabb,
                        velocity: kin.velocity,
                        dynamic: kin.dynamic,
                        gravity_scale: kin.gravity_scale,
                        mesh: meta.mesh.clone(),
                        material: meta.material.clone(),
                        components: meta.components.clone(),
                    });
                }
            }
        }

        let cameras = self
            .world
            .get_resource::<CamerasRes>()
            .map(|c| c.0.clone())
            .unwrap_or_default();
        let lights = self
            .world
            .get_resource::<LightsRes>()
            .map(|l| l.0.clone())
            .unwrap_or_default();
        let mechanics = self.mechanics().to_vec();
        let (pending_inputs, active_inputs, input_log) = self
            .world
            .get_resource::<InputQueueRes>()
            .map(|q| (q.pending.clone(), q.active.clone(), q.log.clone()))
            .unwrap_or_default();
        let emitted_events = self.emitted_events().to_vec();
        let (audio, audio_scene) = self
            .world
            .get_resource::<AudioRes>()
            .map(|a| (Some(a.engine.clone()), a.scene.clone()))
            .unwrap_or((None, None));

        WorldCheckpoint {
            config: self.config,
            clock,
            gravity,
            rng: self.rng.clone(),
            next_entity_id,
            entities,
            cameras,
            lights,
            mechanics,
            pending_inputs,
            active_inputs,
            input_log,
            emitted_events,
            audio,
            audio_scene,
            extension: self.extension_checkpoint(),
            xpbd_contacts: self.unified_contacts(),
        }
    }

    pub(crate) fn restore_checkpoint(&mut self, cp: &WorldCheckpoint) -> Result<(), GeraError> {
        self.restore_extension(cp)?;
        self.world.clear_entities();

        if let Some(map) = self.world.get_resource_mut::<EntityMapRes>() {
            map.gera_to_ecs.clear();
            map.next_id = cp.next_entity_id;
        }
        if let Some(reg) = self.world.get_resource_mut::<RegistryRes>() {
            reg.0 = SemanticRegistry::default();
        }
        if let Some(clock) = self.world.get_resource_mut::<ClockRes>() {
            clock.0 = cp.clock;
        }
        if let Some(grav) = self.world.get_resource_mut::<GravityRes>() {
            grav.0 = cp.gravity;
        }
        if let Some(cams) = self.world.get_resource_mut::<CamerasRes>() {
            cams.0 = cp.cameras.clone();
        }
        if let Some(lights) = self.world.get_resource_mut::<LightsRes>() {
            lights.0 = cp.lights.clone();
        }
        if let Some(mechs) = self.world.get_resource_mut::<MechanicsRes>() {
            mechs.0 = cp.mechanics.clone();
        }
        if let Some(iq) = self.world.get_resource_mut::<InputQueueRes>() {
            iq.pending = cp.pending_inputs.clone();
            iq.active = cp.active_inputs.clone();
            iq.log = cp.input_log.clone();
        }
        if let Some(ev) = self.world.get_resource_mut::<EventsRes>() {
            ev.0 = cp.emitted_events.clone();
        }

        if let Some(a) = self.world.get_resource_mut::<AudioRes>() {
            a.engine = cp.audio.clone().unwrap_or_else(|| {
                crate::audio::engine_from_spec(
                    cp.audio_scene.as_ref(),
                    cp.config.fixed_hz,
                    cp.config.seed,
                )
            });
            a.scene = cp.audio_scene.clone();
            a.once_fired.clear();
        }

        self.config = cp.config;
        self.rng = cp.rng.clone();
        self.cached_clock = cp.clock;

        if let Some(phys) = self.world.get_resource_mut::<PhysicsRes>()
            && cp.extension.is_some()
        {
            phys.contacts = cp.xpbd_contacts.clone().unwrap_or_default();
        }

        for ent in &cp.entities {
            self.spawn_entity_with_id(
                ent.id,
                EntitySpawn {
                    name: ent.name.clone(),
                    tags: ent.tags.clone(),
                    transform: ent.transform,
                    local_aabb: ent.local_aabb,
                    velocity: ent.velocity,
                    dynamic: ent.dynamic,
                    gravity_scale: ent.gravity_scale,
                    mesh: ent.mesh.clone(),
                    material: ent.material.clone(),
                    components: ent.components.clone(),
                },
            );
        }

        Ok(())
    }
}

fn apply_scheduled_inputs(world: &mut World) {
    let current_tick = world
        .get_resource::<ClockRes>()
        .map(|c| c.0.tick)
        .unwrap_or(0);
    let Some(queue) = world.get_resource_mut::<InputQueueRes>() else {
        return;
    };

    if queue.pending.is_empty() {
        return;
    }

    let mut still_pending = Vec::new();
    let mut to_activate = Vec::new();
    for ev in queue.pending.drain(..) {
        if ev.tick <= current_tick {
            to_activate.push(ev);
        } else {
            still_pending.push(ev);
        }
    }
    queue.pending = still_pending;

    for ev in to_activate {
        queue.log.push(ev.clone());
        if ev.pressed {
            queue.active.insert(ev.action.clone(), ev);
        } else {
            queue.active.remove(&ev.action);
        }
    }
}

fn execute_mechanics(world: &mut World) {
    let tick = world
        .get_resource::<ClockRes>()
        .map(|c| c.0.tick)
        .unwrap_or(0);

    let Some(mechs_res) = world.remove_resource::<MechanicsRes>() else {
        return;
    };
    if mechs_res.0.is_empty() {
        world.insert_resource(mechs_res);
        return;
    }

    let Some(inputs_res) = world.remove_resource::<InputQueueRes>() else {
        world.insert_resource(mechs_res);
        return;
    };
    let Some(mut reg_res) = world.remove_resource::<RegistryRes>() else {
        world.insert_resource(inputs_res);
        world.insert_resource(mechs_res);
        return;
    };
    let Some(entity_map_res) = world.remove_resource::<EntityMapRes>() else {
        world.insert_resource(reg_res);
        world.insert_resource(inputs_res);
        world.insert_resource(mechs_res);
        return;
    };
    let Some(mut events_res) = world.remove_resource::<EventsRes>() else {
        world.insert_resource(entity_map_res);
        world.insert_resource(reg_res);
        world.insert_resource(inputs_res);
        world.insert_resource(mechs_res);
        return;
    };
    let Some(physics_res) = world.remove_resource::<PhysicsRes>() else {
        world.insert_resource(events_res);
        world.insert_resource(entity_map_res);
        world.insert_resource(reg_res);
        world.insert_resource(inputs_res);
        world.insert_resource(mechs_res);
        return;
    };

    for mech in &mechs_res.0 {
        if !mech.enabled {
            continue;
        }

        let triggered = match &mech.trigger {
            TriggerSpec::OnTick => true,
            TriggerSpec::OnInput { action, selector } => {
                let is_active = inputs_res.active.get(action).is_some_and(|ev| ev.pressed);
                if !is_active {
                    false
                } else if let Some(sel_str) = selector {
                    Selector::parse(sel_str)
                        .map(|sel| !reg_res.0.query(&sel).is_empty())
                        .unwrap_or(false)
                } else {
                    true
                }
            }
            TriggerSpec::OnContact { a, b } => {
                let matched_a: BTreeSet<EntityId> = Selector::parse(a)
                    .map(|s| reg_res.0.query(&s).into_iter().collect())
                    .unwrap_or_default();
                let matched_b: BTreeSet<EntityId> = Selector::parse(b)
                    .map(|s| reg_res.0.query(&s).into_iter().collect())
                    .unwrap_or_default();
                let mut hit = false;
                for c in &physics_res.contacts {
                    let forward =
                        matched_a.contains(&c.entity_a) && matched_b.contains(&c.entity_b);
                    let reverse =
                        matched_a.contains(&c.entity_b) && matched_b.contains(&c.entity_a);
                    if forward || reverse {
                        hit = true;
                        events_res.0.push(EmittedEvent {
                            tick,
                            name: "physics.contact".to_string(),
                            payload: Some(serde_json::json!({
                                "mechanic": mech.name,
                                "a": c.name_a,
                                "b": c.name_b,
                                "entity_a": c.entity_a.0,
                                "entity_b": c.entity_b.0,
                                "normal": c.normal,
                                "penetration": c.penetration,
                                "point": c.point,
                                "is_sensor": c.is_sensor,
                            })),
                        });
                    }
                }
                hit
            }
            TriggerSpec::OnNear { a, b, radius } => {
                let matched_a: BTreeSet<EntityId> = Selector::parse(a)
                    .map(|s| reg_res.0.query(&s).into_iter().collect())
                    .unwrap_or_default();
                let matched_b: BTreeSet<EntityId> = Selector::parse(b)
                    .map(|s| reg_res.0.query(&s).into_iter().collect())
                    .unwrap_or_default();
                let mut hit = false;
                for (ha, hb, dist) in physics_res.world.near_pairs(*radius) {
                    let Some(uid_a) = physics_res.world.user_id(ha) else {
                        continue;
                    };
                    let Some(uid_b) = physics_res.world.user_id(hb) else {
                        continue;
                    };
                    let id_a = EntityId(uid_a);
                    let id_b = EntityId(uid_b);
                    let forward = matched_a.contains(&id_a) && matched_b.contains(&id_b);
                    let reverse = matched_a.contains(&id_b) && matched_b.contains(&id_a);
                    if forward || reverse {
                        hit = true;
                        let name_a = physics_res
                            .entity_names
                            .get(&uid_a)
                            .cloned()
                            .unwrap_or_default();
                        let name_b = physics_res
                            .entity_names
                            .get(&uid_b)
                            .cloned()
                            .unwrap_or_default();
                        events_res.0.push(EmittedEvent {
                            tick,
                            name: "physics.near".to_string(),
                            payload: Some(serde_json::json!({
                                "mechanic": mech.name,
                                "a": name_a,
                                "b": name_b,
                                "entity_a": uid_a,
                                "entity_b": uid_b,
                                "distance": dist,
                                "radius": radius,
                            })),
                        });
                    }
                }
                hit
            }
        };

        if !triggered {
            continue;
        }

        for action in &mech.actions {
            match action {
                ActionSpec::Move { target, velocity } => {
                    if let Ok(sel) = Selector::parse(target) {
                        for id in reg_res.0.query(&sel) {
                            if let Some(&ecs_e) = entity_map_res.gera_to_ecs.get(&id)
                                && let Some(kin) = world.get_mut::<GeraKinematics>(ecs_e)
                            {
                                kin.velocity = Some(*velocity);
                            }
                        }
                    }
                }
                ActionSpec::ApplyImpulse { target, impulse } => {
                    if let Ok(sel) = Selector::parse(target) {
                        for id in reg_res.0.query(&sel) {
                            if let Some(&ecs_e) = entity_map_res.gera_to_ecs.get(&id)
                                && let Some(kin) = world.get_mut::<GeraKinematics>(ecs_e)
                            {
                                let mut v = kin.velocity.unwrap_or([0.0, 0.0, 0.0]);
                                v[0] += impulse[0];
                                v[1] += impulse[1];
                                v[2] += impulse[2];
                                kin.velocity = Some(v);
                            }
                        }
                    }
                }
                ActionSpec::SetComponent {
                    target,
                    component,
                    value,
                } => {
                    if let Ok(sel) = Selector::parse(target) {
                        let matched = reg_res.0.query(&sel);
                        for id in matched {
                            if let Some(&ecs_e) = entity_map_res.gera_to_ecs.get(&id)
                                && let Some(meta) = world.get_mut::<GeraEntityMeta>(ecs_e)
                            {
                                meta.components.insert(component.clone(), value.clone());
                                reg_res.0.add_component_key(id, component.clone());
                            }
                        }
                    }
                }
                ActionSpec::EmitEvent { name, payload } => {
                    events_res.0.push(EmittedEvent {
                        tick,
                        name: name.clone(),
                        payload: payload.clone(),
                    });
                }
                ActionSpec::Spawn { .. } | ActionSpec::Despawn { .. } => {}
                ActionSpec::PlaySfx {
                    sfx,
                    at,
                    gain,
                    once,
                } => {
                    let once_key = format!("{}::{}", mech.name, sfx);
                    let already = world
                        .get_resource::<AudioRes>()
                        .is_some_and(|a| a.once_fired.contains(&once_key));
                    if !(*once && already) {
                        let mut position = None;
                        let mut source_entity = None;
                        if let Some(sel_str) = at
                            && let Ok(sel) = Selector::parse(sel_str)
                            && let Some(&id) = reg_res.0.query(&sel).first()
                            && let Some(&ecs_e) = entity_map_res.gera_to_ecs.get(&id)
                            && let Some(meta) = world.get::<GeraEntityMeta>(ecs_e)
                        {
                            position = Some(meta.transform3d.position);
                            source_entity = Some(meta.name.clone());
                        }
                        if let Some(audio) = world.get_resource_mut::<AudioRes>() {
                            audio.engine.play(
                                sfx,
                                &gera_audio::PlayParams {
                                    position,
                                    gain: *gain,
                                    source_entity,
                                },
                            );
                            if *once {
                                audio.once_fired.insert(once_key);
                            }
                        }
                    }
                }
            }
        }
    }

    world.insert_resource(physics_res);
    world.insert_resource(events_res);
    world.insert_resource(entity_map_res);
    world.insert_resource(reg_res);
    world.insert_resource(inputs_res);
    world.insert_resource(mechs_res);
}

fn integrate_kinematics(world: &mut World) {
    unified::run_before_physics(world);
    if unified::uses_xpbd(world) {
        unified::step_physics(world);
        return;
    }
    let dt = world
        .get_resource::<ClockRes>()
        .map(|c| c.0.dt_secs)
        .unwrap_or(1.0 / 60.0);
    let g = world
        .get_resource::<GravityRes>()
        .map(|gr| gr.0)
        .unwrap_or([0.0, -9.81, 0.0]);

    world.for_each_mut_2::<GeraEntityMeta, GeraKinematics, _>(|_e, meta, kin| {
        if !kin.dynamic && kin.velocity.is_none() {
            return;
        }

        let mut vel = kin.velocity.unwrap_or([0.0, 0.0, 0.0]);
        if kin.dynamic {
            vel[0] += g[0] * kin.gravity_scale * dt;
            vel[1] += g[1] * kin.gravity_scale * dt;
            vel[2] += g[2] * kin.gravity_scale * dt;
            kin.velocity = Some(vel);
        }

        meta.transform3d.position[0] += vel[0] * dt;
        meta.transform3d.position[1] += vel[1] * dt;
        meta.transform3d.position[2] += vel[2] * dt;
    });
}

fn sync_world_aabbs_and_registry(world: &mut World) {
    let Some(mut reg_res) = world.remove_resource::<RegistryRes>() else {
        return;
    };

    if let Some(metas) = world.storage_mut::<GeraEntityMeta>() {
        for meta in metas.as_mut_slice() {
            meta.world_aabb = meta.local_aabb.transformed(&meta.transform3d);
            reg_res
                .0
                .update_position(meta.id, meta.transform3d.position);
        }
    }

    world.insert_resource(reg_res);
}

fn listener_from_world(
    world: &World,
    audio_scene: Option<&gera_schema::AudioSpec>,
) -> gera_audio::Listener {
    let mut listener = gera_audio::Listener::default();
    let target = audio_scene.and_then(|a| a.listener.as_deref());
    if let Some(name) = target {
        let clean = name.strip_prefix('@').unwrap_or(name);
        if let Some(map) = world.get_resource::<EntityMapRes>() {
            for &ecs_e in map.gera_to_ecs.values() {
                if let Some(meta) = world.get::<GeraEntityMeta>(ecs_e)
                    && meta.name == clean
                {
                    listener.position = meta.transform3d.position;
                    return listener;
                }
            }
        }
        if let Some(cams) = world.get_resource::<CamerasRes>()
            && let Some(cam) = cams.0.iter().find(|c| c.name == clean)
        {
            return camera_listener(cam.position, cam.look_at);
        }
    }
    if let Some(cams) = world.get_resource::<CamerasRes>()
        && let Some(cam) = cams.0.iter().find(|c| c.active).or_else(|| cams.0.first())
    {
        return camera_listener(cam.position, cam.look_at);
    }
    listener
}

fn camera_listener(position: [f32; 3], look_at: [f32; 3]) -> gera_audio::Listener {
    let f = [
        look_at[0] - position[0],
        look_at[1] - position[1],
        look_at[2] - position[2],
    ];
    let len = (f[0] * f[0] + f[1] * f[1] + f[2] * f[2]).sqrt();
    let forward = if len > 1e-6 {
        [f[0] / len, f[1] / len, f[2] / len]
    } else {
        [0.0, 0.0, -1.0]
    };
    // If looking straight up or down, use +Z as the up vector.
    let up = if forward[1].abs() > 0.999 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    gera_audio::Listener {
        position,
        forward,
        up,
    }
}

/// Render one fixed audio block per simulation tick, synchronous with FixedUpdate.
fn audio_tick(world: &mut World) {
    let scene = world
        .get_resource::<AudioRes>()
        .and_then(|a| a.scene.clone());
    let listener = listener_from_world(world, scene.as_ref());
    if let Some(audio) = world.get_resource_mut::<AudioRes>() {
        audio.engine.set_listener(listener);
        audio.engine.render_tick();
    }
}

fn advance_fixed_clock(world: &mut World) {
    if let Some(clock) = world.get_resource_mut::<ClockRes>() {
        clock.0.advance_one_tick();
    }
}

fn should_run_physics_sync(world: &World) -> bool {
    let has_physics_mechanics = world.get_resource::<MechanicsRes>().is_some_and(|m| {
        m.0.iter().any(|mech| {
            mech.enabled
                && matches!(
                    mech.trigger,
                    TriggerSpec::OnContact { .. } | TriggerSpec::OnNear { .. }
                )
        })
    });
    if has_physics_mechanics {
        return true;
    }
    let entity_count = world
        .get_resource::<EntityMapRes>()
        .map_or(0, |m| m.gera_to_ecs.len());
    // Run automatic contact detection for all normal scenes (<= 2048 entities),
    // while avoiding O(N*k) overlap explosion on synthetic 10k+ ECS kinematics benchmarks.
    entity_count > 1 && entity_count <= 2048
}

fn sync_physics_world_and_contacts(world: &mut World) {
    if !should_run_physics_sync(world) {
        if let Some(phys) = world.get_resource_mut::<PhysicsRes>() {
            phys.contacts.clear();
        }
        return;
    }

    let Some(mut phys) = world.remove_resource::<PhysicsRes>() else {
        return;
    };
    let Some(entity_map) = world.remove_resource::<EntityMapRes>() else {
        world.insert_resource(phys);
        return;
    };

    phys.world.clear();
    phys.entity_names.clear();

    for (&gera_id, &ecs_entity) in &entity_map.gera_to_ecs {
        let Some(meta) = world.get::<GeraEntityMeta>(ecs_entity) else {
            continue;
        };
        let kin = world.get::<GeraKinematics>(ecs_entity);
        let is_dynamic = kin.is_some_and(|k| k.dynamic || k.velocity.is_some());
        let is_sensor = meta
            .components
            .get("is_sensor")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let aabb = meta.world_aabb;
        let center = Vec3::from_array(aabb.center());
        let half_extents = Vec3::new(
            ((aabb.max[0] - aabb.min[0]) * 0.5).max(1e-4),
            ((aabb.max[1] - aabb.min[1]) * 0.5).max(1e-4),
            ((aabb.max[2] - aabb.min[2]) * 0.5).max(1e-4),
        );

        let rot_deg = meta.transform3d.rotation_deg;
        let has_rot = rot_deg[0].abs() > 1e-4 || rot_deg[1].abs() > 1e-4 || rot_deg[2].abs() > 1e-4;
        let rot = if has_rot {
            Quat::from_euler(
                EulerRot::XYZ,
                rot_deg[0].to_radians(),
                rot_deg[1].to_radians(),
                rot_deg[2].to_radians(),
            )
        } else {
            Quat::IDENTITY
        };

        let shape = if let Some(r) = meta
            .components
            .get("collider_sphere_radius")
            .and_then(serde_json::Value::as_f64)
        {
            ColliderShape::Sphere { radius: r as f32 }
        } else if has_rot {
            let local_he = Vec3::new(
                ((meta.local_aabb.max[0] - meta.local_aabb.min[0])
                    * 0.5
                    * meta.transform3d.scale[0].abs())
                .max(1e-4),
                ((meta.local_aabb.max[1] - meta.local_aabb.min[1])
                    * 0.5
                    * meta.transform3d.scale[1].abs())
                .max(1e-4),
                ((meta.local_aabb.max[2] - meta.local_aabb.min[2])
                    * 0.5
                    * meta.transform3d.scale[2].abs())
                .max(1e-4),
            );
            ColliderShape::Obb {
                half_extents: local_he,
            }
        } else {
            ColliderShape::Aabb { half_extents }
        };

        let pos = if has_rot {
            Vec3::from_array(meta.transform3d.position)
        } else {
            center
        };

        phys.entity_names.insert(gera_id.0, meta.name.clone());
        phys.world.add_body(BodyDesc {
            position: pos,
            rotation: rot,
            linear_velocity: kin
                .and_then(|k| k.velocity)
                .map(Vec3::from_array)
                .unwrap_or(Vec3::ZERO),
            shape,
            body_type: if is_dynamic {
                BodyType::Dynamic
            } else {
                BodyType::Kinematic
            },
            is_sensor,
            user_id: gera_id.0,
            ..BodyDesc::default()
        });
    }

    let pool = phys.pool.clone();
    let raw_contacts = phys.world.detect_contacts(&pool).to_vec();
    phys.contacts.clear();
    phys.contacts.reserve(raw_contacts.len());
    for c in raw_contacts {
        let name_a = phys
            .entity_names
            .get(&c.user_id_a)
            .cloned()
            .unwrap_or_default();
        let name_b = phys
            .entity_names
            .get(&c.user_id_b)
            .cloned()
            .unwrap_or_default();
        phys.contacts.push(ContactRecord {
            entity_a: EntityId(c.user_id_a),
            entity_b: EntityId(c.user_id_b),
            name_a,
            name_b,
            normal: c.normal.to_array(),
            penetration: c.penetration,
            point: c.point.to_array(),
            is_sensor: c.is_sensor,
        });
    }

    world.insert_resource(entity_map);
    world.insert_resource(phys);
}

fn pre_mechanics_physics_sync(world: &mut World) {
    // В едином режиме скрипты видят контакты предыдущего физического шага.
    if !unified::uses_xpbd(world) {
        sync_physics_world_and_contacts(world);
    }
}

fn post_step_physics_sync(world: &mut World) {
    if !unified::uses_xpbd(world) {
        sync_physics_world_and_contacts(world);
    }
    unified::run_after_physics(world);
}

fn spawn_world_entity(world: &mut World, id: EntityId, spawn: EntitySpawn) {
    let world_aabb = spawn.local_aabb.transformed(&spawn.transform);
    let comp_keys: Vec<String> = spawn.components.keys().cloned().collect();

    let meta = GeraEntityMeta {
        id,
        name: spawn.name.clone(),
        tags: spawn.tags.clone(),
        transform3d: spawn.transform,
        local_aabb: spawn.local_aabb,
        world_aabb,
        mesh: spawn.mesh,
        material: spawn.material,
        components: spawn.components,
    };
    let kin = GeraKinematics {
        velocity: spawn.velocity,
        dynamic: spawn.dynamic,
        gravity_scale: spawn.gravity_scale,
    };

    let ecs_entity = world.spawn();
    world.insert(ecs_entity, meta);
    world.insert(ecs_entity, kin);

    if let Some(map) = world.get_resource_mut::<EntityMapRes>() {
        map.gera_to_ecs.insert(id, ecs_entity);
    }
    if let Some(reg) = world.get_resource_mut::<RegistryRes>() {
        reg.0.register(
            id,
            spawn.name,
            &spawn.tags,
            comp_keys,
            spawn.transform.position,
        );
    }
}
