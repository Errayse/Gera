use std::collections::{BTreeMap, BTreeSet};

use gera_schema::Selector;

use crate::types::EntityId;

/// Deterministic semantic index mapping `@name`, `tag:*`, `has:*`, and world positions to `EntityId`.
#[derive(Debug, Default, Clone)]
pub struct SemanticRegistry {
    all_ids: BTreeSet<EntityId>,
    name_to_id: BTreeMap<String, EntityId>,
    id_to_name: BTreeMap<EntityId, String>,
    tag_to_ids: BTreeMap<String, BTreeSet<EntityId>>,
    id_to_tags: BTreeMap<EntityId, BTreeSet<String>>,
    comp_to_ids: BTreeMap<String, BTreeSet<EntityId>>,
    id_to_comps: BTreeMap<EntityId, BTreeSet<String>>,
    positions: BTreeMap<EntityId, [f32; 3]>,
}

impl SemanticRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        id: EntityId,
        name: String,
        tags: &[String],
        components: impl IntoIterator<Item = String>,
        world_position: [f32; 3],
    ) -> bool {
        if self.name_to_id.contains_key(&name) {
            return false;
        }
        self.all_ids.insert(id);
        self.name_to_id.insert(name.clone(), id);
        self.id_to_name.insert(id, name);

        let mut tag_set = BTreeSet::new();
        for tag in tags {
            self.tag_to_ids.entry(tag.clone()).or_default().insert(id);
            tag_set.insert(tag.clone());
        }
        self.id_to_tags.insert(id, tag_set);

        let mut comp_set = BTreeSet::new();
        for comp in components {
            self.comp_to_ids.entry(comp.clone()).or_default().insert(id);
            comp_set.insert(comp);
        }
        self.id_to_comps.insert(id, comp_set);
        self.positions.insert(id, world_position);
        true
    }

    pub fn unregister(&mut self, id: EntityId) {
        self.all_ids.remove(&id);
        if let Some(name) = self.id_to_name.remove(&id) {
            self.name_to_id.remove(&name);
        }
        if let Some(tags) = self.id_to_tags.remove(&id) {
            for tag in tags {
                if let Some(set) = self.tag_to_ids.get_mut(&tag) {
                    set.remove(&id);
                    if set.is_empty() {
                        self.tag_to_ids.remove(&tag);
                    }
                }
            }
        }
        if let Some(comps) = self.id_to_comps.remove(&id) {
            for comp in comps {
                if let Some(set) = self.comp_to_ids.get_mut(&comp) {
                    set.remove(&id);
                    if set.is_empty() {
                        self.comp_to_ids.remove(&comp);
                    }
                }
            }
        }
        self.positions.remove(&id);
    }

    pub fn update_position(&mut self, id: EntityId, world_position: [f32; 3]) {
        if self.all_ids.contains(&id) {
            self.positions.insert(id, world_position);
        }
    }

    pub fn add_component_key(&mut self, id: EntityId, key: String) {
        if self.all_ids.contains(&id) {
            self.comp_to_ids.entry(key.clone()).or_default().insert(id);
            self.id_to_comps.entry(id).or_default().insert(key);
        }
    }

    pub fn remove_component_key(&mut self, id: EntityId, key: &str) {
        if let Some(set) = self.comp_to_ids.get_mut(key) {
            set.remove(&id);
            if set.is_empty() {
                self.comp_to_ids.remove(key);
            }
        }
        if let Some(set) = self.id_to_comps.get_mut(&id) {
            set.remove(key);
        }
    }

    pub fn entity_by_name(&self, name: &str) -> Option<EntityId> {
        let trimmed = name.strip_prefix('@').unwrap_or(name);
        self.name_to_id.get(trimmed).copied()
    }

    pub fn name_of(&self, id: EntityId) -> Option<&str> {
        self.id_to_name.get(&id).map(String::as_str)
    }

    pub fn position_of(&self, id: EntityId) -> Option<[f32; 3]> {
        self.positions.get(&id).copied()
    }

    pub fn len(&self) -> usize {
        self.all_ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.all_ids.is_empty()
    }

    /// Evaluate a `gera_schema::Selector` against the current semantic & spatial state.
    pub fn query(&self, selector: &Selector) -> Vec<EntityId> {
        self.eval(selector).into_iter().collect()
    }

    fn eval(&self, selector: &Selector) -> BTreeSet<EntityId> {
        match selector {
            Selector::Name(name) => {
                let mut set = BTreeSet::new();
                if let Some(id) = self.name_to_id.get(name) {
                    set.insert(*id);
                }
                set
            }
            Selector::Tag(tag) => self.tag_to_ids.get(tag).cloned().unwrap_or_default(),
            Selector::Has(comp) => self.comp_to_ids.get(comp).cloned().unwrap_or_default(),
            Selector::Near { target, radius } => {
                let targets = self.eval(target);
                if targets.is_empty() || !radius.is_finite() || *radius <= 0.0 {
                    return BTreeSet::new();
                }
                let radius_sq = (*radius) * (*radius);
                let target_positions: Vec<[f32; 3]> = targets
                    .iter()
                    .filter_map(|id| self.positions.get(id).copied())
                    .collect();

                let mut matched = BTreeSet::new();
                for (&id, &pos) in &self.positions {
                    let close = target_positions.iter().any(|tpos| {
                        let dx = pos[0] - tpos[0];
                        let dy = pos[1] - tpos[1];
                        let dz = pos[2] - tpos[2];
                        (dx * dx + dy * dy + dz * dz) <= radius_sq
                    });
                    if close {
                        matched.insert(id);
                    }
                }
                matched
            }
            Selector::Not(inner) => {
                let excluded = self.eval(inner);
                self.all_ids.difference(&excluded).copied().collect()
            }
            Selector::And(lhs, rhs) => {
                let left = self.eval(lhs);
                let right = self.eval(rhs);
                left.intersection(&right).copied().collect()
            }
            Selector::Or(lhs, rhs) => {
                let left = self.eval(lhs);
                let right = self.eval(rhs);
                left.union(&right).copied().collect()
            }
        }
    }
}
