use gera_core::Aabb3d;
use gera_schema::{ColliderSpec, EntitySpec, MeshSpec};

/// Compute the unscaled, unrotated local-space AABB for an entity from its mesh and/or collider.
pub fn compute_local_aabb(entity: &EntitySpec) -> Aabb3d {
    if let Some(mesh) = &entity.mesh {
        match mesh {
            MeshSpec::Box { size } => Aabb3d::from_center_half_extents(
                [0.0, 0.0, 0.0],
                [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5],
            ),
            MeshSpec::Sphere { radius } => {
                Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [*radius, *radius, *radius])
            }
            MeshSpec::Cylinder { radius, height } => {
                Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [*radius, *height * 0.5, *radius])
            }
            MeshSpec::Capsule { radius, length } => Aabb3d::from_center_half_extents(
                [0.0, 0.0, 0.0],
                [*radius, *length * 0.5 + *radius, *radius],
            ),
            MeshSpec::Plane { size } => Aabb3d::new(
                [-size[0].abs() * 0.5, 0.0, -size[1].abs() * 0.5],
                [size[0].abs() * 0.5, 0.0, size[1].abs() * 0.5],
            ),
            MeshSpec::Sculta { params, .. } => {
                if let Some(aabb) = aabb_from_collider(entity.collider.as_ref()) {
                    return aabb;
                }
                let height = params.get("height").copied().unwrap_or(1.0).abs();
                let width = params
                    .get("width")
                    .or_else(|| params.get("shoulder_width"))
                    .copied()
                    .unwrap_or(height * 0.5)
                    .abs();
                let depth = params.get("depth").copied().unwrap_or(width).abs();
                Aabb3d::from_center_half_extents(
                    [0.0, 0.0, 0.0],
                    [width * 0.5, height * 0.5, depth * 0.5],
                )
            }
            MeshSpec::Gltf { .. } => {
                aabb_from_collider(entity.collider.as_ref()).unwrap_or_default()
            }
        }
    } else {
        aabb_from_collider(entity.collider.as_ref()).unwrap_or_default()
    }
}

fn aabb_from_collider(collider: Option<&ColliderSpec>) -> Option<Aabb3d> {
    match collider? {
        ColliderSpec::Auto => None,
        ColliderSpec::Box { size } => Some(Aabb3d::from_center_half_extents(
            [0.0, 0.0, 0.0],
            [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5],
        )),
        ColliderSpec::Sphere { radius } => Some(Aabb3d::from_center_half_extents(
            [0.0, 0.0, 0.0],
            [*radius, *radius, *radius],
        )),
        ColliderSpec::Capsule { radius, length } => Some(Aabb3d::from_center_half_extents(
            [0.0, 0.0, 0.0],
            [*radius, *length * 0.5 + *radius, *radius],
        )),
    }
}

/// Load the real Sculta/GLB geometry for an entity (registering it for rendering) and return its AABB.
/// Falls back to the declarative heuristic when the asset cannot be resolved (e.g. missing file).
pub fn resolve_asset_aabb(entity: &EntitySpec) -> Option<Aabb3d> {
    let mesh = entity.mesh.as_ref()?;
    if !matches!(
        mesh,
        gera_schema::MeshSpec::Sculta { .. } | gera_schema::MeshSpec::Gltf { .. }
    ) {
        return None;
    }
    match gera_sculta::registry::resolve_mesh(mesh) {
        Ok(Some(model)) => Some(Aabb3d::new(model.aabb.min, model.aabb.max)),
        _ => None,
    }
}
