#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;

use gera_assets::{AssetVfs, ReloadChange, ReloadKind, ReloadStatus, ReloadTransaction};
use gera_script::scenario::*;
use gera_script::*;
use serde_json::{Value, json};

fn compile(v: &Value) -> Program {
    Program::parse(&serde_json::to_vec(v).unwrap()).unwrap()
}

fn compile_err(v: &Value) -> Box<ScriptError> {
    Program::parse(&serde_json::to_vec(v).unwrap())
        .err()
        .unwrap()
}

fn field(rt: &mut HotRuntime, entity: &str, name: &str) -> f64 {
    rt.snapshot().entities[entity].fields[name].to_f64()
}

fn set(name: &str, v: &Value) -> ReloadChange {
    ReloadChange::Set {
        name: name.to_owned(),
        kind: ReloadKind::infer(name),
        bytes: serde_json::to_vec(v).unwrap(),
    }
}

fn pack(name: &str, v: Value) -> ReloadChange {
    ReloadChange::SetOverlay {
        label: "patch".to_owned(),
        bytes: {
            let mut b = gera_assets::GpkBuilder::new();
            b.add_raw(
                name.to_owned(),
                gera_assets::AssetKind::RawBlob,
                serde_json::to_vec(&v).unwrap(),
                None,
            )
            .unwrap();
            b.build().unwrap()
        },
    }
}

fn start(policy: ReloadPolicy) -> HotRuntime {
    let mut s = demo_scenario();
    s.reloads.clear();
    s.events.clear();
    s.policy = policy;
    start_scenario(&s, Path::new(".")).unwrap()
}

#[test]
fn cold_start_matches_reset_reload_with_gpk() {
    let mut hot = start(ReloadPolicy::Reset);
    for _ in 0..5 {
        hot.step().unwrap();
    }
    let scene = demo_scene(1.5, true);
    let ui = demo_ui("Новый UI");
    let script = demo_script(2.0);

    let mut builder = gera_assets::GpkBuilder::new();
    for (name, value) in [
        ("scene.json", &scene),
        ("hud.ui.json", &ui),
        ("player.script.json", &script),
    ] {
        builder
            .add_raw(
                name.to_owned(),
                if name == "scene.json" {
                    gera_assets::AssetKind::Scene
                } else {
                    gera_assets::AssetKind::RawBlob
                },
                serde_json::to_vec(value).unwrap(),
                None,
            )
            .unwrap();
    }
    hot.vfs_mut()
        .queue_reload(
            5,
            "replace",
            ReloadChange::SetOverlay {
                label: "patch".into(),
                bytes: builder.build().unwrap(),
            },
        )
        .unwrap();

    let mut cold_scenario = demo_scenario();
    cold_scenario.reloads.clear();
    cold_scenario.events.clear();
    cold_scenario.initial[0].json = Some(scene);
    cold_scenario.initial[1].json = Some(ui);
    cold_scenario.initial[2].json = Some(script);
    let mut cold = start_scenario(&cold_scenario, Path::new(".")).unwrap();

    for i in 0..12 {
        let a = hot.step().unwrap();
        let b = cold.step().unwrap();
        if i == 0 {
            assert_eq!(a.reloads.len(), 1);
            assert_eq!(a.reloads[0].status, ReloadStatus::Applied);
        }
        assert_eq!(a.events, b.events);
        let ha = hot.snapshot();
        let hb = cold.snapshot();
        assert_eq!(ha.ui_texts, hb.ui_texts);
        assert_eq!(ha.state_hash, hb.state_hash);
    }
    assert_eq!(hot.tick(), 17);
    assert_eq!(cold.tick(), 12);
    assert_eq!(hot.vfs().content_hash(), cold.vfs().content_hash());
}

#[test]
fn preserve_reload_keeps_state_and_waits_for_tick_boundary() {
    let mut rt = start(ReloadPolicy::Preserve);
    rt.step().unwrap();
    rt.step().unwrap();
    assert_eq!(field(&mut rt, "player", "position.x"), 1.0);

    rt.vfs_mut()
        .queue_reload(3, "script", pack("player.script.json", demo_script(2.0)))
        .unwrap();
    rt.step().unwrap();
    assert_eq!(field(&mut rt, "player", "position.x"), 1.5);
    assert_eq!(rt.vfs().pending_reloads(), 1);

    let r = rt.step().unwrap();
    assert_eq!(r.reloads[0].applied_tick, 3);
    assert_eq!(field(&mut rt, "player", "position.x"), 2.5);
    assert_eq!(
        rt.snapshot().entities["player"].state["player_controller"]["steps"],
        Fixed::from_i64(4).unwrap()
    );
    assert_eq!(rt.vfs().asset_generation("player.script.json"), 2);

    rt.vfs_mut()
        .queue_reload(
            4,
            "remove",
            ReloadChange::RemoveOverlay {
                label: "patch".into(),
            },
        )
        .unwrap();
    rt.step().unwrap();
    assert_eq!(field(&mut rt, "player", "position.x"), 3.0);
    assert_eq!(rt.vfs().pending_reloads(), 0);
}

#[test]
fn rejected_transaction_is_atomic() {
    let mut rt = start(ReloadPolicy::Preserve);
    let mut reference = start(ReloadPolicy::Preserve);
    let before_content = rt.vfs().content_hash();
    let before_generation = rt.vfs().generation();
    rt.vfs_mut()
        .queue_transaction(ReloadTransaction {
            tick: 0,
            order: 0,
            label: "bad".into(),
            expected_generations: BTreeMap::new(),
            changes: vec![
                set("hud.ui.json", &demo_ui("Не должно появиться")),
                set("scene.json", &json!({"name": 123})),
            ],
        })
        .unwrap();
    let r = rt.step().unwrap();
    reference.step().unwrap();
    assert_eq!(r.reloads[0].status, ReloadStatus::Rejected);
    assert!(r.reloads[0].error.is_some());
    assert_eq!(rt.vfs().content_hash(), before_content);
    assert_eq!(rt.vfs().generation(), before_generation);
    assert_eq!(rt.snapshot().state_hash, reference.snapshot().state_hash);

    // Устаревшее ожидаемое поколение также отклоняется.
    let mut expected = BTreeMap::new();
    expected.insert("scene.json".to_owned(), 99);
    rt.vfs_mut()
        .queue_transaction(ReloadTransaction {
            tick: 1,
            order: 0,
            label: "stale".into(),
            expected_generations: expected,
            changes: vec![set("scene.json", &demo_scene(3.0, false))],
        })
        .unwrap();
    assert_eq!(rt.step().unwrap().reloads[0].status, ReloadStatus::Rejected);
    assert!(
        rt.vfs_mut()
            .queue_reload(0, "past", set("scene.json", &demo_scene(3.0, false)))
            .is_err()
    );
}

#[test]
fn reload_order_and_hashes_are_deterministic() {
    let run = |reverse: bool| {
        let mut rt = start(ReloadPolicy::Preserve);
        let mut items = vec![
            (0_u64, set("scene.json", &demo_scene(1.0, false))),
            (1_u64, set("scene.json", &demo_scene(3.0, false))),
        ];
        if reverse {
            items.reverse();
        }
        for (order, change) in items {
            rt.vfs_mut()
                .queue_transaction(ReloadTransaction {
                    tick: 0,
                    order,
                    label: format!("change-{order}"),
                    expected_generations: BTreeMap::new(),
                    changes: vec![change],
                })
                .unwrap();
        }
        rt.step().unwrap();
        let x = field(&mut rt, "player", "position.x");
        (x, rt.vfs().reload_hash(), rt.snapshot().state_hash)
    };
    let a = run(false);
    let b = run(true);
    assert_eq!(a, b);
    assert_eq!(a.0, 3.0);

    let mut s = demo_scenario();
    let a = run_scenario(&s, Path::new(".")).unwrap();
    s.reloads.reverse();
    let b = run_scenario(&s, Path::new(".")).unwrap();
    assert_eq!(a.reload_hash, b.reload_hash);
    assert_eq!(a.snapshot.state_hash, b.snapshot.state_hash);
    assert_eq!(a.rejected, 1);
    assert_eq!(a.journal.len(), 3);
    for pair in a.journal.windows(2) {
        assert_ne!(pair[0].reload_hash, pair[1].reload_hash);
    }
}

#[test]
fn file_watcher_applies_changes_only_on_boundary() {
    let dir = std::env::temp_dir().join(format!("gera-hot-reload-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, v: &Value| {
        std::fs::write(dir.join(name), serde_json::to_vec(v).unwrap()).unwrap();
    };
    write("scene.json", &demo_scene(0.5, false));
    write("hud.ui.json", &demo_ui("До"));
    write("player.script.json", &demo_script(1.0));

    let mut vfs = AssetVfs::new();
    vfs.mount_loose_dir(&dir);
    vfs.enable_hot_reload().unwrap();
    for name in ["scene.json", "hud.ui.json", "player.script.json"] {
        vfs.watch_asset(
            name.to_owned(),
            dir.join(name),
            ReloadKind::infer(name),
            false,
        )
        .unwrap();
    }
    let mut rt =
        HotRuntime::new(vfs, RuntimeBindings::default(), ReloadPolicy::Preserve, 42).unwrap();
    rt.step().unwrap();

    write("hud.ui.json", &demo_ui("После"));
    assert_eq!(rt.snapshot().ui_texts["title"], "До");
    assert_eq!(rt.vfs_mut().poll_watched(1).unwrap(), 1);
    rt.step().unwrap();
    assert_eq!(rt.snapshot().ui_texts["title"], "После");
    assert_eq!(rt.vfs_mut().poll_watched(2).unwrap(), 0);

    for tick in 2..14 {
        write("hud.ui.json", &demo_ui(&format!("Версия {tick}")));
        rt.vfs_mut().poll_watched(tick).unwrap();
        rt.step().unwrap();
    }
    assert_eq!(rt.vfs().asset_history("hud.ui.json").len(), 8);
    assert_eq!(field(&mut rt, "player", "position.x"), 7.0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn script_is_bitwise_deterministic_and_hash_ignores_formatting() {
    let script = demo_script(1.0);
    let p = compile(&script);
    let pretty = Program::parse(&serde_json::to_vec_pretty(&script).unwrap()).unwrap();
    assert_eq!(p.script_hash(), pretty.script_hash());
    assert_ne!(p.script_hash(), compile(&demo_script(2.0)).script_hash());
    assert_eq!(p.disassemble().len(), p.instruction_count());

    let mut a = start(ReloadPolicy::Preserve);
    let mut b = start(ReloadPolicy::Preserve);
    for tick in 0..20 {
        if tick == 3 {
            a.send_event("bonus", Fixed::from_i64(5).unwrap());
            b.send_event("bonus", Fixed::from_i64(5).unwrap());
        }
        let ra = a.step().unwrap();
        let rb = b.step().unwrap();
        assert_eq!(ra.events, rb.events);
        assert_eq!(a.snapshot().state_hash, b.snapshot().state_hash);
    }
    assert_eq!(field(&mut a, "player", "position.x"), 10.0);
    assert!(field(&mut a, "player", "score") > 45.0);
}

#[test]
fn fuel_exhaustion_and_division_errors_roll_back() {
    let mut rt = start(ReloadPolicy::Preserve);
    let infinite = json!({
        "name": "infinite",
        "fuel_per_entity": 40,
        "capabilities": {"write": ["score"], "emit": ["oops"]},
        "body": [
            {"id": "write_first", "op": "write", "field": "score", "value": 99},
            {"id": "emit_first", "op": "emit", "event": "oops", "value": 1},
            {"id": "loop_forever", "op": "while", "condition": 1, "body": []}
        ]
    });
    let p = compile(&infinite);
    let err = rt
        .vfs_mut()
        .queue_reload(0, "infinite", set("player.script.json", &infinite))
        .map(|_| rt.step().unwrap_err())
        .unwrap();
    assert!(err.contains("loop_forever"), "{err}");
    assert_eq!(field(&mut rt, "player", "score"), 0.0);
    assert!(rt.snapshot().pending_events.is_empty());
    assert_eq!(rt.event_count(), 0);
    assert_eq!(rt.tick(), 0);
    assert!(!p.script_hash().is_empty());

    let division = json!({
        "name": "division",
        "capabilities": {"write": ["score"]},
        "nodes": {"bad_divide": {"op": "binary", "kind": "div", "a": 1, "b": 0}},
        "body": [{"id": "w", "op": "write", "field": "score", "value": "bad_divide"}]
    });
    let mut rt2 = start(ReloadPolicy::Preserve);
    rt2.vfs_mut()
        .queue_reload(0, "division", set("player.script.json", &division))
        .unwrap();
    let err = rt2.step().unwrap_err();
    assert!(err.contains("bad_divide"), "{err}");
    assert_eq!(field(&mut rt2, "player", "score"), 0.0);
}

#[test]
fn compiler_rejects_cycles_missing_nodes_and_ungranted_access() {
    let base = |nodes: Value, body: Value| {
        json!({
            "name": "test",
            "capabilities": {"write": ["score"]},
            "nodes": nodes,
            "body": body
        })
    };
    let cycle = compile_err(&base(
        json!({"loop_node": {"op": "binary", "kind": "add", "a": "loop_node", "b": 1}}),
        json!([{"id": "w", "op": "write", "field": "score", "value": "loop_node"}]),
    ));
    assert_eq!(cycle.node, "loop_node");

    let missing = compile_err(&base(
        json!({}),
        json!([{"id": "missing_ref", "op": "write", "field": "score", "value": "nothing"}]),
    ));
    assert_eq!(missing.node, "missing_ref");

    let denied = compile_err(&base(
        json!({"secret_read": {"op": "read", "field": "speed"}}),
        json!([{"id": "w", "op": "write", "field": "score", "value": "secret_read"}]),
    ));
    assert_eq!(denied.node, "secret_read");

    let unknown = json!({"name": "test", "body": [], "filesystem": true});
    assert!(Program::parse(&serde_json::to_vec(&unknown).unwrap()).is_err());
}

#[test]
fn fixed_point_operators_and_loops() {
    let cases = [
        ("add", 7.5, 2.0, 9.5),
        ("sub", 7.5, 2.0, 5.5),
        ("mul", 7.5, 2.0, 15.0),
        ("div", 7.5, 2.0, 3.75),
        ("rem", 7.5, 2.0, 1.5),
        ("min", 7.5, 2.0, 2.0),
        ("max", 7.5, 2.0, 7.5),
        ("eq", 2.0, 2.0, 1.0),
        ("ne", 2.0, 2.0, 0.0),
        ("lt", 1.0, 2.0, 1.0),
        ("le", 2.0, 2.0, 1.0),
        ("le", 3.0, 2.0, 0.0),
        ("gt", 2.0, 2.0, 0.0),
        ("gt", 3.0, 2.0, 1.0),
        ("ge", 2.0, 2.0, 1.0),
        ("ge", 1.0, 2.0, 0.0),
        ("and", 1.0, 0.0, 0.0),
        ("or", 1.0, 0.0, 1.0),
    ];
    for (kind, a, b, want) in cases {
        let s = json!({
            "name": "ops",
            "capabilities": {"read": ["score"], "write": ["score"]},
            "state": {"n": 0},
            "nodes": {
                "calc": {"op": "binary", "kind": kind, "a": a, "b": b},
                "n": {"op": "get_state", "name": "n"},
                "inc": {"op": "binary", "kind": "add", "a": "n", "b": 0.25},
                "total": {"op": "binary", "kind": "add", "a": "calc", "b": "n"}
            },
            "body": [
                {"id": "repeat", "op": "repeat", "count": 4,
                 "body": [{"id": "inc_state", "op": "set_state", "name": "n", "value": "inc"}]},
                {"id": "w", "op": "write", "field": "score", "value": "total"}
            ]
        });
        let mut rt = start(ReloadPolicy::Preserve);
        rt.vfs_mut()
            .queue_reload(0, "ops", set("player.script.json", &s))
            .unwrap();
        rt.step().unwrap();
        assert_eq!(field(&mut rt, "player", "score"), want + 1.0, "{kind}");
    }
}

#[test]
fn exported_schema_is_draft_2020_12() {
    assert_eq!(
        script_json_schema()["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(
        reload_json_schema()["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
}
