use gera_schema::{EntitySpec, PlaceSpec, SceneSpec, TransformSpec};
use serde::{Deserialize, Serialize};

use crate::SceneError;

/// Declarative patch consisting of atomic operations over a `SceneSpec`.
/// Ideal for token-efficient iterative scene edits by AI agents.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenePatch {
    pub ops: Vec<PatchOp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchOp {
    AddEntity {
        entity: Box<EntitySpec>,
    },
    RemoveEntity {
        name: String,
    },
    SetTransform {
        name: String,
        transform: TransformSpec,
    },
    SetPlace {
        name: String,
        place: Option<PlaceSpec>,
    },
    AddTags {
        name: String,
        tags: Vec<String>,
    },
    RemoveTags {
        name: String,
        tags: Vec<String>,
    },
    SetComponent {
        name: String,
        component: String,
        value: serde_json::Value,
    },
    RemoveComponent {
        name: String,
        component: String,
    },
    SetGravity {
        gravity: Option<[f32; 3]>,
    },
}

/// Apply a `ScenePatch` to a `SceneSpec`, returning a new patched `SceneSpec`.
pub fn apply_patch(scene: &SceneSpec, patch: &ScenePatch) -> Result<SceneSpec, SceneError> {
    let mut patched = scene.clone();
    apply_patch_in_place(&mut patched, patch)?;
    Ok(patched)
}

/// Apply a `ScenePatch` directly to a mutable `SceneSpec`.
pub fn apply_patch_in_place(scene: &mut SceneSpec, patch: &ScenePatch) -> Result<(), SceneError> {
    for op in &patch.ops {
        match op {
            PatchOp::AddEntity { entity } => {
                if scene.entities.iter().any(|e| e.name == entity.name) {
                    return Err(SceneError::DuplicateEntityName(entity.name.clone()));
                }
                scene.entities.push((**entity).clone());
            }
            PatchOp::RemoveEntity { name } => {
                let target = name.strip_prefix('@').unwrap_or(name.as_str());
                let Some(pos) = scene.entities.iter().position(|e| e.name == target) else {
                    return Err(SceneError::PatchEntityNotFound(target.to_owned()));
                };
                scene.entities.remove(pos);
            }
            PatchOp::SetTransform { name, transform } => {
                let entity = find_entity_mut(scene, name)?;
                entity.transform = Some(transform.clone());
            }
            PatchOp::SetPlace { name, place } => {
                let entity = find_entity_mut(scene, name)?;
                entity.place = place.clone();
            }
            PatchOp::AddTags { name, tags } => {
                let entity = find_entity_mut(scene, name)?;
                for tag in tags {
                    if !entity.tags.contains(tag) {
                        entity.tags.push(tag.clone());
                    }
                }
            }
            PatchOp::RemoveTags { name, tags } => {
                let entity = find_entity_mut(scene, name)?;
                entity.tags.retain(|t| !tags.contains(t));
            }
            PatchOp::SetComponent {
                name,
                component,
                value,
            } => {
                let entity = find_entity_mut(scene, name)?;
                entity.components.insert(component.clone(), value.clone());
            }
            PatchOp::RemoveComponent { name, component } => {
                let entity = find_entity_mut(scene, name)?;
                entity.components.remove(component);
            }
            PatchOp::SetGravity { gravity } => {
                scene.gravity = *gravity;
            }
        }
    }
    Ok(())
}

fn find_entity_mut<'a>(
    scene: &'a mut SceneSpec,
    name: &str,
) -> Result<&'a mut EntitySpec, SceneError> {
    let target = name.strip_prefix('@').unwrap_or(name);
    scene
        .entities
        .iter_mut()
        .find(|e| e.name == target)
        .ok_or_else(|| SceneError::PatchEntityNotFound(target.to_owned()))
}
