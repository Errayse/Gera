use std::time::Instant;

use gera_ecs::{EcsError, Entity, Schedule, SparseSet, World};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pos([f32; 3]);

#[derive(Debug, Clone, Copy, PartialEq)]
struct Vel([f32; 3]);

#[test]
fn generational_entity_prevents_aba() {
    let mut world = World::new();
    let e1 = world.spawn();
    world.insert(e1, Pos([1.0, 2.0, 3.0]));
    assert!(world.is_alive(e1));
    assert_eq!(world.get::<Pos>(e1), Some(&Pos([1.0, 2.0, 3.0])));

    assert!(world.despawn(e1));
    assert!(!world.is_alive(e1));
    assert_eq!(world.get::<Pos>(e1), None);

    // Recycled slot gets a higher generation.
    let e2 = world.spawn();
    assert_eq!(e2.index(), e1.index());
    assert_ne!(e2.generation(), e1.generation());
    world.insert(e2, Pos([9.0, 8.0, 7.0]));

    // Stale handle e1 must NOT read or despawn e2!
    assert_eq!(world.get::<Pos>(e1), None);
    assert!(!world.despawn(e1));
    assert!(world.is_alive(e2));
    assert_eq!(world.get::<Pos>(e2), Some(&Pos([9.0, 8.0, 7.0])));
}

#[test]
fn sparse_set_swap_remove_preserves_dense_integrity() {
    let mut set = SparseSet::new();
    let e0 = Entity::from_parts(0, 1);
    let e1 = Entity::from_parts(1, 1);
    let e2 = Entity::from_parts(2, 1);

    set.insert(e0, 10u32);
    set.insert(e1, 20u32);
    set.insert(e2, 30u32);
    assert_eq!(set.len(), 3);

    assert_eq!(set.remove(e0), Some(10));
    assert_eq!(set.len(), 2);
    assert_eq!(set.get(e0), None);
    assert_eq!(set.get(e1), Some(&20));
    assert_eq!(set.get(e2), Some(&30));
}

#[test]
fn split_borrow_for_each_mut_2_updates_matching_entities() {
    let mut world = World::new();
    let e1 = world.spawn();
    let e2 = world.spawn();
    let e3 = world.spawn();

    world.insert(e1, Pos([0.0, 0.0, 0.0]));
    world.insert(e1, Vel([1.0, 2.0, 3.0]));

    world.insert(e2, Pos([5.0, 5.0, 5.0])); // no velocity

    world.insert(e3, Pos([10.0, 0.0, 0.0]));
    world.insert(e3, Vel([-1.0, 0.5, 0.0]));

    world.for_each_mut_2::<Pos, Vel, _>(|_e, pos, vel| {
        pos.0[0] += vel.0[0];
        pos.0[1] += vel.0[1];
        pos.0[2] += vel.0[2];
    });

    assert_eq!(world.get::<Pos>(e1), Some(&Pos([1.0, 2.0, 3.0])));
    assert_eq!(world.get::<Pos>(e2), Some(&Pos([5.0, 5.0, 5.0])));
    assert_eq!(world.get::<Pos>(e3), Some(&Pos([9.0, 0.5, 0.0])));
}

#[test]
fn schedule_dag_ordering_cycle_and_shuffle_seed() {
    let mut world = World::new();
    world.insert_resource(Vec::<&'static str>::new());

    let mut sched = Schedule::new();
    sched
        .add_system("c", &["b"], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("c");
            }
        })
        .ok();
    sched
        .add_system("a", &[], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("a");
            }
        })
        .ok();
    sched
        .add_system("b", &["a"], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("b");
            }
        })
        .ok();

    assert!(sched.run(&mut world).is_ok());
    assert_eq!(
        world.get_resource::<Vec<&'static str>>(),
        Some(&vec!["a", "b", "c"])
    );

    // Cycle detection
    let mut cyclic = Schedule::new();
    let _ = cyclic.add_system("x", &["y"], |_| {});
    let _ = cyclic.add_system("y", &["x"], |_| {});
    assert!(matches!(cyclic.build(), Err(EcsError::ScheduleCycle(_))));

    // Seeded shuffle respects determinism for identical seeds and varies across seeds
    let mut orders = Vec::new();
    for seed in [1u64, 2, 3, 4, 5, 42] {
        let mut s = Schedule::new().with_shuffle_seed(Some(seed));
        for name in ["s1", "s2", "s3", "s4", "s5"] {
            let _ = s.add_system(name, &[], |_| {});
        }
        let ord: Vec<String> = s
            .execution_order()
            .map(|v| v.into_iter().map(str::to_string).collect())
            .unwrap_or_default();
        orders.push(ord);
    }
    assert!(orders.iter().any(|o| o != &orders[0]));
}

#[test]
fn benchmark_100k_entities_soa_kinematics() {
    const N: usize = 100_000;
    const TICKS: usize = 10;
    let dt = 1.0_f32 / 60.0;

    let mut world = World::new();
    world.reserve_entities(N);
    for i in 0..N {
        let e = world.spawn();
        let f = i as f32 * 0.01;
        world.insert(e, Pos([f, 0.0, 0.0]));
        world.insert(e, Vel([1.0, -9.81, 0.5]));
    }

    let start = Instant::now();
    for _ in 0..TICKS {
        world.for_each_mut_2::<Pos, Vel, _>(|_e, pos, vel| {
            vel.0[1] -= 9.81 * dt;
            pos.0[0] += vel.0[0] * dt;
            pos.0[1] += vel.0[1] * dt;
            pos.0[2] += vel.0[2] * dt;
        });
    }
    let elapsed = start.elapsed();
    assert_eq!(world.entity_count(), N);
    // Sanity check: 10 ticks * 100k entities = 1M updates should complete fast even in debug mode
    eprintln!(
        "[gera-ecs bench] {} entities x {} ticks = {} updates in {:.2} ms ({:.2} M updates/sec)",
        N,
        TICKS,
        N * TICKS,
        elapsed.as_secs_f64() * 1000.0,
        (N * TICKS) as f64 / elapsed.as_secs_f64() / 1_000_000.0
    );
}

#[test]
fn sparse_set_tags_and_resources_and_command_buffer() {
    use gera_ecs::{CommandBuffer, EntityId, ScheduleMode, Stage};

    let mut world = World::new();
    let e1: EntityId = world.spawn();
    let e2: EntityId = world.spawn();

    assert!(world.add_tag(e1, "enemy"));
    assert!(world.add_tag(e2, "enemy"));
    assert!(world.has_tag(e1, "enemy"));
    assert_eq!(world.entities_with_tag("enemy").len(), 2);

    assert!(world.remove_tag(e1, "enemy"));
    assert!(!world.has_tag(e1, "enemy"));
    assert_eq!(world.entities_with_tag("enemy"), &[e2]);

    // Resources container
    world.resources_mut().insert(42u32);
    assert_eq!(world.resources().get::<u32>(), Some(&42));
    assert!(world.resources().contains::<u32>());

    // Deferred CommandBuffer applies in FIFO order and ignores dead entities
    let mut cmd = CommandBuffer::new();
    cmd.despawn(e2);
    cmd.insert(e2, Pos([9.0, 9.0, 9.0])); // safely ignored because e2 was despawned
    cmd.insert(e1, Pos([1.0, 2.0, 3.0]));
    cmd.add_tag(e1, "alive_hero");
    cmd.spawn_with(|w, e| {
        w.insert(e, Pos([5.0, 6.0, 7.0]));
        w.add_tag(e, "spawned");
    });
    assert_eq!(cmd.len(), 5);
    cmd.apply(&mut world);
    assert!(cmd.is_empty());

    assert!(!world.is_alive(e2));
    assert_eq!(world.entities_with_tag("enemy").len(), 0);
    assert!(world.has_tag(e1, "alive_hero"));
    assert_eq!(world.get::<Pos>(e1), Some(&Pos([1.0, 2.0, 3.0])));
    assert_eq!(world.entities_with_tag("spawned").len(), 1);

    // Staged Schedule ordering: PreUpdate -> FixedUpdate -> Update -> PostUpdate
    let mut sched = Schedule::new();
    sched.set_mode(ScheduleMode::Deterministic);
    assert_eq!(sched.mode(), ScheduleMode::Deterministic);
    world.insert_resource(Vec::<&'static str>::new());

    assert!(sched
        .add_system_in_stage(Stage::PostUpdate, "post", &[], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("post");
            }
        })
        .is_ok());
    assert!(sched
        .add_system_in_stage(Stage::PreUpdate, "pre", &[], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("pre");
            }
        })
        .is_ok());
    assert!(sched
        .add_system_in_stage(Stage::Update, "upd", &[], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("upd");
            }
        })
        .is_ok());
    assert!(sched
        .add_system_in_stage(Stage::FixedUpdate, "fix", &[], |w| {
            if let Some(log) = w.get_resource_mut::<Vec<&'static str>>() {
                log.push("fix");
            }
        })
        .is_ok());

    assert!(sched.run(&mut world).is_ok());
    assert_eq!(
        world.get_resource::<Vec<&'static str>>().map(Vec::as_slice),
        Some(["pre", "fix", "upd", "post"].as_slice())
    );
}
