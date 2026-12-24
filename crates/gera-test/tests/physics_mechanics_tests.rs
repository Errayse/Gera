//! End-to-end integration tests for Phase 7: `OnContact` and `OnNear` mechanics
//! inside `gera-test` (.test.json scenarios), real `gera-physics` contacts in
//! `GeraApp::contacts()` / `GeraInspector::lint_spatial()`, and multi-tick determinism.

use std::fs;
use std::path::PathBuf;

use gera_inspect::GeraInspector;
use gera_scene::spawn_scene_headless;
use gera_schema::load_scene_file;
use gera_test::{TestRunOptions, run_test_file};

fn make_temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gera_phase7_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn on_contact_and_on_near_work_end_to_end_in_gera_test() {
    let dir = make_temp_dir("on_contact_near");
    let scene_path = dir.join("physics_arena.scene.json");
    let test_path = dir.join("physics_arena.test.json");

    let scene_json = serde_json::json!({
        "schema_version": "0.1",
        "name": "physics_arena",
        "gravity": [0.0, 0.0, 0.0],
        "entities": [
            {
                "name": "ball",
                "tags": ["mover"],
                "transform": { "position": [0.0, 0.5, 0.0], "rotation_deg": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "mesh": { "kind": "box", "size": [1.0, 1.0, 1.0] },
                "collider": { "shape": "auto" },
                "components": {
                    "velocity": [6.0, 0.0, 0.0],
                    "dynamic": true,
                    "gravity_scale": 0.0
                }
            },
            {
                "name": "target",
                "tags": ["goal"],
                "transform": { "position": [3.0, 0.5, 0.0], "rotation_deg": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "mesh": { "kind": "box", "size": [1.0, 1.0, 1.0] },
                "collider": { "shape": "auto" },
                "components": {
                    "hit": false,
                    "detected": false
                }
            }
        ],
        "mechanics": [
            {
                "name": "detect_approach",
                "enabled": true,
                "trigger": {
                    "kind": "on_near",
                    "a": "@ball",
                    "b": "@target",
                    "radius": 1.5
                },
                "actions": [
                    {
                        "kind": "set_component",
                        "target": "@target",
                        "component": "detected",
                        "value": true
                    },
                    {
                        "kind": "emit_event",
                        "name": "target_detected",
                        "payload": { "source": "on_near" }
                    }
                ]
            },
            {
                "name": "score_on_collision",
                "enabled": true,
                "trigger": {
                    "kind": "on_contact",
                    "a": "@ball",
                    "b": "@target"
                },
                "actions": [
                    {
                        "kind": "set_component",
                        "target": "@target",
                        "component": "hit",
                        "value": true
                    },
                    {
                        "kind": "emit_event",
                        "name": "goal_scored",
                        "payload": { "source": "on_contact" }
                    }
                ]
            }
        ]
    });

    // At 6.0 m/s and 60 Hz (0.1 m/tick), ball center moves from x=0.0 to x=2.5 in 25 ticks.
    // Gap between 1x1x1 boxes at x=0 and x=3 starts at 2.0m (> 1.5m), enters OnNear at tick 5,
    // and overlaps (OnContact) from tick 21..25.
    let test_json = serde_json::json!({
        "schema_version": "0.1",
        "name": "physics_contact_and_near_test",
        "scene": "physics_arena.scene.json",
        "ticks": 25,
        "fixed_hz": 60,
        "seed": 777,
        "asserts": [
            {
                "kind": "component_equals",
                "selector": "@target",
                "component": "detected",
                "expected": true
            },
            {
                "kind": "component_equals",
                "selector": "@target",
                "component": "hit",
                "expected": true
            },
            {
                "kind": "position_near",
                "selector": "@ball",
                "expected": [2.5, 0.5, 0.0],
                "tolerance": 0.05
            }
        ]
    });

    assert!(fs::write(&scene_path, scene_json.to_string()).is_ok());
    assert!(fs::write(&test_path, test_json.to_string()).is_ok());

    let opts = TestRunOptions {
        randomize_schedule: true,
        schedule_seeds: 3,
        ..TestRunOptions::default()
    };
    let report = run_test_file(&test_path, &opts);
    assert!(report.is_ok(), "run_test_file failed: {report:?}");
    if let Ok(rep) = report {
        assert!(rep.passed, "expected all OnContact/OnNear asserts to pass: {rep:?}");
        assert!(rep.determinism_verified, "multi-seed physics test must be deterministic");
        assert!(
            !rep.spatial_report.physics_contacts.is_empty(),
            "TestReport.spatial_report must surface real gera-physics contacts"
        );
    }

    // Verify physics.contact, physics.near, target_detected, goal_scored events,
    // GeraApp::contacts(), and GeraInspector::lint_spatial()
    let scene_spec = load_scene_file(&scene_path);
    assert!(scene_spec.is_ok(), "load_scene_file failed: {scene_spec:?}");
    if let Ok(spec) = scene_spec {
        let spawned = spawn_scene_headless(&spec, 60, 777);
        assert!(spawned.is_ok());
        if let Ok((mut app, _loaded)) = spawned {
            app.step_ticks(25);

            let events = app.emitted_events();
            assert!(events.iter().any(|e| e.name == "physics.near"), "missing physics.near event");
            assert!(events.iter().any(|e| e.name == "target_detected"), "missing target_detected event");
            assert!(events.iter().any(|e| e.name == "physics.contact"), "missing physics.contact event");
            assert!(events.iter().any(|e| e.name == "goal_scored"), "missing goal_scored event");

            let contacts = app.contacts();
            assert!(!contacts.is_empty(), "expected real gera-physics contact at tick 25");
            assert!(
                contacts.iter().any(|c| {
                    (c.name_a == "ball" && c.name_b == "target")
                        || (c.name_a == "target" && c.name_b == "ball")
                }),
                "expected ball-target contact in app.contacts()"
            );

            let inspector = GeraInspector::new(app);
            let spatial = inspector.lint_spatial(None);
            assert!(spatial.is_ok());
            if let Ok(s) = spatial {
                assert!(
                    !s.physics_contacts.is_empty(),
                    "expected SpatialLintReport::physics_contacts to be populated"
                );
            }
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deterministic_multi_tick_physics_simulation_matches_across_runs() {
    let dir = make_temp_dir("det_physics");
    let scene_path = dir.join("det.scene.json");

    let scene_json = serde_json::json!({
        "schema_version": "0.1",
        "name": "det_physics",
        "gravity": [0.0, -9.81, 0.0],
        "entities": [
            {
                "name": "drop_box",
                "tags": ["dynamic"],
                "transform": { "position": [0.0, 2.0, 0.0], "rotation_deg": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "mesh": { "kind": "box", "size": [1.0, 1.0, 1.0] },
                "collider": { "shape": "auto" },
                "components": { "dynamic": true, "gravity_scale": 1.0 }
            },
            {
                "name": "floor",
                "tags": ["ground"],
                "transform": { "position": [0.0, 0.0, 0.0], "rotation_deg": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
                "mesh": { "kind": "box", "size": [10.0, 1.0, 10.0] },
                "collider": { "shape": "auto" }
            }
        ],
        "mechanics": [
            {
                "name": "floor_hit",
                "enabled": true,
                "trigger": { "kind": "on_contact", "a": "@drop_box", "b": "@floor" },
                "actions": [
                    { "kind": "emit_event", "name": "landed", "payload": {} }
                ]
            }
        ]
    });

    assert!(fs::write(&scene_path, scene_json.to_string()).is_ok());
    let spec = load_scene_file(&scene_path);
    assert!(spec.is_ok(), "load_scene_file failed: {spec:?}");
    if let Ok(scene_spec) = spec {
        let run_a = spawn_scene_headless(&scene_spec, 60, 42);
        let run_b = spawn_scene_headless(&scene_spec, 60, 42);
        assert!(run_a.is_ok() && run_b.is_ok());
        if let (Ok((mut app_a, _)), Ok((mut app_b, _))) = (run_a, run_b) {
            app_a.step_ticks(45);
            app_b.step_ticks(45);
            assert_eq!(app_a.snapshot(), app_b.snapshot());
            assert_eq!(app_a.contacts(), app_b.contacts());
            assert_eq!(app_a.emitted_events(), app_b.emitted_events());
            assert!(
                app_a.emitted_events().iter().any(|e| e.name == "landed"),
                "expected drop_box to trigger OnContact with floor"
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}
