use std::collections::BTreeMap;
use std::time::Duration;

use bevy_app::{App, FixedUpdate, PostUpdate};
use bevy_ecs::component::Component;
use bevy_ecs::entity::Entity;
use bevy_ecs::resource::Resource;
use bevy_ecs::schedule::{IntoScheduleConfigs, ScheduleBuildSettings, SingleThreadedExecutor};
use bevy_ecs::system::{Query, Res, ResMut};
use bevy_math::{EulerRot, Quat, Vec3};
use bevy_time::{Fixed, Time, TimePlugin, TimeUpdateStrategy};
use bevy_transform::TransformPlugin;
use bevy_transform::components::{GlobalTransform, Transform};
use gera_schema::{ActionSpec, MaterialSpec, MechanicSpec, MeshSpec, Selector, TriggerSpec};

use crate::clock::FixedClock;
use crate::registry::SemanticRegistry;
use crate::rng::WorldRng;
use crate::types::{
    Aabb3d, CameraSnapshot, EmittedEvent, EntityCheckpoint, EntityId, EntitySnapshot, EntitySpawn,
    InputEvent, LightSnapshot, Transform3d, WorldCheckpoint, WorldSnapshot,
};
use crate::{GeraConfig, GeraError};

#[derive(Resource)]
struct ClockRes(FixedClock);

#[derive(Resource)]
struct GravityRes([f32; 3]);

#[derive(Resource, Default)]
struct RegistryRes(SemanticRegistry);

#[derive(Resource, Default)]
struct EntityMapRes {
    next_id: u64,
    gera_to_bevy: BTreeMap<EntityId, Entity>,
}

#[derive(Resource, Default)]
struct CamerasRes(Vec<CameraSnapshot>);

#[derive(Resource, Default)]
struct LightsRes(Vec<LightSnapshot>);

#[derive(Resource, Default)]
struct MechanicsRes(Vec<MechanicSpec>);

#[derive(Resource, Default)]
struct InputQueueRes {
    pending: Vec<InputEvent>,
    active: BTreeMap<String, InputEvent>,
    log: Vec<InputEvent>,
}

#[derive(Resource, Default)]
struct EventsRes(Vec<EmittedEvent>);

#[derive(Component)]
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

#[derive(Component)]
struct GeraKinematics {
    velocity: Option<[f32; 3]>,
    dynamic: bool,
    gravity_scale: f32,
}

/// Private Bevy 0.20.1 headless adapter. No Bevy types escape this module.
pub(crate) struct BevyHeadlessAdapter {
    app: App,
    config: GeraConfig,
    rng: WorldRng,
}

impl BevyHeadlessAdapter {
    pub(crate) fn new(config: GeraConfig) -> Result<Self, GeraError> {
        if config.fixed_hz == 0 {
            return Err(GeraError::InvalidConfig(
                "fixed_hz must be greater than 0".to_owned(),
            ));
        }

        let step_nanos = 1_000_000_000u64 / u64::from(config.fixed_hz);
        let step_duration = Duration::from_nanos(step_nanos.max(1));

        let mut app = App::new();
        app.add_plugins((TimePlugin, TransformPlugin));

        // Exact identical step duration for both ManualDuration and Time<Fixed> guarantees
        // FixedUpdate runs deterministically once per app.update().
        app.insert_resource(TimeUpdateStrategy::ManualDuration(step_duration));
        app.insert_resource(Time::<Fixed>::from_duration(step_duration));
        app.insert_resource(ClockRes(FixedClock::new(config.fixed_hz)));
        app.insert_resource(GravityRes(config.gravity));
        app.insert_resource(RegistryRes::default());
        app.insert_resource(EntityMapRes {
            next_id: 1,
            gera_to_bevy: BTreeMap::new(),
        });
        app.insert_resource(CamerasRes::default());
        app.insert_resource(LightsRes::default());
        app.insert_resource(MechanicsRes::default());
        app.insert_resource(InputQueueRes::default());
        app.insert_resource(EventsRes::default());

        app.edit_schedule(FixedUpdate, |schedule| {
            schedule.set_executor(SingleThreadedExecutor::new());
            schedule.set_build_settings(ScheduleBuildSettings {
                shuffle_seed: config.schedule_shuffle_seed,
                ..Default::default()
            });
        });

        app.add_systems(
            FixedUpdate,
            (
                apply_scheduled_inputs,
                execute_mechanics,
                integrate_kinematics,
                sync_world_aabbs_and_registry,
                advance_fixed_clock,
            )
                .chain(),
        );
        app.add_systems(PostUpdate, refresh_world_positions_from_global_transform);

        app.finish();
        app.cleanup();
        // Prime Bevy's TimePlugin (its first update initializes Real time with dt=0).
        app.update();

        let rng = WorldRng::new(config.seed);
        Ok(Self { app, config, rng })
    }

    pub(crate) fn config(&self) -> &GeraConfig {
        &self.config
    }

    pub(crate) fn spawn_entity(&mut self, spawn: EntitySpawn) -> Result<EntityId, GeraError> {
        if spawn.name.trim().is_empty() {
            return Err(GeraError::InvalidEntityName(spawn.name));
        }

        if self
            .app
            .world()
            .resource::<RegistryRes>()
            .0
            .entity_by_name(&spawn.name)
            .is_some()
        {
            return Err(GeraError::DuplicateEntityName(spawn.name));
        }

        let id = {
            let mut map = self.app.world_mut().resource_mut::<EntityMapRes>();
            let id = EntityId(map.next_id);
            map.next_id = map.next_id.saturating_add(1);
            id
        };

        self.spawn_entity_with_id(id, spawn);
        Ok(id)
    }

    fn spawn_entity_with_id(&mut self, id: EntityId, spawn: EntitySpawn) {
        let bevy_tf = to_bevy_transform(&spawn.transform);
        let global_tf = GlobalTransform::from(bevy_tf);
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

        let bevy_entity = self
            .app
            .world_mut()
            .spawn((meta, kin, bevy_tf, global_tf))
            .id();

        self.app
            .world_mut()
            .resource_mut::<EntityMapRes>()
            .gera_to_bevy
            .insert(id, bevy_entity);

        self.app.world_mut().resource_mut::<RegistryRes>().0.register(
            id,
            spawn.name,
            &spawn.tags,
            comp_keys,
            spawn.transform.position,
        );
    }

    pub(crate) fn despawn_entity(&mut self, id: EntityId) -> Result<(), GeraError> {
        let bevy_entity = self
            .app
            .world_mut()
            .resource_mut::<EntityMapRes>()
            .gera_to_bevy
            .remove(&id)
            .ok_or(GeraError::EntityNotFound(id))?;

        self.app
            .world_mut()
            .resource_mut::<RegistryRes>()
            .0
            .unregister(id);

        let _ = self.app.world_mut().despawn(bevy_entity);
        Ok(())
    }

    pub(crate) fn set_entity_transform(
        &mut self,
        id: EntityId,
        transform: Transform3d,
    ) -> Result<(), GeraError> {
        let bevy_entity = self
            .app
            .world()
            .resource::<EntityMapRes>()
            .gera_to_bevy
            .get(&id)
            .copied()
            .ok_or(GeraError::EntityNotFound(id))?;

        let bevy_tf = to_bevy_transform(&transform);
        let global_tf = GlobalTransform::from(bevy_tf);

        let mut entity_mut = self
            .app
            .world_mut()
            .get_entity_mut(bevy_entity)
            .map_err(|_| GeraError::EntityNotFound(id))?;

        if let Some(mut meta) = entity_mut.get_mut::<GeraEntityMeta>() {
            meta.transform3d = transform;
            meta.world_aabb = meta.local_aabb.transformed(&transform);
        }
        if let Some(mut tf) = entity_mut.get_mut::<Transform>() {
            *tf = bevy_tf;
        }
        if let Some(mut gtf) = entity_mut.get_mut::<GlobalTransform>() {
            *gtf = global_tf;
        }

        self.app
            .world_mut()
            .resource_mut::<RegistryRes>()
            .0
            .update_position(id, transform.position);
        Ok(())
    }

    pub(crate) fn set_entity_velocity(
        &mut self,
        id: EntityId,
        velocity: Option<[f32; 3]>,
    ) -> Result<(), GeraError> {
        let bevy_entity = self
            .app
            .world()
            .resource::<EntityMapRes>()
            .gera_to_bevy
            .get(&id)
            .copied()
            .ok_or(GeraError::EntityNotFound(id))?;

        let mut entity_mut = self
            .app
            .world_mut()
            .get_entity_mut(bevy_entity)
            .map_err(|_| GeraError::EntityNotFound(id))?;

        if let Some(mut kin) = entity_mut.get_mut::<GeraKinematics>() {
            kin.velocity = velocity;
        }
        Ok(())
    }

    pub(crate) fn set_entity_component(
        &mut self,
        id: EntityId,
        key: String,
        value: serde_json::Value,
    ) -> Result<(), GeraError> {
        let bevy_entity = self
            .app
            .world()
            .resource::<EntityMapRes>()
            .gera_to_bevy
            .get(&id)
            .copied()
            .ok_or(GeraError::EntityNotFound(id))?;

        let mut entity_mut = self
            .app
            .world_mut()
            .get_entity_mut(bevy_entity)
            .map_err(|_| GeraError::EntityNotFound(id))?;

        if let Some(mut meta) = entity_mut.get_mut::<GeraEntityMeta>() {
            meta.components.insert(key.clone(), value);
        }

        self.app
            .world_mut()
            .resource_mut::<RegistryRes>()
            .0
            .add_component_key(id, key);
        Ok(())
    }

    pub(crate) fn spawn_camera(&mut self, camera: CameraSnapshot) -> Result<(), GeraError> {
        let mut cams = self.app.world_mut().resource_mut::<CamerasRes>();
        if cams.0.iter().any(|c| c.name == camera.name) {
            return Err(GeraError::DuplicateCameraName(camera.name));
        }
        cams.0.push(camera);
        Ok(())
    }

    pub(crate) fn spawn_light(&mut self, light: LightSnapshot) -> Result<(), GeraError> {
        let mut lights = self.app.world_mut().resource_mut::<LightsRes>();
        if lights.0.iter().any(|l| l.name == light.name) {
            return Err(GeraError::DuplicateLightName(light.name));
        }
        lights.0.push(light);
        Ok(())
    }

    pub(crate) fn register_mechanic(&mut self, mechanic: MechanicSpec) {
        self.app
            .world_mut()
            .resource_mut::<MechanicsRes>()
            .0
            .push(mechanic);
    }

    pub(crate) fn mechanics(&self) -> &[MechanicSpec] {
        &self.app.world().resource::<MechanicsRes>().0
    }

    pub(crate) fn inject_input(&mut self, event: InputEvent) {
        let current_tick = self.app.world().resource::<ClockRes>().0.tick;
        let mut queue = self.app.world_mut().resource_mut::<InputQueueRes>();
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

    pub(crate) fn active_inputs(&self) -> &BTreeMap<String, InputEvent> {
        &self.app.world().resource::<InputQueueRes>().active
    }

    pub(crate) fn input_log(&self) -> &[InputEvent] {
        &self.app.world().resource::<InputQueueRes>().log
    }

    pub(crate) fn emitted_events(&self) -> &[EmittedEvent] {
        &self.app.world().resource::<EventsRes>().0
    }

    pub(crate) fn step_tick(&mut self) {
        self.app.update();
    }

    pub(crate) fn clock(&self) -> &FixedClock {
        &self.app.world().resource::<ClockRes>().0
    }

    pub(crate) fn rng(&mut self) -> &mut WorldRng {
        &mut self.rng
    }

    pub(crate) fn registry(&self) -> &SemanticRegistry {
        &self.app.world().resource::<RegistryRes>().0
    }

    pub(crate) fn entity_snapshot(&self, id: EntityId) -> Option<EntitySnapshot> {
        let bevy_entity = self
            .app
            .world()
            .resource::<EntityMapRes>()
            .gera_to_bevy
            .get(&id)
            .copied()?;

        let world = self.app.world();
        let meta = world.get::<GeraEntityMeta>(bevy_entity)?;
        let kin = world.get::<GeraKinematics>(bevy_entity)?;
        let gtf = world.get::<GlobalTransform>(bevy_entity)?;
        let wpos = gtf.translation();

        Some(EntitySnapshot {
            id: meta.id,
            name: meta.name.clone(),
            tags: meta.tags.clone(),
            transform: meta.transform3d,
            world_position: [wpos.x, wpos.y, wpos.z],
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
        let world = self.app.world();
        let clock = world.resource::<ClockRes>().0;
        let gravity = world.resource::<GravityRes>().0;
        let entity_map = world.resource::<EntityMapRes>();

        let mut entities = Vec::with_capacity(entity_map.gera_to_bevy.len());
        for &id in entity_map.gera_to_bevy.keys() {
            if let Some(snap) = self.entity_snapshot(id) {
                entities.push(snap);
            }
        }

        let cameras = world.resource::<CamerasRes>().0.clone();
        let lights = world.resource::<LightsRes>().0.clone();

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
        let world = self.app.world();
        let clock = world.resource::<ClockRes>().0;
        let gravity = world.resource::<GravityRes>().0;
        let entity_map = world.resource::<EntityMapRes>();

        let mut entities = Vec::with_capacity(entity_map.gera_to_bevy.len());
        for (&id, &bevy_entity) in &entity_map.gera_to_bevy {
            if let (Some(meta), Some(kin)) = (
                world.get::<GeraEntityMeta>(bevy_entity),
                world.get::<GeraKinematics>(bevy_entity),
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

        let cameras = world.resource::<CamerasRes>().0.clone();
        let lights = world.resource::<LightsRes>().0.clone();
        let mechanics = world.resource::<MechanicsRes>().0.clone();
        let input_queue = world.resource::<InputQueueRes>();
        let emitted_events = world.resource::<EventsRes>().0.clone();

        WorldCheckpoint {
            config: self.config,
            clock,
            gravity,
            rng: self.rng.clone(),
            next_entity_id: entity_map.next_id,
            entities,
            cameras,
            lights,
            mechanics,
            pending_inputs: input_queue.pending.clone(),
            active_inputs: input_queue.active.clone(),
            input_log: input_queue.log.clone(),
            emitted_events,
        }
    }

    pub(crate) fn restore_checkpoint(&mut self, cp: &WorldCheckpoint) -> Result<(), GeraError> {
        let existing: Vec<Entity> = self
            .app
            .world()
            .resource::<EntityMapRes>()
            .gera_to_bevy
            .values()
            .copied()
            .collect();

        for entity in existing {
            let _ = self.app.world_mut().despawn(entity);
        }

        {
            let world = self.app.world_mut();
            world.resource_mut::<EntityMapRes>().gera_to_bevy.clear();
            world.resource_mut::<EntityMapRes>().next_id = cp.next_entity_id;
            *world.resource_mut::<RegistryRes>() = RegistryRes::default();
            world.resource_mut::<ClockRes>().0 = cp.clock;
            world.resource_mut::<GravityRes>().0 = cp.gravity;
            world.resource_mut::<CamerasRes>().0 = cp.cameras.clone();
            world.resource_mut::<LightsRes>().0 = cp.lights.clone();
            world.resource_mut::<MechanicsRes>().0 = cp.mechanics.clone();
            {
                let mut iq = world.resource_mut::<InputQueueRes>();
                iq.pending = cp.pending_inputs.clone();
                iq.active = cp.active_inputs.clone();
                iq.log = cp.input_log.clone();
            }
            world.resource_mut::<EventsRes>().0 = cp.emitted_events.clone();
        }

        self.config = cp.config;
        self.rng = cp.rng.clone();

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

fn to_bevy_transform(tf: &Transform3d) -> Transform {
    let rotation = Quat::from_euler(
        EulerRot::XYZ,
        tf.rotation_deg[0].to_radians(),
        tf.rotation_deg[1].to_radians(),
        tf.rotation_deg[2].to_radians(),
    );
    Transform {
        translation: Vec3::from_array(tf.position),
        rotation,
        scale: Vec3::from_array(tf.scale),
    }
}

fn apply_scheduled_inputs(clock: Res<ClockRes>, mut queue: ResMut<InputQueueRes>) {
    let current_tick = clock.0.tick;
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

fn execute_mechanics(
    clock: Res<ClockRes>,
    mechanics: Res<MechanicsRes>,
    inputs: Res<InputQueueRes>,
    mut registry: ResMut<RegistryRes>,
    entity_map: Res<EntityMapRes>,
    mut events: ResMut<EventsRes>,
    mut query: Query<(&mut GeraEntityMeta, &mut GeraKinematics)>,
) {
    let tick = clock.0.tick;

    for mech in &mechanics.0 {
        if !mech.enabled {
            continue;
        }

        let triggered = match &mech.trigger {
            TriggerSpec::OnTick => true,
            TriggerSpec::OnInput { action, selector } => {
                let is_active = inputs.active.get(action).is_some_and(|ev| ev.pressed);
                if !is_active {
                    false
                } else if let Some(sel_str) = selector {
                    Selector::parse(sel_str)
                        .map(|sel| !registry.0.query(&sel).is_empty())
                        .unwrap_or(false)
                } else {
                    true
                }
            }
            TriggerSpec::OnContact { .. } | TriggerSpec::OnNear { .. } => false,
        };

        if !triggered {
            continue;
        }

        for action in &mech.actions {
            match action {
                ActionSpec::Move { target, velocity } => {
                    if let Ok(sel) = Selector::parse(target) {
                        for id in registry.0.query(&sel) {
                            if let Some(&bevy_e) = entity_map.gera_to_bevy.get(&id)
                                && let Ok((_, mut kin)) = query.get_mut(bevy_e)
                            {
                                kin.velocity = Some(*velocity);
                            }
                        }
                    }
                }
                ActionSpec::ApplyImpulse { target, impulse } => {
                    if let Ok(sel) = Selector::parse(target) {
                        for id in registry.0.query(&sel) {
                            if let Some(&bevy_e) = entity_map.gera_to_bevy.get(&id)
                                && let Ok((_, mut kin)) = query.get_mut(bevy_e)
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
                        let matched = registry.0.query(&sel);
                        for id in matched {
                            if let Some(&bevy_e) = entity_map.gera_to_bevy.get(&id)
                                && let Ok((mut meta, _)) = query.get_mut(bevy_e)
                            {
                                meta.components.insert(component.clone(), value.clone());
                                registry.0.add_component_key(id, component.clone());
                            }
                        }
                    }
                }
                ActionSpec::EmitEvent { name, payload } => {
                    events.0.push(EmittedEvent {
                        tick,
                        name: name.clone(),
                        payload: payload.clone(),
                    });
                }
                ActionSpec::Spawn { .. } | ActionSpec::Despawn { .. } => {}
            }
        }
    }
}

fn advance_fixed_clock(mut clock: ResMut<ClockRes>) {
    clock.0.advance_one_tick();
}

fn integrate_kinematics(
    clock: Res<ClockRes>,
    gravity: Res<GravityRes>,
    mut query: Query<(&mut GeraEntityMeta, &mut GeraKinematics, &mut Transform)>,
) {
    let dt = clock.0.dt_secs;
    let g = gravity.0;

    for (mut meta, mut kin, mut tf) in &mut query {
        if !kin.dynamic && kin.velocity.is_none() {
            continue;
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

        tf.translation = Vec3::from_array(meta.transform3d.position);
    }
}

fn sync_world_aabbs_and_registry(
    mut registry: ResMut<RegistryRes>,
    mut query: Query<&mut GeraEntityMeta>,
) {
    for mut meta in &mut query {
        meta.world_aabb = meta.local_aabb.transformed(&meta.transform3d);
        registry
            .0
            .update_position(meta.id, meta.transform3d.position);
    }
}

fn refresh_world_positions_from_global_transform(
    mut registry: ResMut<RegistryRes>,
    query: Query<(&GeraEntityMeta, &GlobalTransform)>,
) {
    for (meta, gtf) in &query {
        let p = gtf.translation();
        registry.0.update_position(meta.id, [p.x, p.y, p.z]);
    }
}
