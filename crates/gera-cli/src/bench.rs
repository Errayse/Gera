use std::fs;
use std::path::Path;
use std::time::Instant;

use gera_core::{EntitySpawn, GeraApp, Transform3d};
use gera_ecs::World;
use gera_jobs::JobPool;
use gera_math::{Mat4, Quat, Vec3};
use gera_render::{
    CameraSpec, GeraRenderOptions, GeraRenderer, PrimitiveMesh, RenderInstance, RenderLight,
    RenderMaterial, RenderSceneInput,
};
use serde::Serialize;

#[derive(Clone, Copy)]
struct Pos(Vec3);

#[derive(Clone, Copy)]
struct Vel(Vec3);

#[derive(Debug, Serialize)]
pub struct RenderGpuDrivenBench {
    pub width: u32,
    pub height: u32,
    pub total_instances: u32,
    pub visible_instances: u32,
    pub culled_instances: u32,
    pub indirect_draw_calls: u32,
    pub meshlet_count: u32,
    pub csm_cascades: u32,
    pub hiz_mips: u32,
    pub frame_time_ms: f64,
    pub adapter_name: String,
    pub backend: String,
}

#[derive(Debug, Serialize)]
pub struct BenchReport {
    pub engine: &'static str,
    pub entities: usize,
    pub ticks: usize,
    pub spawn_us: u128,
    pub spawn_entities_per_sec: f64,
    pub iter_avg_us: f64,
    pub iter_entities_per_sec: f64,
    pub parallel_jobs_avg_us: f64,
    pub despawn_us: u128,
    pub despawn_entities_per_sec: f64,
    pub gera_app_10k_spawn_us: u128,
    pub gera_app_10k_tick_avg_us: f64,
    pub rss_after_100k_kb: u64,
    pub rss_peak_hwm_kb: u64,
    pub binary_bytes: Option<u64>,
    pub cargo_lock_packages: Option<usize>,
    pub bevy_packages: Option<usize>,
    pub render_gpu_driven: Option<RenderGpuDrivenBench>,
}

fn read_proc_rss_kb() -> (u64, u64) {
    let Ok(text) = fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let mut rss = 0u64;
    let mut hwm = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            hwm = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
        }
    }
    (rss, hwm)
}

fn inspect_cargo_lock() -> (Option<usize>, Option<usize>) {
    let candidates = [Path::new("Cargo.lock"), Path::new("../Cargo.lock")];
    for path in candidates {
        if let Ok(text) = fs::read_to_string(path) {
            let total = text.lines().filter(|l| l.starts_with("name = ")).count();
            let bevy = text
                .lines()
                .filter(|l| l.starts_with("name = \"bevy_"))
                .count();
            return (Some(total), Some(bevy));
        }
    }
    (None, None)
}

fn run_gpu_driven_10k_bench() -> Option<RenderGpuDrivenBench> {
    let mut renderer = GeraRenderer::new().ok()?;
    let materials = vec![
        RenderMaterial {
            base_color: [0.24, 0.28, 0.34, 1.0],
            roughness: 0.85,
            metallic: 0.05,
            ..Default::default()
        },
        RenderMaterial {
            base_color: [0.85, 0.32, 0.20, 1.0],
            roughness: 0.35,
            metallic: 0.2,
            ..Default::default()
        },
        RenderMaterial {
            base_color: [0.22, 0.68, 0.88, 1.0],
            roughness: 0.25,
            metallic: 0.8,
            ..Default::default()
        },
        RenderMaterial {
            base_color: [0.35, 0.78, 0.42, 1.0],
            roughness: 0.55,
            metallic: 0.1,
            ..Default::default()
        },
        RenderMaterial {
            base_color: [0.92, 0.74, 0.22, 1.0],
            roughness: 0.30,
            metallic: 0.7,
            ..Default::default()
        },
    ];

    let mut instances = Vec::with_capacity(10_000);
    // Ground plane
    instances.push(RenderInstance {
        model: Mat4::from_scale_rotation_translation(
            Vec3::new(120.0, 1.0, 120.0),
            Quat::IDENTITY,
            Vec3::new(0.0, -0.5, 0.0),
        ),
        bounds_sphere: [0.0, -0.5, 0.0, 85.0],
        mesh: PrimitiveMesh::Plane,
        material_id: 0,
        entity_id: 0,
        flags: 0,
    });

    let prims = [
        PrimitiveMesh::Cube,
        PrimitiveMesh::Sphere,
        PrimitiveMesh::Cylinder,
        PrimitiveMesh::Capsule,
    ];
    for i in 0..9_999u32 {
        let gx = (i % 100) as f32 - 50.0;
        let gz = (i / 100) as f32 - 30.0;
        instances.push(RenderInstance {
            model: Mat4::from_scale_rotation_translation(
                Vec3::splat(0.55),
                Quat::IDENTITY,
                Vec3::new(gx * 2.2, 0.3 + (i % 4) as f32 * 0.2, gz * 2.2),
            ),
            bounds_sphere: [0.0; 4],
            mesh: prims[(i as usize) % prims.len()],
            material_id: 1 + (i % 4),
            entity_id: 1 + i,
            flags: 0,
        });
    }

    let scene = RenderSceneInput {
        instances,
        materials,
        lights: vec![RenderLight {
            pos_or_dir: [-0.45, -1.0, -0.35, 0.0],
            color: [1.0, 0.97, 0.92],
            intensity: 2.2,
        }],
        camera: CameraSpec {
            position: Vec3::new(0.0, 8.0, 18.0),
            target: Vec3::new(0.0, 1.0, 0.0),
            up: Vec3::Y,
            fov_deg: 50.0,
            near: 0.1,
            far: 200.0,
        },
        clear_color: [0.08, 0.10, 0.14, 1.0],
    };

    let opts = GeraRenderOptions {
        width: 320,
        height: 240,
        enable_shadows: true,
        enable_frustum_culling: true,
        enable_hiz: true,
        shadow_map_size: 512,
        csm_cascades: 3,
    };

    // Warm up once, then measure steady-state GPU-driven frame
    let _ = renderer.render_scene(&scene, &opts).ok()?;
    let target = renderer.render_scene(&scene, &opts).ok()?;
    let s = target.stats;

    Some(RenderGpuDrivenBench {
        width: target.width,
        height: target.height,
        total_instances: s.total_instances,
        visible_instances: s.visible_instances,
        culled_instances: s.culled_instances,
        indirect_draw_calls: s.indirect_draw_calls,
        meshlet_count: s.meshlet_count,
        csm_cascades: s.csm_cascades,
        hiz_mips: s.hiz_mips,
        frame_time_ms: s.frame_time_ms,
        adapter_name: s.adapter_name,
        backend: s.backend,
    })
}

pub fn run_benchmark(entities: usize, ticks: usize) -> BenchReport {
    let dt = 1.0_f32 / 60.0;

    // 1. Native gera-ecs SoA benchmark: spawn, iter_mut (Pos + Vel), despawn
    let mut world = World::new();
    world.reserve_entities(entities);
    let mut handles = Vec::with_capacity(entities);

    let t0 = Instant::now();
    for i in 0..entities {
        let e = world.spawn();
        let f = i as f32 * 0.001;
        world.insert(e, Pos(Vec3::new(f, 1.0, 0.0)));
        world.insert(e, Vel(Vec3::new(1.0, -0.5, 0.25)));
        handles.push(e);
    }
    let spawn_us = t0.elapsed().as_micros().max(1);
    let (rss_after_100k_kb, _) = read_proc_rss_kb();

    let t1 = Instant::now();
    for _ in 0..ticks {
        world.for_each_mut_2_ref::<Pos, Vel, _>(|p, v| {
            p.0 += v.0 * dt;
        });
    }
    let iter_total_us = t1.elapsed().as_micros().max(1);
    let iter_avg_us = iter_total_us as f64 / ticks.max(1) as f64;

    // Parallel chunk job benchmark on dense Vec3 arrays via gera-jobs
    let pool = JobPool::default();
    let sample_pos: Vec<Vec3> = (0..entities)
        .map(|i| Vec3::new(i as f32 * 0.001, 1.0, 0.0))
        .collect();
    let sample_vel: Vec<Vec3> = vec![Vec3::new(1.0, -0.5, 0.25); entities];
    let t_par = Instant::now();
    let par_runs = 20usize;
    let mut par_sink = 0.0_f32;
    for _ in 0..par_runs {
        let partials = pool.parallel_map_chunks(entities, 4096, |s, e| {
            let mut acc = 0.0_f32;
            for i in s..e {
                let p = sample_pos[i] + sample_vel[i] * dt;
                acc += p.x;
            }
            acc
        });
        par_sink += partials.into_iter().sum::<f32>();
    }
    std::hint::black_box(par_sink);
    let parallel_jobs_avg_us = t_par.elapsed().as_micros() as f64 / par_runs as f64;

    let t2 = Instant::now();
    for e in handles {
        world.despawn(e);
    }
    let despawn_us = t2.elapsed().as_micros().max(1);

    // 2. Full GeraApp headless runtime benchmark: 10_000 entities + 20 fixed ticks
    let app_n: usize = 10_000;
    let app_ticks: u64 = 20;
    let mut gera_app_10k_spawn_us = 0u128;
    let mut gera_app_10k_tick_avg_us = 0.0_f64;
    if let Ok(mut app) = GeraApp::headless_default() {
        let t3 = Instant::now();
        for i in 0..app_n {
            let mut s = EntitySpawn::new(format!("e_{i}"));
            s.transform = Transform3d {
                position: [i as f32 * 0.01, 2.0, 0.0],
                rotation_deg: [0.0; 3],
                scale: [1.0; 3],
            };
            s.velocity = Some([1.0, 0.0, 0.0]);
            s.dynamic = true;
            let _ = app.spawn_entity(s);
        }
        gera_app_10k_spawn_us = t3.elapsed().as_micros().max(1);
        let t4 = Instant::now();
        app.step_ticks(app_ticks);
        gera_app_10k_tick_avg_us = t4.elapsed().as_micros() as f64 / app_ticks as f64;
    }

    // 3. GPU-driven 10k instances PBR + CSM + Frustum/Hi-Z benchmark
    let render_gpu_driven = run_gpu_driven_10k_bench();

    let (_, rss_peak_hwm_kb) = read_proc_rss_kb();
    let binary_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len());
    let (cargo_lock_packages, bevy_packages) = inspect_cargo_lock();

    BenchReport {
        engine: "Gera v2 (native gera-ecs + gera-jobs + gera-math + gera-render GPU-driven, 0 Bevy)",
        entities,
        ticks,
        spawn_us,
        spawn_entities_per_sec: (entities as f64) / (spawn_us as f64 / 1_000_000.0),
        iter_avg_us,
        iter_entities_per_sec: (entities as f64) / (iter_avg_us / 1_000_000.0),
        parallel_jobs_avg_us,
        despawn_us,
        despawn_entities_per_sec: (entities as f64) / (despawn_us as f64 / 1_000_000.0),
        gera_app_10k_spawn_us,
        gera_app_10k_tick_avg_us,
        rss_after_100k_kb,
        rss_peak_hwm_kb,
        binary_bytes,
        cargo_lock_packages,
        bevy_packages,
        render_gpu_driven,
    }
}
