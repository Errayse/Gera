use std::collections::BTreeMap;
use std::time::Duration;

use bevy_app::{App, FixedUpdate, PostUpdate};
use bevy_ecs::component::Component;
use bevy_ecs::entity::Entity;
use bevy_ecs::resource::Resource;
use bevy_ecs::schedule::IntoScheduleConfigs;
use bevy_ecs::system::{Query, Res, ResMut};
use bevy_math::{EulerRot, Quat, Vec3};
use bevy_time::{Fixed, Time, TimePlugin, TimeUpdateStrategy};
use bevy_transform::TransformPlugin;
use bevy_transform::components::{GlobalTransform, Transform};

use crate::clock::FixedClock;
use crate::registry::SemanticRegistry;
use crate::rng::WorldRng;
use crate::types::{
    Aabb3d, CameraSnapshot, EntityId, EntitySnapshot, EntitySpawn, LightSnapshot, Transform3d,
    WorldSnapshot,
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

#[derive(Component)]
struct GeraEntityMeta {
    id: EntityId,
    name: String,
    tags: Vec<String>,
    transform3d: Transform3d,
    local_aabb: Aabb3d,
    world_aabb: Aabb3d,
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

        app.add_systems(
            FixedUpdate,
            (
                advance_fixed_clock,
                integrate_kinematics,
                sync_world_aabbs_and_registry,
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

        Ok(id)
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
            components: meta.components.clone(),
        })
    }

    pub(crate) fn snapshot(&self) -> WorldSnapshot {
        let world = self.app.world();
        let clock = world.resource::<ClockRes>().0;
        let gravity = world.resource::<GravityRes>().0;
        let entity_ids: Vec<EntityId> = world
            .resource::<EntityMapRes>()
            .gera_to_bevy
            .keys()
            .copied()
            .collect();

        let entities: Vec<EntitySnapshot> = entity_ids
            .into_iter()
            .filter_map(|id| self.entity_snapshot(id))
            .collect();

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
