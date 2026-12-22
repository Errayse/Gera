use std::collections::{BTreeMap, BTreeSet};

use gera_schema::{EntitySpec, TransformSpec};
use serde::{Deserialize, Serialize};

use crate::SceneError;

/// Declarative reusable prefab made of one or more `EntitySpec`s.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefabSpec {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub entities: Vec<EntitySpec>,
}

/// Instantiation parameters when stamping a prefab into a scene.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrefabInstanceOptions {
    /// Prefix prepended as `{prefix}_{entity_name}` (or replaces name if prefab has 1 entity and `exact_name` is desired).
    pub prefix: String,
    #[serde(default)]
    pub offset: [f32; 3],
    #[serde(default)]
    pub extra_tags: Vec<String>,
    #[serde(default)]
    pub component_overrides: BTreeMap<String, serde_json::Value>,
}

/// Registry of named declarative prefabs.
#[derive(Debug, Default, Clone)]
pub struct PrefabRegistry {
    prefabs: BTreeMap<String, PrefabSpec>,
}

impl PrefabRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, prefab: PrefabSpec) -> Result<(), SceneError> {
        if self.prefabs.contains_key(&prefab.name) {
            return Err(SceneError::DuplicatePrefabName(prefab.name));
        }
        self.prefabs.insert(prefab.name.clone(), prefab);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&PrefabSpec> {
        self.prefabs.get(name)
    }

    /// Instantiate a registered prefab into concrete `EntitySpec`s with prefixed names,
    /// rewritten internal `@name` placement references, offset roots, extra tags, and component overrides.
    pub fn instantiate(
        &self,
        prefab_name: &str,
        opts: &PrefabInstanceOptions,
    ) -> Result<Vec<EntitySpec>, SceneError> {
        let prefab = self
            .prefabs
            .get(prefab_name)
            .ok_or_else(|| SceneError::PrefabNotFound(prefab_name.to_owned()))?;

        let local_names: BTreeSet<&str> = prefab.entities.iter().map(|e| e.name.as_str()).collect();
        let rename = |orig: &str| -> String {
            if opts.prefix.is_empty() {
                orig.to_owned()
            } else {
                format!("{}_{}", opts.prefix, orig)
            }
        };

        let mut out = Vec::with_capacity(prefab.entities.len());
        for entity in &prefab.entities {
            let mut cloned = entity.clone();
            cloned.name = rename(&entity.name);

            let has_internal_parent = if let Some(place) = &mut cloned.place {
                let target_raw = place.on.strip_prefix('@').unwrap_or(place.on.as_str());
                if local_names.contains(target_raw) {
                    place.on = format!("@{}", rename(target_raw));
                    true
                } else {
                    place.offset[0] += opts.offset[0];
                    place.offset[1] += opts.offset[1];
                    place.offset[2] += opts.offset[2];
                    false
                }
            } else {
                false
            };

            if cloned.place.is_none() && !has_internal_parent {
                let mut tf = cloned.transform.unwrap_or_else(TransformSpec::default);
                tf.position[0] += opts.offset[0];
                tf.position[1] += opts.offset[1];
                tf.position[2] += opts.offset[2];
                cloned.transform = Some(tf);
            }

            for tag in &opts.extra_tags {
                if !cloned.tags.contains(tag) {
                    cloned.tags.push(tag.clone());
                }
            }

            for (k, v) in &opts.component_overrides {
                cloned.components.insert(k.clone(), v.clone());
            }

            out.push(cloned);
        }

        Ok(out)
    }
}
