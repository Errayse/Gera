#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Этап 16: ragdoll на твёрдых телах со swing/twist, толкание динамических тел.

use gera_math::{Quat, Vec3};
use gera_physics::{
    BodyDesc, BodyType, CharacterConfig, CharacterState, ColliderShape, DynamicProxy, PhysicsWorld,
    RagdollConfig, RigidRagdoll, push_dynamic_bodies,
};

fn ground() -> PhysicsWorld {
    let mut w = PhysicsWorld::default();
    w.add_body(BodyDesc {
        position: Vec3::new(0.0, -0.5, 0.0),
        rotation: Quat::IDENTITY,
        shape: ColliderShape::Aabb { half_extents: Vec3::new(20.0, 0.5, 20.0) },
        body_type: BodyType::Static,
        mass: 0.0,
        ..BodyDesc::default()
    });
    w.update_world_aabbs(&gera_jobs::JobPool::new(gera_jobs::JobMode::DeterministicSingleThread));
    w
}

fn chain(n: usize) -> RigidRagdoll {
    let pos: Vec<[f32; 3]> = (0..n).map(|i| [i as f32 * 0.3, 1.5, 0.0]).collect();
    let rot = vec![[0.0, 0.0, 0.0, 1.0]; n];
    let parents: Vec<Option<usize>> = (0..n).map(|i| i.checked_sub(1)).collect();
    RigidRagdoll::from_pose(&pos, &rot, &parents, 0.06, 40.0, 25.0).unwrap()
}

fn run(steps: usize) -> (RigidRagdoll, f32, f32, f32) {
    let w = ground();
    let cfg = RagdollConfig::default();
    let mut r = chain(6);
    r.add_angular_velocity(5, [0.0, 0.0, 40.0]);
    r.add_angular_velocity(3, [25.0, 0.0, 0.0]);
    let (mut a, mut s, mut t) = (0.0_f32, 0.0_f32, 0.0_f32);
    for k in 0..steps {
        r.step(&w, &cfg, 1.0 / 60.0);
        if k > 2 {
            let m = r.metrics();
            a = a.max(m.max_anchor_error);
            s = s.max(m.max_swing_excess);
            t = t.max(m.max_twist_excess);
        }
    }
    (r, a, s, t)
}

#[test]
fn rigid_ragdoll_respects_swing_twist_and_is_deterministic() {
    let (r1, anchor, swing, twist) = run(180);
    let (r2, ..) = run(180);
    eprintln!("anchor={anchor} swing_excess={swing} twist_excess={twist} metrics={:?}", r1.metrics());
    assert_eq!(r1.state_hash(), r2.state_hash());
    assert!(anchor < 0.02, "шарнир разошёлся: {anchor}");
    assert!(swing < 0.06, "swing превышен: {swing}");
    assert!(twist < 0.06, "twist превышен: {twist}");
    // Лежит на земле.
    assert!(r1.bones.iter().all(|b| b.position[1] > 0.0 && b.position[1] < 0.3));
    let lr = r1.local_rotations(&(0..6).map(|i: usize| i.checked_sub(1)).collect::<Vec<_>>());
    assert_eq!(lr.len(), 6);
}

#[test]
fn controller_pushes_light_box_but_not_heavy_one() {
    let cfg = CharacterConfig::default();
    let run = |mass: f32| {
        let mut st = CharacterState::at([0.0, cfg.half_height + cfg.radius, 0.0]);
        let mut boxes = [DynamicProxy { id: 1, center: [0.9, 0.5, 0.0], half_extents: [0.5; 3], velocity: [0.0; 3], mass }];
        let mut total = 0.0;
        for _ in 0..60 {
            st.velocity = [2.0, 0.0, 0.0];
            st.position[0] += st.velocity[0] / 60.0;
            let r = push_dynamic_bodies(&cfg, &mut st, 80.0, &mut boxes);
            boxes[0].center[0] += boxes[0].velocity[0] / 60.0;
            total += r.impulse;
        }
        (boxes[0].center[0], st.position[0], total)
    };
    let (light_box, light_char, imp) = run(10.0);
    let (heavy_box, heavy_char, _) = run(5000.0);
    eprintln!("light box={light_box} char={light_char} imp={imp}; heavy box={heavy_box} char={heavy_char}");
    assert!(light_box > 1.5 && imp > 0.0);
    assert!(heavy_box < light_box && heavy_char < light_char);
    assert_eq!(run(10.0), run(10.0));
}
