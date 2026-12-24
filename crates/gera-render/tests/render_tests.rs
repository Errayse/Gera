use std::collections::HashSet;

use gera_math::{Frustum, Mat4, Vec3};
use gera_render::{
    CameraSpec, CsmConfig, DEFAULT_MAX_MESHLET_TRIANGLES, DEFAULT_MAX_MESHLET_VERTICES,
    DrawIndexedIndirectArgs, GeraRenderOptions, GeraRenderer, GpuCullUniforms, GpuHizUniforms,
    GpuInstance, GpuLight, GpuMaterial, GpuMeshMeta, GpuSceneUniforms, GpuShadowPassUniforms,
    PassKind, PrimitiveMesh, RenderGraph, RenderInstance, RenderLight, RenderMaterial,
    RenderPassNode, RenderSceneInput, build_meshlets, compute_csm, is_meshlet_backface_culled,
    is_meshlet_frustum_visible, unit_capsule, unit_cube, unit_cylinder, unit_plane, unit_sphere,
};

fn must<T, E: std::fmt::Display>(res: Result<T, E>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected error: {e}"),
    }
}

fn count_unique_colors(rgba: &[u8]) -> usize {
    let mut set = HashSet::new();
    for px in rgba.as_chunks::<4>().0 {
        set.insert([px[0], px[1], px[2], px[3]]);
    }
    set.len()
}

#[test]
fn gpu_struct_sizes_match_wgsl_alignment() {
    assert_eq!(std::mem::size_of::<GpuInstance>(), 160);
    assert_eq!(std::mem::size_of::<GpuMaterial>(), 48);
    assert_eq!(std::mem::size_of::<GpuMeshMeta>(), 16);
    assert_eq!(std::mem::size_of::<DrawIndexedIndirectArgs>(), 20);
    assert_eq!(std::mem::size_of::<GpuCullUniforms>(), 208);
    assert_eq!(std::mem::size_of::<GpuLight>(), 32);
    assert_eq!(std::mem::size_of::<GpuSceneUniforms>(), 512);
    assert_eq!(std::mem::size_of::<GpuShadowPassUniforms>(), 80);
    assert_eq!(std::mem::size_of::<GpuHizUniforms>(), 16);
}

#[test]
fn meshlet_builder_respects_64v_126t_limits_and_bounds() {
    let meshes = [
        ("cube", unit_cube()),
        ("sphere", unit_sphere(32, 24)),
        ("cylinder", unit_cylinder(32)),
        ("plane", unit_plane()),
        ("capsule", unit_capsule(32, 12)),
    ];

    for (name, mesh) in meshes {
        let built = build_meshlets(
            &mesh.vertices,
            &mesh.indices,
            DEFAULT_MAX_MESHLET_VERTICES,
            DEFAULT_MAX_MESHLET_TRIANGLES,
        );
        assert!(!built.meshlets.is_empty(), "{name}: expected >= 1 meshlet");

        let total_tris: u32 = built.meshlets.iter().map(|m| m.triangle_count).sum();
        assert_eq!(
            total_tris as usize,
            mesh.indices.len() / 3,
            "{name}: all triangles must be preserved"
        );

        for (idx, ml) in built.meshlets.iter().enumerate() {
            assert!(
                ml.vertex_count as usize <= DEFAULT_MAX_MESHLET_VERTICES,
                "{name} meshlet {idx}: vertex_count {} > 64",
                ml.vertex_count
            );
            assert!(
                ml.triangle_count as usize <= DEFAULT_MAX_MESHLET_TRIANGLES,
                "{name} meshlet {idx}: triangle_count {} > 126",
                ml.triangle_count
            );
            assert!(
                ml.bounding_sphere[3] > 0.0 && ml.bounding_sphere[3].is_finite(),
                "{name} meshlet {idx}: invalid bounding sphere radius"
            );

            // Verify every vertex in the meshlet lies within its bounding sphere
            let c = Vec3::new(
                ml.bounding_sphere[0],
                ml.bounding_sphere[1],
                ml.bounding_sphere[2],
            );
            let r = ml.bounding_sphere[3] + 1e-4;
            let v_slice = &built.meshlet_vertices
                [ml.vertex_offset as usize..(ml.vertex_offset + ml.vertex_count) as usize];
            for &vi in v_slice {
                let p = Vec3::from_array(mesh.vertices[vi as usize].position);
                assert!(
                    (p - c).length() <= r,
                    "{name} meshlet {idx}: vertex outside bounding sphere"
                );
            }

            // Normal cone axis must be unit length or valid
            let axis = Vec3::new(
                ml.cone_axis_cutoff[0],
                ml.cone_axis_cutoff[1],
                ml.cone_axis_cutoff[2],
            );
            assert!(
                (axis.length() - 1.0).abs() < 1e-3,
                "{name} meshlet {idx}: cone axis should be normalized"
            );
            assert!(
                ml.cone_axis_cutoff[3] >= 0.0 && ml.cone_axis_cutoff[3] <= 1.0001,
                "{name} meshlet {idx}: cone cutoff out of range"
            );
        }

        // Plane has a single +Y normal: looking from underneath (-Y) must backface-cull it,
        // looking from above (+Y) must NOT cull it.
        if name == "plane" {
            let plane_ml = &built.meshlets[0];
            assert!(
                is_meshlet_backface_culled(plane_ml, Vec3::new(0.0, -5.0, 0.0)),
                "plane viewed from below should be backface cone culled"
            );
            assert!(
                !is_meshlet_backface_culled(plane_ml, Vec3::new(0.0, 5.0, 0.0)),
                "plane viewed from above should be visible"
            );
            let vp = gera_math::perspective_rh(50.0_f32.to_radians(), 1.33, 0.1, 100.0)
                * gera_math::look_at_rh(Vec3::new(0.0, 4.0, 4.0), Vec3::ZERO, Vec3::Y);
            let frustum = Frustum::from_view_proj(vp);
            let planes: [[f32; 4]; 6] = frustum.planes.map(|p| p.to_array());
            assert!(is_meshlet_frustum_visible(plane_ml, &planes));
        }
    }
}

#[test]
fn render_graph_topological_order_and_json_summary() {
    let graph = RenderGraph::standard_aaa_graph(true, true, true);
    let summary = must(graph.compile());
    assert_eq!(summary.passes.len(), 4);
    assert_eq!(
        summary.execution_order,
        vec!["shadow_csm", "gpu_cull", "main_pbr_indirect", "hiz_build"]
    );
    let json = must(serde_json::to_string(&summary));
    assert!(json.contains("main_pbr_indirect"));
    assert!(json.contains("csm_shadow_array"));

    // Verify cycle detection rejects invalid graphs
    let mut cyclic = RenderGraph::new();
    must(cyclic.add_pass(RenderPassNode::new(
        "a",
        PassKind::Custom,
        ["res_b"],
        ["res_a"],
    )));
    must(cyclic.add_pass(RenderPassNode::new(
        "b",
        PassKind::Custom,
        ["res_a"],
        ["res_b"],
    )));
    assert!(cyclic.compile().is_err());
}

#[test]
fn csm_cascade_splits_are_monotonic_and_stable() {
    let view1 = gera_math::look_at_rh(Vec3::new(0.0, 8.0, 16.0), Vec3::ZERO, Vec3::Y);
    let view2 = gera_math::look_at_rh(
        Vec3::new(0.05, 8.0, 16.0),
        Vec3::new(0.05, 0.0, 0.0),
        Vec3::Y,
    );
    let cfg = CsmConfig::default();

    let csm1 = must(compute_csm(
        view1,
        50.0_f32.to_radians(),
        16.0 / 9.0,
        0.1,
        200.0,
        Vec3::new(-0.4, -1.0, -0.3),
        &cfg,
    ));
    let csm2 = must(compute_csm(
        view2,
        50.0_f32.to_radians(),
        16.0 / 9.0,
        0.1,
        200.0,
        Vec3::new(-0.4, -1.0, -0.3),
        &cfg,
    ));

    assert_eq!(csm1.cascade_count, 3);
    assert!(csm1.split_depths[0] > 0.1);
    assert!(csm1.split_depths[1] > csm1.split_depths[0]);
    assert!(csm1.split_depths[2] > csm1.split_depths[1]);
    assert!((csm1.split_depths[2] - cfg.max_shadow_distance).abs() < 1e-3);

    for i in 0..3 {
        for col in 0..4 {
            let v = csm1.light_view_proj[i].col(col);
            assert!(v.is_finite(), "cascade {i} matrix must be finite");
        }
        // Small camera translation should keep cascade matrices finite and closely bounded
        let diff = (csm1.light_view_proj[i] - csm2.light_view_proj[i])
            .to_cols_array()
            .iter()
            .map(|x| x.abs())
            .fold(0.0_f32, f32::max);
        assert!(diff < 0.5, "cascade {i} shifted unexpectedly: {diff}");
    }
}

fn build_10k_scene() -> RenderSceneInput {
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
            roughness: 0.3,
            metallic: 0.7,
            ..Default::default()
        },
    ];

    let mut instances = Vec::with_capacity(10_005);

    // Ground plane receiving CSM shadows
    instances.push(RenderInstance {
        model: Mat4::from_scale_rotation_translation(
            Vec3::new(80.0, 1.0, 80.0),
            gera_math::Quat::IDENTITY,
            Vec3::new(0.0, -0.5, 0.0),
        ),
        bounds_sphere: [0.0, -0.5, 0.0, 60.0],
        mesh: PrimitiveMesh::Plane,
        mesh_id: None,
        material_id: 0,
        entity_id: 0,
        flags: 0,
    });

    // 4 hero objects right in front of the camera casting clear shadows onto the plane
    for i in 0..4u32 {
        let x = -4.5 + i as f32 * 3.0;
        let mesh = match i {
            0 => PrimitiveMesh::Cube,
            1 => PrimitiveMesh::Sphere,
            2 => PrimitiveMesh::Cylinder,
            _ => PrimitiveMesh::Capsule,
        };
        instances.push(RenderInstance {
            model: Mat4::from_scale_rotation_translation(
                Vec3::splat(1.8),
                gera_math::Quat::IDENTITY,
                Vec3::new(x, 1.0, 0.0),
            ),
            bounds_sphere: [0.0; 4],
            mesh,
            mesh_id: None,
            material_id: 1 + i,
            entity_id: 1 + i,
            flags: 0,
        });
    }

    // 10,000 instances: 100x100 grid spanning [-100..100] in X and [-60..140] in Z
    // (camera at (0, 8, 18) looking at (0, 1, 0): roughly half are behind/outside the frustum!)
    let prims = [
        PrimitiveMesh::Cube,
        PrimitiveMesh::Sphere,
        PrimitiveMesh::Cylinder,
        PrimitiveMesh::Capsule,
    ];
    for i in 0..10_000u32 {
        let gx = (i % 100) as f32 - 50.0;
        let gz = (i / 100) as f32 - 30.0;
        let x = gx * 2.2;
        let z = gz * 2.2;
        let y = 0.25 + ((i % 5) as f32) * 0.15;
        let mesh = prims[(i as usize) % prims.len()];
        instances.push(RenderInstance {
            model: Mat4::from_scale_rotation_translation(
                Vec3::splat(0.5),
                gera_math::Quat::IDENTITY,
                Vec3::new(x, y, z),
            ),
            bounds_sphere: [0.0; 4],
            mesh,
            mesh_id: None,
            material_id: 1 + (i % 4),
            entity_id: 10 + i,
            flags: 0,
        });
    }

    let lights = vec![
        RenderLight {
            pos_or_dir: [-0.45, -1.0, -0.35, 0.0],
            color: [1.0, 0.97, 0.92],
            intensity: 2.2,
        },
        RenderLight {
            pos_or_dir: [4.0, 6.0, 5.0, 1.0],
            color: [0.55, 0.78, 1.0],
            intensity: 1.8,
        },
    ];

    RenderSceneInput {
        instances,
        materials,
        lights,
        camera: CameraSpec {
            position: Vec3::new(0.0, 8.0, 18.0),
            target: Vec3::new(0.0, 1.0, 0.0),
            up: Vec3::Y,
            fov_deg: 50.0,
            near: 0.1,
            far: 200.0,
        },
        clear_color: [0.08, 0.10, 0.14, 1.0],
    }
}

#[test]
fn gpu_driven_10k_instances_indirect_pbr_and_csm_shadows() {
    let mut renderer = must(GeraRenderer::new());
    let scene = build_10k_scene();
    let opts = GeraRenderOptions {
        width: 320,
        height: 240,
        enable_shadows: true,
        enable_frustum_culling: true,
        enable_hiz: true,
        shadow_map_size: 512,
        csm_cascades: 3,
    };

    let target = must(renderer.render_scene(&scene, &opts));
    assert_eq!(target.width, 320);
    assert_eq!(target.height, 240);
    assert_eq!(target.rgba.len(), 320 * 240 * 4);

    let s = &target.stats;
    assert!(s.total_instances >= 10_000, "got {}", s.total_instances);
    assert!(
        s.culled_instances > 0,
        "GPU frustum culling should cull off-screen instances, got 0"
    );
    assert!(
        s.visible_instances > 0,
        "expected visible instances in camera frustum"
    );
    assert_eq!(s.visible_instances + s.culled_instances, s.total_instances);
    assert!(
        s.indirect_draw_calls <= 5 && s.indirect_draw_calls > 0,
        "expected <= 5 indirect draw calls for 10k+ instances, got {}",
        s.indirect_draw_calls
    );
    assert_eq!(s.csm_cascades, 3);
    assert!(
        s.hiz_mips >= 4,
        "expected >= 4 Hi-Z mips, got {}",
        s.hiz_mips
    );
    assert!(s.meshlet_count > 0);

    let unique = count_unique_colors(&target.rgba);
    assert!(
        unique > 32,
        "expected rich PBR + CSM shaded image (>32 unique colors), got {unique}"
    );
}

#[test]
fn headless_render_is_bitwise_deterministic() {
    let scene = RenderSceneInput {
        instances: vec![
            RenderInstance {
                model: Mat4::from_scale_rotation_translation(
                    Vec3::new(16.0, 1.0, 16.0),
                    gera_math::Quat::IDENTITY,
                    Vec3::new(0.0, 0.0, 0.0),
                ),
                bounds_sphere: [0.0; 4],
                mesh: PrimitiveMesh::Plane,
                mesh_id: None,
                material_id: 0,
                entity_id: 1,
                flags: 0,
            },
            RenderInstance {
                model: Mat4::from_scale_rotation_translation(
                    Vec3::splat(2.0),
                    gera_math::Quat::IDENTITY,
                    Vec3::new(-2.0, 1.0, 0.0),
                ),
                bounds_sphere: [0.0; 4],
                mesh: PrimitiveMesh::Cube,
                mesh_id: None,
                material_id: 1,
                entity_id: 2,
                flags: 0,
            },
            RenderInstance {
                model: Mat4::from_scale_rotation_translation(
                    Vec3::splat(2.0),
                    gera_math::Quat::IDENTITY,
                    Vec3::new(2.0, 1.0, 0.0),
                ),
                bounds_sphere: [0.0; 4],
                mesh: PrimitiveMesh::Sphere,
                mesh_id: None,
                material_id: 2,
                entity_id: 3,
                flags: 0,
            },
        ],
        materials: vec![
            RenderMaterial {
                base_color: [0.3, 0.34, 0.4, 1.0],
                roughness: 0.8,
                metallic: 0.0,
                ..Default::default()
            },
            RenderMaterial {
                base_color: [0.85, 0.3, 0.2, 1.0],
                roughness: 0.35,
                metallic: 0.2,
                ..Default::default()
            },
            RenderMaterial {
                base_color: [0.25, 0.65, 0.9, 1.0],
                roughness: 0.25,
                metallic: 0.85,
                ..Default::default()
            },
        ],
        lights: vec![RenderLight {
            pos_or_dir: [-0.4, -1.0, -0.3, 0.0],
            color: [1.0, 0.98, 0.94],
            intensity: 2.0,
        }],
        camera: CameraSpec {
            position: Vec3::new(0.0, 5.0, 10.0),
            target: Vec3::new(0.0, 0.8, 0.0),
            up: Vec3::Y,
            fov_deg: 50.0,
            near: 0.1,
            far: 100.0,
        },
        clear_color: [0.08, 0.10, 0.13, 1.0],
    };

    let opts = GeraRenderOptions {
        width: 240,
        height: 180,
        enable_shadows: true,
        enable_frustum_culling: true,
        enable_hiz: true,
        shadow_map_size: 256,
        csm_cascades: 3,
    };

    let mut r1 = must(GeraRenderer::new());
    let mut r2 = must(GeraRenderer::new());

    let f1 = must(r1.render_scene(&scene, &opts));
    let f2 = must(r2.render_scene(&scene, &opts));

    assert_eq!(
        f1.rgba, f2.rgba,
        "two independent renders must be bitwise identical"
    );
    assert_eq!(f1.stats.visible_instances, f2.stats.visible_instances);
    assert_eq!(f1.stats.culled_instances, f2.stats.culled_instances);
}
