use std::fmt::Display;
use std::io::{Read, Write};
use std::net::TcpStream;

use gera_core::{Aabb3d, EntitySpawn, GeraApp, InputEvent, Transform3d};
use gera_inspect::{
    ContactKind, GeraInspector, Mutation, SpatialLintConfig, handle_json_rpc, lint_spatial,
    serve_http_n,
};
use serde_json::{Value, json};

fn must<T, E: Display>(res: Result<T, E>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("unexpected error: {e}"),
    }
}

fn make_test_inspector() -> GeraInspector {
    let mut app = must(GeraApp::headless_default());

    let mut floor = EntitySpawn::new("floor");
    floor.tags = vec!["static".to_owned(), "ground".to_owned()];
    floor.local_aabb = Aabb3d::new([-10.0, 0.0, -10.0], [10.0, 0.0, 10.0]);
    let _ = must(app.spawn_entity(floor));

    let mut player = EntitySpawn::new("player");
    player.tags = vec!["actor".to_owned()];
    player.transform.position = [0.0, 0.9, 0.0];
    player.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.35, 0.9, 0.35]);
    player.velocity = Some([1.5, 0.0, 0.0]);
    player.components.insert("health".to_owned(), json!(100));
    let _ = must(app.spawn_entity(player));

    GeraInspector::new(app)
}

#[test]
fn delta_first_observe_reports_only_changed_fields() {
    let mut insp = make_test_inspector();

    let step = insp.step(10);
    assert_eq!(step.tick, 10);

    // Observing tag:actor since tick 0 should show only player's changed transform & aabb (not tags/components)
    let delta = must(insp.observe(0, Some("tag:actor")));
    assert_eq!(delta.from_tick, 0);
    assert_eq!(delta.to_tick, 10);
    assert!(delta.spawned.is_empty());
    assert!(delta.despawned.is_empty());
    assert_eq!(delta.changed.len(), 1);
    assert_eq!(delta.changed[0].name, "player");
    assert!(delta.changed[0].transform.is_some());
    assert!(delta.changed[0].aabb.is_some());
    assert!(delta.changed[0].tags.is_none());
    assert!(delta.changed[0].components.is_none());

    // Observing since current tick returns empty delta
    let empty_delta = must(insp.observe(10, Some("tag:actor")));
    assert!(empty_delta.spawned.is_empty());
    assert!(empty_delta.despawned.is_empty());
    assert!(empty_delta.changed.is_empty());
}

#[test]
fn mutate_snapshot_and_restore_are_transactional() {
    let mut insp = make_test_inspector();
    let cp_id = insp.snapshot();

    let _ = must(insp.mutate(Mutation::SetComponent {
        target: "@player".to_owned(),
        component: "health".to_owned(),
        value: json!(50),
    }));
    let _ = must(insp.mutate(Mutation::Spawn {
        entity: Box::new(EntitySpawn::new("crate_1")),
    }));
    let _ = insp.step(5);

    let q_before = must(insp.query("*", None));
    assert_eq!(q_before.count, 3);
    assert_eq!(q_before.tick, 5);

    must(insp.restore(cp_id));
    let q_after = must(insp.query("@player", Some(&["components".to_owned()])));
    assert_eq!(q_after.tick, 0);
    assert_eq!(q_after.count, 1);
    assert_eq!(
        q_after.entities[0]
            .components
            .as_ref()
            .and_then(|c| c.get("health")),
        Some(&json!(100))
    );
    assert_eq!(must(insp.query("*", None)).count, 2);
}

#[test]
fn spatial_contact_graph_classifies_all_four_states() {
    let mut app = must(GeraApp::headless_default());

    let mut base = EntitySpawn::new("base");
    base.local_aabb = Aabb3d::new([-1.0, 0.0, -1.0], [1.0, 1.0, 1.0]);
    let _ = must(app.spawn_entity(base));

    let mut touching = EntitySpawn::new("touching");
    touching.transform.position = [0.0, 1.5, 0.0];
    touching.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.5, 0.5, 0.5]);
    let _ = must(app.spawn_entity(touching));

    let mut intersecting = EntitySpawn::new("intersecting");
    intersecting.transform.position = [0.2, 0.5, 0.0];
    intersecting.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.5, 0.5, 0.5]);
    let _ = must(app.spawn_entity(intersecting));

    let mut hovering = EntitySpawn::new("hovering");
    hovering.transform.position = [0.0, 1.25 + 0.5, 0.0];
    hovering.local_aabb = Aabb3d::from_center_half_extents([0.0, 0.0, 0.0], [0.2, 0.5, 0.2]);
    // Put hovering offset in X so it's 0.25m above base and disjoint from touching
    hovering.transform.position = [0.8, 1.75, 0.0];
    let _ = must(app.spawn_entity(hovering));

    let mut far = EntitySpawn::new("far");
    far.transform.position = [20.0, 0.0, 0.0];
    let _ = must(app.spawn_entity(far));

    let report = lint_spatial(&app.snapshot(), None, SpatialLintConfig::default());
    assert!(
        report
            .intersecting
            .iter()
            .any(|c| (c.a == "base" && c.b == "intersecting") && c.kind == ContactKind::Intersecting)
    );
    assert!(
        report
            .contacts
            .iter()
            .any(|c| (c.a == "base" && c.b == "touching") && c.kind == ContactKind::Contact)
    );
    assert!(
        report
            .near_gaps
            .iter()
            .any(|c| (c.a == "base" && c.b == "hovering") && c.kind == ContactKind::NearGap)
    );
    assert!(
        !report
            .intersecting
            .iter()
            .chain(&report.contacts)
            .chain(&report.near_gaps)
            .any(|c| c.a == "far" || c.b == "far")
    );
}

#[test]
fn json_rpc_and_brp_methods_work_end_to_end() {
    let mut insp = make_test_inspector();

    // rpc.discover
    let disc: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        r#"{"jsonrpc":"2.0","id":1,"method":"rpc.discover"}"#,
    )));
    assert!(disc["result"]["methods"].is_array());

    // gera.snapshot -> gera.step -> gera.observe -> gera.restore
    let snap_resp: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        r#"{"jsonrpc":"2.0","id":2,"method":"gera.snapshot"}"#,
    )));
    let cp_id = snap_resp["result"]["snapshot_id"].as_u64().unwrap_or(0);
    assert!(cp_id > 0);

    let _ = handle_json_rpc(
        &mut insp,
        r#"{"jsonrpc":"2.0","id":3,"method":"gera.step","params":{"ticks":6}}"#,
    );

    let obs_resp: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        r#"{"jsonrpc":"2.0","id":4,"method":"gera.observe","params":{"since_tick":0,"selector":"tag:actor"}}"#,
    )));
    assert_eq!(obs_resp["result"]["to_tick"], 6);
    assert_eq!(obs_resp["result"]["changed"][0]["name"], "player");

    // BRP world.list_components & world.get_components
    let list_resp: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        r#"{"jsonrpc":"2.0","id":5,"method":"world.list_components"}"#,
    )));
    assert!(list_resp["result"]["components"].is_array());

    let get_resp: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        r#"{"jsonrpc":"2.0","id":6,"method":"world.get_components","params":{"entity":2,"components":["health"]}}"#,
    )));
    assert_eq!(get_resp["result"]["components"]["health"], 100);

    // gera.inject_input
    let input_req = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "gera.inject_input",
        "params": InputEvent {
            tick: 6,
            action: "jump".to_owned(),
            pressed: true,
            axis: None,
            client_id: None,
        }
    });
    let inj_resp: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        &input_req.to_string(),
    )));
    assert_eq!(inj_resp["result"]["ok"], true);

    // gera.restore
    let rest_req = json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "gera.restore",
        "params": { "snapshot_id": cp_id }
    });
    let rest_resp: Value = must(serde_json::from_str(&handle_json_rpc(
        &mut insp,
        &rest_req.to_string(),
    )));
    assert_eq!(rest_resp["result"]["tick"], 0);
}

#[test]
fn http_server_loopback_round_trip() {
    let mut insp = make_test_inspector();
    let listener = must(std::net::TcpListener::bind("127.0.0.1:0"));
    let addr = must(listener.local_addr());

    let client = std::thread::spawn(move || {
        let body = r#"{"jsonrpc":"2.0","id":42,"method":"gera.query","params":{"selector":"@player","fields":["transform","tags"]}}"#;
        let req = format!(
            "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let mut stream = must(TcpStream::connect(addr));
        must(stream.write_all(req.as_bytes()));
        must(stream.flush());
        let mut raw = String::new();
        let _ = must(stream.read_to_string(&mut raw));
        raw
    });

    must(serve_http_n(&mut insp, &listener, 1));
    let raw = match client.join() {
        Ok(s) => s,
        Err(_) => panic!("client thread panicked"),
    };

    assert!(raw.starts_with("HTTP/1.1 200 OK"));
    let json_part = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    let parsed: Value = must(serde_json::from_str(json_part));
    assert_eq!(parsed["id"], 42);
    assert_eq!(parsed["result"]["count"], 1);
    assert_eq!(parsed["result"]["entities"][0]["name"], "player");
}

#[test]
fn mutate_transform_and_lint_spatial_via_inspector() {
    let mut insp = make_test_inspector();
    let _ = must(insp.mutate(Mutation::SetTransform {
        target: "@player".to_owned(),
        transform: Transform3d {
            position: [0.0, 0.9, 0.0],
            ..Default::default()
        },
    }));
    let report = must(insp.lint_spatial(Some("tag:actor")));
    assert!(report.intersecting.is_empty());
    assert_eq!(report.contacts.len(), 1);
}
