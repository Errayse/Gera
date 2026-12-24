use std::collections::{BTreeMap, BTreeSet};

use gera_core::{
    Aabb3d, EntityId, EntitySnapshot, EntitySpawn, GeraApp, InputEvent, Transform3d,
    WorldCheckpoint, WorldSnapshot,
};
use gera_schema::{MaterialSpec, MeshSpec, Selector};
use serde::{Deserialize, Serialize};

use crate::InspectError;
use crate::spatial::{
    SpatialLintConfig, SpatialLintReport, lint_spatial_with_physics, snapshot_matches_selector,
};

const MAX_HISTORY_SNAPSHOTS: usize = 256;

/// Filtered entity row returned by `GeraInspector::query`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryEntityRow {
    pub id: EntityId,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform3d>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocity: Option<Option<[f32; 3]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aabb: Option<Aabb3d>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<Option<MeshSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material: Option<Option<MaterialSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<BTreeMap<String, serde_json::Value>>,
}

/// Result of `GeraInspector::query`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    pub tick: u64,
    pub selector: String,
    pub count: usize,
    pub entities: Vec<QueryEntityRow>,
}

/// Compact identifier for a despawned entity in a delta observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DespawnedEntity {
    pub id: EntityId,
    pub name: String,
}

/// Only the fields that changed for an entity between `from_tick` and `to_tick`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EntityDelta {
    pub id: EntityId,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform3d>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocity: Option<Option<[f32; 3]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aabb: Option<Aabb3d>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub components: Option<BTreeMap<String, Option<serde_json::Value>>>,
}

/// Delta-first observation payload returned by `GeraInspector::observe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObservationDelta {
    pub from_tick: u64,
    pub to_tick: u64,
    pub elapsed_secs: f64,
    pub spawned: Vec<EntitySnapshot>,
    pub despawned: Vec<DespawnedEntity>,
    pub changed: Vec<EntityDelta>,
}

/// Declarative runtime mutation applied through `GeraInspector::mutate`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Mutation {
    SetTransform {
        target: String,
        transform: Transform3d,
    },
    SetVelocity {
        target: String,
        velocity: Option<[f32; 3]>,
    },
    SetComponent {
        target: String,
        component: String,
        value: serde_json::Value,
    },
    Spawn {
        entity: Box<EntitySpawn>,
    },
    Despawn {
        target: String,
    },
}

/// Result of `GeraInspector::mutate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutationResult {
    pub tick: u64,
    pub affected_ids: Vec<EntityId>,
}

/// Result of `GeraInspector::step`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepResult {
    pub tick: u64,
    pub elapsed_secs: f64,
    pub ticks_advanced: u64,
}

/// Stateful inspector wrapping a `GeraApp` with delta-first observation history and transactional checkpoints.
pub struct GeraInspector {
    app: GeraApp,
    history: BTreeMap<u64, WorldSnapshot>,
    checkpoints: BTreeMap<u64, WorldCheckpoint>,
    next_checkpoint_id: u64,
    spatial_config: SpatialLintConfig,
}

impl GeraInspector {
    pub fn new(app: GeraApp) -> Self {
        let initial = app.snapshot();
        let mut history = BTreeMap::new();
        history.insert(initial.clock.tick, initial);
        Self {
            app,
            history,
            checkpoints: BTreeMap::new(),
            next_checkpoint_id: 1,
            spatial_config: SpatialLintConfig::default(),
        }
    }

    pub fn app(&self) -> &GeraApp {
        &self.app
    }

    pub fn app_mut(&mut self) -> &mut GeraApp {
        &mut self.app
    }

    pub fn into_app(self) -> GeraApp {
        self.app
    }

    pub fn set_spatial_config(&mut self, config: SpatialLintConfig) {
        self.spatial_config = config;
    }

    fn record_current_snapshot(&mut self) {
        let snap = self.app.snapshot();
        self.history.insert(snap.clock.tick, snap);
        while self.history.len() > MAX_HISTORY_SNAPSHOTS {
            if let Some(oldest_key) = self.history.keys().next().copied() {
                self.history.remove(&oldest_key);
            } else {
                break;
            }
        }
    }

    /// Query entities by semantic selector with optional short field projection:
    /// `transform`, `velocity`, `aabb`, `tags`, `components`, `mesh`, `material`.
    pub fn query(
        &self,
        selector_str: &str,
        fields: Option<&[String]>,
    ) -> Result<QueryResult, InspectError> {
        let parsed_selector = if selector_str.trim() == "*" {
            None
        } else {
            Some(Selector::parse(selector_str)?)
        };
        let include_all = fields.is_none();
        let mut field_set = BTreeSet::new();

        if let Some(list) = fields {
            for f in list {
                match f.as_str() {
                    "transform" | "velocity" | "aabb" | "tags" | "components" | "mesh"
                    | "material" => {
                        field_set.insert(f.as_str());
                    }
                    other => return Err(InspectError::InvalidField(other.to_owned())),
                }
            }
        }

        let ids: Vec<EntityId> = match &parsed_selector {
            Some(sel) => self.app.query_selector(sel),
            None => self
                .app
                .snapshot()
                .entities
                .into_iter()
                .map(|e| e.id)
                .collect(),
        };
        let mut entities = Vec::with_capacity(ids.len());

        for id in ids {
            if let Some(snap) = self.app.entity_snapshot(id) {
                entities.push(QueryEntityRow {
                    id: snap.id,
                    name: snap.name,
                    tags: (include_all || field_set.contains("tags")).then_some(snap.tags),
                    transform: (include_all || field_set.contains("transform"))
                        .then_some(snap.transform),
                    velocity: (include_all || field_set.contains("velocity"))
                        .then_some(snap.velocity),
                    aabb: (include_all || field_set.contains("aabb")).then_some(snap.world_aabb),
                    mesh: (include_all || field_set.contains("mesh")).then_some(snap.mesh),
                    material: (include_all || field_set.contains("material"))
                        .then_some(snap.material),
                    components: (include_all || field_set.contains("components"))
                        .then_some(snap.components),
                });
            }
        }

        Ok(QueryResult {
            tick: self.app.clock().tick,
            selector: selector_str.to_owned(),
            count: entities.len(),
            entities,
        })
    }

    /// Delta-first observation returning only spawned, despawned, and changed entities/fields since `since_tick`.
    pub fn observe(
        &self,
        since_tick: u64,
        selector_str: Option<&str>,
    ) -> Result<ObservationDelta, InspectError> {
        let selector = match selector_str {
            Some(s) if s.trim() != "*" => Some(Selector::parse(s)?),
            _ => None,
        };

        let current = self.app.snapshot();
        let baseline = self
            .history
            .range(..=since_tick)
            .next_back()
            .map(|(_, snap)| snap);

        let cur_allowed: Option<BTreeSet<EntityId>> = selector
            .as_ref()
            .map(|sel| snapshot_matches_selector(&current, sel));

        let Some(base) = baseline else {
            let spawned: Vec<EntitySnapshot> = current
                .entities
                .into_iter()
                .filter(|e| cur_allowed.as_ref().is_none_or(|s| s.contains(&e.id)))
                .collect();
            return Ok(ObservationDelta {
                from_tick: since_tick,
                to_tick: current.clock.tick,
                elapsed_secs: current.clock.elapsed_secs,
                spawned,
                despawned: Vec::new(),
                changed: Vec::new(),
            });
        };

        let base_allowed: Option<BTreeSet<EntityId>> = selector
            .as_ref()
            .map(|sel| snapshot_matches_selector(base, sel));

        let base_map: BTreeMap<EntityId, &EntitySnapshot> = base
            .entities
            .iter()
            .filter(|e| base_allowed.as_ref().is_none_or(|s| s.contains(&e.id)))
            .map(|e| (e.id, e))
            .collect();

        let cur_map: BTreeMap<EntityId, &EntitySnapshot> = current
            .entities
            .iter()
            .filter(|e| cur_allowed.as_ref().is_none_or(|s| s.contains(&e.id)))
            .map(|e| (e.id, e))
            .collect();

        let mut spawned = Vec::new();
        let mut despawned = Vec::new();
        let mut changed = Vec::new();

        for (&id, &cur_e) in &cur_map {
            match base_map.get(&id) {
                None => spawned.push(cur_e.clone()),
                Some(&base_e) => {
                    if let Some(delta) = diff_entity(base_e, cur_e) {
                        changed.push(delta);
                    }
                }
            }
        }

        for (&id, &base_e) in &base_map {
            if !cur_map.contains_key(&id) {
                despawned.push(DespawnedEntity {
                    id,
                    name: base_e.name.clone(),
                });
            }
        }

        Ok(ObservationDelta {
            from_tick: base.clock.tick,
            to_tick: current.clock.tick,
            elapsed_secs: current.clock.elapsed_secs,
            spawned,
            despawned,
            changed,
        })
    }

    /// AI-native audio inspection: active voices, per-bus RMS/peak dBFS, clipping, event log.
    pub fn audio(&self) -> gera_core::gera_audio::AudioInspection {
        self.app.audio_inspection()
    }

    /// Apply a mutation to the live world and update current tick snapshot.
    pub fn mutate(&mut self, mutation: Mutation) -> Result<MutationResult, InspectError> {
        let affected_ids = match mutation {
            Mutation::SetTransform { target, transform } => {
                let ids = self.resolve_target_ids(&target)?;
                for &id in &ids {
                    self.app.set_entity_transform(id, transform)?;
                }
                ids
            }
            Mutation::SetVelocity { target, velocity } => {
                let ids = self.resolve_target_ids(&target)?;
                for &id in &ids {
                    self.app.set_entity_velocity(id, velocity)?;
                }
                ids
            }
            Mutation::SetComponent {
                target,
                component,
                value,
            } => {
                let ids = self.resolve_target_ids(&target)?;
                for &id in &ids {
                    self.app
                        .set_entity_component(id, component.clone(), value.clone())?;
                }
                ids
            }
            Mutation::Spawn { entity } => {
                let id = self.app.spawn_entity(*entity)?;
                vec![id]
            }
            Mutation::Despawn { target } => {
                let ids = self.resolve_target_ids(&target)?;
                for &id in &ids {
                    self.app.despawn_entity(id)?;
                }
                ids
            }
        };

        self.record_current_snapshot();
        Ok(MutationResult {
            tick: self.app.clock().tick,
            affected_ids,
        })
    }

    fn resolve_target_ids(&self, target: &str) -> Result<Vec<EntityId>, InspectError> {
        if let Ok(raw_id) = target.parse::<u64>() {
            let id = EntityId(raw_id);
            if self.app.entity_snapshot(id).is_some() {
                return Ok(vec![id]);
            }
            return Err(InspectError::EntityNotFound(target.to_owned()));
        }

        if let Some(id) = self.app.entity_by_name(target) {
            return Ok(vec![id]);
        }

        let selector = Selector::parse(target)?;
        let ids = self.app.query_selector(&selector);
        if ids.is_empty() {
            return Err(InspectError::EntityNotFound(target.to_owned()));
        }
        Ok(ids)
    }

    pub fn inject_input(&mut self, event: InputEvent) {
        self.app.inject_input(event);
    }

    pub fn step(&mut self, ticks: u64) -> StepResult {
        for _ in 0..ticks {
            self.app.step_tick();
            self.record_current_snapshot();
        }
        let clock = self.app.clock();
        StepResult {
            tick: clock.tick,
            elapsed_secs: clock.elapsed_secs,
            ticks_advanced: ticks,
        }
    }

    /// Save a transactional checkpoint and return its numeric ID.
    pub fn snapshot(&mut self) -> u64 {
        let id = self.next_checkpoint_id;
        self.next_checkpoint_id = self.next_checkpoint_id.saturating_add(1);
        let cp = self.app.save_checkpoint();
        self.checkpoints.insert(id, cp);
        id
    }

    /// Restore the world to a previously saved checkpoint ID.
    pub fn restore(&mut self, id: u64) -> Result<(), InspectError> {
        let cp = self
            .checkpoints
            .get(&id)
            .cloned()
            .ok_or(InspectError::CheckpointNotFound(id))?;
        self.app.restore_checkpoint(&cp)?;
        let restored_tick = self.app.clock().tick;
        self.history.retain(|&t, _| t <= restored_tick);
        self.record_current_snapshot();
        Ok(())
    }

    /// Run the Spatial Contact Graph linter on the current world state.
    pub fn lint_spatial(
        &self,
        selector_str: Option<&str>,
    ) -> Result<SpatialLintReport, InspectError> {
        let selector = match selector_str {
            Some(s) if s.trim() != "*" => Some(Selector::parse(s)?),
            _ => None,
        };
        let snap = self.app.snapshot();
        let physics_contacts = self.app.contacts();
        Ok(lint_spatial_with_physics(
            &snap,
            selector.as_ref(),
            self.spatial_config,
            physics_contacts,
        ))
    }
}

fn diff_entity(base: &EntitySnapshot, cur: &EntitySnapshot) -> Option<EntityDelta> {
    let transform = (base.transform != cur.transform).then_some(cur.transform);
    let velocity = (base.velocity != cur.velocity).then_some(cur.velocity);
    let aabb = (base.world_aabb != cur.world_aabb).then_some(cur.world_aabb);
    let tags = (base.tags != cur.tags).then_some(cur.tags.clone());

    let mut comp_diff: BTreeMap<String, Option<serde_json::Value>> = BTreeMap::new();
    for (k, v) in &cur.components {
        if base.components.get(k) != Some(v) {
            comp_diff.insert(k.clone(), Some(v.clone()));
        }
    }
    for k in base.components.keys() {
        if !cur.components.contains_key(k) {
            comp_diff.insert(k.clone(), None);
        }
    }
    let components = (!comp_diff.is_empty()).then_some(comp_diff);

    if transform.is_none()
        && velocity.is_none()
        && aabb.is_none()
        && tags.is_none()
        && components.is_none()
    {
        None
    } else {
        Some(EntityDelta {
            id: cur.id,
            name: cur.name.clone(),
            transform,
            velocity,
            aabb,
            tags,
            components,
        })
    }
}
