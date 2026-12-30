#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Контроллер персонажа и ragdoll (Этап 15).

use gera_math::{Quat, Vec3};
use gera_physics::{
    BodyDesc, BodyType, CharacterConfig, CharacterInput, CharacterState, ColliderShape, PhysicsWorld, Ragdoll,
    RagdollConfig, step_character,
};

fn static_box(w: &mut PhysicsWorld, pos: [f32; 3], half: [f32; 3]) {
    w.add_body(BodyDesc {
        position: Vec3::from_array(pos),
        rotation: Quat::IDENTITY,
        shape: ColliderShape::Aabb { half_extents: Vec3::from_array(half) },
        body_type: BodyType::Static,
        mass: 0.0,
        ..BodyDesc::default()
    });
}

fn level() -> PhysicsWorld {
    let mut w = PhysicsWorld::default();
    static_box(&mut w, [0.0, -0.5, 0.0], [20.0, 0.5, 20.0]); // пол
    static_box(&mut w, [0.0, 0.15, -3.0], [2.0, 0.15, 0.5]); // ступень 0.3
    static_box(&mut w, [0.0, 1.0, -8.0], [3.0, 1.0, 0.5]); // стена 2 м
    w.update_world_aabbs(&gera_jobs::JobPool::new(gera_jobs::JobMode::DeterministicSingleThread));
    w
}

fn run(ticks: u32) -> (CharacterState, Vec<u64>, u32, u32) {
    let w = level();
    let cfg = CharacterConfig::default();
    let mut s = CharacterState::at([0.0, 1.5, 0.0]);
    let mut hashes = Vec::new();
    let (mut stepped, mut jumps) = (0, 0);
    for t in 0..ticks {
        let input = CharacterInput { move_xz: [0.0, -1.0], jump: t == 150 };
        let r = step_character(&w, &cfg, &mut s, &input, 1.0 / 60.0);
        stepped += u32::from(r.stepped);
        jumps += u32::from(r.jumped);
        let mut h = 0xcbf2_9ce4_8422_2325;
        s.hash_into(&mut h);
        hashes.push(h);
    }
    (s, hashes, stepped, jumps)
}

#[test]
fn character_lands_steps_and_is_blocked_by_wall() {
    let (s, _, stepped, jumps) = run(240);
    assert!(s.grounded, "{s:?}");
    assert!(stepped >= 1, "автоподъём не сработал");
    assert_eq!(jumps, 1);
    // Стена на z = -7.5: центр капсулы не проходит дальше радиуса.
    assert!(s.position[2] > -7.5 + 0.30, "{s:?}");
    assert!(s.position[1] > 0.0 && s.position[1] < 2.5);
}

#[test]
fn character_is_bitwise_deterministic() {
    let a = run(200);
    let b = run(200);
    assert_eq!(a.1, b.1);
}

#[test]
fn ragdoll_falls_settles_and_keeps_joints() {
    let w = level();
    let pts = [[0.0, 2.0, 0.0], [0.0, 2.5, 0.0], [0.0, 3.0, 0.0], [0.3, 2.6, 0.0], [-0.3, 2.6, 0.0], [0.1, 1.5, 0.0], [-0.1, 1.5, 0.0]];
    let parents = [None, Some(0), Some(1), Some(1), Some(1), Some(0), Some(0)];
    let mut r = Ragdoll::from_skeleton(&pts, &parents, 0.08).unwrap();
    r.add_velocity([1.0, 0.0, 0.0]);
    let cfg = RagdollConfig::default();
    let mut r2 = r.clone();
    for _ in 0..180 {
        r.step(&w, &cfg, 1.0 / 60.0);
        r2.step(&w, &cfg, 1.0 / 60.0);
    }
    assert_eq!(r.state_hash(), r2.state_hash());
    assert!(r.max_joint_error() < 0.02, "{}", r.max_joint_error());
    assert!(r.positions.iter().all(|p| p[1] > 0.0 && p[1] < 0.6), "{:?}", r.positions);
}
