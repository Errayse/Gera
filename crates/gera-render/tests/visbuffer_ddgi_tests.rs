#![allow(clippy::expect_used)]

use gera_math::{Mat4, Vec3};
use gera_render::{
    CameraSpec, DdgiConfig, GeraRenderOptions, GeraRenderer, ImageTolerances, PrimitiveMesh,
    RenderInstance, RenderLight, RenderMaterial, RenderSceneInput, VisBufferMode, VisBufferOptions,
    compare_rgba8, decode_png_rgba, encode_png_rgba,
};

fn build_cornell_like_scene() -> RenderSceneInput {
    let materials = vec![
        // 0: neutral light floor
        RenderMaterial {
            base_color: [0.78, 0.78, 0.76, 1.0],
            roughness: 0.85,
            metallic: 0.0,
            ao: 1.0,
            ..Default::default()
        },
        // 1: red wall (creates warm bounce light via DDGI)
        RenderMaterial {
            base_color: [0.85, 0.18, 0.15, 1.0],
            roughness: 0.8,
            metallic: 0.0,
            ao: 1.0,
            ..Default::default()
        },
        // 2: blue-cyan pillar
        RenderMaterial {
            base_color: [0.18, 0.45, 0.88, 1.0],
            roughness: 0.35,
            metallic: 0.1,
            ao: 1.0,
            ..Default::default()
        },
        // 3: gold metallic sphere
        RenderMaterial {
            base_color: [0.95, 0.78, 0.35, 1.0],
            roughness: 0.25,
            metallic: 0.85,
            ao: 1.0,
            ..Default::default()
        },
    ];

    let instances = vec![
        // Floor
        RenderInstance {
            model: Mat4::from_scale(Vec3::new(14.0, 1.0, 14.0)),
            bounds_sphere: [0.0; 4],
            mesh: PrimitiveMesh::Plane,
            mesh_id: None,
            material_id: 0,
            entity_id: 1,
            flags: 0,
        },
        // Red left wall
        RenderInstance {
            model: Mat4::from_translation(Vec3::new(-4.5, 2.0, 0.0))
                * Mat4::from_scale(Vec3::new(0.4, 4.0, 8.0)),
            bounds_sphere: [0.0; 4],
            mesh: PrimitiveMesh::Cube,
            mesh_id: None,
            material_id: 1,
            entity_id: 2,
            flags: 0,
        },
        // Blue pillar
        RenderInstance {
            model: Mat4::from_translation(Vec3::new(2.0, 1.5, -1.0))
                * Mat4::from_scale(Vec3::new(1.2, 3.0, 1.2)),
            bounds_sphere: [0.0; 4],
            mesh: PrimitiveMesh::Cylinder,
            mesh_id: None,
            material_id: 2,
            entity_id: 3,
            flags: 0,
        },
        // Gold sphere
        RenderInstance {
            model: Mat4::from_translation(Vec3::new(-0.8, 1.0, 1.0))
                * Mat4::from_scale(Vec3::splat(1.0)),
            bounds_sphere: [0.0; 4],
            mesh: PrimitiveMesh::Sphere,
            mesh_id: None,
            material_id: 3,
            entity_id: 4,
            flags: 0,
        },
    ];

    let lights = vec![
        RenderLight {
            pos_or_dir: [-0.45, -0.82, -0.35, 0.0],
            color: [1.0, 0.96, 0.90],
            intensity: 3.2,
        },
        RenderLight {
            pos_or_dir: [-2.0, 3.5, 2.5, 1.0],
            color: [0.9, 0.95, 1.0],
            intensity: 14.0,
        },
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

#[test]
fn visbuffer_ddgi_is_bit_exact_and_passes_ssim_psnr() {
    let mut renderer = GeraRenderer::new().expect("init renderer");
    let scene = build_cornell_like_scene();
    let opts = VisBufferOptions {
        render: GeraRenderOptions {
            width: 320,
            height: 240,
            enable_shadows: true,
            enable_frustum_culling: true,
            enable_hiz: false,
            shadow_map_size: 256,
            csm_cascades: 3,
        },
        ddgi: DdgiConfig {
            origin: [-4.5, 0.5, -4.5],
            spacing: [3.0, 1.8, 3.0],
            dims: [4, 3, 4],
            rays_per_probe: 48,
            hysteresis: 0.0,
            intensity: 0.9,
            max_ray_distance: 18.0,
            enabled: true,
        },
        mode: VisBufferMode::PbrDdgi,
    };

    let frame_a = renderer
        .render_scene_visbuffer(&scene, opts, &[])
        .expect("visbuffer frame A");
    let frame_b = renderer
        .render_scene_visbuffer(&scene, opts, &[])
        .expect("visbuffer frame B");

    assert_eq!(frame_a.rgba, frame_b.rgba, "VisBuffer+DDGI PNG must be bit-identical");
    assert_eq!(frame_a.stats.ddgi_hash, frame_b.stats.ddgi_hash);
    assert!(frame_a.stats.ddgi_active_probes > 0);
    assert_eq!(frame_a.stats.visible_instances, 4);

    // PNG roundtrip + SSIM/PSNR verification
    let png_a = encode_png_rgba(frame_a.width, frame_a.height, &frame_a.rgba).expect("encode A");
    let (dw, dh, decoded) = decode_png_rgba(&png_a).expect("decode A");
    assert_eq!((dw, dh), (320, 240));

    let diff = compare_rgba8(&decoded, &frame_b.rgba, dw, dh, &ImageTolerances::default())
        .expect("compare");
    assert!(diff.passed);
    assert!(diff.bit_identical);
    assert!((diff.ssim - 1.0).abs() < 1e-12);
    assert_eq!(diff.psnr_db, None);

    // Compare DDGI-enabled vs DDGI-disabled: DDGI must visibly alter indirect illumination.
    let mut no_ddgi_opts = opts;
    no_ddgi_opts.ddgi.enabled = false;
    let frame_no_ddgi = renderer
        .render_scene_visbuffer(&scene, no_ddgi_opts, &[])
        .expect("visbuffer no ddgi");
    let gi_diff = compare_rgba8(
        &frame_a.rgba,
        &frame_no_ddgi.rgba,
        320,
        240,
        &ImageTolerances::default(),
    )
    .expect("gi diff");
    assert!(
        !gi_diff.bit_identical && gi_diff.mae > 0.5,
        "DDGI should visibly contribute indirect illumination (mae={})",
        gi_diff.mae
    );

    // Verify MeshletId debug mode renders non-empty output
    let mut ml_opts = opts;
    ml_opts.mode = VisBufferMode::MeshletId;
    ml_opts.ddgi.enabled = false;
    let ml_frame = renderer
        .render_scene_visbuffer(&scene, ml_opts, &[])
        .expect("meshlet debug");
    assert_eq!(ml_frame.rgba.len(), 320 * 240 * 4);
}
