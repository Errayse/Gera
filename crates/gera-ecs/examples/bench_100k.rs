use std::time::Instant;
use gera_ecs::{Schedule, World};

#[derive(Clone, Copy)]
struct Pos([f32; 3]);

#[derive(Clone, Copy)]
struct Vel([f32; 3]);

fn main() {
    const N: usize = 100_000;
    const TICKS: usize = 100;
    let dt = 1.0_f32 / 60.0;

    let t_spawn = Instant::now();
    let mut world = World::new();
    world.reserve_entities(N);
    for i in 0..N {
        let e = world.spawn();
        let f = i as f32 * 0.01;
        world.insert(e, Pos([f, 10.0, 0.0]));
        world.insert(e, Vel([1.0, 0.0, 0.5]));
    }
    let spawn_ms = t_spawn.elapsed().as_secs_f64() * 1000.0;

    let mut sched = Schedule::new();
    let _ = sched.add_system("integrate_kinematics", &[], move |w| {
        w.for_each_mut_2::<Pos, Vel, _>(|_e, pos, vel| {
            vel.0[1] -= 9.81 * dt;
            pos.0[0] += vel.0[0] * dt;
            pos.0[1] += vel.0[1] * dt;
            pos.0[2] += vel.0[2] * dt;
        });
    });
    let _ = sched.build();

    let t_sim = Instant::now();
    for _ in 0..TICKS {
        let _ = sched.run(&mut world);
    }
    let sim_s = t_sim.elapsed().as_secs_f64();
    let total_updates = (N * TICKS) as f64;
    println!(
        "gera-ecs native bench: spawn {} entities in {:.2} ms | {} ticks ({:.0}M updates) in {:.2} ms ({:.2} ms/tick, {:.2} M updates/sec)",
        N,
        spawn_ms,
        TICKS,
        total_updates / 1_000_000.0,
        sim_s * 1000.0,
        (sim_s * 1000.0) / TICKS as f64,
        total_updates / sim_s / 1_000_000.0
    );
}
