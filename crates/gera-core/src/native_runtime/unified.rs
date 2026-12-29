use std::collections::BTreeMap;

use super::{
    AudioRes, BTreeSet, BodyDesc, BodyType, CamerasRes, ClockRes, ColliderShape, ContactRecord,
    EmittedEvent, EntityCheckpoint, EntityId, EntityMapRes, EntitySpawn, EulerRot, EventsRes,
    FixedClock, GeraConfig, GeraEntityMeta, GeraError, GeraKinematics, GravityRes, InputEvent,
    InputQueueRes, LightsRes, MechanicsRes, NativeEcsRuntime, PhysicsConfig, PhysicsRes, Quat,
    RegistryRes, Vec3, World, WorldCheckpoint, spawn_world_entity,
};
use crate::unified::{
    ANGULAR_VELOCITY_COMPONENT, AppExtension, EnvironmentUpdate, ExtensionCheckpoint,
    SimulationAccess,
};

pub(crate) struct ExtensionRes {
    ext: Box<dyn AppExtension>,
    config: GeraConfig,
}

pub(crate) struct PendingReset {
    pub seed: u64,
}
pub(crate) struct PendingGravity(pub [f32; 3]);

impl NativeEcsRuntime {
    pub(crate) fn extension_checkpoint(&self) -> Option<ExtensionCheckpoint> {
        self.world
            .get_resource::<ExtensionRes>()
            .map(|e| e.ext.checkpoint())
    }

    pub(crate) fn unified_contacts(&self) -> Option<Vec<ContactRecord>> {
        self.world
            .get_resource::<ExtensionRes>()
            .map(|_| self.contacts())
    }

    pub(crate) fn restore_extension(&mut self, cp: &WorldCheckpoint) -> Result<(), GeraError> {
        match (&cp.extension, self.world.get_resource_mut::<ExtensionRes>()) {
            (Some(saved), Some(current)) => {
                current.ext.restore(saved)?;
                current.config = cp.config;
            }
            (Some(_), None) => {
                return Err(GeraError::Unified(
                    "контрольная точка содержит расширение, не подключённое к GeraApp".to_owned(),
                ));
            }
            (None, Some(_)) => {
                self.world.remove_resource::<ExtensionRes>();
            }
            (None, None) => {}
        }
        self.world.remove_resource::<PendingReset>();
        self.world.remove_resource::<PendingGravity>();
        Ok(())
    }

    pub(crate) fn attach_extension(&mut self, ext: Box<dyn AppExtension>) -> Result<(), GeraError> {
        if self.world.get_resource::<ExtensionRes>().is_some() {
            return Err(GeraError::Unified(
                "к GeraApp уже подключено расширение".to_owned(),
            ));
        }
        self.world.insert_resource(ExtensionRes {
            ext,
            config: self.config,
        });
        Ok(())
    }

    pub(crate) fn extension(&self) -> Option<&dyn AppExtension> {
        self.world
            .get_resource::<ExtensionRes>()
            .map(|e| e.ext.as_ref())
    }

    pub(crate) fn extension_mut(&mut self) -> Option<&mut (dyn AppExtension + 'static)> {
        match self.world.get_resource_mut::<ExtensionRes>() {
            Some(e) => Some(e.ext.as_mut()),
            None => None,
        }
    }

    pub(crate) fn all_entities(&self) -> Vec<EntityCheckpoint> {
        collect_entities(&self.world)
    }
}

fn entity_checkpoint(world: &World, id: EntityId) -> Option<EntityCheckpoint> {
    let e = *world.get_resource::<EntityMapRes>()?.gera_to_ecs.get(&id)?;
    let meta = world.get::<GeraEntityMeta>(e)?;
    let kin = world.get::<GeraKinematics>(e)?;
    Some(EntityCheckpoint {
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
    })
}

fn collect_entities(world: &World) -> Vec<EntityCheckpoint> {
    world
        .get_resource::<EntityMapRes>()
        .map(|m| {
            m.gera_to_ecs
                .keys()
                .filter_map(|&id| entity_checkpoint(world, id))
                .collect()
        })
        .unwrap_or_default()
}

fn remove_entity(world: &mut World, id: EntityId) -> Result<(), GeraError> {
    let e = world
        .get_resource_mut::<EntityMapRes>()
        .and_then(|m| m.gera_to_ecs.remove(&id))
        .ok_or(GeraError::EntityNotFound(id))?;
    if let Some(reg) = world.get_resource_mut::<RegistryRes>() {
        reg.0.unregister(id);
    }
    world.despawn(e);
    Ok(())
}

struct Access<'a> {
    world: &'a mut World,
    config: GeraConfig,
}

impl SimulationAccess for Access<'_> {
    fn clock(&self) -> FixedClock {
        self.world
            .get_resource::<ClockRes>()
            .map(|c| c.0)
            .unwrap_or_else(|| FixedClock::new(self.config.fixed_hz))
    }
    fn config(&self) -> GeraConfig {
        self.config
    }
    fn gravity(&self) -> [f32; 3] {
        self.world
            .get_resource::<GravityRes>()
            .map_or(self.config.gravity, |g| g.0)
    }
    fn entities(&self) -> Vec<EntityCheckpoint> {
        collect_entities(self.world)
    }
    fn entity(&self, id: EntityId) -> Option<EntityCheckpoint> {
        entity_checkpoint(self.world, id)
    }
    fn active_inputs(&self) -> BTreeMap<String, InputEvent> {
        self.world
            .get_resource::<InputQueueRes>()
            .map(|q| q.active.clone())
            .unwrap_or_default()
    }
    fn contacts(&self) -> Vec<ContactRecord> {
        self.world
            .get_resource::<PhysicsRes>()
            .map(|p| p.contacts.clone())
            .unwrap_or_default()
    }

    fn update_entity(&mut self, ent: EntityCheckpoint) -> Result<(), GeraError> {
        let e = self
            .world
            .get_resource::<EntityMapRes>()
            .and_then(|m| m.gera_to_ecs.get(&ent.id))
            .copied()
            .ok_or(GeraError::EntityNotFound(ent.id))?;
        let meta = self
            .world
            .get_mut::<GeraEntityMeta>(e)
            .ok_or(GeraError::EntityNotFound(ent.id))?;
        let reindex = meta.tags != ent.tags || !meta.components.keys().eq(ent.components.keys());
        meta.tags = ent.tags;
        meta.transform3d = ent.transform;
        meta.local_aabb = ent.local_aabb;
        meta.world_aabb = ent.local_aabb.transformed(&ent.transform);
        meta.mesh = ent.mesh;
        meta.material = ent.material;
        meta.components = ent.components;
        let register = if reindex {
            Some((
                meta.name.clone(),
                meta.tags.clone(),
                meta.components.keys().cloned().collect::<Vec<_>>(),
            ))
        } else {
            None
        };
        if let Some(k) = self.world.get_mut::<GeraKinematics>(e) {
            k.velocity = ent.velocity;
            k.dynamic = ent.dynamic;
            k.gravity_scale = ent.gravity_scale;
        }
        if let Some(reg) = self.world.get_resource_mut::<RegistryRes>() {
            if let Some((name, tags, comps)) = register {
                reg.0.unregister(ent.id);
                reg.0
                    .register(ent.id, name, &tags, comps, ent.transform.position);
            } else {
                reg.0.update_position(ent.id, ent.transform.position);
            }
        }
        Ok(())
    }

    fn spawn(&mut self, spawn: EntitySpawn) -> Result<EntityId, GeraError> {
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
        let map = self
            .world
            .get_resource_mut::<EntityMapRes>()
            .ok_or_else(|| GeraError::InvalidConfig("missing EntityMapRes".to_owned()))?;
        let id = EntityId(map.next_id);
        map.next_id = map.next_id.saturating_add(1);
        spawn_world_entity(self.world, id, spawn);
        Ok(id)
    }

    fn despawn(&mut self, id: EntityId) -> Result<(), GeraError> {
        remove_entity(self.world, id)
    }

    fn emit(&mut self, event: EmittedEvent) {
        if let Some(ev) = self.world.get_resource_mut::<EventsRes>() {
            ev.0.push(event);
        }
    }

    fn set_environment(&mut self, env: EnvironmentUpdate) {
        if let Some(g) = env.gravity {
            self.world.insert_resource(GravityRes(g));
            self.world.insert_resource(PendingGravity(g));
            self.config.gravity = g;
        }
        if let Some(c) = env.cameras {
            self.world.insert_resource(CamerasRes(c));
        }
        if let Some(l) = env.lights {
            self.world.insert_resource(LightsRes(l));
        }
        if let Some(m) = env.mechanics {
            self.world.insert_resource(MechanicsRes(m));
        }
        if let Some(audio) = env.audio {
            self.world.insert_resource(AudioRes {
                engine: crate::audio::engine_from_spec(
                    audio.as_ref(),
                    self.config.fixed_hz,
                    self.config.seed,
                ),
                scene: audio,
                once_fired: BTreeSet::new(),
            });
        }
    }

    fn reset_world(&mut self, fresh: &WorldCheckpoint) {
        self.world.clear_entities();
        self.world.insert_resource(EntityMapRes {
            next_id: fresh.next_entity_id,
            gera_to_ecs: BTreeMap::new(),
        });
        self.world.insert_resource(RegistryRes::default());
        for ent in &fresh.entities {
            spawn_world_entity(
                self.world,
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
        self.set_environment(EnvironmentUpdate {
            gravity: Some(fresh.gravity),
            cameras: Some(fresh.cameras.clone()),
            lights: Some(fresh.lights.clone()),
            mechanics: Some(fresh.mechanics.clone()),
            audio: Some(fresh.audio_scene.clone()),
        });
        self.world.insert_resource(EventsRes::default());
        if let Some(p) = self.world.get_resource_mut::<PhysicsRes>() {
            p.world.clear();
            p.contacts.clear();
            p.entity_names.clear();
        }
        self.fresh_rng();
    }

    fn fresh_rng(&mut self) {
        self.world.insert_resource(PendingReset {
            seed: self.config.seed,
        });
    }
}

pub(crate) fn uses_xpbd(world: &World) -> bool {
    world
        .get_resource::<ExtensionRes>()
        .is_some_and(|e| e.ext.xpbd())
}

pub(crate) fn run_before_physics(world: &mut World) {
    let Some(mut res) = world.remove_resource::<ExtensionRes>() else {
        return;
    };
    {
        let mut access = Access {
            world,
            config: res.config,
        };
        res.ext.before_physics(&mut access);
        res.config = access.config;
    }
    world.insert_resource(res);
}

pub(crate) fn run_after_physics(world: &mut World) {
    if world.get_resource::<ExtensionRes>().is_none() {
        return;
    }
    let Some(mut res) = world.remove_resource::<ExtensionRes>() else {
        return;
    };
    let contacts = world
        .get_resource::<PhysicsRes>()
        .map(|p| p.contacts.clone())
        .unwrap_or_default();
    {
        let mut access = Access {
            world,
            config: res.config,
        };
        res.ext.after_physics(&mut access, &contacts);
        res.config = access.config;
    }
    world.insert_resource(res);
}

fn component_f32(e: &EntityCheckpoint, key: &str, default: f32) -> f32 {
    e.components
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn rotation(e: &EntityCheckpoint) -> Quat {
    let r = e.transform.rotation_deg;
    if r == [0.0; 3] {
        Quat::IDENTITY
    } else {
        Quat::from_euler(
            EulerRot::XYZ,
            r[0].to_radians(),
            r[1].to_radians(),
            r[2].to_radians(),
        )
    }
}

pub(crate) fn step_physics(world: &mut World) {
    let Some(mut phys) = world.remove_resource::<PhysicsRes>() else {
        return;
    };
    let clock = world
        .get_resource::<ClockRes>()
        .map(|c| c.0)
        .unwrap_or_else(|| FixedClock::new(60));
    let gravity = world
        .get_resource::<GravityRes>()
        .map_or([0.0, -9.81, 0.0], |g| g.0);
    let entities = collect_entities(world);
    let config = PhysicsConfig {
        gravity: Vec3::from_array(gravity),
        ..PhysicsConfig::default()
    };
    phys.world.clear();
    phys.world.set_config(config);
    phys.entity_names.clear();

    let mut offsets = Vec::with_capacity(entities.len());
    for e in &entities {
        let rot = rotation(e);
        let scale = Vec3::from_array(e.transform.scale);
        let local_min = Vec3::from_array(e.local_aabb.min);
        let local_max = Vec3::from_array(e.local_aabb.max);
        let offset = (local_min + local_max) * 0.5 * scale;
        let half = ((local_max - local_min) * 0.5 * scale.abs()).max(Vec3::splat(1e-4));
        offsets.push(offset);
        let shape = if let Some(r) = e
            .components
            .get("collider_sphere_radius")
            .and_then(serde_json::Value::as_f64)
            .filter(|r| r.is_finite() && *r > 0.0)
        {
            ColliderShape::Sphere { radius: r as f32 }
        } else {
            ColliderShape::Obb { half_extents: half }
        };
        let body_type = if e.dynamic {
            BodyType::Dynamic
        } else if e.velocity.is_some_and(|v| v != [0.0; 3]) {
            BodyType::Kinematic
        } else {
            BodyType::Static
        };
        let angular = e
            .components
            .get(ANGULAR_VELOCITY_COMPONENT)
            .and_then(|v| serde_json::from_value::<[f32; 3]>(v.clone()).ok())
            .unwrap_or([0.0; 3]);
        let h = phys.world.add_body(BodyDesc {
            position: Vec3::from_array(e.transform.position) + rot * offset,
            rotation: rot,
            linear_velocity: Vec3::from_array(e.velocity.unwrap_or([0.0; 3])),
            angular_velocity: Vec3::from_array(angular),
            mass: component_f32(e, "mass", 1.0).max(0.001),
            friction: component_f32(e, "friction", 0.5),
            restitution: component_f32(e, "restitution", 0.2),
            shape,
            body_type,
            is_sensor: e
                .components
                .get("is_sensor")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            user_id: e.id.0,
            ..BodyDesc::default()
        });
        if e.components
            .get("lock_rotation")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            phys.world.lock_rotation(h);
        }
        if e.gravity_scale != 1.0 {
            phys.world.set_gravity_scale(h, e.gravity_scale);
        }
        phys.entity_names.insert(e.id.0, e.name.clone());
    }

    let pool = phys.pool.clone();
    phys.world.step(clock.dt_secs, &pool);
    let solved = phys.world.contacts().to_vec();
    let detected = phys.world.resting_contacts(0.005);

    let mut contact_map: BTreeMap<(u64, u64), gera_physics::ContactEvent> = BTreeMap::new();
    for c in detected.into_iter().chain(solved) {
        contact_map.insert((c.user_id_a, c.user_id_b), c);
    }
    phys.contacts.clear();
    for c in contact_map.into_values() {
        phys.contacts.push(ContactRecord {
            entity_a: EntityId(c.user_id_a),
            entity_b: EntityId(c.user_id_b),
            name_a: phys
                .entity_names
                .get(&c.user_id_a)
                .cloned()
                .unwrap_or_default(),
            name_b: phys
                .entity_names
                .get(&c.user_id_b)
                .cloned()
                .unwrap_or_default(),
            normal: c.normal.to_array(),
            penetration: c.penetration,
            point: c.point.to_array(),
            is_sensor: c.is_sensor,
        });
    }

    let bodies = phys.world.bodies();
    let mut angular_added = Vec::new();
    for (i, e) in entities.iter().enumerate() {
        if !e.dynamic && !e.velocity.is_some_and(|v| v != [0.0; 3]) {
            continue;
        }
        let Some(ecs) = world
            .get_resource::<EntityMapRes>()
            .and_then(|m| m.gera_to_ecs.get(&e.id))
            .copied()
        else {
            continue;
        };
        let locked = e
            .components
            .get("lock_rotation")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let old_rot = rotation(e);
        let mut new_rot = bodies.rotations[i];
        let mut angular = bodies.angular_velocities[i];
        if locked || !e.dynamic {
            new_rot = old_rot;
            angular = Vec3::ZERO;
        }
        if let Some(meta) = world.get_mut::<GeraEntityMeta>(ecs) {
            meta.transform3d.position = (bodies.positions[i] - new_rot * offsets[i]).to_array();
            if e.dynamic && !locked && new_rot != old_rot {
                let (x, y, z) = new_rot.to_euler(EulerRot::XYZ);
                meta.transform3d.rotation_deg = [x.to_degrees(), y.to_degrees(), z.to_degrees()];
            }
            if e.dynamic {
                let v = angular.to_array();
                let present = meta.components.contains_key(ANGULAR_VELOCITY_COMPONENT);
                if v != [0.0; 3] || present {
                    meta.components
                        .insert(ANGULAR_VELOCITY_COMPONENT.to_owned(), serde_json::json!(v));
                    if !present {
                        angular_added.push(e.id);
                    }
                }
            }
        }
        if e.dynamic
            && let Some(k) = world.get_mut::<GeraKinematics>(ecs)
        {
            k.velocity = Some(bodies.linear_velocities[i].to_array());
        }
    }
    if let Some(reg) = world.get_resource_mut::<RegistryRes>() {
        for id in angular_added {
            reg.0
                .add_component_key(id, ANGULAR_VELOCITY_COMPONENT.to_owned());
        }
    }
    world.insert_resource(phys);
}
