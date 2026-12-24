use std::fmt::Display;
use std::path::PathBuf;

use gera_schema::{
    ActionSpec, AlignSpec, EntitySpec, MechanicSpec, MeshSpec, PlaceSpec, SceneSpec,
    TestAssertSpec, TestInputSpec, TestSpec, TransformSpec, TriggerSpec,
};
use gera_test::{
    GoldenDiffOptions, TestRunOptions, compare_png_files, compare_rgba_images, run_test_spec,
};
use serde_json::json;

fn must<T, E: Display>(res: Result<T, E>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected error: {e}"),
    }
}

fn build_test_scene() -> SceneSpec {
    SceneSpec {
        schema_version: "0.1".to_owned(),
        name: "test_arena".to_owned(),
        description: None,
        gravity: Some([0.0, -9.81, 0.0]),
        ambient_light: None,
        entities: vec![
            EntitySpec {
                name: "floor".to_owned(),
                tags: vec!["static".to_owned(), "ground".to_owned()],
                transform: Some(TransformSpec {
                    position: [0.0, 0.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                }),
                place: None,
                mesh: Some(MeshSpec::Plane { size: [24.0, 24.0] }),
                material: None,
                collider: None,
                net: None,
                components: Default::default(),
            },
            EntitySpec {
                name: "player".to_owned(),
                tags: vec!["actor".to_owned()],
                transform: None,
                place: Some(PlaceSpec {
                    on: "@floor".to_owned(),
                    align: AlignSpec::Center,
                    offset: [0.0, 0.0, 0.0],
                }),
                mesh: Some(MeshSpec::Capsule {
                    radius: 0.35,
                    length: 1.1,
                }),
                material: None,
                collider: None,
                net: None,
                components: [("health".to_owned(), json!(100))].into_iter().collect(),
            },
        ],
        lights: Vec::new(),
        cameras: Vec::new(),
        mechanics: vec![MechanicSpec {
            name: "move_forward".to_owned(),
            enabled: true,
            trigger: TriggerSpec::OnInput {
                action: "move_forward".to_owned(),
                selector: Some("@player".to_owned()),
            },
            actions: vec![ActionSpec::Move {
                target: "@player".to_owned(),
                velocity: [0.0, 0.0, -6.0],
            }],
        }],
        audio: None,
    }
}

#[test]
fn declarative_test_runner_passes_with_input_spatial_asserts_and_schedule_randomization() {
    let scene = build_test_scene();
    let test = TestSpec {
        schema_version: "0.1".to_owned(),
        name: "player_moves_on_floor".to_owned(),
        scene: "inline".to_owned(),
        seed: 42,
        fixed_hz: 60,
        ticks: 10,
        inputs: vec![TestInputSpec {
            tick: 0,
            action: "move_forward".to_owned(),
            pressed: true,
            client_id: None,
        }],
        asserts: vec![
            TestAssertSpec::EntityExists {
                selector: "@player".to_owned(),
            },
            TestAssertSpec::EntityCount {
                selector: "tag:actor".to_owned(),
                expected: 1,
            },
            TestAssertSpec::PositionNear {
                selector: "@player".to_owned(),
                expected: [0.0, 0.9, -1.0],
                tolerance: 0.05,
            },
            TestAssertSpec::NoInterpenetration {
                selector: "tag:actor".to_owned(),
            },
            TestAssertSpec::NoFloating {
                selector: "tag:actor".to_owned(),
                max_gap: 0.02,
            },
            TestAssertSpec::Contact {
                a: "@player".to_owned(),
                b: "@floor".to_owned(),
            },
            TestAssertSpec::ComponentEquals {
                selector: "@player".to_owned(),
                component: "health".to_owned(),
                expected: json!(100),
            },
        ],
        net_clients: None,
    };

    let report = must(run_test_spec(
        &test,
        &scene,
        &TestRunOptions {
            randomize_schedule: true,
            schedule_seeds: 3,
            ..Default::default()
        },
    ));

    assert!(report.passed, "report failed: {report:#?}");
    assert!(report.determinism_verified);
    assert!(report.schedule_randomized);
    assert_eq!(report.runs.len(), 4); // baseline + 3 shuffled seeds
}

#[test]
fn golden_png_diff_detects_identical_and_modified_images() {
    let width = 16u32;
    let height = 16u32;
    let mut img_a = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            img_a[idx] = (x * 16) as u8;
            img_a[idx + 1] = (y * 16) as u8;
            img_a[idx + 2] = 128;
            img_a[idx + 3] = 255;
        }
    }

    // Identical comparison
    let identical = must(compare_rgba_images(
        width,
        height,
        &img_a,
        &img_a,
        &GoldenDiffOptions::default(),
    ));
    assert!(identical.passed);
    assert_eq!(identical.mae, 0.0);
    assert_eq!(identical.rmse, 0.0);
    assert!(identical.psnr_db.is_none());
    assert_eq!(identical.max_channel_diff, 0);
    assert!((identical.ssim - 1.0).abs() < 1e-9);

    // Modified comparison
    let mut img_b = img_a.clone();
    for px in img_b.as_chunks_mut::<4>().0.iter_mut().take(64) {
        px[0] = px[0].saturating_add(120);
        px[2] = px[2].saturating_sub(80);
    }

    let diff_path: PathBuf = std::env::temp_dir().join("gera_golden_diff_test.png");
    let modified = must(compare_rgba_images(
        width,
        height,
        &img_a,
        &img_b,
        &GoldenDiffOptions {
            max_mae: 1.0,
            min_ssim: 0.99,
            diff_out_path: Some(diff_path.clone()),
        },
    ));
    assert!(!modified.passed);
    assert!(modified.mae > 5.0);
    assert!(modified.rmse > 5.0);
    assert!(modified.psnr_db.is_some());
    assert!(modified.max_channel_diff >= 80);
    assert!(modified.ssim < 0.99);
    assert!(diff_path.exists());

    // Round-trip PNG file comparison against itself
    let self_png = must(compare_png_files(
        &diff_path,
        &diff_path,
        &GoldenDiffOptions::default(),
    ));
    assert!(self_png.passed);
    assert_eq!(self_png.mae, 0.0);
    let _ = std::fs::remove_file(&diff_path);
}
