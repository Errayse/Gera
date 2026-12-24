use std::collections::{BTreeMap, VecDeque};

use gera_core::{Aabb3d, Transform3d};
use gera_schema::{AlignSpec, EntitySpec, PlaceSpec};

use crate::SceneError;
use crate::aabb::{compute_local_aabb, resolve_asset_aabb};

/// Resolved placement output for a single entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPlacement {
    pub index: usize,
    pub transform: Transform3d,
    pub local_aabb: Aabb3d,
    pub world_aabb: Aabb3d,
}

/// Topologically sort entities by `place.on` dependencies and compute exact AABB-aligned transforms.
pub fn resolve_scene_placements(
    entities: &[EntitySpec],
) -> Result<Vec<ResolvedPlacement>, SceneError> {
    let mut name_to_idx: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, entity) in entities.iter().enumerate() {
        if name_to_idx.insert(entity.name.as_str(), idx).is_some() {
            return Err(SceneError::DuplicateEntityName(entity.name.clone()));
        }
    }

    let n = entities.len();
    let mut indegree = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (idx, entity) in entities.iter().enumerate() {
        if let Some(place) = &entity.place {
            let target_name = normalize_ref(&place.on);
            if target_name == entity.name {
                return Err(SceneError::PlacementCycle {
                    entities: vec![entity.name.clone()],
                });
            }
            let Some(&target_idx) = name_to_idx.get(target_name) else {
                return Err(SceneError::MissingPlacementTarget {
                    entity: entity.name.clone(),
                    target: place.on.clone(),
                });
            };
            dependents[target_idx].push(idx);
            indegree[idx] += 1;
        }
    }

    let mut queue: VecDeque<usize> = VecDeque::new();
    for (idx, &deg) in indegree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(idx);
        }
    }

    let mut order: Vec<usize> = Vec::with_capacity(n);
    while let Some(curr) = queue.pop_front() {
        order.push(curr);
        for &dep in &dependents[curr] {
            indegree[dep] -= 1;
            if indegree[dep] == 0 {
                queue.push_back(dep);
            }
        }
    }

    if order.len() != n {
        let cycle_entities: Vec<String> = entities
            .iter()
            .enumerate()
            .filter(|(idx, _)| indegree[*idx] > 0)
            .map(|(_, e)| e.name.clone())
            .collect();
        return Err(SceneError::PlacementCycle {
            entities: cycle_entities,
        });
    }

    let mut world_aabbs: Vec<Option<Aabb3d>> = vec![None; n];
    let mut resolved = Vec::with_capacity(n);

    for idx in order {
        let entity = &entities[idx];
        let local_aabb = resolve_asset_aabb(entity).unwrap_or_else(|| compute_local_aabb(entity));
        let base_tf = entity.transform.clone().unwrap_or_default();
        let mut transform = Transform3d {
            position: base_tf.position,
            rotation_deg: base_tf.rotation_deg,
            scale: base_tf.scale,
        };

        if let Some(place) = &entity.place {
            let target_name = normalize_ref(&place.on);
            let target_idx = *name_to_idx.get(target_name).ok_or_else(|| {
                SceneError::MissingPlacementTarget {
                    entity: entity.name.clone(),
                    target: place.on.clone(),
                }
            })?;
            let target_aabb =
                world_aabbs[target_idx].ok_or_else(|| SceneError::MissingPlacementTarget {
                    entity: entity.name.clone(),
                    target: place.on.clone(),
                })?;

            let origin_tf = Transform3d {
                position: [0.0, 0.0, 0.0],
                rotation_deg: transform.rotation_deg,
                scale: transform.scale,
            };
            let child_rel_aabb = local_aabb.transformed(&origin_tf);
            transform.position = compute_aligned_position(target_aabb, child_rel_aabb, place);
        }

        let world_aabb = local_aabb.transformed(&transform);
        world_aabbs[idx] = Some(world_aabb);
        resolved.push(ResolvedPlacement {
            index: idx,
            transform,
            local_aabb,
            world_aabb,
        });
    }

    Ok(resolved)
}

fn normalize_ref(raw: &str) -> &str {
    raw.strip_prefix('@').unwrap_or(raw)
}

fn compute_aligned_position(target: Aabb3d, child_rel: Aabb3d, place: &PlaceSpec) -> [f32; 3] {
    let target_center = target.center();
    let child_center = child_rel.center();

    let center_x = target_center[0] - child_center[0];
    let center_z = target_center[2] - child_center[2];
    let on_top_y = target.max[1] - child_rel.min[1];
    let under_bottom_y = target.min[1] - child_rel.max[1];

    let base = match place.align {
        AlignSpec::Center | AlignSpec::Top => [center_x, on_top_y, center_z],
        AlignSpec::Bottom => [center_x, under_bottom_y, center_z],
        AlignSpec::MinX => [target.min[0] - child_rel.min[0], on_top_y, center_z],
        AlignSpec::MaxX => [target.max[0] - child_rel.max[0], on_top_y, center_z],
        AlignSpec::MinZ => [center_x, on_top_y, target.min[2] - child_rel.min[2]],
        AlignSpec::MaxZ => [center_x, on_top_y, target.max[2] - child_rel.max[2]],
    };

    [
        base[0] + place.offset[0],
        base[1] + place.offset[1],
        base[2] + place.offset[2],
    ]
}
