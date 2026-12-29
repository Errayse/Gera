//! Integration tests for the `".gpk`" v1 pipeline.

use std::path::{Path, PathBuf};

use gera_assets::{
    AssetId, AssetOrigin, AssetStreamQueue, AssetVfs, GpkArchive, StreamBudget,
    compile_scene_file_to_gpk,
};
use gera_schema::SceneSpec;

fn demo_scene() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sculta_audio_demo/scene.json")
}

fn compile_demo() -> Vec<u8> {
    match compile_scene_file_to_gpk(&demo_scene()) {
        Ok(b) => b,
        Err(e) => panic!("compile demo failed: {e}"),
    }
}

fn load(bytes: &[u8]) -> GpkArchive {
    match GpkArchive::from_bytes(bytes) {
        Ok(a) => a,
        Err(e) => panic!("load failed: {e}"),
    }
}

#[test]
fn compilation_is_bitwise_deterministic() {
    let a = compile_demo();
    let b = compile_demo();
    assert_eq!(a, b);
    assert_eq!(&a[..4], b"GPK1");
    assert!(a.len().is_multiple_of(64));
    let archive = load(&a);
    assert!(archive.verify_integrity());
    assert!(archive.buffer().is_aligned());
}

#[test]
fn mesh_views_are_zero_copy_inside_aligned_buffer() {
    let archive = load(&compile_demo());
    let names = archive.mesh_names();
    assert!(!names.is_empty());
    for name in names {
        let Some(view) = archive.mesh_view(name) else {
            panic!("missing mesh view {name}");
        };
        let buf = archive.buffer();
        assert!(buf.contains_range(
            view.vertices.as_ptr().cast::<u8>(),
            std::mem::size_of_val(view.vertices)
        ));
        assert!(buf.contains_range(
            view.indices.as_ptr().cast::<u8>(),
            std::mem::size_of_val(view.indices)
        ));
        assert!(buf.contains_range(
            view.meshlets.as_ptr().cast::<u8>(),
            std::mem::size_of_val(view.meshlets)
        ));
        assert!((view.vertices.as_ptr() as usize).is_multiple_of(64));
        assert!((view.indices.as_ptr() as usize).is_multiple_of(4));
        assert!(!view.meshlets.is_empty(), "{name} has no meshlets");
        for m in view.meshlets {
            assert!(m.vertex_count <= 64);
            assert!(m.triangle_count <= 126);
        }
        // Lookup by id returns the same slice.
        let Some(by_id) = archive.mesh_view(view.asset_id) else {
            panic!("id lookup failed");
        };
        assert!(std::ptr::eq(by_id.vertices.as_ptr(), view.vertices.as_ptr()));
        assert_eq!(view.asset_id, AssetId::from_name(name));
    }
}

#[test]
fn corrupted_archive_is_rejected_by_sha256() {
    let mut bytes = compile_demo();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x01;
    match GpkArchive::from_bytes(&bytes) {
        Err(gera_assets::AssetError::Integrity { .. }) => {}
        other => panic!("expected integrity error, got {:?}", other.err()),
    }
    let mut bad_magic = compile_demo();
    bad_magic[0] = b'X';
    assert!(GpkArchive::from_bytes(&bad_magic).is_err());
    assert!(GpkArchive::from_bytes(b"short").is_err());
}

#[test]
fn demo_scene_roundtrip_meshes_audio_and_scene() {
    let archive = load(&compile_demo());
    let manifest = archive.manifest();
    assert_eq!(manifest.scene.name, "sculta_audio_demo");
    assert_eq!(manifest.scene.entity_count, 5);
    assert!(manifest.scene.audio_sfx_count >= 2);

    let scene: SceneSpec = match archive.scene_spec() {
        Ok(s) => s,
        Err(e) => panic!("scene_spec failed: {e}"),
    };
    assert_eq!(scene.name, "sculta_audio_demo");
    assert_eq!(scene.entities.len(), 5);

    let sources: Vec<String> = manifest
        .assets
        .iter()
        .filter_map(|a| a.source.clone())
        .collect();
    assert!(sources.iter().any(|s| s == "gltf:hut.glb"), "{sources:?}");
    assert!(
        sources.iter().any(|s| s == "sculta:tower.sculta"),
        "{sources:?}"
    );
    assert!(sources.iter().any(|s| s == "primitive:box"), "{sources:?}");

    let audio: Vec<&str> = manifest
        .assets
        .iter()
        .filter(|a| a.kind == gera_assets::AssetKind::AudioRecipe)
        .map(|a| a.name.as_str())
        .collect();
    assert!(audio.contains(&"audio:bell"), "{audio:?}");
    assert!(archive.raw("audio:thud").is_some());
    assert!(archive.raw("material:ground").is_some());

    for name in archive.mesh_names() {
        let Some(view) = archive.mesh_view(name) else {
            panic!("no view");
        };
        assert!(!view.vertices.is_empty(), "{name}");
        assert!(view.indices.len().is_multiple_of(3), "{name}");
        let tris: u32 = view.meshlets.iter().map(|m| m.triangle_count).sum();
        assert_eq!(tris as usize, view.indices.len() / 3, "{name}");
        assert!(view.bounding_sphere[3] > 0.0, "{name}");
    }
    assert!(manifest.total_meshlets > 0);
    assert!(!manifest.dependencies.is_empty());
    let report = archive.inspect_report();
    assert!(report.integrity_ok);
    assert_eq!(report.entries, manifest.asset_count);
}

#[test]
fn vfs_layer_priority_and_loose_override() {
    let bytes = compile_demo();
    let archive_low = load(&bytes);
    let archive_high = load(&bytes);
    let mut vfs = AssetVfs::new();
    vfs.mount_archive("base", archive_low, 0);
    vfs.mount_archive("patch", archive_high, 10);
    assert_eq!(vfs.mount_count(), 2);
    match vfs.origin("material:ground") {
        Some(AssetOrigin::Archive { label, .. }) => assert_eq!(label, "patch"),
        other => panic!("unexpected origin {other:?}"),
    }
    assert!(vfs.mesh_view("mesh:primitive:box").is_some());

    let dir = std::env::temp_dir().join(format!("gera_assets_vfs_{}", std::process::id()));
    let _ = std::fs::create_dir_all(dir.join("material"));
    if std::fs::write(dir.join("material").join("ground"), b"{\"loose\":true}").is_err() {
        panic!("write loose file");
    }
    vfs.mount_loose_dir(&dir);
    match vfs.origin("material:ground") {
        Some(AssetOrigin::Loose(_)) => {}
        other => panic!("loose override expected, got {other:?}"),
    }
    match vfs.read("material:ground") {
        Ok(Some(b)) => assert_eq!(b, b"{\"loose\":true}"),
        other => panic!("unexpected read {other:?}"),
    }
    match vfs.origin("material:crate") {
        Some(AssetOrigin::Archive { label, .. }) => assert_eq!(label, "patch"),
        other => panic!("unexpected origin {other:?}"),
    }
    assert!(vfs.origin("missing").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stream_queue_respects_deterministic_budget() {
    let budget = StreamBudget {
        max_bytes_per_tick: 100,
        max_assets_per_tick: 2,
    };
    let run = || {
        let mut q = AssetStreamQueue::new(budget);
        q.enqueue(AssetId(1), "a", 40, 0, None);
        q.enqueue(AssetId(2), "b", 40, 5, Some(gera_stream::ChunkCoord::new(1, 0, 0)));
        q.enqueue(AssetId(3), "c", 70, 0, None);
        q.enqueue(AssetId(4), "huge", 1000, 9, None);
        q.enqueue(AssetId(2), "b", 40, 5, None); // duplicate ignored
        assert_eq!(q.pending_len(), 4);
        let mut ticks = Vec::new();
        while !q.is_empty() {
            let t = q.tick();
            assert!(!t.loaded.is_empty(), "progress");
            assert!(t.loaded.len() <= 2);
            ticks.push(
                t.loaded
                    .iter()
                    .map(|r| r.name.clone())
                    .collect::<Vec<String>>(),
            );
        }
        ticks
    };
    let first = run();
    assert_eq!(first, run());
    // huge has top priority and is oversized: served alone on tick 1.
    assert_eq!(first[0], vec!["huge".to_owned()]);
    // then b (priority 5), then a; c does not fit bytes with a.
    assert_eq!(first[1], vec!["b".to_owned(), "a".to_owned()]);
    assert_eq!(first[2], vec!["c".to_owned()]);
}
