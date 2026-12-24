use std::fs;
use std::path::Path;
use std::time::Instant;

use gera_core::{EntitySpawn, GeraApp, Transform3d};
use gera_ecs::World;
use gera_jobs::{JobMode, JobPool};
use gera_math::{Mat4, Quat, Vec3, WorldPos};
use gera_physics::{
    BodyDesc, BodyType, BroadphaseMode, ColliderShape, PhysicsConfig, PhysicsWorld,
};
use gera_render::{
    CameraSpec, GeraRenderOptions, GeraRenderer, PrimitiveMesh, RenderInstance, RenderLight,
    RenderMaterial, RenderSceneInput,
};
use gera_stream::{ProceduralChunkProvider, StreamConfig, WorldStreamer};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ScultaBench {
    pub available: bool,
    pub sculta_version: String,
    pub glb_bytes: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub submeshes: usize,
    pub meshlets: usize,
    pub cold_eval_ms: f64,
    pub cache_hit_ms: f64,
    pub glb_decode_us: f64,
    pub meshletize_us: f64,
    pub cache_speedup: f64,
}

#[derive(Debug, Serialize)]
pub struct AudioBench {
    pub sample_rate: u32,
    pub voices: usize,
    pub layers_per_voice: usize,
    pub ticks: usize,
    pub audio_seconds: f64,
    pub synth_and_mix_ms_per_tick: f64,
    pub realtime_factor: f64,
    pub wav_bytes: usize,
    pub pcm_hash: String,
    pub determinism_verified: bool,
}

const BENCH_SCULTA_SCRIPT: &str = r#"
_base = box(1.6, 1.6, 0.2) | mat("stone", color=(0.55, 0.55, 0.5), roughness=0.9)
_shaft = cyl(0.55, 2.2, segs=32) | move(0, 0, 0.2) | mat("plaster", color=(0.85, 0.8, 0.7), roughness=0.7)
_roof = cone(0.85, 0.0, 0.9, segs=32) | move(0, 0, 2.4) | mat("tiles", color=(0.7, 0.25, 0.15), roughness=0.6)
_door = box(0.35, 0.2, 0.7) | move(0, -0.5, 0.2) | mat("wood", color=(0.35, 0.2, 0.1))
tower = _base | add(_shaft) | add(_roof) | add(_door)
"#;

fn run_sculta_bench() -> ScultaBench {
    use gera_render::meshlet::{
        DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES, build_meshlets,
    };
    let cache_dir = std::env::temp_dir().join(format!("gera-bench-sculta-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache_dir);
    let bridge = gera_sculta::ScultaBridge::new(gera_sculta::BridgeConfig {
        binary: None,
        cache_dir: cache_dir.clone(),
        base_dir: std::path::PathBuf::from("."),
    });
    // Unique source per run (comment with nanos) to force a cold cache miss.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let request = gera_sculta::ModelRequest::new(gera_sculta::AssetSource::InlineScript(format!(
        "{BENCH_SCULTA_SCRIPT}# bench nonce {nonce}
"
    )));
    let mut out = ScultaBench {
        available: false,
        sculta_version: String::new(),
        glb_bytes: 0,
        vertices: 0,
        triangles: 0,
        submeshes: 0,
        meshlets: 0,
        cold_eval_ms: 0.0,
        cache_hit_ms: 0.0,
        glb_decode_us: 0.0,
        meshletize_us: 0.0,
        cache_speedup: 0.0,
    };
    let t0 = Instant::now();
    let Ok(cold) = bridge.load(&request) else {
        return out;
    };
    out.cold_eval_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let hit = bridge.load(&request);
    out.cache_hit_ms = t1.elapsed().as_secs_f64() * 1000.0;
    out.available = hit.as_ref().is_ok_and(|h| h.cache_hit);
    out.sculta_version = cold.metadata.sculta_version.clone();
    out.glb_bytes = cold.glb.len();
    out.vertices = cold.model.vertex_count();
    out.triangles = cold.model.triangle_count();
    out.submeshes = cold.model.submeshes.len();

    let runs = 200;
    let td = Instant::now();
    for _ in 0..runs {
        let m = gera_sculta::decode_glb(&cold.glb, &gera_sculta::GlbDecodeOptions::default());
        std::hint::black_box(&m);
    }
    out.glb_decode_us = td.elapsed().as_secs_f64() * 1e6 / runs as f64;

    let meshes: Vec<gera_render::meshlet::MeshData> = cold
        .model
        .submeshes
        .iter()
        .map(gera_headless::submesh_to_render_mesh)
        .collect();
    let tm = Instant::now();
    let mut meshlets = 0usize;
    for _ in 0..runs {
        meshlets = 0;
        for m in &meshes {
            meshlets += build_meshlets(
                &m.vertices,
                &m.indices,
                DEFAULT_MAX_MESHLET_VERTICES,
                DEFAULT_MAX_MESHLET_TRIANGLES,
            )
            .meshlets
            .len();
        }
    }
    out.meshletize_us = tm.elapsed().as_secs_f64() * 1e6 / runs as f64;
    out.meshlets = meshlets;
    out.cache_speedup = if out.cache_hit_ms > 0.0 {
        out.cold_eval_ms / out.cache_hit_ms
    } else {
        0.0
    };
    let _ = std::fs::remove_dir_all(&cache_dir);
    out
}

fn run_audio_bench() -> AudioBench {
    use gera_audio::{
        Adsr, AudioConfig, AudioEngine, Filter, FilterKind, PlayParams, SfxLayer, SfxRecipe,
        Waveform,
    };
    let build = || {
        let mut e = AudioEngine::new(AudioConfig {
            seed: 8,
            max_voices: 512,
            ..AudioConfig::default()
        });
        let waves = [
            Waveform::Sine,
            Waveform::Saw,
            Waveform::Square,
            Waveform::Triangle,
            Waveform::WhiteNoise,
            Waveform::PinkNoise,
        ];
        for (i, w) in waves.iter().enumerate() {
            e.register_recipe(SfxRecipe {
                name: format!("r{i}"),
                bus: ["sfx", "music", "ambient"][i % 3].to_owned(),
                gain: 0.2,
                spatial: i % 2 == 0,
                rolloff: gera_audio::Rolloff::Inverse,
                min_distance: 1.0,
                max_distance: 60.0,
                layers: vec![
                    SfxLayer {
                        generator: *w,
                        frequency: 110.0 * (i as f32 + 1.0),
                        duration: 1.5,
                        adsr: Adsr::default(),
                        filter: Some(Filter {
                            kind: FilterKind::LowPass,
                            cutoff_hz: 3000.0,
                            q: 0.8,
                        }),
                        pitch_sweep: Some(gera_audio::PitchSweep {
                            to: 80.0,
                            time: None,
                        }),
                        ..SfxLayer::default()
                    },
                    SfxLayer {
                        generator: Waveform::Sine,
                        frequency: 440.0,
                        duration: 1.0,
                        fm: Some(gera_audio::Fm {
                            rate_hz: 5.0,
                            depth_hz: 12.0,
                        }),
                        ..SfxLayer::default()
                    },
                ],
            });
        }
        e
    };
    let ticks = 600usize; // 10 seconds at 60 Hz
    let run = || {
        let mut e = build();
        let t0 = Instant::now();
        let mut synth_time = 0.0;
        for t in 0..ticks {
            if t % 4 == 0 {
                let x = (t as f32 * 0.37).sin() * 20.0;
                e.play(
                    &format!("r{}", (t / 4) % 6),
                    &PlayParams {
                        position: Some([x, 0.0, -5.0]),
                        ..PlayParams::default()
                    },
                );
            }
            e.render_tick();
        }
        synth_time += t0.elapsed().as_secs_f64();
        (e, synth_time)
    };
    let (e, elapsed) = run();
    let (e2, _) = run();
    let audio_seconds = ticks as f64 / 60.0;
    AudioBench {
        sample_rate: e.sample_rate(),
        voices: e.active_voice_count(),
        layers_per_voice: 2,
        ticks,
        audio_seconds,
        synth_and_mix_ms_per_tick: elapsed * 1000.0 / ticks as f64,
        realtime_factor: audio_seconds / elapsed.max(1e-9),
        wav_bytes: e.wav_bytes().len(),
        pcm_hash: e.pcm_hash_hex(),
        determinism_verified: e.pcm_hash_hex() == e2.pcm_hash_hex(),
    }
}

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
pub struct Physics1000Bench {
    pub bodies: usize,
    pub ticks: usize,
    pub substeps: u32,
    pub spatial_hash_avg_ms: f64,
    pub bvh_avg_ms: f64,
    pub parallel_4_avg_ms: f64,
    pub avg_contacts_per_tick: f64,
    pub state_hash_single: String,
    pub state_hash_bvh: String,
    pub state_hash_parallel: String,
    pub determinism_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct WorldStreamingBench {
    pub ticks: usize,
    pub distance_traveled_m: f64,
    pub avg_tick_us: f64,
    pub active_chunks_final: usize,
    pub origin_shifts: u64,
    pub max_local_coord_m: f32,
    pub roundtrip_error_m: f64,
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
    pub physics_1000_bodies: Physics1000Bench,
    pub world_streaming: WorldStreamingBench,
    pub sculta_assets: ScultaBench,
    pub audio: AudioBench,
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
        mesh_id: None,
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
            mesh_id: None,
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

    // 4. Deterministic 1,000 rigid bodies XPBD physics benchmark (60 Hz)
    let physics_1000_bodies = run_physics_1000_bench();

    // 5. Open-world chunk streaming + Floating Origin benchmark
    let world_streaming = run_world_streaming_bench();

    // 6. Sculta CLI bridge: cold eval, SHA-256 cache hit, GLB decode, meshletize
    let sculta_assets = run_sculta_bench();

    // 7. Deterministic procedural audio: DSP synthesis + bus mixing
    let audio = run_audio_bench();

    let (_, rss_peak_hwm_kb) = read_proc_rss_kb();
    let binary_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| fs::metadata(p).ok())
        .map(|m| m.len());
    let (cargo_lock_packages, bevy_packages) = inspect_cargo_lock();

    BenchReport {
        engine: "Gera v2 (native gera-ecs + gera-jobs + gera-math + gera-physics + gera-stream + gera-render, 0 Bevy)",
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
        physics_1000_bodies,
        world_streaming,
        sculta_assets,
        audio,
    }
}

fn build_bench_physics_world(broadphase: BroadphaseMode) -> PhysicsWorld {
    let mut world = PhysicsWorld::new(PhysicsConfig {
        broadphase,
        substeps: 4,
        ..PhysicsConfig::default()
    });
    // Static ground plane
    world.add_body(BodyDesc {
        position: Vec3::new(0.0, -1.0, 0.0),
        shape: ColliderShape::Aabb {
            half_extents: Vec3::new(100.0, 1.0, 100.0),
        },
        body_type: BodyType::Static,
        user_id: 1,
        ..BodyDesc::default()
    });
    // 1,000 dynamic rigid bodies across all 4 collider shapes
    for i in 0..1000_u32 {
        let x = ((i % 20) as f32 - 9.5) * 1.2;
        let z = (((i / 20) % 20) as f32 - 9.5) * 1.2;
        let y = 1.0 + ((i / 400) as f32) * 1.35 + ((i % 5) as f32) * 0.04;
        let shape = match i % 4 {
            0 => ColliderShape::Sphere { radius: 0.45 },
            1 => ColliderShape::Aabb {
                half_extents: Vec3::splat(0.42),
            },
            2 => ColliderShape::Capsule {
                radius: 0.3,
                half_height: 0.35,
            },
            _ => ColliderShape::Obb {
                half_extents: Vec3::new(0.45, 0.35, 0.4),
            },
        };
        let rot = if i % 4 == 3 {
            Quat::from_rotation_y((i as f32) * 0.13) * Quat::from_rotation_x(0.2)
        } else {
            Quat::IDENTITY
        };
        world.add_body(BodyDesc {
            position: Vec3::new(x, y, z),
            rotation: rot,
            shape,
            body_type: BodyType::Dynamic,
            mass: 1.0,
            friction: 0.5,
            restitution: 0.2,
            user_id: u64::from(i) + 10,
            ..BodyDesc::default()
        });
    }
    world
}

fn run_physics_1000_bench() -> Physics1000Bench {
    let ticks: usize = 60;
    let dt = 1.0 / 60.0;
    let pool_st = JobPool::new(JobMode::DeterministicSingleThread);
    let pool_mt = JobPool::new(JobMode::Parallel(4));

    let mut w_sh = build_bench_physics_world(BroadphaseMode::SpatialHash { cell_size: 2.4 });
    let mut total_contacts = 0usize;
    let t_sh = Instant::now();
    for _ in 0..ticks {
        w_sh.step(dt, &pool_st);
        total_contacts += w_sh.contacts().len();
    }
    let spatial_hash_avg_ms = (t_sh.elapsed().as_secs_f64() * 1000.0) / ticks as f64;
    let hash_single = w_sh.state_hash();

    let mut w_bvh = build_bench_physics_world(BroadphaseMode::Bvh);
    let t_bvh = Instant::now();
    for _ in 0..ticks {
        w_bvh.step(dt, &pool_st);
    }
    let bvh_avg_ms = (t_bvh.elapsed().as_secs_f64() * 1000.0) / ticks as f64;
    let hash_bvh = w_bvh.state_hash();

    let mut w_par = build_bench_physics_world(BroadphaseMode::SpatialHash { cell_size: 2.4 });
    let t_par = Instant::now();
    for _ in 0..ticks {
        w_par.step(dt, &pool_mt);
    }
    let parallel_4_avg_ms = (t_par.elapsed().as_secs_f64() * 1000.0) / ticks as f64;
    let hash_parallel = w_par.state_hash();

    Physics1000Bench {
        bodies: 1000,
        ticks,
        substeps: 4,
        spatial_hash_avg_ms,
        bvh_avg_ms,
        parallel_4_avg_ms,
        avg_contacts_per_tick: total_contacts as f64 / ticks as f64,
        state_hash_single: format!("{hash_single:#018x}"),
        state_hash_bvh: format!("{hash_bvh:#018x}"),
        state_hash_parallel: format!("{hash_parallel:#018x}"),
        determinism_verified: hash_single == hash_parallel && hash_single == hash_bvh,
    }
}

fn run_world_streaming_bench() -> WorldStreamingBench {
    let ticks: usize = 100;
    let cfg = StreamConfig {
        chunk_size: 64.0,
        load_radius: 3,
        unload_radius: 5,
        lod_full_radius: 1,
        lod_medium_radius: 2,
        max_loads_per_tick: 8,
        max_unloads_per_tick: 12,
        origin_shift_threshold: 512.0,
        is_2d_xz: true,
    };
    let provider = ProceduralChunkProvider::new(2026);
    let mut streamer = WorldStreamer::new(cfg);

    let start_x = 100_000.0_f64;
    let step_m = 40.0_f64;
    let mut max_local_coord_m = 0.0_f32;
    let mut last_pos = WorldPos::new(start_x, 0.0, 50_000.0);

    let t0 = Instant::now();
    for i in 0..ticks {
        let pos = WorldPos::new(
            start_x + (i as f64) * step_m,
            0.0,
            50_000.0 + (i as f64) * 15.0,
        );
        streamer.update(pos, &provider);
        let local = streamer.world_to_local(pos);
        max_local_coord_m = max_local_coord_m.max(local.x.abs()).max(local.z.abs());
        last_pos = pos;
    }
    let avg_tick_us = t0.elapsed().as_micros() as f64 / ticks as f64;
    let roundtrip = streamer.local_to_world(streamer.world_to_local(last_pos));
    let summary = streamer.summary();

    WorldStreamingBench {
        ticks,
        distance_traveled_m: ((step_m * step_m + 15.0 * 15.0).sqrt()) * ((ticks - 1) as f64),
        avg_tick_us,
        active_chunks_final: summary.active_chunks,
        origin_shifts: summary.origin_shifts_total,
        max_local_coord_m,
        roundtrip_error_m: roundtrip.distance_to(last_pos),
    }
}
