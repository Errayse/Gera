use std::path::{Path, PathBuf};

use gera_core::{GeraConfig, InputEvent, WorldSnapshot};
use gera_net::{NetSimConfig, NetSimReport, NetworkProfile, run_net_simulation};
use gera_inspect::{
    ContactKind, SpatialLintConfig, SpatialLintReport, classify_aabb_pair, lint_spatial,
    lint_spatial_with_physics, snapshot_matches_selector,
};
use gera_scene::spawn_scene_headless_with_config;
use gera_schema::{
    SceneSpec, Selector, TestAssertSpec, TestSpec, load_scene_file, load_test_file, validate_scene,
    validate_test,
};
use serde::{Deserialize, Serialize};

use crate::TestError;

/// Execution options for `run_test_file` / `run_test_spec`.
#[derive(Debug, Clone)]
pub struct TestRunOptions {
    /// Run the test across multiple `gera-ecs` `Schedule` `shuffle_seed` values.
    pub randomize_schedule: bool,
    /// Number of randomized schedule seeds to test when `randomize_schedule` is true.
    pub schedule_seeds: usize,
    pub spatial_config: SpatialLintConfig,
    /// When >= 1, also runs a 1-server + N-client deterministic multiplayer sync check via `gera-net`.
    pub net_clients: usize,
    /// Simulated one-way latency in ticks for multiplayer verification.
    pub net_latency_ticks: u32,
    /// Simulated packet loss percentage (0.0..100.0) for multiplayer verification.
    pub net_loss_pct: f32,
    /// Maximum extra ticks allowed for clients to converge to the server hash.
    pub net_budget_ticks: u64,
}

impl Default for TestRunOptions {
    fn default() -> Self {
        Self {
            randomize_schedule: false,
            schedule_seeds: 3,
            spatial_config: SpatialLintConfig::default(),
            net_clients: 0,
            net_latency_ticks: 2,
            net_loss_pct: 0.0,
            net_budget_ticks: 30,
        }
    }
}

/// Evaluation outcome for a single `TestAssertSpec`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssertOutcome {
    pub index: usize,
    pub kind: String,
    pub passed: bool,
    pub message: String,
}

/// Report for a single simulation run (with optional schedule shuffle seed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedRunReport {
    pub shuffle_seed: Option<u64>,
    pub passed: bool,
    pub final_tick: u64,
    pub asserts: Vec<AssertOutcome>,
}

/// Full report returned by `gera-test`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TestReport {
    pub name: String,
    pub scene: String,
    pub passed: bool,
    pub ticks_simulated: u64,
    pub schedule_randomized: bool,
    pub determinism_verified: bool,
    pub runs: Vec<SeedRunReport>,
    pub spatial_report: SpatialLintReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_report: Option<NetSimReport>,
}

/// Load a `.test.json` / `.test.ron` file, validate both test and referenced scene, and execute it.
pub fn run_test_file(path: &Path, options: &TestRunOptions) -> Result<TestReport, TestError> {
    let test_spec = load_test_file(path)?;
    let test_val = validate_test(&test_spec);
    if !test_val.valid {
        return Err(TestError::ValidationFailed {
            kind: "test".to_owned(),
            details: format_diagnostics(&test_val),
        });
    }

    let scene_path = resolve_scene_path(path, &test_spec.scene);
    gera_sculta::registry::configure(scene_path.parent(), None, None);
    let scene_spec = load_scene_file(&scene_path)?;
    let scene_val = validate_scene(&scene_spec);
    if !scene_val.valid {
        return Err(TestError::ValidationFailed {
            kind: "scene".to_owned(),
            details: format_diagnostics(&scene_val),
        });
    }

    run_test_spec(&test_spec, &scene_spec, options)
}

/// Execute an in-memory `TestSpec` against a `SceneSpec`.
pub fn run_test_spec(
    test: &TestSpec,
    scene: &SceneSpec,
    options: &TestRunOptions,
) -> Result<TestReport, TestError> {
    let mut shuffle_seeds: Vec<Option<u64>> = vec![None];
    if options.randomize_schedule {
        let count = options.schedule_seeds.max(1);
        for i in 0..count {
            let derived = test
                .seed
                .wrapping_add((i as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
            shuffle_seeds.push(Some(derived));
        }
    }

    let mut runs = Vec::with_capacity(shuffle_seeds.len());
    let mut baseline_snapshot: Option<WorldSnapshot> = None;
    let mut final_spatial_report: Option<SpatialLintReport> = None;
    let mut determinism_verified = true;

    for shuffle_seed in shuffle_seeds {
        let config = GeraConfig {
            fixed_hz: test.fixed_hz,
            seed: test.seed,
            gravity: scene.gravity.unwrap_or([0.0, -9.81, 0.0]),
            schedule_shuffle_seed: shuffle_seed,
        };

        let (mut app, _loaded) = spawn_scene_headless_with_config(scene, config)?;

        for inp in &test.inputs {
            app.inject_input(InputEvent {
                tick: u64::from(inp.tick),
                action: inp.action.clone(),
                pressed: inp.pressed,
                axis: None,
                client_id: inp.client_id,
            });
        }

        app.step_ticks(u64::from(test.ticks));

        let snap = app.snapshot();
        let audio = app.audio_inspection();
        let spatial =
            lint_spatial_with_physics(&snap, None, options.spatial_config, app.contacts());

        if let Some(base) = &baseline_snapshot {
            if *base != snap {
                determinism_verified = false;
            }
        } else {
            baseline_snapshot = Some(snap.clone());
            final_spatial_report = Some(spatial);
        }

        let mut outcomes = Vec::with_capacity(test.asserts.len());
        for (idx, assert_spec) in test.asserts.iter().enumerate() {
            outcomes.push(evaluate_assert(
                idx,
                assert_spec,
                &snap,
                options.spatial_config,
                &audio,
            )?);
        }

        let run_passed = outcomes.iter().all(|o| o.passed);
        runs.push(SeedRunReport {
            shuffle_seed,
            passed: run_passed,
            final_tick: snap.clock.tick,
            asserts: outcomes,
        });
    }

    let net_report = if options.net_clients >= 1 {
        let net_inputs: Vec<InputEvent> = test
            .inputs
            .iter()
            .map(|inp| InputEvent {
                tick: u64::from(inp.tick),
                action: inp.action.clone(),
                pressed: inp.pressed,
                axis: None,
                client_id: inp.client_id,
            })
            .collect();
        let net_cfg = NetSimConfig {
            clients: options.net_clients,
            ticks: u64::from(test.ticks),
            budget_ticks: options.net_budget_ticks,
            fixed_hz: test.fixed_hz,
            seed: test.seed,
            network: NetworkProfile {
                latency_ticks: options.net_latency_ticks,
                jitter_ticks: u32::from(options.net_latency_ticks > 0),
                packet_loss_pct: options.net_loss_pct,
                duplicate_pct: 0.0,
                reorder_pct: 0.0,
                seed: test.seed ^ 0x517c_c1b7_2722_0a95,
            },
            ..NetSimConfig::default()
        };
        Some(run_net_simulation(scene, &net_inputs, &net_cfg)?)
    } else {
        None
    };

    let net_passed = net_report.as_ref().is_none_or(|r| r.converged);
    let all_runs_passed = runs.iter().all(|r| r.passed);
    let passed = all_runs_passed && determinism_verified && net_passed;
    let spatial_report = final_spatial_report.unwrap_or(SpatialLintReport {
        entity_count: 0,
        pair_count: 0,
        intersecting: Vec::new(),
        contacts: Vec::new(),
        near_gaps: Vec::new(),
        physics_contacts: Vec::new(),
    });

    Ok(TestReport {
        name: test.name.clone(),
        scene: test.scene.clone(),
        passed,
        ticks_simulated: u64::from(test.ticks),
        schedule_randomized: options.randomize_schedule,
        determinism_verified,
        runs,
        spatial_report,
        net_report,
    })
}

fn evaluate_assert(
    index: usize,
    spec: &TestAssertSpec,
    snapshot: &WorldSnapshot,
    spatial_config: SpatialLintConfig,
    audio: &gera_core::gera_audio::AudioInspection,
) -> Result<AssertOutcome, TestError> {
    match spec {
        TestAssertSpec::EntityExists { selector } => {
            let sel = Selector::parse(selector)?;
            let ids = snapshot_matches_selector(snapshot, &sel);
            let passed = !ids.is_empty();
            Ok(AssertOutcome {
                index,
                kind: "entity_exists".to_owned(),
                passed,
                message: if passed {
                    format!("selector '{selector}' matched {} entity(ies)", ids.len())
                } else {
                    format!("selector '{selector}' matched 0 entities")
                },
            })
        }
        TestAssertSpec::EntityCount { selector, expected } => {
            let sel = Selector::parse(selector)?;
            let ids = snapshot_matches_selector(snapshot, &sel);
            let passed = ids.len() == *expected;
            Ok(AssertOutcome {
                index,
                kind: "entity_count".to_owned(),
                passed,
                message: format!(
                    "selector '{selector}' matched {} (expected {expected})",
                    ids.len()
                ),
            })
        }
        TestAssertSpec::PositionNear {
            selector,
            expected,
            tolerance,
        } => {
            let sel = Selector::parse(selector)?;
            let ids = snapshot_matches_selector(snapshot, &sel);
            if ids.is_empty() {
                return Ok(AssertOutcome {
                    index,
                    kind: "position_near".to_owned(),
                    passed: false,
                    message: format!("selector '{selector}' matched 0 entities"),
                });
            }
            let mut max_dist = 0.0_f32;
            let mut worst_name = String::new();
            for e in snapshot.entities.iter().filter(|e| ids.contains(&e.id)) {
                let dx = e.world_position[0] - expected[0];
                let dy = e.world_position[1] - expected[1];
                let dz = e.world_position[2] - expected[2];
                let d = (dx * dx + dy * dy + dz * dz).sqrt();
                if d >= max_dist {
                    max_dist = d;
                    worst_name.clone_from(&e.name);
                }
            }
            let passed = max_dist <= *tolerance;
            Ok(AssertOutcome {
                index,
                kind: "position_near".to_owned(),
                passed,
                message: format!(
                    "@{worst_name} distance to {:?} is {max_dist:.4}m (tolerance {tolerance:.4}m)",
                    expected
                ),
            })
        }
        TestAssertSpec::NoFloating { selector, max_gap } => {
            let sel = Selector::parse(selector)?;
            let ids = snapshot_matches_selector(snapshot, &sel);
            if ids.is_empty() {
                return Ok(AssertOutcome {
                    index,
                    kind: "no_floating".to_owned(),
                    passed: false,
                    message: format!("selector '{selector}' matched 0 entities"),
                });
            }

            let mut floating = Vec::new();
            for ent in snapshot.entities.iter().filter(|e| ids.contains(&e.id)) {
                let mut best_gap = f32::INFINITY;
                for other in &snapshot.entities {
                    if other.id == ent.id {
                        continue;
                    }
                    let overlap_x = ent.world_aabb.max[0] >= other.world_aabb.min[0]
                        && other.world_aabb.max[0] >= ent.world_aabb.min[0];
                    let overlap_z = ent.world_aabb.max[2] >= other.world_aabb.min[2]
                        && other.world_aabb.max[2] >= ent.world_aabb.min[2];
                    if !overlap_x || !overlap_z {
                        continue;
                    }
                    if other.world_aabb.max[1]
                        <= ent.world_aabb.min[1] + spatial_config.penetration_eps
                    {
                        let gap = (ent.world_aabb.min[1] - other.world_aabb.max[1]).max(0.0);
                        if gap < best_gap {
                            best_gap = gap;
                        }
                    }
                }
                if best_gap > *max_gap {
                    floating.push(format!("@{} (gap={best_gap:.4}m)", ent.name));
                }
            }

            let passed = floating.is_empty();
            Ok(AssertOutcome {
                index,
                kind: "no_floating".to_owned(),
                passed,
                message: if passed {
                    format!(
                        "all {} entity(ies) for '{selector}' supported within {max_gap:.4}m",
                        ids.len()
                    )
                } else {
                    format!(
                        "floating entities (> {max_gap:.4}m): {}",
                        floating.join(", ")
                    )
                },
            })
        }
        TestAssertSpec::NoInterpenetration { selector } => {
            let sel = Selector::parse(selector)?;
            let report = lint_spatial(snapshot, Some(&sel), spatial_config);
            let passed = report.intersecting.is_empty();
            Ok(AssertOutcome {
                index,
                kind: "no_interpenetration".to_owned(),
                passed,
                message: if passed {
                    format!("0 interpenetrations for '{selector}'")
                } else {
                    let pairs: Vec<String> = report
                        .intersecting
                        .iter()
                        .map(|c| format!("@{}<->@{} ({:.4}m)", c.a, c.b, c.penetration_depth))
                        .collect();
                    format!("interpenetrations detected: {}", pairs.join(", "))
                },
            })
        }
        TestAssertSpec::Contact { a, b } => {
            let sel_a = Selector::parse(a)?;
            let sel_b = Selector::parse(b)?;
            let ids_a = snapshot_matches_selector(snapshot, &sel_a);
            let ids_b = snapshot_matches_selector(snapshot, &sel_b);

            let mut found = false;
            let mut best_dist = f32::INFINITY;

            for ea in snapshot.entities.iter().filter(|e| ids_a.contains(&e.id)) {
                for eb in snapshot.entities.iter().filter(|e| ids_b.contains(&e.id)) {
                    if ea.id == eb.id {
                        continue;
                    }
                    let (kind, dist, _, _) =
                        classify_aabb_pair(&ea.world_aabb, &eb.world_aabb, &spatial_config);
                    if dist < best_dist {
                        best_dist = dist;
                    }
                    if kind == ContactKind::Contact {
                        found = true;
                        break;
                    }
                }
                if found {
                    break;
                }
            }

            Ok(AssertOutcome {
                index,
                kind: "contact".to_owned(),
                passed: found,
                message: if found {
                    format!("contact verified between '{a}' and '{b}'")
                } else {
                    format!("no contact between '{a}' and '{b}' (min distance={best_dist:.4}m)")
                },
            })
        }
        TestAssertSpec::ScultaModelLoaded {
            selector,
            min_triangles,
        } => {
            let sel = Selector::parse(selector)?;
            let ids = snapshot_matches_selector(snapshot, &sel);
            let mut loaded = Vec::new();
            let mut problems = Vec::new();
            for e in snapshot.entities.iter().filter(|e| ids.contains(&e.id)) {
                let summary = e
                    .mesh
                    .as_ref()
                    .and_then(gera_sculta::registry::summary_for_mesh);
                match summary {
                    Some(s) if s.triangles >= *min_triangles && s.triangles > 0 => {
                        loaded.push(format!(
                            "@{}: {} submeshes, {} vertices, {} triangles, materials {:?}",
                            e.name, s.submeshes, s.vertices, s.triangles, s.materials
                        ));
                    }
                    Some(s) => problems.push(format!(
                        "@{}: only {} triangles (< {min_triangles})",
                        e.name, s.triangles
                    )),
                    None => problems.push(format!("@{}: no resolved Sculta/GLB model", e.name)),
                }
            }
            let passed = !ids.is_empty() && problems.is_empty();
            Ok(AssertOutcome {
                index,
                kind: "sculta_model_loaded".to_owned(),
                passed,
                message: if ids.is_empty() {
                    format!("selector '{selector}' matched 0 entities")
                } else if passed {
                    loaded.join("; ")
                } else {
                    problems.join("; ")
                },
            })
        }
        TestAssertSpec::AudioEventFired { sfx, min_count } => {
            let count = audio.event_counts.get(sfx).copied().unwrap_or(0);
            let passed = count >= *min_count;
            Ok(AssertOutcome {
                index,
                kind: "audio_event_fired".to_owned(),
                passed,
                message: format!("SFX '{sfx}' fired {count} time(s), expected >= {min_count}"),
            })
        }
        TestAssertSpec::AudioBusPeakAbove { bus, min_db } => {
            let peak = audio
                .buses
                .iter()
                .find(|b| &b.name == bus)
                .map(|b| b.max_peak_db);
            let passed = peak.is_some_and(|p| p >= *min_db);
            Ok(AssertOutcome {
                index,
                kind: "audio_bus_peak_above".to_owned(),
                passed,
                message: match peak {
                    Some(p) => {
                        format!("bus '{bus}' max peak {p:.2} dBFS, expected >= {min_db:.2} dBFS")
                    }
                    None => format!("bus '{bus}' does not exist"),
                },
            })
        }
        TestAssertSpec::AudioNoClipping => {
            let passed = !audio.clipping_detected;
            Ok(AssertOutcome {
                index,
                kind: "audio_no_clipping".to_owned(),
                passed,
                message: if passed {
                    "no master-bus clipping detected".to_owned()
                } else {
                    "master-bus clipping detected".to_owned()
                },
            })
        }
        TestAssertSpec::ComponentEquals {
            selector,
            component,
            expected,
        } => {
            let sel = Selector::parse(selector)?;
            let ids = snapshot_matches_selector(snapshot, &sel);
            if ids.is_empty() {
                return Ok(AssertOutcome {
                    index,
                    kind: "component_equals".to_owned(),
                    passed: false,
                    message: format!("selector '{selector}' matched 0 entities"),
                });
            }
            let mut mismatches = Vec::new();
            for e in snapshot.entities.iter().filter(|e| ids.contains(&e.id)) {
                let actual = e.components.get(component);
                if actual != Some(expected) {
                    mismatches.push(format!("@{}={actual:?}", e.name));
                }
            }
            let passed = mismatches.is_empty();
            Ok(AssertOutcome {
                index,
                kind: "component_equals".to_owned(),
                passed,
                message: if passed {
                    format!("'{selector}'.{component} == {expected}")
                } else {
                    format!(
                        "component '{component}' mismatch (expected {expected}): {}",
                        mismatches.join(", ")
                    )
                },
            })
        }
        TestAssertSpec::AnimPoseDeterministic { joints, tick } => {
            let skel = if *joints == 16 {
                gera_anim::procedural_humanoid()
            } else {
                gera_anim::procedural_chain((*joints).max(1))
            };
            let clip = gera_anim::procedural_chain_clip(&skel, "det_check", 0.0);
            let p1 = gera_anim::sample_clip(&skel, &clip, *tick, 60);
            let p2 = gera_anim::sample_clip(&skel, &clip, *tick, 60);
            let h1 = gera_anim::pose_hash(&p1);
            let h2 = gera_anim::pose_hash(&p2);
            let pal1 = gera_anim::compute_skin_palette(&skel, &p1).map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let pal2 = gera_anim::compute_skin_palette(&skel, &p2).map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let ph1 = gera_anim::palette_hash(&pal1);
            let ph2 = gera_anim::palette_hash(&pal2);
            let passed = h1 == h2 && ph1 == ph2;
            Ok(AssertOutcome {
                index,
                kind: "anim_pose_deterministic".to_owned(),
                passed,
                message: format!("joints={} tick={} pose_hash={h1} palette_hash={ph1}", skel.joint_count(), tick),
            })
        }
        TestAssertSpec::UiSnapshotValid {
            ui_path,
            min_nodes,
            expected_interactive,
        } => {
            let raw = std::fs::read_to_string(ui_path)
                .map_err(|e| crate::TestError::Execution(format!("failed to read UI spec '{ui_path}': {e}")))?;
            let ui_spec: gera_ui::UiTreeSpec = serde_json::from_str(&raw)
                .map_err(|e| crate::TestError::Execution(format!("invalid UI spec '{ui_path}': {e}")))?;
            let mut t1 = gera_ui::UiTree::from_spec(&ui_spec)
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let mut t2 = gera_ui::UiTree::from_spec(&ui_spec)
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let s1 = t1.snapshot();
            let s2 = t2.snapshot();
            let det = s1.layout_hash == s2.layout_hash;
            let count_ok = s1.node_count >= *min_nodes;
            let inter_ok = expected_interactive.is_none_or(|exp| s1.interactive_count == exp);
            let passed = det && count_ok && inter_ok;
            Ok(AssertOutcome {
                index,
                kind: "ui_snapshot_valid".to_owned(),
                passed,
                message: format!(
                    "ui='{}' nodes={} interactive={} hash={} deterministic={}",
                    ui_path, s1.node_count, s1.interactive_count, s1.layout_hash, det
                ),
            })
        }
        TestAssertSpec::NavPathDeterministic {
            start,
            goal,
            smooth,
            min_length,
            max_length,
        } => {
            let tris = gera_nav::procedural_arena_triangles();
            let cfg = gera_nav::AgentConfig::default();
            let nav1 = gera_nav::NavMesh::build_from_triangles(&tris, &cfg)
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let nav2 = gera_nav::NavMesh::build_from_triangles(&tris, &cfg)
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let query = gera_nav::NavPathQuery {
                start: *start,
                goal: *goal,
                smooth: *smooth,
            };
            let p1 = gera_nav::find_path(&nav1, &query);
            let p2 = gera_nav::find_path(&nav2, &query);
            let det = nav1.navmesh_hash == nav2.navmesh_hash && p1.path_hash == p2.path_hash;
            let len_ok = min_length.is_none_or(|lo| p1.total_length >= lo)
                && max_length.is_none_or(|hi| p1.total_length <= hi);
            let passed = p1.found && det && len_ok;
            Ok(AssertOutcome {
                index,
                kind: "nav_path_deterministic".to_owned(),
                passed,
                message: format!(
                    "found={} waypoints={} length={:.3}m nav_hash={} path_hash={} deterministic={}",
                    p1.found,
                    p1.waypoints.len(),
                    p1.total_length,
                    p1.navmesh_hash,
                    p1.path_hash,
                    det
                ),
            })
        }
        TestAssertSpec::ScriptDeterministic { .. }
        | TestAssertSpec::HotReloadDeterministic { .. }
        | TestAssertSpec::VirtualGeometryBudget { .. } => {
            let (kind, passed, message) =
                crate::phase13::evaluate(spec).map_err(crate::TestError::Execution)?;
            Ok(AssertOutcome {
                index,
                kind: kind.to_owned(),
                passed,
                message,
            })
        }
        TestAssertSpec::UnifiedRollbackDeterministic { .. }
        | TestAssertSpec::ClusterCullingConservative { .. } => {
            let (kind, passed, message) =
                crate::phase14::evaluate(spec).map_err(crate::TestError::Execution)?;
            Ok(AssertOutcome {
                index,
                kind: kind.to_owned(),
                passed,
                message,
            })
        }
        TestAssertSpec::GpuDrivenFrame { .. }
        | TestAssertSpec::CharacterDeterministic { .. }
        | TestAssertSpec::ReplayVerified { .. }
        | TestAssertSpec::LateJoinSynced { .. } => {
            let (kind, passed, message) =
                crate::phase15::evaluate(spec).map_err(crate::TestError::Execution)?;
            Ok(AssertOutcome {
                index,
                kind: kind.to_owned(),
                passed,
                message,
            })
        }
        TestAssertSpec::GpuLodExact { .. }
        | TestAssertSpec::OpenWorldStreamed { .. }
        | TestAssertSpec::RagdollWithinLimits { .. }
        | TestAssertSpec::NetCharacterSynced { .. } => {
            let (kind, passed, message) =
                crate::phase16::evaluate(spec).map_err(crate::TestError::Execution)?;
            Ok(AssertOutcome {
                index,
                kind: kind.to_owned(),
                passed,
                message,
            })
        }
        TestAssertSpec::ImageMatchesReference {
            reference_png,
            width,
            height,
            min_ssim,
            min_psnr_db,
            max_mae,
            ddgi,
        } => {
            let ref_bytes = std::fs::read(reference_png).map_err(|e| {
                crate::TestError::Execution(format!("failed to read reference PNG '{reference_png}': {e}"))
            })?;
            let (rw, rh, ref_rgba) = gera_render::decode_png_rgba(&ref_bytes)
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            if rw != *width || rh != *height {
                return Ok(AssertOutcome {
                    index,
                    kind: "image_matches_reference".to_owned(),
                    passed: false,
                    message: format!("reference dimensions {rw}x{rh} != expected {width}x{height}"),
                });
            }
            let mut renderer = gera_render::GeraRenderer::new()
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let scene = default_visbuffer_reference_scene();
            let opts = gera_render::VisBufferOptions {
                render: gera_render::GeraRenderOptions {
                    width: *width,
                    height: *height,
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
                    enabled: *ddgi,
                },
                mode: gera_render::VisBufferMode::PbrDdgi,
            };
            let frame = renderer
                .render_scene_visbuffer(&scene, opts, &[])
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let tol = gera_render::ImageTolerances {
                min_ssim: *min_ssim,
                min_psnr_db: *min_psnr_db,
                max_mae: *max_mae,
            };
            let metrics = gera_render::compare_rgba8(&ref_rgba, &frame.rgba, *width, *height, &tol)
                .map_err(|e| crate::TestError::Execution(e.to_string()))?;
            let psnr_str = match metrics.psnr_db {
                None => "inf".to_owned(),
                Some(v) => format!("{v:.2}dB"),
            };
            Ok(AssertOutcome {
                index,
                kind: "image_matches_reference".to_owned(),
                passed: metrics.passed,
                message: format!(
                    "ref='{}' ssim={:.6} psnr={} mae={:.4} bit_identical={} ddgi_hash={}",
                    reference_png, metrics.ssim, psnr_str, metrics.mae, metrics.bit_identical, frame.stats.ddgi_hash
                ),
            })
        }
    }
}

fn default_visbuffer_reference_scene() -> gera_render::RenderSceneInput {
    use gera_math::{Mat4, Vec3};
    use gera_render::{CameraSpec, PrimitiveMesh, RenderInstance, RenderLight, RenderMaterial, RenderSceneInput};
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
    RenderSceneInput {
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
    }
}

fn resolve_scene_path(test_file: &Path, scene_ref: &str) -> PathBuf {
    let direct = PathBuf::from(scene_ref);
    if direct.is_absolute() {
        return direct;
    }
    if let Some(parent) = test_file.parent() {
        let rel = parent.join(scene_ref);
        if rel.exists() {
            return rel;
        }
    }
    direct
}

fn format_diagnostics(report: &gera_schema::ValidationReport) -> String {
    report
        .diagnostics
        .iter()
        .map(|d| format!("[{}] {}: {}", d.code, d.path, d.message))
        .collect::<Vec<_>>()
        .join("; ")
}
