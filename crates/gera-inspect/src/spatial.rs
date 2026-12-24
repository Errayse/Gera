use std::collections::BTreeSet;

use gera_core::{Aabb3d, ContactRecord, EntityId, EntitySnapshot, WorldSnapshot};
use gera_schema::Selector;
use serde::{Deserialize, Serialize};

/// Pairwise spatial relationship between two entity AABBs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ContactKind {
    Intersecting,
    Contact,
    NearGap,
    Disjoint,
}

/// Pairwise spatial contact entry in the Spatial Contact Graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialContact {
    pub a: String,
    pub b: String,
    pub a_id: EntityId,
    pub b_id: EntityId,
    pub kind: ContactKind,
    /// Minimum Euclidean distance between AABBs (0.0 when intersecting or touching).
    pub distance: f32,
    /// Positive penetration depth along the minimum translation axis when `Intersecting`, else 0.0.
    pub penetration_depth: f32,
    /// Unit normal pointing from `a` toward `b` along the primary separation/penetration axis.
    pub normal: [f32; 3],
}

/// Threshold configuration for `lint_spatial`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpatialLintConfig {
    /// Overlap deeper than this on all 3 axes is classified as `Intersecting`.
    pub penetration_eps: f32,
    /// Separation distance `<= contact_eps` is classified as `Contact`.
    pub contact_eps: f32,
    /// Separation distance in `(contact_eps, near_gap_max]` is classified as `NearGap`.
    pub near_gap_max: f32,
}

impl Default for SpatialLintConfig {
    fn default() -> Self {
        Self {
            penetration_eps: 1e-3,
            contact_eps: 0.02,
            near_gap_max: 0.5,
        }
    }
}

/// Summary of the Spatial Contact Graph for a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialLintReport {
    pub entity_count: usize,
    pub pair_count: usize,
    pub intersecting: Vec<SpatialContact>,
    pub contacts: Vec<SpatialContact>,
    pub near_gaps: Vec<SpatialContact>,
    /// Real analytical contacts reported by `gera-physics`.
    #[serde(default)]
    pub physics_contacts: Vec<ContactRecord>,
}

/// Classify the spatial relationship between two 3D AABBs.
/// Returns `(ContactKind, distance, penetration_depth, normal_a_to_b)`.
pub fn classify_aabb_pair(
    a: &Aabb3d,
    b: &Aabb3d,
    config: &SpatialLintConfig,
) -> (ContactKind, f32, f32, [f32; 3]) {
    let mut gap = [0.0_f32; 3];
    let mut overlap = [0.0_f32; 3];
    let mut dir = [0.0_f32; 3];

    let ca = a.center();
    let cb = b.center();

    for axis in 0..3 {
        if a.max[axis] < b.min[axis] {
            gap[axis] = b.min[axis] - a.max[axis];
            overlap[axis] = -gap[axis];
            dir[axis] = 1.0;
        } else if b.max[axis] < a.min[axis] {
            gap[axis] = a.min[axis] - b.max[axis];
            overlap[axis] = -gap[axis];
            dir[axis] = -1.0;
        } else {
            gap[axis] = 0.0;
            overlap[axis] = a.max[axis].min(b.max[axis]) - a.min[axis].max(b.min[axis]);
            dir[axis] = if cb[axis] >= ca[axis] { 1.0 } else { -1.0 };
        }
    }

    let dist_sq = gap[0] * gap[0] + gap[1] * gap[1] + gap[2] * gap[2];
    let distance = dist_sq.sqrt();

    if distance == 0.0 {
        let min_overlap = overlap[0].min(overlap[1]).min(overlap[2]);
        let mut normal = [0.0_f32; 3];
        if overlap[0] <= overlap[1] && overlap[0] <= overlap[2] {
            normal[0] = dir[0];
        } else if overlap[1] <= overlap[2] {
            normal[1] = dir[1];
        } else {
            normal[2] = dir[2];
        }

        if min_overlap > config.penetration_eps {
            (ContactKind::Intersecting, 0.0, min_overlap, normal)
        } else {
            (ContactKind::Contact, 0.0, 0.0, normal)
        }
    } else {
        let inv = 1.0 / distance;
        let normal = [
            gap[0] * dir[0] * inv,
            gap[1] * dir[1] * inv,
            gap[2] * dir[2] * inv,
        ];
        if distance <= config.contact_eps {
            (ContactKind::Contact, distance, 0.0, normal)
        } else if distance <= config.near_gap_max {
            (ContactKind::NearGap, distance, 0.0, normal)
        } else {
            (ContactKind::Disjoint, distance, 0.0, normal)
        }
    }
}

/// Evaluate a `Selector` directly against a `WorldSnapshot`.
pub fn snapshot_matches_selector(snapshot: &WorldSnapshot, selector: &Selector) -> BTreeSet<EntityId> {
    eval_selector(&snapshot.entities, selector)
}

fn eval_selector(entities: &[EntitySnapshot], selector: &Selector) -> BTreeSet<EntityId> {
    match selector {
        Selector::Name(name) => entities
            .iter()
            .filter(|e| e.name == *name)
            .map(|e| e.id)
            .collect(),
        Selector::Tag(tag) => entities
            .iter()
            .filter(|e| e.tags.iter().any(|t| t == tag))
            .map(|e| e.id)
            .collect(),
        Selector::Has(comp) => entities
            .iter()
            .filter(|e| e.components.contains_key(comp))
            .map(|e| e.id)
            .collect(),
        Selector::Near { target, radius } => {
            let targets = eval_selector(entities, target);
            let target_positions: Vec<[f32; 3]> = entities
                .iter()
                .filter(|e| targets.contains(&e.id))
                .map(|e| e.world_position)
                .collect();
            let r_sq = radius * radius;
            entities
                .iter()
                .filter(|e| {
                    target_positions.iter().any(|tp| {
                        let dx = e.world_position[0] - tp[0];
                        let dy = e.world_position[1] - tp[1];
                        let dz = e.world_position[2] - tp[2];
                        dx * dx + dy * dy + dz * dz <= r_sq
                    })
                })
                .map(|e| e.id)
                .collect()
        }
        Selector::And(lhs, rhs) => {
            let a = eval_selector(entities, lhs);
            let b = eval_selector(entities, rhs);
            a.intersection(&b).copied().collect()
        }
        Selector::Or(lhs, rhs) => {
            let mut a = eval_selector(entities, lhs);
            a.extend(eval_selector(entities, rhs));
            a
        }
        Selector::Not(inner) => {
            let excluded = eval_selector(entities, inner);
            entities
                .iter()
                .map(|e| e.id)
                .filter(|id| !excluded.contains(id))
                .collect()
        }
    }
}

/// Build the pairwise AABB Spatial Contact Graph for a `WorldSnapshot`.
/// If `selector` is provided, only pairs where at least one entity matches `selector` are reported.
pub fn lint_spatial(
    snapshot: &WorldSnapshot,
    selector: Option<&Selector>,
    config: SpatialLintConfig,
) -> SpatialLintReport {
    let selected_ids: Option<BTreeSet<EntityId>> =
        selector.map(|sel| snapshot_matches_selector(snapshot, sel));

    let entities = &snapshot.entities;
    let mut intersecting = Vec::new();
    let mut contacts = Vec::new();
    let mut near_gaps = Vec::new();
    let mut pair_count = 0usize;

    for i in 0..entities.len() {
        for j in (i + 1)..entities.len() {
            let ea = &entities[i];
            let eb = &entities[j];

            if let Some(sel_ids) = &selected_ids
                && !sel_ids.contains(&ea.id)
                && !sel_ids.contains(&eb.id)
            {
                continue;
            }

            pair_count += 1;
            let (kind, distance, penetration_depth, normal) =
                classify_aabb_pair(&ea.world_aabb, &eb.world_aabb, &config);

            if kind == ContactKind::Disjoint {
                continue;
            }

            let entry = SpatialContact {
                a: ea.name.clone(),
                b: eb.name.clone(),
                a_id: ea.id,
                b_id: eb.id,
                kind,
                distance,
                penetration_depth,
                normal,
            };

            match kind {
                ContactKind::Intersecting => intersecting.push(entry),
                ContactKind::Contact => contacts.push(entry),
                ContactKind::NearGap => near_gaps.push(entry),
                ContactKind::Disjoint => {}
            }
        }
    }

    SpatialLintReport {
        entity_count: entities.len(),
        pair_count,
        intersecting,
        contacts,
        near_gaps,
        physics_contacts: Vec::new(),
    }
}

/// Build the Spatial Contact Graph combining pairwise AABB relations with real `gera-physics` contacts.
pub fn lint_spatial_with_physics(
    snapshot: &WorldSnapshot,
    selector: Option<&Selector>,
    config: SpatialLintConfig,
    physics_contacts: Vec<ContactRecord>,
) -> SpatialLintReport {
    let mut report = lint_spatial(snapshot, selector, config);
    if let Some(sel) = selector {
        let selected_ids = snapshot_matches_selector(snapshot, sel);
        report.physics_contacts = physics_contacts
            .into_iter()
            .filter(|c| selected_ids.contains(&c.entity_a) || selected_ids.contains(&c.entity_b))
            .collect();
    } else {
        report.physics_contacts = physics_contacts;
    }
    report
}
