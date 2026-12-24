use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::Path;

use gera_scene::{
    PatchOp, PrefabInstanceOptions, PrefabRegistry, PrefabSpec, SceneError, ScenePatch,
    apply_patch, spawn_scene_headless,
};
use gera_schema::{
    AlignSpec, EntitySpec, MeshSpec, PlaceSpec, SceneSpec, Selector, TransformSpec,
    load_scene_file, validate_scene,
};
use serde_json::json;

fn must<T, E: Display>(res: Result<T, E>) -> T {
    match res {
        Ok(val) => val,
        Err(err) => panic!("unexpected error: {err}"),
    }
}

fn must_some<T>(opt: Option<T>, msg: &str) -> T {
    match opt {
        Some(val) => val,
        None => panic!("expected Some: {msg}"),
    }
}

fn make_box_entity(
    name: &str,
    size: [f32; 3],
    pos: Option<[f32; 3]>,
    place: Option<PlaceSpec>,
) -> EntitySpec {
    EntitySpec {
        name: name.to_owned(),
        tags: Vec::new(),
        transform: pos.map(|position| TransformSpec {
            position,
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }),
        place,
        mesh: Some(MeshSpec::Box { size }),
        material: None,
        collider: None,
        net: None,
        components: BTreeMap::new(),
    }
}

fn empty_scene(name: &str, entities: Vec<EntitySpec>) -> SceneSpec {
    SceneSpec {
        schema_version: "0.1".to_owned(),
        name: name.to_owned(),
        description: None,
        gravity: Some([0.0, -9.81, 0.0]),
        ambient_light: None,
        entities,
        lights: Vec::new(),
        cameras: Vec::new(),
        mechanics: Vec::new(),
        audio: None,
    }
}

#[test]
fn minimal_scene_headless_60_ticks_and_exact_floor_contact() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scene_path = manifest_dir.join("../../examples/minimal_scene.json");
    let scene = must(load_scene_file(&scene_path));

    let report = validate_scene(&scene);
    assert!(report.valid, "minimal_scene.json must be valid");

    let (mut app, loaded) = must(spawn_scene_headless(&scene, 60, 42));
    assert_eq!(loaded.name, "minimal_arena");
    assert_eq!(loaded.entity_ids.len(), 2);
    assert_eq!(loaded.camera_count, 1);
    assert_eq!(loaded.light_count, 1);

    app.step_ticks(60);
    let snap = app.snapshot();
    assert_eq!(snap.clock.tick, 60);
    assert!((snap.clock.elapsed_secs - 1.0).abs() < 1e-9);

    let floor = must_some(snap.entities.iter().find(|e| e.name == "floor"), "floor");
    let player = must_some(snap.entities.iter().find(|e| e.name == "player"), "player");

    let gap = player.world_aabb.min[1] - floor.world_aabb.max[1];
    assert!(gap.abs() < 1e-5, "expected zero gap, got {gap}");
    assert!(!player.world_aabb.strictly_overlaps(&floor.world_aabb, 1e-5));

    let cam = must_some(snap.cameras.first(), "camera");
    assert_eq!(cam.look_at_entity.as_deref(), Some("player"));
    let player_center = player.world_aabb.center();
    for axis in 0..3 {
        assert!((cam.look_at[axis] - player_center[axis]).abs() < 1e-5);
    }
}

#[test]
fn relational_placement_chain_out_of_order_and_alignments() {
    let lamp = make_box_entity(
        "lamp",
        [0.4, 0.6, 0.4],
        None,
        Some(PlaceSpec {
            on: "@table".to_owned(),
            align: AlignSpec::MaxX,
            offset: [0.0, 0.0, 0.0],
        }),
    );
    let table = make_box_entity(
        "table",
        [2.0, 1.0, 1.0],
        None,
        Some(PlaceSpec {
            on: "@floor".to_owned(),
            align: AlignSpec::Center,
            offset: [1.0, 0.0, -0.5],
        }),
    );
    let floor = make_box_entity("floor", [10.0, 0.5, 10.0], Some([0.0, -0.25, 0.0]), None);

    let scene = empty_scene("stack_scene", vec![lamp, table, floor]);
    let (app, _) = must(spawn_scene_headless(&scene, 60, 1));
    let snap = app.snapshot();

    let f = must_some(snap.entities.iter().find(|e| e.name == "floor"), "floor");
    let t = must_some(snap.entities.iter().find(|e| e.name == "table"), "table");
    let l = must_some(snap.entities.iter().find(|e| e.name == "lamp"), "lamp");

    assert!((f.world_aabb.max[1] - 0.0).abs() < 1e-5);
    assert!((t.world_aabb.min[1] - f.world_aabb.max[1]).abs() < 1e-5);
    assert!((t.world_aabb.max[1] - 1.0).abs() < 1e-5);
    assert!((t.world_position[0] - 1.0).abs() < 1e-5);
    assert!((t.world_position[2] - (-0.5)).abs() < 1e-5);
    assert!(!t.world_aabb.strictly_overlaps(&f.world_aabb, 1e-5));

    assert!((l.world_aabb.min[1] - t.world_aabb.max[1]).abs() < 1e-5);
    assert!((l.world_aabb.max[1] - 1.6).abs() < 1e-5);
    assert!((l.world_aabb.max[0] - t.world_aabb.max[0]).abs() < 1e-5);
    assert!(!l.world_aabb.strictly_overlaps(&t.world_aabb, 1e-5));
}

#[test]
fn relational_placement_detects_cycles_and_missing_targets() {
    let a = make_box_entity(
        "a",
        [1.0, 1.0, 1.0],
        None,
        Some(PlaceSpec {
            on: "@b".to_owned(),
            align: AlignSpec::Center,
            offset: [0.0, 0.0, 0.0],
        }),
    );
    let b = make_box_entity(
        "b",
        [1.0, 1.0, 1.0],
        None,
        Some(PlaceSpec {
            on: "@a".to_owned(),
            align: AlignSpec::Center,
            offset: [0.0, 0.0, 0.0],
        }),
    );

    let cycle_scene = empty_scene("cycle", vec![a, b]);
    let err = spawn_scene_headless(&cycle_scene, 60, 0);
    assert!(matches!(err, Err(SceneError::PlacementCycle { .. })));

    let orphan = make_box_entity(
        "orphan",
        [1.0, 1.0, 1.0],
        None,
        Some(PlaceSpec {
            on: "@nonexistent".to_owned(),
            align: AlignSpec::Center,
            offset: [0.0, 0.0, 0.0],
        }),
    );
    let missing_scene = empty_scene("missing", vec![orphan]);
    let err2 = spawn_scene_headless(&missing_scene, 60, 0);
    assert!(matches!(
        err2,
        Err(SceneError::MissingPlacementTarget { .. })
    ));
}

#[test]
fn prefabs_instantiate_with_internal_refs_and_overrides() {
    let mut registry = PrefabRegistry::new();
    must(registry.register(PrefabSpec {
        name: "pedestal_lamp".to_owned(),
        description: Some("A pedestal with a lamp on top".to_owned()),
        entities: vec![
            make_box_entity("pedestal", [1.0, 1.0, 1.0], Some([0.0, 0.5, 0.0]), None),
            make_box_entity(
                "lamp",
                [0.3, 0.4, 0.3],
                None,
                Some(PlaceSpec {
                    on: "@pedestal".to_owned(),
                    align: AlignSpec::Center,
                    offset: [0.0, 0.0, 0.0],
                }),
            ),
        ],
    }));

    let mut overrides = BTreeMap::new();
    overrides.insert("lit".to_owned(), json!(true));

    let west = must(registry.instantiate(
        "pedestal_lamp",
        &PrefabInstanceOptions {
            prefix: "west".to_owned(),
            offset: [-4.0, 0.0, 0.0],
            extra_tags: vec!["prop".to_owned()],
            component_overrides: overrides.clone(),
        },
    ));
    let east = must(registry.instantiate(
        "pedestal_lamp",
        &PrefabInstanceOptions {
            prefix: "east".to_owned(),
            offset: [4.0, 0.0, 0.0],
            extra_tags: vec!["prop".to_owned()],
            component_overrides: overrides,
        },
    ));

    let mut entities = Vec::new();
    entities.extend(west);
    entities.extend(east);
    let scene = empty_scene("prefab_test", entities);

    let (app, loaded) = must(spawn_scene_headless(&scene, 60, 10));
    assert_eq!(loaded.entity_ids.len(), 4);

    let props = app.query_selector(&must(Selector::parse("tag:prop and has:lit")));
    assert_eq!(props.len(), 4);

    let west_lamp_id = must_some(app.entity_by_name("west_lamp"), "west_lamp");
    let west_lamp = must_some(app.entity_snapshot(west_lamp_id), "west_lamp snapshot");
    assert!((west_lamp.world_position[0] - (-4.0)).abs() < 1e-5);
    assert!((west_lamp.world_aabb.min[1] - 1.0).abs() < 1e-5);
}

#[test]
fn scene_patch_adds_updates_and_removes_entities() {
    let base = empty_scene(
        "patch_base",
        vec![
            make_box_entity("floor", [10.0, 0.2, 10.0], Some([0.0, -0.1, 0.0]), None),
            make_box_entity("obsolete", [1.0, 1.0, 1.0], Some([5.0, 0.5, 0.0]), None),
        ],
    );

    let patch = ScenePatch {
        ops: vec![
            PatchOp::RemoveEntity {
                name: "@obsolete".to_owned(),
            },
            PatchOp::AddEntity {
                entity: Box::new(make_box_entity(
                    "crate_a",
                    [1.0, 1.0, 1.0],
                    None,
                    Some(PlaceSpec {
                        on: "@floor".to_owned(),
                        align: AlignSpec::Center,
                        offset: [0.0, 0.0, 0.0],
                    }),
                )),
            },
            PatchOp::AddTags {
                name: "crate_a".to_owned(),
                tags: vec!["interactive".to_owned()],
            },
            PatchOp::SetComponent {
                name: "@crate_a".to_owned(),
                component: "weight".to_owned(),
                value: json!(25.0),
            },
            PatchOp::SetGravity {
                gravity: Some([0.0, -3.72, 0.0]),
            },
        ],
    };

    let patched = must(apply_patch(&base, &patch));
    let (app, _) = must(spawn_scene_headless(&patched, 60, 0));

    assert_eq!(app.entity_by_name("obsolete"), None);
    let crate_id = must_some(app.entity_by_name("crate_a"), "crate_a");
    let crate_snap = must_some(app.entity_snapshot(crate_id), "crate_a snapshot");
    assert!((crate_snap.world_aabb.min[1] - 0.0).abs() < 1e-5);
    assert_eq!(crate_snap.components.get("weight"), Some(&json!(25.0)));
    assert_eq!(app.config().gravity, [0.0, -3.72, 0.0]);
    assert_eq!(
        app.query_selector(&must(Selector::parse("tag:interactive and has:weight"))),
        vec![crate_id]
    );
}

#[test]
fn primitive_aabbs_and_dynamic_scene_bitwise_reproducibility() {
    let dynamic_ball = EntitySpec {
        name: "ball".to_owned(),
        tags: vec!["dynamic".to_owned()],
        transform: Some(TransformSpec {
            position: [0.0, 5.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [2.0, 2.0, 2.0],
        }),
        place: None,
        mesh: Some(MeshSpec::Sphere { radius: 0.5 }),
        material: None,
        collider: None,
        net: None,
        components: BTreeMap::from([
            ("dynamic".to_owned(), json!(true)),
            ("velocity".to_owned(), json!([1.5, 2.0, -0.75])),
        ]),
    };
    let cyl = EntitySpec {
        name: "pillar".to_owned(),
        tags: Vec::new(),
        transform: Some(TransformSpec {
            position: [3.0, 1.5, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            scale: [1.0, 1.0, 1.0],
        }),
        place: None,
        mesh: Some(MeshSpec::Cylinder {
            radius: 0.4,
            height: 3.0,
        }),
        material: None,
        collider: None,
        net: None,
        components: BTreeMap::new(),
    };
    let scene = empty_scene("dyn_scene", vec![dynamic_ball, cyl]);

    let (mut app1, _) = must(spawn_scene_headless(&scene, 60, 99));
    let (mut app2, _) = must(spawn_scene_headless(&scene, 60, 99));

    app1.step_ticks(60);
    app2.step_ticks(60);

    let s1 = app1.snapshot();
    let s2 = app2.snapshot();

    let b1 = must_some(s1.entities.iter().find(|e| e.name == "ball"), "ball 1");
    let b2 = must_some(s2.entities.iter().find(|e| e.name == "ball"), "ball 2");
    let size = b1.world_aabb.size();
    for axis in 0..3 {
        assert!((size[axis] - 2.0).abs() < 1e-5);
        assert_eq!(
            b1.world_position[axis].to_bits(),
            b2.world_position[axis].to_bits()
        );
        assert_eq!(
            b1.world_aabb.min[axis].to_bits(),
            b2.world_aabb.min[axis].to_bits()
        );
        assert_eq!(
            b1.world_aabb.max[axis].to_bits(),
            b2.world_aabb.max[axis].to_bits()
        );
    }
}
