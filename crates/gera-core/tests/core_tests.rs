use std::fmt::Display;

use gera_core::{Aabb3d, EntitySpawn, GeraApp, GeraConfig, GeraError, Transform3d};
use gera_schema::Selector;
use serde_json::json;

fn must<T, E: Display>(res: Result<T, E>) -> T {
    match res {
        Ok(val) => val,
        Err(err) => panic!("unexpected error: {err}"),
    }
}

fn must_some<T>(opt: Option<T>, msg: &str) -> T {
    match opt {
        Some(val) => val,
        None => panic!("expected Some: {msg}"),
    }
}

#[test]
fn fixed_clock_advances_exact_ticks() {
    let mut app = must(GeraApp::headless(GeraConfig {
        fixed_hz: 60,
        seed: 7,
        gravity: [0.0, -9.81, 0.0],
        schedule_shuffle_seed: None,
    }));

    assert_eq!(app.clock().tick, 0);
    assert_eq!(app.clock().fixed_hz, 60);

    app.step_tick();
    assert_eq!(app.clock().tick, 1);

    app.step_ticks(59);
    assert_eq!(app.clock().tick, 60);
    assert!((app.clock().elapsed_secs - 1.0).abs() < 1e-9);
    assert!((app.clock().dt_secs - (1.0_f32 / 60.0_f32)).abs() < 1e-7);
}

fn run_ballistic_sim(
    seed: u64,
    ticks: u64,
) -> Result<(gera_core::WorldSnapshot, u64, f32), GeraError> {
    let mut app = GeraApp::headless(GeraConfig {
        fixed_hz: 60,
        seed,
        gravity: [0.0, -9.81, 0.0],
        schedule_shuffle_seed: None,
    })?;

    let mut spawn_rng = app.rng().fork("spawner");
    for i in 0..4 {
        let vx = spawn_rng.range_f32(-3.0, 3.0);
        let vy = spawn_rng.range_f32(2.0, 8.0);
        let vz = spawn_rng.range_f32(-3.0, 3.0);

        let mut spawn = EntitySpawn::new(format!("orb_{i}"));
        spawn.tags = vec!["projectile".to_owned()];
        spawn.transform = Transform3d {
            position: [i as f32 * 1.5, 1.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        };
        spawn.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.25, 0.25, 0.25]);
        spawn.velocity = Some([vx, vy, vz]);
        spawn.dynamic = true;
        app.spawn_entity(spawn)?;
    }

    app.step_ticks(ticks);
    let tail_u64 = app.rng().next_u64();
    let tail_f32 = app.rng().next_f32();
    Ok((app.snapshot(), tail_u64, tail_f32))
}

#[test]
fn bitwise_determinism_with_gravity_velocity_and_rng() {
    let (snap_a, u64_a, f32_a) = must(run_ballistic_sim(42, 120));
    let (snap_b, u64_b, f32_b) = must(run_ballistic_sim(42, 120));
    let (snap_c, u64_c, _) = must(run_ballistic_sim(43, 120));

    assert_eq!(snap_a.clock.tick, 120);
    assert_eq!(snap_b.clock.tick, 120);
    assert_eq!(u64_a, u64_b);
    assert_eq!(f32_a.to_bits(), f32_b.to_bits());
    assert_ne!(u64_a, u64_c);

    assert_eq!(snap_a.entities.len(), snap_b.entities.len());
    for (ea, eb) in snap_a.entities.iter().zip(snap_b.entities.iter()) {
        assert_eq!(ea.name, eb.name);
        for axis in 0..3 {
            assert_eq!(
                ea.world_position[axis].to_bits(),
                eb.world_position[axis].to_bits(),
                "position mismatch on entity {} axis {axis}",
                ea.name
            );
            assert_eq!(
                ea.world_aabb.min[axis].to_bits(),
                eb.world_aabb.min[axis].to_bits()
            );
            assert_eq!(
                ea.world_aabb.max[axis].to_bits(),
                eb.world_aabb.max[axis].to_bits()
            );
        }
        let va = must_some(ea.velocity, "velocity A");
        let vb = must_some(eb.velocity, "velocity B");
        for axis in 0..3 {
            assert_eq!(va[axis].to_bits(), vb[axis].to_bits());
        }
    }

    assert!(snap_a.entities[0].world_position[1] < 0.0);
    assert_ne!(
        snap_a.entities[0].world_position[0].to_bits(),
        snap_c.entities[0].world_position[0].to_bits()
    );
}

#[test]
fn semantic_registry_evaluates_all_selector_forms_and_updates_spatial() {
    let mut app = must(GeraApp::headless_default());

    let mut hero = EntitySpawn::new("hero");
    hero.tags = vec!["actor".to_owned(), "friendly".to_owned()];
    hero.transform.position = [0.0, 0.0, 0.0];
    hero.components.insert("health".to_owned(), json!(100));
    let hero_id = must(app.spawn_entity(hero));

    let mut guard = EntitySpawn::new("guard");
    guard.tags = vec!["actor".to_owned(), "enemy".to_owned()];
    guard.transform.position = [3.0, 0.0, 0.0];
    guard.components.insert("health".to_owned(), json!(50));
    guard.components.insert("weapon".to_owned(), json!("spear"));
    let guard_id = must(app.spawn_entity(guard));

    let mut scout = EntitySpawn::new("scout");
    scout.tags = vec!["actor".to_owned(), "enemy".to_owned()];
    scout.transform.position = [12.0, 0.0, 0.0];
    scout.velocity = Some([-6.0, 0.0, 0.0]);
    let scout_id = must(app.spawn_entity(scout));

    assert_eq!(app.entity_by_name("hero"), Some(hero_id));
    assert_eq!(app.entity_by_name("@hero"), Some(hero_id));

    let sel_name = must(Selector::parse("@hero"));
    assert_eq!(app.query_selector(&sel_name), vec![hero_id]);

    let sel_tag = must(Selector::parse("tag:enemy"));
    assert_eq!(app.query_selector(&sel_tag), vec![guard_id, scout_id]);

    let sel_has = must(Selector::parse("has:weapon"));
    assert_eq!(app.query_selector(&sel_has), vec![guard_id]);

    let sel_and = must(Selector::parse("tag:actor and has:health and not @hero"));
    assert_eq!(app.query_selector(&sel_and), vec![guard_id]);

    let sel_or = must(Selector::parse("@hero or has:weapon"));
    assert_eq!(app.query_selector(&sel_or), vec![hero_id, guard_id]);

    let sel_near = must(Selector::parse("near(@hero, 5.0) and tag:enemy"));
    assert_eq!(app.query_selector(&sel_near), vec![guard_id]);

    app.step_ticks(120);
    assert_eq!(app.query_selector(&sel_near), vec![guard_id, scout_id]);

    must(app.despawn_entity(guard_id));
    assert_eq!(app.query_selector(&sel_near), vec![scout_id]);
    assert_eq!(app.entity_by_name("guard"), None);
}

#[test]
fn duplicate_entity_name_is_rejected() {
    let mut app = must(GeraApp::headless_default());
    must(app.spawn_entity(EntitySpawn::new("crate_1")));
    let err = app.spawn_entity(EntitySpawn::new("crate_1"));
    assert!(matches!(err, Err(GeraError::DuplicateEntityName(ref n)) if n == "crate_1"));
}

#[test]
fn rng_fork_streams_are_isolated_and_reproducible() {
    let mut app_a = must(GeraApp::headless(GeraConfig {
        fixed_hz: 60,
        seed: 1337,
        gravity: [0.0, -9.81, 0.0],
        schedule_shuffle_seed: None,
    }));
    let mut app_b = must(GeraApp::headless(GeraConfig {
        fixed_hz: 60,
        seed: 1337,
        gravity: [0.0, -9.81, 0.0],
        schedule_shuffle_seed: None,
    }));

    let mut fork_a1 = app_a.rng().fork("loot");
    let mut fork_a2 = app_a.rng().fork("ai");
    let _ = app_a.rng().next_u64();
    let mut fork_b1 = app_b.rng().fork("loot");
    let mut fork_b2 = app_b.rng().fork("ai");

    assert_eq!(fork_a1.next_u64(), fork_b1.next_u64());
    assert_eq!(fork_a2.next_f32().to_bits(), fork_b2.next_f32().to_bits());
    assert_ne!(fork_a1.next_u64(), fork_a2.next_u64());
}

#[test]
fn input_injection_and_mechanics_move_entity_deterministically() {
    use gera_core::InputEvent;
    use gera_schema::{ActionSpec, MechanicSpec, TriggerSpec};

    let mut app = must(GeraApp::headless_default());
    let mut spawn = EntitySpawn::new("hero");
    spawn.tags = vec!["actor".to_owned()];
    let hero_id = must(app.spawn_entity(spawn));

    app.register_mechanic(MechanicSpec {
        name: "hero_move_right".to_owned(),
        enabled: true,
        trigger: TriggerSpec::OnInput {
            action: "move_right".to_owned(),
            selector: Some("@hero".to_owned()),
        },
        actions: vec![
            ActionSpec::Move {
                target: "@hero".to_owned(),
                velocity: [6.0, 0.0, 0.0],
            },
            ActionSpec::SetComponent {
                target: "@hero".to_owned(),
                component: "moving".to_owned(),
                value: json!(true),
            },
            ActionSpec::EmitEvent {
                name: "stepped".to_owned(),
                payload: Some(json!({"dir": "right"})),
            },
        ],
    });

    app.inject_input(InputEvent {
        tick: 0,
        action: "move_right".to_owned(),
        pressed: true,
        axis: None,
        client_id: None,
    });
    assert!(app.active_inputs().contains_key("move_right"));
    assert_eq!(app.input_log().len(), 1);

    app.step_ticks(10);
    let snap = must_some(app.entity_snapshot(hero_id), "hero snapshot");
    // 10 ticks @ 60 Hz with vx=6.0 -> x = 1.0
    assert!((snap.transform.position[0] - 1.0).abs() < 1e-4);
    assert_eq!(snap.components.get("moving"), Some(&json!(true)));
    assert_eq!(app.emitted_events().len(), 10);
}

#[test]
fn checkpoint_save_and_restore_is_transactional() {
    let mut app = must(GeraApp::headless_default());
    let mut spawn = EntitySpawn::new("box_a");
    spawn.velocity = Some([1.0, 0.0, 0.0]);
    let id = must(app.spawn_entity(spawn));

    app.step_ticks(5);
    let cp = app.save_checkpoint();
    let snap_at_cp = app.snapshot();
    let rng_next_before = {
        let mut r = cp.rng.clone();
        r.next_u64()
    };

    app.step_ticks(15);
    must(app.set_entity_component(id, "mutated", json!(42)));
    let _extra = must(app.spawn_entity(EntitySpawn::new("temp_entity")));
    assert_eq!(app.entity_count(), 2);
    assert_eq!(app.clock().tick, 20);

    must(app.restore_checkpoint(&cp));
    assert_eq!(app.clock().tick, 5);
    assert_eq!(app.entity_count(), 1);
    assert_eq!(app.snapshot(), snap_at_cp);
    assert_eq!(app.rng().next_u64(), rng_next_before);
}

#[test]
fn schedule_shuffle_seed_preserves_determinism() {
    let run_with_shuffle = |shuffle_seed: Option<u64>| {
        let mut app = must(GeraApp::headless(GeraConfig {
            fixed_hz: 60,
            seed: 99,
            gravity: [0.0, -9.81, 0.0],
            schedule_shuffle_seed: shuffle_seed,
        }));
        let mut s = EntitySpawn::new("ball");
        s.dynamic = true;
        s.velocity = Some([2.0, 5.0, -1.0]);
        let _ = must(app.spawn_entity(s));
        app.step_ticks(30);
        app.snapshot()
    };

    let base = run_with_shuffle(None);
    let s1 = run_with_shuffle(Some(1337));
    let s2 = run_with_shuffle(Some(999_999));
    assert_eq!(base, s1);
    assert_eq!(base, s2);
}
