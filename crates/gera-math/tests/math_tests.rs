use gera_math::{Aabb, Frustum, Ray, Transform, Vec3, WorldPos, look_at_rh, perspective_rh};

#[test]
fn world_pos_eliminates_open_world_jitter() {
    let origin = WorldPos::new(1_000_000.0, 0.0, -2_500_000.0);
    let player = WorldPos::new(1_000_001.25, 2.5, -2_499_996.5);
    let local = player.to_local_f32(origin);
    assert!((local.x - 1.25).abs() < 1e-5);
    assert!((local.y - 2.5).abs() < 1e-5);
    assert!((local.z - 3.5).abs() < 1e-5);
}

#[test]
fn transform_and_aabb_ray_intersection() {
    let tf = Transform::from_arrays([2.0, 0.0, 0.0], [0.0, 90.0, 0.0], [1.0, 2.0, 1.0]);
    let local_box = Aabb::from_center_half_extents(Vec3::ZERO, Vec3::splat(0.5));
    let world_box = local_box.transformed(tf.to_mat4());
    assert!((world_box.center() - Vec3::new(2.0, 0.0, 0.0)).length() < 1e-4);
    assert!((world_box.size().y - 2.0).abs() < 1e-4);

    let hit_ray = Ray::new(Vec3::new(0.0, 0.0, 0.0), Vec3::X);
    let hit = hit_ray.intersect_aabb(&world_box);
    assert!(hit.is_some_and(|t| (t - 1.5).abs() < 1e-4));

    let miss_ray = Ray::new(Vec3::new(0.0, 5.0, 0.0), Vec3::X);
    assert!(miss_ray.intersect_aabb(&world_box).is_none());
}

#[test]
fn frustum_culling_accepts_inside_and_rejects_behind() {
    let view = look_at_rh(Vec3::new(0.0, 0.0, 5.0), Vec3::ZERO, Vec3::Y);
    let proj = perspective_rh(60.0_f32.to_radians(), 16.0 / 9.0, 0.1, 100.0);
    let frustum = Frustum::from_view_proj(proj * view);

    let visible = Aabb::from_center_half_extents(Vec3::ZERO, Vec3::splat(0.5));
    let behind = Aabb::from_center_half_extents(Vec3::new(0.0, 0.0, 15.0), Vec3::splat(0.5));
    assert!(frustum.intersects_aabb(&visible));
    assert!(!frustum.intersects_aabb(&behind));
}
