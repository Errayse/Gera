use std::collections::BTreeMap;

use gera_core::{CameraSnapshot, EntityId, EntitySpawn, GeraApp, GeraConfig, LightSnapshot};
use gera_schema::{CameraTarget, EntitySpec, SceneSpec};

use crate::SceneError;
use crate::placement::resolve_scene_placements;

/// Summary returned after loading a `SceneSpec` into a `GeraApp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedScene {
    pub name: String,
    pub entity_ids: BTreeMap<String, EntityId>,
    pub camera_count: usize,
    pub light_count: usize,
}

/// Create a headless `GeraApp` configured for `scene` and load all entities, lights, cameras, and mechanics.
pub fn spawn_scene_headless(
    scene: &SceneSpec,
    fixed_hz: u16,
    seed: u64,
) -> Result<(GeraApp, LoadedScene), SceneError> {
    let gravity = scene.gravity.unwrap_or([0.0, -9.81, 0.0]);
    spawn_scene_headless_with_config(
        scene,
        GeraConfig {
            fixed_hz,
            seed,
            gravity,
            schedule_shuffle_seed: None,
        },
    )
}

/// Create a headless `GeraApp` with an explicit `GeraConfig` (e.g. `schedule_shuffle_seed`).
pub fn spawn_scene_headless_with_config(
    scene: &SceneSpec,
    config: GeraConfig,
) -> Result<(GeraApp, LoadedScene), SceneError> {
    let mut app = GeraApp::headless(config)?;
    let loaded = load_scene_into_app(scene, &mut app)?;
    Ok((app, loaded))
}

/// Load a `SceneSpec` into an existing `GeraApp`, resolving relational AABB placement,
/// spawning entities (including mesh/material), lights, cameras, and registering mechanics.
pub fn load_scene_into_app(
    scene: &SceneSpec,
    app: &mut GeraApp,
) -> Result<LoadedScene, SceneError> {
    let placements = resolve_scene_placements(&scene.entities)?;
    let mut entity_ids: BTreeMap<String, EntityId> = BTreeMap::new();
    let mut entity_centers: BTreeMap<String, [f32; 3]> = BTreeMap::new();

    for resolved in placements {
        let spec = &scene.entities[resolved.index];
        let (velocity, dynamic, gravity_scale) = extract_kinematics(spec);

        let spawn = EntitySpawn {
            name: spec.name.clone(),
            tags: spec.tags.clone(),
            transform: resolved.transform,
            local_aabb: resolved.local_aabb,
            velocity,
            dynamic,
            gravity_scale,
            mesh: spec.mesh.clone(),
            material: spec.material.clone(),
            components: spec.components.clone(),
        };

        let id = app.spawn_entity(spawn)?;
        entity_ids.insert(spec.name.clone(), id);
        entity_centers.insert(spec.name.clone(), resolved.world_aabb.center());
    }

    for light in &scene.lights {
        app.spawn_light(LightSnapshot {
            name: light.name.clone(),
            kind: light.kind,
            color: light.color,
            intensity: light.intensity,
            position: light.position,
            direction: light.direction,
            shadows: light.shadows,
        })?;
    }

    for cam in &scene.cameras {
        let (look_at, look_at_entity) = match &cam.look_at {
            CameraTarget::Point(pt) => (*pt, None),
            CameraTarget::Entity(target_ref) => {
                let target_name = target_ref.strip_prefix('@').unwrap_or(target_ref.as_str());
                let center = entity_centers.get(target_name).copied().ok_or_else(|| {
                    SceneError::MissingCameraTarget {
                        camera: cam.name.clone(),
                        target: target_ref.clone(),
                    }
                })?;
                (center, Some(target_name.to_owned()))
            }
        };

        app.spawn_camera(CameraSnapshot {
            name: cam.name.clone(),
            position: cam.position,
            look_at,
            look_at_entity,
            fov_deg: cam.fov_deg,
            active: cam.active,
        })?;
    }

    for mechanic in &scene.mechanics {
        app.register_mechanic(mechanic.clone());
    }

    app.configure_audio(scene.audio.as_ref());

    Ok(LoadedScene {
        name: scene.name.clone(),
        entity_ids,
        camera_count: scene.cameras.len(),
        light_count: scene.lights.len(),
    })
}

fn extract_kinematics(spec: &EntitySpec) -> (Option<[f32; 3]>, bool, f32) {
    let velocity = spec.components.get("velocity").and_then(|val| {
        let arr = val.as_array()?;
        if arr.len() != 3 {
            return None;
        }
        Some([
            arr[0].as_f64()? as f32,
            arr[1].as_f64()? as f32,
            arr[2].as_f64()? as f32,
        ])
    });

    let dynamic = spec
        .components
        .get("dynamic")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let gravity_scale = spec
        .components
        .get("gravity_scale")
        .and_then(serde_json::Value::as_f64)
        .map_or(1.0, |v| v as f32);

    (velocity, dynamic, gravity_scale)
}
