use std::fs;
use std::path::{Path, PathBuf};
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
pub struct NetMultiplayerBench {
    pub entities: usize,
    pub changed_per_tick: usize,
    pub clients: usize,
    pub ticks: u64,
    pub delta_snapshots_per_sec: f64,
    pub delta_encode_avg_us: f64,
    pub delta_compression_ratio: f64,
    pub bytes_per_tick_per_client: f64,
    pub rollback_count: u64,
    pub rollback_avg_us: f64,
    pub sim_converged: bool,
    pub sim_server_hash: String,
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
    pub net_multiplayer: NetMultiplayerBench,
    pub assets_gpk: AssetsGpkBench,
    pub anim: AnimBench,
    pub ui: UiBench,
    pub nav: NavBench,
    pub visbuffer: VisBufferBench,
    pub script: serde_json::Value,
    pub hot_reload: serde_json::Value,
    pub virtual_geometry: serde_json::Value,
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
    let net_multiplayer = run_net_bench();
    let assets_gpk = run_assets_bench();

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
        net_multiplayer,
        assets_gpk,
        anim: run_anim_bench(),
        ui: run_ui_bench(),
        nav: run_nav_bench(),
        visbuffer: run_visbuffer_bench(),
        script: crate::bench13::run_script_bench(),
        hot_reload: crate::bench13::run_reload_bench(),
        virtual_geometry: crate::bench13::run_virtual_geometry_bench(),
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


pub fn run_net_bench() -> NetMultiplayerBench {
    use std::collections::BTreeMap;
    use gera_core::InputEvent;
    use gera_net::{
        EntityNetState, NetSimConfig, NetworkProfile, PacketHeader, encode_server_snapshot,
        run_net_simulation,
    };
    use gera_schema::SceneSpec;

    // 1. Delta-snapshot encoding throughput (100 entities, 10 moving per tick, 2000 iterations)
    let entity_count = 100usize;
    let changed_per_tick = 10usize;
    let mut baseline = BTreeMap::new();
    for id in 1..=(entity_count as u64) {
        baseline.insert(
            id,
            EntityNetState {
                id,
                position: [(id % 10) as f32 * 2.0, 0.5, (id / 10) as f32 * 2.0],
                rotation_deg: [0.0, 0.0, 0.0],
                velocity: None,
            },
        );
    }
    let mut current = baseline.clone();
    for id in 1..=(changed_per_tick as u64) {
        if let Some(e) = current.get_mut(&id) {
            e.position[0] += 0.15;
            e.velocity = Some([1.5, 0.0, -0.5]);
        }
    }
    let hdr = PacketHeader {
        tick: 42,
        seq: 42,
        ack: 41,
        ack_bits: 0xFFFF_FFFF,
    };
    let iters = 2_000usize;
    let mut last_ratio = 1.0_f64;
    let t_enc = Instant::now();
    for _ in 0..iters {
        let (_bytes, st) = encode_server_snapshot(hdr, Some(41), Some(&baseline), &current, 0xCAFE);
        last_ratio = st.compression_ratio;
    }
    let enc_elapsed_s = t_enc.elapsed().as_secs_f64().max(1e-9);
    let delta_snapshots_per_sec = iters as f64 / enc_elapsed_s;
    let delta_encode_avg_us = (enc_elapsed_s * 1_000_000.0) / iters as f64;

    // 2. End-to-end 1 server + 4 clients simulation with latency + 5% loss to measure bytes/tick/client and rollback cost
    let scene_res: Result<SceneSpec, _> = serde_json::from_str(
        r#"{
            "schema_version": "0.1",
            "name": "net_bench_arena",
            "gravity": [0, -9.81, 0],
            "entities": [
                { "name": "floor", "tags": ["ground"], "transform": { "position": [0, 0, 0] }, "mesh": { "kind": "plane", "size": [32, 32] }, "collider": { "shape": "auto" } },
                { "name": "p1", "tags": ["actor"], "place": { "on": "@floor", "align": "center", "offset": [-3, 0, 0] }, "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] }, "collider": { "shape": "auto" } },
                { "name": "p2", "tags": ["actor"], "place": { "on": "@floor", "align": "center", "offset": [3, 0, 0] }, "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] }, "collider": { "shape": "auto" } }
            ],
            "mechanics": [
                { "name": "m1", "trigger": { "kind": "on_input", "action": "move_p1", "selector": "@p1" }, "actions": [{ "kind": "move", "target": "@p1", "velocity": [0, 0, -4.0] }] },
                { "name": "m2", "trigger": { "kind": "on_input", "action": "move_p2", "selector": "@p2" }, "actions": [{ "kind": "move", "target": "@p2", "velocity": [0, 0, 3.5] }] }
            ]
        }"#,
    );

    let clients = 4usize;
    let sim_ticks = 60u64;
    let inputs = vec![
        InputEvent { tick: 0, action: "move_p1".to_owned(), pressed: true, axis: None, client_id: Some(0) },
        InputEvent { tick: 2, action: "move_p2".to_owned(), pressed: true, axis: None, client_id: Some(1) },
        InputEvent { tick: 30, action: "move_p1".to_owned(), pressed: false, axis: None, client_id: Some(0) },
    ];
    let t_sim = Instant::now();
    let sim_rep = scene_res.ok().and_then(|scene| {
        run_net_simulation(
            &scene,
            &inputs,
            &NetSimConfig {
                clients,
                ticks: sim_ticks,
                budget_ticks: 40,
                network: NetworkProfile {
                    latency_ticks: 3,
                    jitter_ticks: 1,
                    packet_loss_pct: 5.0,
                    duplicate_pct: 0.0,
                    reorder_pct: 2.0,
                    seed: 2026,
                },
                ..NetSimConfig::default()
            },
        )
        .ok()
    });
    let sim_elapsed_us = t_sim.elapsed().as_secs_f64() * 1_000_000.0;

    if let Some(rep) = sim_rep {
        let total_ticks = (rep.ticks + rep.ticks_to_converge.unwrap_or(0)).max(1);
        let bytes_per_tick_per_client =
            rep.bytes_sent as f64 / (total_ticks as f64 * rep.clients.max(1) as f64);
        let rollback_avg_us = if rep.rollback_count > 0 {
            sim_elapsed_us / rep.rollback_count as f64
        } else {
            0.0
        };
        NetMultiplayerBench {
            entities: entity_count,
            changed_per_tick,
            clients: rep.clients,
            ticks: rep.ticks,
            delta_snapshots_per_sec,
            delta_encode_avg_us,
            delta_compression_ratio: last_ratio,
            bytes_per_tick_per_client,
            rollback_count: rep.rollback_count,
            rollback_avg_us,
            sim_converged: rep.converged,
            sim_server_hash: rep.server_hash,
        }
    } else {
        NetMultiplayerBench {
            entities: entity_count,
            changed_per_tick,
            clients,
            ticks: sim_ticks,
            delta_snapshots_per_sec,
            delta_encode_avg_us,
            delta_compression_ratio: last_ratio,
            bytes_per_tick_per_client: 0.0,
            rollback_count: 0,
            rollback_avg_us: 0.0,
            sim_converged: false,
            sim_server_hash: String::new(),
        }
    }
}

/// Zero-copy `".gpk`" asset pipeline benchmark (section `"assets_gpk`").
#[derive(Debug, Serialize)]
pub struct AssetsGpkBench {
    pub scene: String,
    pub gpk_bytes: usize,
    pub asset_count: usize,
    pub mesh_count: usize,
    pub total_vertices: u64,
    pub total_indices: u64,
    pub total_meshlets: u64,
    pub compile_ms: f64,
    pub load_file_ms: f64,
    pub load_bytes_ms: f64,
    pub load_budget_ms: f64,
    pub load_within_budget: bool,
    pub mesh_view_ns: f64,
    pub mesh_views: usize,
    pub zero_copy_verified: bool,
    pub cold_glb_decode_meshletize_ms: f64,
    pub speedup_vs_cold_glb: f64,
    pub sha256: String,
    pub sha256_repeat: String,
    pub bitwise_deterministic: bool,
    pub integrity_ok: bool,
}

fn locate_demo_scene() -> Option<PathBuf> {
    let candidates = [
        "examples/sculta_audio_demo/scene.json",
        "../examples/sculta_audio_demo/scene.json",
        "../../examples/sculta_audio_demo/scene.json",
    ];
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .or_else(|| {
            let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/sculta_audio_demo/scene.json");
            manifest.is_file().then_some(manifest)
        })
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if v.is_empty() {
        0.0
    } else {
        v[v.len() / 2]
    }
}

/// Benchmark `".gpk`" compilation, zero-copy loading, `"mesh_view`" latency and cold GLB decode.
pub fn run_assets_bench() -> AssetsGpkBench {
    use gera_assets::{GpkArchive, compile_scene_file_to_gpk};
    use gera_render::meshlet::{
        DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES, build_meshlets,
    };

    let empty = |scene: String| AssetsGpkBench {
        scene,
        gpk_bytes: 0,
        asset_count: 0,
        mesh_count: 0,
        total_vertices: 0,
        total_indices: 0,
        total_meshlets: 0,
        compile_ms: 0.0,
        load_file_ms: 0.0,
        load_bytes_ms: 0.0,
        load_budget_ms: 1.0,
        load_within_budget: false,
        mesh_view_ns: 0.0,
        mesh_views: 0,
        zero_copy_verified: false,
        cold_glb_decode_meshletize_ms: 0.0,
        speedup_vs_cold_glb: 0.0,
        sha256: String::new(),
        sha256_repeat: String::new(),
        bitwise_deterministic: false,
        integrity_ok: false,
    };
    let Some(scene_path) = locate_demo_scene() else {
        return empty("<missing examples/sculta_audio_demo/scene.json>".to_owned());
    };

    // Compile (warm caches first so the measurement reflects packing, not Sculta startup).
    let _ = compile_scene_file_to_gpk(&scene_path);
    let mut compile_samples = Vec::new();
    let mut bytes = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        bytes = compile_scene_file_to_gpk(&scene_path).unwrap_or_default();
        compile_samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let compile_ms = median(compile_samples);
    let repeat = compile_scene_file_to_gpk(&scene_path).unwrap_or_default();
    let sha256 = gera_assets::sha256_hex(&bytes);
    let sha256_repeat = gera_assets::sha256_hex(&repeat);
    let bitwise_deterministic = bytes == repeat && !bytes.is_empty();

    let tmp = std::env::temp_dir().join(format!("gera_assets_bench_{}.gpk", std::process::id()));
    let _ = fs::write(&tmp, &bytes);

    let mut file_samples = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let a = GpkArchive::from_file(&tmp);
        file_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&a);
    }
    let load_file_ms = median(file_samples);

    let mut byte_samples = Vec::new();
    for _ in 0..50 {
        let t = Instant::now();
        let a = GpkArchive::from_bytes(&bytes);
        byte_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(&a);
    }
    let load_bytes_ms = median(byte_samples);
    let _ = fs::remove_file(&tmp);

    let Ok(archive) = GpkArchive::from_bytes(&bytes) else {
        return empty(scene_path.display().to_string());
    };
    let names: Vec<String> = archive
        .mesh_names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let mut zero_copy_verified = !names.is_empty();
    let iters = 20_000usize;
    let t = Instant::now();
    let mut sink = 0usize;
    for i in 0..iters {
        let name = &names[i % names.len().max(1)];
        if let Some(v) = archive.mesh_view(name.as_str()) {
            sink = sink.wrapping_add(v.vertices.len() + v.indices.len() + v.meshlets.len());
        }
    }
    std::hint::black_box(sink);
    let mesh_view_ns = if names.is_empty() {
        0.0
    } else {
        t.elapsed().as_secs_f64() * 1e9 / iters as f64
    };
    for name in &names {
        if let Some(v) = archive.mesh_view(name.as_str()) {
            let buf = archive.buffer();
            zero_copy_verified &= buf.contains_range(
                v.vertices.as_ptr().cast::<u8>(),
                std::mem::size_of_val(v.vertices),
            ) && buf.contains_range(
                v.indices.as_ptr().cast::<u8>(),
                std::mem::size_of_val(v.indices),
            ) && buf.contains_range(
                v.meshlets.as_ptr().cast::<u8>(),
                std::mem::size_of_val(v.meshlets),
            );
        } else {
            zero_copy_verified = false;
        }
    }

    // Cold path: decode every GLB/Sculta model referenced by the scene from its source bytes,
    // convert to PBR vertices and build meshlets; primitives are generated and meshletized too.
    let scene_dir = scene_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut glb_files: Vec<PathBuf> = Vec::new();
    if let Ok(scene) = archive.scene_spec() {
        for e in &scene.entities {
            if let Some(gera_schema::MeshSpec::Gltf { path }) = &e.mesh {
                glb_files.push(scene_dir.join(path));
            }
        }
    }
    // Sculta models are cached as GLB; include cached GLBs so the cold path covers them.
    for cache in [PathBuf::from(".gera-cache/sculta"), scene_dir.join(".gera-cache/sculta")] {
        if let Ok(rd) = fs::read_dir(&cache) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.extension().is_some_and(|x| x == "glb") {
                    glb_files.push(p);
                }
            }
        }
    }
    glb_files.sort();
    glb_files.dedup();
    let glb_blobs: Vec<Vec<u8>> = glb_files.iter().filter_map(|p| fs::read(p).ok()).collect();

    let cold_once = || {
        let mut count = 0usize;
        for blob in &glb_blobs {
            if let Ok(model) = gera_sculta::decode_glb(blob, &gera_sculta::GlbDecodeOptions::default())
            {
                let baked = gera_assets::bake_submeshes(&model.submeshes);
                count += baked.meshlets.len();
            }
        }
        for prim in [
            PrimitiveMesh::Cube,
            PrimitiveMesh::Sphere,
            PrimitiveMesh::Cylinder,
            PrimitiveMesh::Plane,
            PrimitiveMesh::Capsule,
        ] {
            let m = gera_render::build_primitive(prim);
            count += build_meshlets(
                &m.vertices,
                &m.indices,
                DEFAULT_MAX_MESHLET_VERTICES,
                DEFAULT_MAX_MESHLET_TRIANGLES,
            )
            .meshlets
            .len();
        }
        count
    };
    let mut cold_samples = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let c = cold_once();
        cold_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        std::hint::black_box(c);
    }
    let cold_glb_decode_meshletize_ms = median(cold_samples);

    let m = archive.manifest();
    AssetsGpkBench {
        scene: scene_path.display().to_string(),
        gpk_bytes: bytes.len(),
        asset_count: m.asset_count,
        mesh_count: m.mesh_count,
        total_vertices: m.total_vertices,
        total_indices: m.total_indices,
        total_meshlets: m.total_meshlets,
        compile_ms,
        load_file_ms,
        load_bytes_ms,
        load_budget_ms: 1.0,
        load_within_budget: load_file_ms < 1.0,
        mesh_view_ns,
        mesh_views: names.len(),
        zero_copy_verified,
        cold_glb_decode_meshletize_ms,
        speedup_vs_cold_glb: if load_file_ms > 0.0 {
            cold_glb_decode_meshletize_ms / load_file_ms
        } else {
            0.0
        },
        sha256,
        sha256_repeat,
        bitwise_deterministic,
        integrity_ok: archive.verify_integrity(),
    }
}


#[derive(Debug, Serialize)]
pub struct AnimBench {
    pub joints: usize,
    pub sample_and_blend_avg_us: f64,
    pub skin_vertices: usize,
    pub cpu_skin_avg_us: f64,
    pub cpu_skin_verts_per_sec: f64,
    pub gpu_skin_available: bool,
    pub gpu_skin_adapter: String,
    pub gpu_skin_avg_ms: f64,
    pub gpu_vs_cpu_max_err: f32,
    pub quantization_ratio: f32,
    pub gpk_bytes: usize,
    pub pose_hash: String,
    pub determinism_verified: bool,
}

#[derive(Debug, Serialize)]
pub struct UiBench {
    pub nodes: usize,
    pub quads: usize,
    pub layout_avg_us: f64,
    pub quad_build_avg_us: f64,
    pub rasterize_640x360_ms: f64,
    pub layout_hash: String,
    pub determinism_verified: bool,
}

pub fn run_anim_bench() -> AnimBench {
    let skel = gera_anim::procedural_chain(64);
    let clip_a = gera_anim::procedural_chain_clip(&skel, "walk_64", 0.0);
    let clip_b = gera_anim::procedural_chain_clip(&skel, "wave_64", 1.2);
    let ref_pose = gera_anim::LocalPose::from_bind_pose(&skel);

    let iters = 1_000usize;
    let t0 = Instant::now();
    let mut last_pose = gera_anim::sample_clip(&skel, &clip_a, 0, 60);
    for i in 0..iters {
        let pa = gera_anim::sample_clip(&skel, &clip_a, i as u64, 60);
        let pb = gera_anim::sample_clip(&skel, &clip_b, i as u64, 60);
        let lin = gera_anim::blend_linear(&pa, &pb, 0.35).unwrap_or(pa);
        last_pose = gera_anim::blend_additive(&lin, &pb, &ref_pose, 0.25).unwrap_or(lin);
    }
    let sample_and_blend_avg_us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;

    // Determinism check at tick 37
    let p_check_1 = gera_anim::sample_clip(&skel, &clip_a, 37, 60);
    let p_check_2 = gera_anim::sample_clip(&skel, &clip_a, 37, 60);
    let h1 = gera_anim::pose_hash(&p_check_1);
    let h2 = gera_anim::pose_hash(&p_check_2);

    let palette = gera_anim::compute_skin_palette(&skel, &last_pose).unwrap_or_default();
    let skin_vertices = 10_000usize;
    let verts = gera_anim::procedural_skinned_mesh(&skel, skin_vertices);

    let skin_iters = 40usize;
    let t_cpu = Instant::now();
    let mut cpu_out = Vec::new();
    for _ in 0..skin_iters {
        cpu_out = gera_anim::skin_vertices_cpu(&verts, &palette);
        std::hint::black_box(&cpu_out);
    }
    let cpu_elapsed_s = t_cpu.elapsed().as_secs_f64().max(1e-9);
    let cpu_skin_avg_us = (cpu_elapsed_s * 1e6) / skin_iters as f64;
    let cpu_skin_verts_per_sec = (skin_vertices * skin_iters) as f64 / cpu_elapsed_s;

    let mut gpu_skin_available = false;
    let mut gpu_skin_adapter = String::new();
    let mut gpu_skin_avg_ms = 0.0;
    let mut gpu_vs_cpu_max_err = 0.0f32;
    if let Ok(gpu) = gera_anim::GpuSkinner::new_headless() {
        gpu_skin_adapter = gpu.adapter_name().to_owned();
        if let Ok(gpu_out) = gpu.skin_vertices(&verts, &palette) {
            gpu_skin_available = true;
            for (c, g) in cpu_out.iter().zip(&gpu_out) {
                for k in 0..3 {
                    gpu_vs_cpu_max_err = gpu_vs_cpu_max_err.max((c.position[k] - g.position[k]).abs());
                }
            }
            let gpu_iters = 5usize;
            let tg = Instant::now();
            for _ in 0..gpu_iters {
                let res = gpu.skin_vertices(&verts, &palette);
                std::hint::black_box(&res);
            }
            gpu_skin_avg_ms = tg.elapsed().as_secs_f64() * 1000.0 / gpu_iters as f64;
        }
    }

    let raw_b = clip_a.uncompressed_keyframe_bytes().max(1) as f32;
    let packed_b = clip_a.quantized_keyframe_bytes().max(1) as f32;
    let gpk_bytes = gera_anim::pack_anim_gpk(&skel, &[&clip_a, &clip_b])
        .map(|b| b.len())
        .unwrap_or(0);

    AnimBench {
        joints: skel.joint_count(),
        sample_and_blend_avg_us,
        skin_vertices,
        cpu_skin_avg_us,
        cpu_skin_verts_per_sec,
        gpu_skin_available,
        gpu_skin_adapter,
        gpu_skin_avg_ms,
        gpu_vs_cpu_max_err,
        quantization_ratio: raw_b / packed_b,
        gpk_bytes,
        pose_hash: h1.clone(),
        determinism_verified: h1 == h2 && gpu_vs_cpu_max_err < 1e-4,
    }
}

pub fn run_ui_bench() -> UiBench {
    // Build a 256-node UI tree (16 rows x 15 cards + containers) for layout throughput benchmarking.
    let mut rows = Vec::with_capacity(16);
    for r in 0..16 {
        let mut cards = Vec::with_capacity(15);
        for c in 0..15 {
            cards.push(gera_ui::UiNodeSpec {
                id: format!("cell_{r}_{c}"),
                role: if c % 3 == 0 {
                    gera_ui::UiRole::Button
                } else {
                    gera_ui::UiRole::Badge
                },
                text: Some(format!("N{r}:{c}")),
                style: gera_ui::UiStyle {
                    width: gera_ui::SizeSpec::Grow(1.0),
                    height: gera_ui::SizeSpec::Px(18.0),
                    padding: gera_ui::Edges::xy(4.0, 2.0),
                    background: Some([0.15, 0.22, 0.34, 1.0]),
                    ..gera_ui::UiStyle::default()
                },
                interactive: c % 3 == 0,
                disabled: false,
                visible: true,
                progress: None,
                tags: vec![],
                children: vec![],
            });
        }
        rows.push(gera_ui::UiNodeSpec {
            id: format!("row_{r}"),
            role: gera_ui::UiRole::Panel,
            text: None,
            style: gera_ui::UiStyle {
                direction: gera_ui::FlexDirection::Row,
                width: gera_ui::SizeSpec::Percent(100.0),
                height: gera_ui::SizeSpec::Px(22.0),
                gap: 4.0,
                ..gera_ui::UiStyle::default()
            },
            interactive: false,
            disabled: false,
            visible: true,
            progress: None,
            tags: vec![],
            children: cards,
        });
    }
    let spec = gera_ui::UiTreeSpec {
        schema_version: 1,
        viewport: [1280.0, 720.0],
        root: gera_ui::UiNodeSpec {
            id: "bench_root".to_owned(),
            role: gera_ui::UiRole::Container,
            text: None,
            style: gera_ui::UiStyle {
                direction: gera_ui::FlexDirection::Column,
                width: gera_ui::SizeSpec::Percent(100.0),
                height: gera_ui::SizeSpec::Percent(100.0),
                padding: gera_ui::Edges::all(8.0),
                gap: 4.0,
                ..gera_ui::UiStyle::default()
            },
            interactive: false,
            disabled: false,
            visible: true,
            progress: None,
            tags: vec![],
            children: rows,
        },
    };

    let Ok(mut tree) = gera_ui::UiTree::from_spec(&spec) else {
        return UiBench {
            nodes: 0,
            quads: 0,
            layout_avg_us: 0.0,
            quad_build_avg_us: 0.0,
            rasterize_640x360_ms: 0.0,
            layout_hash: String::new(),
            determinism_verified: false,
        };
    };

    let layout_iters = 500usize;
    let t_lay = Instant::now();
    for _ in 0..layout_iters {
        tree.force_layout();
    }
    let layout_avg_us = t_lay.elapsed().as_secs_f64() * 1e6 / layout_iters as f64;

    let quad_iters = 500usize;
    let t_q = Instant::now();
    let mut quads = Vec::new();
    for _ in 0..quad_iters {
        quads = gera_ui::build_quads(&mut tree);
        std::hint::black_box(&quads);
    }
    let quad_build_avg_us = t_q.elapsed().as_secs_f64() * 1e6 / quad_iters as f64;

    let s1 = tree.snapshot();
    tree.force_layout();
    let s2 = tree.snapshot();

    let mut hud = gera_ui::UiTree::from_spec(&gera_ui::demo_hud_spec()).unwrap_or_else(|_| tree.clone());
    let t_ras = Instant::now();
    let ras = gera_ui::rasterize_rgba(&mut hud);
    std::hint::black_box(&ras);
    let rasterize_640x360_ms = t_ras.elapsed().as_secs_f64() * 1000.0;

    UiBench {
        nodes: s1.node_count,
        quads: quads.len(),
        layout_avg_us,
        quad_build_avg_us,
        rasterize_640x360_ms,
        layout_hash: s1.layout_hash.clone(),
        determinism_verified: s1.layout_hash == s2.layout_hash,
    }
}


#[derive(Debug, Serialize)]
pub struct NavBench {
    pub grid_cells: usize,
    pub walkable_cells: u32,
    pub region_count: u16,
    pub build_ms: f64,
    pub astar_queries: usize,
    pub astar_avg_us: f64,
    pub astar_queries_per_sec: f64,
    pub path_waypoints: usize,
    pub path_length_m: f32,
    pub crowd_agents: usize,
    pub crowd_ticks: usize,
    pub crowd_tick_us: f64,
    pub crowd_collisions: usize,
    pub gpk_nav_bytes: usize,
    pub navmesh_hash: String,
    pub path_hash: String,
    pub crowd_hash: String,
    pub bitwise_deterministic: bool,
}

#[derive(Debug, Serialize)]
pub struct VisBufferBench {
    pub width: u32,
    pub height: u32,
    pub ddgi_total_probes: u32,
    pub ddgi_active_probes: u32,
    pub ddgi_rays_per_probe: u32,
    pub ddgi_update_ms: f64,
    pub gpu_frame_ms: f64,
    pub total_frame_ms: f64,
    pub png_bytes: usize,
    pub png_hash: String,
    pub ddgi_hash: String,
    pub ssim_self: f64,
    pub bitwise_deterministic: bool,
    pub adapter_name: String,
}

pub fn run_nav_bench() -> NavBench {
    let tris = gera_nav::procedural_arena_triangles();
    let cfg = gera_nav::AgentConfig::default();

    let mut build_samples = Vec::with_capacity(15);
    let mut nav = gera_nav::NavMesh::build_from_triangles(&tris, &cfg).ok();
    for _ in 0..15 {
        let t0 = Instant::now();
        nav = gera_nav::NavMesh::build_from_triangles(&tris, &cfg).ok();
        build_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let build_ms = median(build_samples);
    let Some(nav) = nav else {
        return NavBench {
            grid_cells: 0,
            walkable_cells: 0,
            region_count: 0,
            build_ms: 0.0,
            astar_queries: 0,
            astar_avg_us: 0.0,
            astar_queries_per_sec: 0.0,
            path_waypoints: 0,
            path_length_m: 0.0,
            crowd_agents: 0,
            crowd_ticks: 0,
            crowd_tick_us: 0.0,
            crowd_collisions: 0,
            gpk_nav_bytes: 0,
            navmesh_hash: String::new(),
            path_hash: String::new(),
            crowd_hash: String::new(),
            bitwise_deterministic: false,
        };
    };
    let nav2 = gera_nav::NavMesh::build_from_triangles(&tris, &cfg).ok();

    let query = gera_nav::NavPathQuery {
        start: [-7.0, 0.0, 0.0],
        goal: [7.0, 0.0, 0.0],
        smooth: true,
    };
    let astar_queries = 500usize;
    let t_astar = Instant::now();
    let mut path = gera_nav::find_path(&nav, &query);
    for _ in 1..astar_queries {
        path = gera_nav::find_path(&nav, &query);
        std::hint::black_box(&path.waypoints);
    }
    let astar_elapsed_s = t_astar.elapsed().as_secs_f64();
    let astar_avg_us = (astar_elapsed_s * 1e6) / (astar_queries as f64);
    let astar_queries_per_sec = if astar_elapsed_s > 0.0 {
        (astar_queries as f64) / astar_elapsed_s
    } else {
        0.0
    };
    let path2 = gera_nav::find_path(&nav, &query);

    let crowd_agents = 64usize;
    let crowd_ticks = 120usize;
    let build_crowd = || {
        let mut sim = gera_nav::CrowdSim::new(gera_nav::CrowdConfig::default());
        for i in 0..crowd_agents {
            let angle = (i as f32) * std::f32::consts::TAU / (crowd_agents as f32);
            let r = 8.0 + ((i % 4) as f32) * 0.6;
            let x = angle.cos() * r;
            let z = angle.sin() * r;
            sim.add_agent([x, z], [-x, -z], 0.35, 3.0);
        }
        sim
    };
    let mut sim_a = build_crowd();
    let t_crowd = Instant::now();
    for _ in 0..crowd_ticks {
        sim_a.step(None);
    }
    let crowd_tick_us = (t_crowd.elapsed().as_secs_f64() * 1e6) / (crowd_ticks as f64);
    let rep_a = sim_a.report();

    let mut sim_b = build_crowd();
    for _ in 0..crowd_ticks {
        sim_b.step(None);
    }
    let rep_b = sim_b.report();

    let mut gpk_builder = gera_assets::GpkBuilder::new();
    let _ = gera_nav::add_navmesh_to_gpk(&mut gpk_builder, "arena_nav", &nav);
    let gpk_bytes = gpk_builder.build().unwrap_or_default();

    let det = nav2.is_some_and(|n2| n2.navmesh_hash == nav.navmesh_hash)
        && path.path_hash == path2.path_hash
        && rep_a.crowd_hash == rep_b.crowd_hash;

    NavBench {
        grid_cells: nav.flags.len(),
        walkable_cells: nav.walkable_cells,
        region_count: nav.region_count,
        build_ms,
        astar_queries,
        astar_avg_us,
        astar_queries_per_sec,
        path_waypoints: path.waypoints.len(),
        path_length_m: path.total_length,
        crowd_agents,
        crowd_ticks,
        crowd_tick_us,
        crowd_collisions: rep_a.collisions,
        gpk_nav_bytes: gpk_bytes.len(),
        navmesh_hash: nav.hash_hex(),
        path_hash: path.path_hash,
        crowd_hash: rep_a.crowd_hash,
        bitwise_deterministic: det,
    }
}

pub fn run_visbuffer_bench() -> VisBufferBench {
    let width = 640u32;
    let height = 360u32;
    let Ok(mut renderer) = GeraRenderer::new() else {
        return VisBufferBench {
            width,
            height,
            ddgi_total_probes: 0,
            ddgi_active_probes: 0,
            ddgi_rays_per_probe: 0,
            ddgi_update_ms: 0.0,
            gpu_frame_ms: 0.0,
            total_frame_ms: 0.0,
            png_bytes: 0,
            png_hash: String::new(),
            ddgi_hash: String::new(),
            ssim_self: 0.0,
            bitwise_deterministic: false,
            adapter_name: "unavailable".to_owned(),
        };
    };

    let materials = vec![
        RenderMaterial { base_color: [0.78, 0.78, 0.76, 1.0], roughness: 0.85, metallic: 0.0, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.85, 0.18, 0.15, 1.0], roughness: 0.8, metallic: 0.0, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.18, 0.45, 0.88, 1.0], roughness: 0.35, metallic: 0.1, ao: 1.0, ..Default::default() },
        RenderMaterial { base_color: [0.95, 0.78, 0.35, 1.0], roughness: 0.25, metallic: 0.85, ao: 1.0, ..Default::default() },
    ];
    let instances = vec![
        RenderInstance { model: Mat4::from_scale(Vec3::new(14.0, 1.0, 14.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Plane, mesh_id: None, material_id: 0, entity_id: 1, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(-4.5, 2.0, 0.0)) * Mat4::from_scale(Vec3::new(0.4, 4.0, 8.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Cube, mesh_id: None, material_id: 1, entity_id: 2, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(2.0, 1.5, -1.0)) * Mat4::from_scale(Vec3::new(1.2, 3.0, 1.2)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Cylinder, mesh_id: None, material_id: 2, entity_id: 3, flags: 0 },
        RenderInstance { model: Mat4::from_translation(Vec3::new(-0.8, 1.0, 1.0)) * Mat4::from_scale(Vec3::splat(1.0)), bounds_sphere: [0.0; 4], mesh: PrimitiveMesh::Sphere, mesh_id: None, material_id: 3, entity_id: 4, flags: 0 },
    ];
    let lights = vec![
        RenderLight { pos_or_dir: [-0.45, -0.82, -0.35, 0.0], color: [1.0, 0.96, 0.90], intensity: 3.2 },
        RenderLight { pos_or_dir: [-2.0, 3.5, 2.5, 1.0], color: [0.9, 0.95, 1.0], intensity: 14.0 },
    ];
    let scene = RenderSceneInput {
        instances,
        materials,
        lights,
        camera: CameraSpec {
            position: Vec3::new(5.5, 4.5, 8.5),
            target: Vec3::new(-0.5, 1.2, 0.0),
            up: Vec3::Y,
            fov_deg: 48.0,
            near: 0.1,
            far: 150.0,
        },
        clear_color: [0.12, 0.16, 0.24, 1.0],
    };
    let opts = gera_render::VisBufferOptions {
        render: GeraRenderOptions {
            width,
            height,
            enable_shadows: true,
            enable_frustum_culling: true,
            enable_hiz: false,
            shadow_map_size: 256,
            csm_cascades: 3,
        },
        ddgi: gera_render::DdgiConfig {
            origin: [-4.5, 0.5, -4.5],
            spacing: [3.0, 1.8, 3.0],
            dims: [4, 3, 4],
            rays_per_probe: 48,
            hysteresis: 0.0,
            intensity: 0.9,
            max_ray_distance: 18.0,
            enabled: true,
        },
        mode: gera_render::VisBufferMode::PbrDdgi,
    };

    let mut ddgi_ms = Vec::new();
    let mut gpu_ms = Vec::new();
    let mut total_ms = Vec::new();
    let mut first_frame = None;
    let mut last_frame = None;
    for _ in 0..3 {
        if let Ok(frame) = renderer.render_scene_visbuffer(&scene, opts, &[]) {
            ddgi_ms.push(frame.stats.ddgi_update_ms);
            gpu_ms.push(frame.stats.gpu_frame_ms);
            total_ms.push(frame.stats.total_frame_ms);
            if first_frame.is_none() {
                first_frame = Some(frame);
            } else {
                last_frame = Some(frame);
            }
        }
    }
    let (Some(f1), Some(f2)) = (first_frame, last_frame) else {
        return VisBufferBench {
            width,
            height,
            ddgi_total_probes: 0,
            ddgi_active_probes: 0,
            ddgi_rays_per_probe: 0,
            ddgi_update_ms: 0.0,
            gpu_frame_ms: 0.0,
            total_frame_ms: 0.0,
            png_bytes: 0,
            png_hash: String::new(),
            ddgi_hash: String::new(),
            ssim_self: 0.0,
            bitwise_deterministic: false,
            adapter_name: "render_failed".to_owned(),
        };
    };
    let png_bytes = gera_render::encode_png_rgba(f1.width, f1.height, &f1.rgba).unwrap_or_default();
    let png_hash = gera_render::fnv1a64_hex(&png_bytes);
    let diff = gera_render::compare_rgba8(
        &f1.rgba,
        &f2.rgba,
        f1.width,
        f1.height,
        &gera_render::ImageTolerances::default(),
    )
    .ok();
    let (ssim_self, det) = match diff {
        Some(d) => (d.ssim, d.bit_identical && f1.stats.ddgi_hash == f2.stats.ddgi_hash),
        None => (0.0, false),
    };
    VisBufferBench {
        width,
        height,
        ddgi_total_probes: f1.stats.ddgi_total_probes,
        ddgi_active_probes: f1.stats.ddgi_active_probes,
        ddgi_rays_per_probe: f1.stats.ddgi_rays_per_probe,
        ddgi_update_ms: median(ddgi_ms),
        gpu_frame_ms: median(gpu_ms),
        total_frame_ms: median(total_ms),
        png_bytes: png_bytes.len(),
        png_hash,
        ddgi_hash: f1.stats.ddgi_hash,
        ssim_self,
        bitwise_deterministic: det,
        adapter_name: f1.stats.adapter_name,
    }
}
