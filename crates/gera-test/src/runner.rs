use std::path::{Path, PathBuf};

use gera_core::{GeraConfig, InputEvent, WorldSnapshot};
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
}

impl Default for TestRunOptions {
    fn default() -> Self {
        Self {
            randomize_schedule: false,
            schedule_seeds: 3,
            spatial_config: SpatialLintConfig::default(),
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

    let all_runs_passed = runs.iter().all(|r| r.passed);
    let passed = all_runs_passed && determinism_verified;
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
