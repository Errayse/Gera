use std::collections::HashSet;
use std::fmt::Display;

use gera_core::{Aabb3d, CameraSnapshot, EntitySpawn, GeraApp, LightSnapshot, Transform3d};
use gera_headless::{HeadlessRenderer, RenderOptions, RenderView, write_png};
use gera_schema::{LightKind, MaterialSpec, MeshSpec};

fn must<T, E: Display>(res: Result<T, E>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected error: {e}"),
    }
}

fn build_demo_snapshot() -> gera_core::WorldSnapshot {
    let mut app = must(GeraApp::headless_default());

    let mut floor = EntitySpawn::new("floor");
    floor.tags = vec!["ground".to_owned()];
    floor.local_aabb = Aabb3d::new([-10.0, 0.0, -10.0], [10.0, 0.0, 10.0]);
    floor.mesh = Some(MeshSpec::Plane { size: [20.0, 20.0] });
    floor.material = Some(MaterialSpec {
        base_color: [0.22, 0.25, 0.28, 1.0],
        metallic: 0.0,
        roughness: 0.85,
        emissive: None,
    });
    let _ = must(app.spawn_entity(floor));

    let mut hero = EntitySpawn::new("hero");
    hero.tags = vec!["actor".to_owned()];
    hero.transform = Transform3d {
        position: [0.0, 0.9, 0.0],
        ..Default::default()
    };
    hero.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.4, 0.9, 0.4]);
    hero.mesh = Some(MeshSpec::Capsule {
        radius: 0.35,
        length: 1.1,
    });
    hero.material = Some(MaterialSpec {
        base_color: [0.88, 0.34, 0.22, 1.0],
        metallic: 0.1,
        roughness: 0.4,
        emissive: None,
    });
    let _ = must(app.spawn_entity(hero));

    let mut crate_box = EntitySpawn::new("crate_box");
    crate_box.transform.position = [2.0, 0.5, -1.0];
    crate_box.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.5, 0.5, 0.5]);
    crate_box.mesh = Some(MeshSpec::Box {
        size: [1.0, 1.0, 1.0],
    });
    crate_box.material = Some(MaterialSpec {
        base_color: [0.25, 0.65, 0.85, 1.0],
        metallic: 0.2,
        roughness: 0.5,
        emissive: None,
    });
    let _ = must(app.spawn_entity(crate_box));

    must(app.spawn_light(LightSnapshot {
        name: "sun".to_owned(),
        kind: LightKind::Directional,
        color: [1.0, 0.98, 0.92],
        intensity: 12000.0,
        position: None,
        direction: Some([-0.4, -1.0, -0.3]),
        shadows: true,
    }));

    must(app.spawn_camera(CameraSnapshot {
        name: "main_cam".to_owned(),
        position: [0.0, 4.0, 7.0],
        look_at: [0.0, 0.9, 0.0],
        look_at_entity: Some("hero".to_owned()),
        fov_deg: 60.0,
        active: true,
    }));

    app.snapshot()
}

fn count_unique_colors(rgba: &[u8]) -> usize {
    let mut set = HashSet::new();
    for px in rgba.as_chunks::<4>().0 {
        set.insert((px[0], px[1], px[2]));
    }
    set.len()
}

#[test]
fn offscreen_single_camera_render_produces_valid_non_uniform_png() {
    let renderer = must(HeadlessRenderer::new());
    let snap = build_demo_snapshot();

    let frame = must(renderer.render_snapshot(
        &snap,
        &RenderOptions {
            view: RenderView::Single {
                camera: Some("main_cam".to_owned()),
            },
            width: 320,
            height: 240,
            focus: None,
            ..Default::default()
        },
    ));

    assert_eq!(frame.width, 320);
    assert_eq!(frame.height, 240);
    assert_eq!(frame.rgba.len(), 320 * 240 * 4);
    assert!(
        count_unique_colors(&frame.rgba) > 16,
        "expected rendered geometry with shading, got uniform image"
    );
    assert_eq!(frame.manifest.panels.len(), 1);
    assert!(!frame.manifest.panels[0].visible_entities.is_empty());

    let out_path = std::env::temp_dir().join("gera_headless_single_test.png");
    must(write_png(&out_path, frame.width, frame.height, &frame.rgba));
    let meta = must(std::fs::metadata(&out_path));
    assert!(meta.len() > 200);
    let _ = std::fs::remove_file(&out_path);
}

#[test]
fn offscreen_quad_contact_sheet_renders_four_panels_with_bboxes() {
    let renderer = must(HeadlessRenderer::new());
    let snap = build_demo_snapshot();

    let frame = must(renderer.render_snapshot(
        &snap,
        &RenderOptions {
            view: RenderView::Quad,
            width: 400,
            height: 300,
            focus: Some("tag:actor".to_owned()),
            ..Default::default()
        },
    ));

    assert_eq!(frame.manifest.view_mode, "quad");
    assert_eq!(frame.manifest.panels.len(), 4);
    let labels: Vec<&str> = frame
        .manifest
        .panels
        .iter()
        .map(|p| p.label.as_str())
        .collect();
    assert_eq!(labels, vec!["front", "right", "top", "iso"]);
    assert!(count_unique_colors(&frame.rgba) > 20);
    for panel in &frame.manifest.panels {
        assert!(
            panel.visible_entities.iter().any(|e| e.name == "hero"),
            "hero should be visible in panel {}",
            panel.label
        );
    }
}
