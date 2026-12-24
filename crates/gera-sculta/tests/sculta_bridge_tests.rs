//! Integration tests for the Sculta CLI bridge, SHA-256 cache and GLB decoder.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gera_sculta::{
    AssetSource, BridgeConfig, GlbDecodeOptions, ModelRequest, NormalMode, ScultaBridge,
    ScultaOptions, decode_glb, find_sculta_binary, source_from_reference,
};

const REAL_SCULTA: &str = "/home/box/.local/bin/sculta";

const TOWER: &str = r#"# watchtower
_base = box(1.6, 1.6, 0.2) | mat("stone", color=(0.55, 0.55, 0.5), roughness=0.9)
_shaft = cyl(0.55, 2.2, segs=24) | move(0, 0, 0.2) | mat("plaster", color=(0.85, 0.8, 0.7), roughness=0.7)
_roof = cone(0.85, 0.0, 0.9, segs=24) | move(0, 0, 2.4) | mat("tiles", color=(0.7, 0.25, 0.15), roughness=0.6)
_door = box(0.35, 0.2, 0.7) | move(0, -0.5, 0.2) | mat("wood", color=(0.35, 0.2, 0.1))
tower = _base | add(_shaft) | add(_roof) | add(_door)
"#;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("gera-sculta-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn bridge(dir: &Path) -> ScultaBridge {
    ScultaBridge::new(BridgeConfig {
        binary: Some(PathBuf::from(REAL_SCULTA)),
        cache_dir: dir.join("cache"),
        base_dir: dir.to_path_buf(),
    })
}

#[test]
fn binary_lookup_finds_real_sculta() {
    let found = find_sculta_binary(None);
    assert!(
        found.is_ok(),
        "sculta binary should be discoverable: {found:?}"
    );
    let explicit = find_sculta_binary(Some(Path::new(REAL_SCULTA)));
    assert!(explicit.is_ok());
    assert!(find_sculta_binary(Some(Path::new("/nonexistent/sculta"))).is_err());
}

#[test]
fn real_sculta_generates_glb_and_second_call_hits_cache() {
    if !Path::new(REAL_SCULTA).is_file() {
        eprintln!("skipping: {REAL_SCULTA} not installed");
        return;
    }
    let dir = temp_dir("cache");
    let b = bridge(&dir);
    let req = ModelRequest::new(AssetSource::InlineScript(TOWER.to_owned()));

    let first = b.load(&req);
    assert!(
        first.is_ok(),
        "first load failed: {:?}",
        first.as_ref().err()
    );
    let Ok(first) = first else { return };
    assert!(!first.cache_hit);
    assert!(first.glb.len() > 100);
    assert_eq!(&first.glb[..4], b"glTF");
    assert!(
        dir.join("cache")
            .join(format!("{}.glb", first.key))
            .is_file()
    );
    assert!(
        dir.join("cache")
            .join(format!("{}.json", first.key))
            .is_file()
    );

    let second = b.load(&req);
    let Ok(second) = second else {
        panic!("second load failed");
    };
    assert!(second.cache_hit, "second call must be a cache hit");
    assert_eq!(second.key, first.key);
    assert_eq!(second.glb, first.glb);

    let model = &first.model;
    assert!(
        model.vertex_count() > 100,
        "vertices: {}",
        model.vertex_count()
    );
    assert!(
        model.triangle_count() > 100,
        "triangles: {}",
        model.triangle_count()
    );
    assert!(
        model.submeshes.len() >= 4,
        "submeshes: {}",
        model.submeshes.len()
    );
    let mut mats: Vec<String> = model
        .submeshes
        .iter()
        .filter_map(|s| s.material.name.clone())
        .collect();
    mats.sort();
    mats.dedup();
    assert_eq!(mats, vec!["plaster", "stone", "tiles", "wood"]);
    for s in &model.submeshes {
        assert_eq!(s.positions.len(), s.normals.len());
        assert_eq!(s.positions.len(), s.uvs.len());
        assert!(!s.generated_normals, "Sculta exports normals");
        assert!(s.material.roughness > 0.0);
    }
    // Tower spans roughly y in [-0.1, 2.85] (Z-up converted to Y-up), x/z within +-0.85.
    let size = model.aabb.size();
    assert!((size[0] - 1.7).abs() < 0.05, "size {size:?}");
    assert!((size[1] - 3.75).abs() < 0.05, "size {size:?}");
    assert!(model.metadata_generator_is_sculta());
    let _ = std::fs::remove_dir_all(&dir);
}

trait GenCheck {
    fn metadata_generator_is_sculta(&self) -> bool;
}

impl GenCheck for gera_sculta::GltfModel {
    fn metadata_generator_is_sculta(&self) -> bool {
        self.generator
            .as_deref()
            .is_some_and(|g| g.starts_with("sculta"))
    }
}

#[test]
fn script_file_and_glb_file_sources_work() {
    if !Path::new(REAL_SCULTA).is_file() {
        return;
    }
    let dir = temp_dir("sources");
    let script_path = dir.join("tower.sculta");
    assert!(std::fs::write(&script_path, TOWER).is_ok());
    let b = bridge(&dir);

    let from_file = b.load(&ModelRequest::new(AssetSource::ScriptFile(PathBuf::from(
        "tower.sculta",
    ))));
    assert!(from_file.is_ok(), "{:?}", from_file.as_ref().err());
    let Ok(from_file) = from_file else { return };

    // Copy cached GLB out and load it as a ready .glb reference.
    let cached = dir.join("cache").join(format!("{}.glb", from_file.key));
    assert!(std::fs::copy(&cached, dir.join("tower.glb")).is_ok());
    let from_glb = b.load(&ModelRequest::new(AssetSource::GlbFile(PathBuf::from(
        "tower.glb",
    ))));
    let Ok(from_glb) = from_glb else {
        panic!("glb source failed");
    };
    assert_eq!(
        from_glb.model.triangle_count(),
        from_file.model.triangle_count()
    );
    assert_ne!(from_glb.key, from_file.key);

    let missing = b.load(&ModelRequest::new(AssetSource::ScriptFile(PathBuf::from(
        "missing.sculta",
    ))));
    assert!(missing.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn params_and_options_change_cache_key() {
    if !Path::new(REAL_SCULTA).is_file() {
        return;
    }
    let dir = temp_dir("params");
    let b = bridge(&dir);
    let src = "body = box(w, w, h)\n".replace("\\n", "\n");
    let mut req = ModelRequest::new(AssetSource::InlineScript(src.clone()));
    req.params = BTreeMap::from([("w".to_owned(), 1.0), ("h".to_owned(), 2.0)]);
    let a = b.load(&req);
    let Ok(a) = a else {
        panic!("param load failed: {:?}", a.err());
    };
    let size = a.model.aabb.size();
    assert!((size[1] - 2.0).abs() < 1e-3, "{size:?}");

    let mut req2 = ModelRequest::new(AssetSource::InlineScript(src));
    req2.params = BTreeMap::from([("w".to_owned(), 1.0), ("h".to_owned(), 3.0)]);
    let c = b.load(&req2);
    let Ok(c) = c else {
        panic!("param load 2 failed");
    };
    assert_ne!(a.key, c.key);
    assert!((c.model.aabb.size()[1] - 3.0).abs() < 1e-3);

    let mut req3 = req.clone();
    req3.options = ScultaOptions {
        pivot: Some("base".to_owned()),
        ..ScultaOptions::default()
    };
    let d = b.load(&req3);
    let Ok(d) = d else {
        panic!("pivot load failed: {:?}", d.err());
    };
    assert_ne!(a.key, d.key);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_script_reports_error() {
    if !Path::new(REAL_SCULTA).is_file() {
        return;
    }
    let dir = temp_dir("invalid");
    let b = bridge(&dir);
    let res = b.load(&ModelRequest::new(AssetSource::InlineScript(
        "x = this_is_not_valid((".to_owned(),
    )));
    assert!(res.is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Synthetic GLB construction for decoder unit tests
// ---------------------------------------------------------------------------

fn build_glb(json: &serde_json::Value, bin: &[u8]) -> Vec<u8> {
    let mut json_bytes = serde_json::to_vec(json).unwrap_or_default();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = bin.to_vec();
    while !bin_bytes.len().is_multiple_of(4) {
        bin_bytes.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin_bytes);
    out
}

/// Single triangle (0,0,0),(1,0,0),(0,1,0) with the given index component type and no normals.
fn triangle_glb(index_type: u32, node: serde_json::Value, with_normals: bool) -> Vec<u8> {
    let mut bin = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let mut views = vec![serde_json::json!({"buffer": 0, "byteOffset": 0, "byteLength": 36})];
    let mut accessors = vec![
        serde_json::json!({"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3"}),
    ];
    let mut attrs = serde_json::json!({"POSITION": 0});
    if with_normals {
        let off = bin.len();
        for _ in 0..3 {
            for c in [0.0f32, 0.0, 1.0] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        views.push(serde_json::json!({"buffer": 0, "byteOffset": off, "byteLength": 36}));
        accessors.push(
            serde_json::json!({"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"}),
        );
        attrs["NORMAL"] = serde_json::json!(accessors.len() - 1);
    }
    let idx_off = bin.len();
    let idx_size = match index_type {
        5121 => 1,
        5123 => 2,
        _ => 4,
    };
    for i in [0u32, 1, 2] {
        match index_type {
            5121 => bin.push(i as u8),
            5123 => bin.extend_from_slice(&(i as u16).to_le_bytes()),
            _ => bin.extend_from_slice(&i.to_le_bytes()),
        }
    }
    views.push(serde_json::json!({"buffer": 0, "byteOffset": idx_off, "byteLength": 3 * idx_size}));
    accessors.push(serde_json::json!({"bufferView": views.len() - 1, "componentType": index_type, "count": 3, "type": "SCALAR"}));
    let idx_accessor = accessors.len() - 1;

    let mut node = node;
    node["mesh"] = serde_json::json!(0);
    let json = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [node],
        "meshes": [{"primitives": [{"attributes": attrs, "indices": idx_accessor, "material": 0}]}],
        "materials": [{"name": "red", "pbrMetallicRoughness": {"baseColorFactor": [1.0, 0.0, 0.0, 1.0], "metallicFactor": 0.2, "roughnessFactor": 0.3}}],
        "accessors": accessors,
        "bufferViews": views,
        "buffers": [{"byteLength": bin.len()}]
    });
    build_glb(&json, &bin)
}

#[test]
fn decodes_index_types_u8_u16_u32_and_materials() {
    for index_type in [5121u32, 5123, 5125] {
        let glb = triangle_glb(index_type, serde_json::json!({}), true);
        let model = decode_glb(&glb, &GlbDecodeOptions::default());
        assert!(
            model.is_ok(),
            "index type {index_type}: {:?}",
            model.as_ref().err()
        );
        let Ok(model) = model else { continue };
        assert_eq!(model.submeshes.len(), 1);
        let s = &model.submeshes[0];
        assert_eq!(s.indices, vec![0, 1, 2]);
        assert_eq!(s.positions.len(), 3);
        assert!(!s.generated_normals);
        assert_eq!(s.material.name.as_deref(), Some("red"));
        assert_eq!(s.material.base_color, [1.0, 0.0, 0.0, 1.0]);
        assert!((s.material.metallic - 0.2).abs() < 1e-6);
        assert!((s.material.roughness - 0.3).abs() < 1e-6);
        assert_eq!(model.aabb.min, [0.0, 0.0, 0.0]);
        assert_eq!(model.aabb.max, [1.0, 1.0, 0.0]);
    }
}

#[test]
fn generates_missing_normals_smooth_and_flat() {
    let glb = triangle_glb(5123, serde_json::json!({}), false);
    let smooth = decode_glb(&glb, &GlbDecodeOptions::default());
    let Ok(smooth) = smooth else {
        panic!("decode failed")
    };
    let s = &smooth.submeshes[0];
    assert!(s.generated_normals);
    for n in &s.normals {
        assert!((n[2] - 1.0).abs() < 1e-6, "{n:?}");
    }
    let flat = decode_glb(
        &glb,
        &GlbDecodeOptions {
            missing_normals: NormalMode::Flat,
        },
    );
    let Ok(flat) = flat else {
        panic!("decode failed")
    };
    assert_eq!(flat.submeshes[0].positions.len(), 3);
    assert!((flat.submeshes[0].normals[0][2] - 1.0).abs() < 1e-6);
}

#[test]
fn applies_node_translation_rotation_and_scale() {
    // Rotate 90 degrees about Z, scale by 2, translate by (10, 0, 0).
    let h = std::f32::consts::FRAC_1_SQRT_2;
    let glb = triangle_glb(
        5125,
        serde_json::json!({"translation": [10.0, 0.0, 0.0], "rotation": [0.0, 0.0, h, h], "scale": [2.0, 2.0, 2.0]}),
        true,
    );
    let Ok(model) = decode_glb(&glb, &GlbDecodeOptions::default()) else {
        panic!("decode failed");
    };
    let p = &model.submeshes[0].positions;
    let close = |a: [f32; 3], b: [f32; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-5);
    assert!(close(p[0], [10.0, 0.0, 0.0]), "{:?}", p[0]);
    assert!(close(p[1], [10.0, 2.0, 0.0]), "{:?}", p[1]);
    assert!(close(p[2], [8.0, 0.0, 0.0]), "{:?}", p[2]);
}

#[test]
fn matrix_node_transform_and_mirrored_winding() {
    // Mirror across X: determinant negative -> winding reversed.
    #[rustfmt::skip]
    let m = [-1.0, 0.0, 0.0, 0.0,  0.0, 1.0, 0.0, 0.0,  0.0, 0.0, 1.0, 0.0,  0.0, 0.0, 0.0, 1.0];
    let glb = triangle_glb(5123, serde_json::json!({"matrix": m}), true);
    let Ok(model) = decode_glb(&glb, &GlbDecodeOptions::default()) else {
        panic!("decode failed");
    };
    let s = &model.submeshes[0];
    assert_eq!(s.indices, vec![0, 2, 1]);
    assert_eq!(s.positions[1], [-1.0, 0.0, 0.0]);
}

#[test]
fn rejects_bad_inputs() {
    assert!(decode_glb(b"", &GlbDecodeOptions::default()).is_err());
    assert!(decode_glb(b"not a glb file!!", &GlbDecodeOptions::default()).is_err());
    let mut glb = triangle_glb(5123, serde_json::json!({}), true);
    glb.truncate(30);
    assert!(decode_glb(&glb, &GlbDecodeOptions::default()).is_err());
}

#[test]
fn reference_parsing() {
    assert_eq!(
        source_from_reference("sculta:assets/hero.sculta").ok(),
        Some(AssetSource::ScriptFile(PathBuf::from("assets/hero.sculta")))
    );
    assert_eq!(
        source_from_reference("sculta:assets/hero.glb").ok(),
        Some(AssetSource::GlbFile(PathBuf::from("assets/hero.glb")))
    );
    assert!(source_from_reference("sculta:../escape.sculta").is_err());
    assert!(source_from_reference("model.gltf").is_err());
}
