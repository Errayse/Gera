use gera_anim::{
    GpuSkinner, LocalPose, PackedQuat, PackedVec3, Vec3Range, bake_clip_pod, bake_skeleton_pod,
    blend_additive, blend_linear, clip_json_schema, compute_dual_quat_palette, compute_skin_palette,
    import_glb_anim, inspect_animation, load_clip_from_archive, load_clip_pod,
    load_skeleton_from_archive, load_skeleton_pod, pack_anim_gpk, palette_hash, pose_hash,
    procedural_chain, procedural_chain_clip, procedural_humanoid, procedural_skinned_mesh,
    procedural_walk_clip, procedural_wave_clip, sample_clip, skeleton_json_schema,
    skin_vertices_cpu, skin_vertices_dqs_cpu,
};
use gera_assets::GpkArchive;
use gera_math::{Quat, Vec3};

fn must<T, E: std::fmt::Display>(res: Result<T, E>, ctx: &str) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("{ctx}: {e}"),
    }
}

#[test]
fn smallest_three_quaternion_quantization_is_accurate() {
    let samples = [
        Quat::IDENTITY,
        Quat::from_rotation_x(0.75),
        Quat::from_rotation_y(-1.23),
        Quat::from_rotation_z(2.91),
        (Quat::from_rotation_x(0.5) * Quat::from_rotation_y(-0.8) * Quat::from_rotation_z(1.4))
            .normalize(),
        -Quat::from_rotation_y(0.42),
    ];
    for q in samples {
        let packed = PackedQuat::encode(q);
        let decoded = packed.decode();
        let dot = q.normalize().dot(decoded).abs();
        assert!(
            dot > 0.999_99,
            "quantization angular drift too large: dot={dot}"
        );
    }

    let pts = [
        Vec3::new(-2.5, 0.0, 4.25),
        Vec3::new(0.0, 1.125, -1.5),
        Vec3::new(3.75, 2.0, 0.5),
    ];
    let range = Vec3Range::from_slice(&pts);
    for p in pts {
        let decoded = PackedVec3::encode(p, range).decode(range);
        assert!((p - decoded).length() < 1e-3);
    }
}

#[test]
fn fixed_tick_sampling_and_blending_are_bitwise_deterministic() {
    let skel = procedural_humanoid();
    let walk = procedural_walk_clip(&skel);
    let wave = procedural_wave_clip(&skel);

    let p1 = sample_clip(&skel, &walk, 23, 60);
    let p2 = sample_clip(&skel, &walk, 23, 60);
    assert_eq!(pose_hash(&p1), pose_hash(&p2));

    let w1 = sample_clip(&skel, &wave, 23, 60);
    let lin1 = must(blend_linear(&p1, &w1, 0.35), "blend_linear 1");
    let lin2 = must(blend_linear(&p2, &w1, 0.35), "blend_linear 2");
    assert_eq!(pose_hash(&lin1), pose_hash(&lin2));

    let ref_pose = LocalPose::from_bind_pose(&skel);
    let add1 = must(blend_additive(&p1, &w1, &ref_pose, 0.6), "blend_additive 1");
    let add2 = must(blend_additive(&p2, &w1, &ref_pose, 0.6), "blend_additive 2");
    assert_eq!(pose_hash(&add1), pose_hash(&add2));

    let pal1 = must(compute_skin_palette(&skel, &add1), "palette 1");
    let pal2 = must(compute_skin_palette(&skel, &add2), "palette 2");
    assert_eq!(palette_hash(&pal1), palette_hash(&pal2));
}

#[test]
fn gpu_compute_skinning_matches_cpu_reference() {
    let skel = procedural_chain(32);
    let clip = procedural_chain_clip(&skel, "chain_wave", 0.0);
    let pose = sample_clip(&skel, &clip, 37, 60);
    let palette = must(compute_skin_palette(&skel, &pose), "palette");
    let verts = procedural_skinned_mesh(&skel, 1024);

    let cpu_out = skin_vertices_cpu(&verts, &palette);
    let dq_palette = must(compute_dual_quat_palette(&skel, &pose), "dq_palette");
    let dqs_out = skin_vertices_dqs_cpu(&verts, &dq_palette);
    assert_eq!(cpu_out.len(), dqs_out.len());

    let gpu = must(GpuSkinner::new_headless(), "GpuSkinner::new_headless");
    let gpu_out = must(gpu.skin_vertices(&verts, &palette), "gpu.skin_vertices");
    assert_eq!(cpu_out.len(), gpu_out.len());

    let mut max_pos_err = 0.0f32;
    let mut max_nrm_err = 0.0f32;
    for (c, g) in cpu_out.iter().zip(&gpu_out) {
        for k in 0..3 {
            max_pos_err = max_pos_err.max((c.position[k] - g.position[k]).abs());
            max_nrm_err = max_nrm_err.max((c.normal[k] - g.normal[k]).abs());
        }
    }
    assert!(
        max_pos_err < 1e-4,
        "GPU vs CPU skinning position error {max_pos_err} >= 1e-4"
    );
    assert!(
        max_nrm_err < 1e-4,
        "GPU vs CPU skinning normal error {max_nrm_err} >= 1e-4"
    );
}

#[test]
fn gpk_pod_round_trip_and_sha256_determinism() {
    let skel = procedural_humanoid();
    let walk = procedural_walk_clip(&skel);
    let wave = procedural_wave_clip(&skel);

    let skel_pod = bake_skeleton_pod(&skel);
    let skel_rt = must(load_skeleton_pod(&skel_pod), "load_skeleton_pod");
    assert_eq!(skel.names, skel_rt.names);
    assert_eq!(skel.parents, skel_rt.parents);

    let clip_pod = bake_clip_pod(&walk);
    let clip_rt = must(load_clip_pod(&clip_pod), "load_clip_pod");
    assert_eq!(walk, clip_rt);

    let gpk_a = must(pack_anim_gpk(&skel, &[&walk, &wave]), "pack_anim_gpk a");
    let gpk_b = must(pack_anim_gpk(&skel, &[&walk, &wave]), "pack_anim_gpk b");
    assert_eq!(gpk_a, gpk_b, ".gpk animation archives must be bit-identical");

    let archive = must(GpkArchive::from_bytes(&gpk_a), "GpkArchive::from_bytes");
    assert!(archive.verify_integrity());
    let loaded_skel = must(
        load_skeleton_from_archive(&archive, "skeleton/humanoid_16"),
        "load_skeleton_from_archive",
    );
    let loaded_walk = must(
        load_clip_from_archive(&archive, "anim/walk"),
        "load_clip_from_archive",
    );

    let p_orig = sample_clip(&skel, &walk, 17, 60);
    let p_loaded = sample_clip(&loaded_skel, &loaded_walk, 17, 60);
    assert_eq!(pose_hash(&p_orig), pose_hash(&p_loaded));
}

#[test]
fn glb_skin_and_animation_import_round_trip() {
    let mut bin = Vec::new();
    let times: [f32; 2] = [0.0, 0.5];
    bin.extend_from_slice(bytemuck::cast_slice(&times));
    let q0 = Quat::IDENTITY;
    let q1 = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let rots: [f32; 8] = [q0.x, q0.y, q0.z, q0.w, q1.x, q1.y, q1.z, q1.w];
    bin.extend_from_slice(bytemuck::cast_slice(&rots));
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let json_str = serde_json::json!({
        "asset": { "version": "2.0" },
        "nodes": [
            { "name": "root", "children": [1], "translation": [0.0, 0.0, 0.0] },
            { "name": "arm", "translation": [0.0, 1.0, 0.0] }
        ],
        "skins": [
            { "name": "test_rig", "joints": [0, 1] }
        ],
        "animations": [
            {
                "name": "bend",
                "samplers": [
                    { "input": 0, "output": 1 }
                ],
                "channels": [
                    { "sampler": 0, "target": { "node": 1, "path": "rotation" } }
                ]
            }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": 8 },
            { "buffer": 0, "byteOffset": 8, "byteLength": 32 }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 2, "type": "SCALAR" },
            { "bufferView": 1, "componentType": 5126, "count": 2, "type": "VEC4" }
        ]
    })
    .to_string();
    let mut json_bytes = json_str.into_bytes();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total_len);
    glb.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total_len as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    glb.extend_from_slice(&bin);

    let bundle = must(import_glb_anim(&glb, 60), "import_glb_anim");
    assert_eq!(bundle.skeleton.name, "test_rig");
    assert_eq!(bundle.skeleton.joint_count(), 2);
    assert_eq!(bundle.skeleton.parents, vec![-1, 0]);
    assert_eq!(bundle.clips.len(), 1);
    assert_eq!(bundle.clips[0].name, "bend");

    let insp = must(
        inspect_animation(&bundle.skeleton, &bundle.clips[0], None, 0.0, false, 15, 60),
        "inspect_animation",
    );
    assert_eq!(insp.joint_count, 2);
    assert!(!insp.pose_hash.is_empty());
    assert!(skeleton_json_schema().is_object());
    assert!(clip_json_schema().is_object());
}
