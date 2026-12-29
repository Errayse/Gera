#![allow(clippy::expect_used)]

use std::collections::BTreeMap;

use gera_core::{GeraConfig, InputEvent};
use gera_net::{
    BitReader, BitWriter, EntityNetState, InterestConfig, InterestManager, NetClient, NetServer,
    NetSimConfig, NetTransport, NetworkProfile, PacketHeader, PeerId, SERVER_PEER,
    SimulatedNetwork, UdpTransport, apply_delta_snapshot, decode_server_snapshot,
    encode_server_snapshot, run_net_simulation,
};
use gera_scene::spawn_scene_headless_with_config;
use gera_schema::SceneSpec;

fn sample_scene() -> SceneSpec {
    let json = r#"{
        "schema_version": "0.1",
        "name": "net_test_arena",
        "gravity": [0, -9.81, 0],
        "entities": [
            {
                "name": "floor",
                "tags": ["ground", "static"],
                "transform": { "position": [0, 0, 0] },
                "mesh": { "kind": "plane", "size": [32, 32] },
                "collider": { "shape": "auto" }
            },
            {
                "name": "player_a",
                "tags": ["actor"],
                "place": { "on": "@floor", "align": "center", "offset": [-2, 0, 0] },
                "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] },
                "collider": { "shape": "auto" }
            },
            {
                "name": "player_b",
                "tags": ["actor"],
                "place": { "on": "@floor", "align": "center", "offset": [2, 0, 0] },
                "mesh": { "kind": "box", "size": [0.8, 1.6, 0.8] },
                "collider": { "shape": "auto" }
            }
        ],
        "mechanics": [
            {
                "name": "move_a",
                "trigger": { "kind": "on_input", "action": "move_a", "selector": "@player_a" },
                "actions": [{ "kind": "move", "target": "@player_a", "velocity": [0, 0, -4.0] }]
            },
            {
                "name": "move_b",
                "trigger": { "kind": "on_input", "action": "move_b", "selector": "@player_b" },
                "actions": [{ "kind": "move", "target": "@player_b", "velocity": [0, 0, 3.0] }]
            }
        ]
    }"#;
    serde_json::from_str(json).expect("valid test scene JSON")
}

#[test]
fn bit_writer_reader_and_quantization_roundtrip() {
    let mut w = BitWriter::new();
    w.write_bool(true);
    w.write_bool(false);
    w.write_bits(0b10110, 5);
    w.write_u16(0xBEEF);
    w.write_u32(0x1234_5678);
    w.write_quantized_f32(12.345, -512.0, 512.0, 22);
    w.write_str("gera-net");
    let bytes = w.finish();

    let mut r = BitReader::new(&bytes);
    assert!(r.read_bool().expect("bool 1"));
    assert!(!r.read_bool().expect("bool 2"));
    assert_eq!(r.read_bits(5).expect("bits"), 0b10110);
    assert_eq!(r.read_u16().expect("u16"), 0xBEEF);
    assert_eq!(r.read_u32().expect("u32"), 0x1234_5678);
    let q = r.read_quantized_f32(-512.0, 512.0, 22).expect("quant");
    assert!((q - 12.345).abs() < 0.001, "quantized error too large: {q}");
    assert_eq!(r.read_str().expect("str"), "gera-net");
}

#[test]
fn delta_compression_saves_bandwidth_against_baseline() {
    let mut baseline = BTreeMap::new();
    for id in 1..=50u64 {
        baseline.insert(
            id,
            EntityNetState {
                id,
                position: [id as f32, 0.0, -(id as f32)],
                rotation_deg: [0.0, 0.0, 0.0],
                velocity: None,
            },
        );
    }
    let mut current = baseline.clone();
    // Only 2 entities move out of 50.
    if let Some(e) = current.get_mut(&1) {
        e.position[0] += 1.5;
        e.velocity = Some([1.5, 0.0, 0.0]);
    }
    if let Some(e) = current.get_mut(&2) {
        e.position[2] -= 0.75;
    }

    let hdr = PacketHeader {
        tick: 10,
        seq: 10,
        ack: 9,
        ack_bits: 0b1111,
    };
    let (bytes, stats) = encode_server_snapshot(hdr, Some(9), Some(&baseline), &current, 0xABCD);
    assert_eq!(stats.changed_entities, 2);
    assert_eq!(stats.total_entities, 50);
    assert!(
        stats.compression_ratio > 20.0,
        "expected >20x delta compression, got {:.2}x",
        stats.compression_ratio
    );

    let decoded = decode_server_snapshot(&bytes).expect("decode snapshot");
    let rebuilt = apply_delta_snapshot(&decoded, Some(&baseline)).expect("apply delta");
    assert_eq!(rebuilt.len(), 50);
    assert!((rebuilt[&1].position[0] - 2.5).abs() < 0.001);
    assert!((rebuilt[&2].position[2] - (-2.75)).abs() < 0.001);
}

#[test]
fn lossless_sync_converges_identically() {
    let scene = sample_scene();
    let inputs = vec![
        InputEvent {
            tick: 0,
            action: "move_a".to_owned(),
            pressed: true,
            axis: None,
            client_id: Some(0),
        },
        InputEvent {
            tick: 0,
            action: "move_b".to_owned(),
            pressed: true,
            axis: None,
            client_id: Some(1),
        },
    ];
    let cfg = NetSimConfig {
        clients: 2,
        ticks: 20,
        budget_ticks: 15,
        network: NetworkProfile::default(),
        ..NetSimConfig::default()
    };
    let report = run_net_simulation(&scene, &inputs, &cfg).expect("net sim");
    assert!(report.converged, "expected lossless convergence: {report:?}");
    assert_eq!(report.client_hashes.len(), 2);
    assert_eq!(report.client_hashes[0], report.server_hash);
    assert_eq!(report.client_hashes[1], report.server_hash);
    assert!(report.delta_compression_ratio > 1.5);
}

#[test]
fn converges_under_latency_jitter_and_10pct_packet_loss() {
    let scene = sample_scene();
    let inputs = vec![
        InputEvent {
            tick: 0,
            action: "move_a".to_owned(),
            pressed: true,
            axis: None,
            client_id: Some(0),
        },
        InputEvent {
            tick: 2,
            action: "move_b".to_owned(),
            pressed: true,
            axis: None,
            client_id: Some(1),
        },
        InputEvent {
            tick: 12,
            action: "move_a".to_owned(),
            pressed: false,
            axis: None,
            client_id: Some(0),
        },
    ];
    let cfg = NetSimConfig {
        clients: 2,
        ticks: 25,
        budget_ticks: 40,
        network: NetworkProfile {
            latency_ticks: 3,
            jitter_ticks: 2,
            packet_loss_pct: 10.0,
            duplicate_pct: 5.0,
            reorder_pct: 5.0,
            seed: 777,
        },
        ..NetSimConfig::default()
    };
    let report = run_net_simulation(&scene, &inputs, &cfg).expect("impaired net sim");
    assert!(
        report.converged,
        "expected convergence under 10% loss + latency + jitter: {report:?}"
    );
    assert!(report.packets_dropped > 0, "expected some dropped packets");
    assert!(report.rollback_count > 0, "expected rollbacks under latency");
    for h in &report.client_hashes {
        assert_eq!(h, &report.server_hash);
    }
}

#[test]
fn rollback_reconciles_diverged_client_prediction() {
    let scene = sample_scene();
    let net = SimulatedNetwork::new(NetworkProfile {
        latency_ticks: 2,
        ..NetworkProfile::default()
    });
    let app_cfg = GeraConfig {
        fixed_hz: 60,
        seed: 11,
        gravity: [0.0, -9.81, 0.0],
        schedule_shuffle_seed: None,
    };
    let (srv_app, _) = spawn_scene_headless_with_config(&scene, app_cfg).expect("srv");
    let (cli_app, _) = spawn_scene_headless_with_config(&scene, app_cfg).expect("cli");
    let mut server = NetServer::new(
        srv_app,
        net.endpoint(SERVER_PEER),
        InterestConfig {
            enabled: false,
            ..InterestConfig::default()
        },
    );
    let p1 = PeerId(1);
    server.register_client(p1);
    let mut client = NetClient::new(0, cli_app, net.endpoint(p1));

    // Step 3 ticks, then deliberately corrupt client's local player_a position to force misprediction.
    for _ in 0..3 {
        client.step_and_sync(&[]).expect("cli step");
        server.step_and_broadcast().expect("srv step");
        net.advance_tick();
    }
    if let Some(id) = client.app().entity_by_name("player_a") {
        let mut tr = client
            .app()
            .entity_snapshot(id)
            .expect("snap")
            .transform;
        tr.position[0] += 5.0;
        client
            .app_mut()
            .set_entity_transform(id, tr)
            .expect("corrupt pos");
    }

    for _ in 0..12 {
        client.step_and_sync(&[]).expect("cli step");
        server.step_and_broadcast().expect("srv step");
        net.advance_tick();
    }
    assert!(
        client.rollback_count() >= 1,
        "expected rollback on misprediction"
    );
    assert_eq!(client.state_hash(), server.state_hash());
}

#[test]
fn chunk_interest_management_filters_distant_entities() {
    let mgr = InterestManager::new(InterestConfig {
        chunk_size: 10.0,
        view_radius_chunks: 1,
        enabled: true,
    });
    let mut entities = BTreeMap::new();
    entities.insert(
        1,
        EntityNetState {
            id: 1,
            position: [2.0, 0.0, 3.0],
            rotation_deg: [0.0; 3],
            velocity: None,
        },
    );
    entities.insert(
        2,
        EntityNetState {
            id: 2,
            position: [12.0, 0.0, 5.0],
            rotation_deg: [0.0; 3],
            velocity: None,
        },
    );
    entities.insert(
        3,
        EntityNetState {
            id: 3,
            position: [45.0, 0.0, 0.0],
            rotation_deg: [0.0; 3],
            velocity: None,
        },
    );
    let visible = mgr.filter_entities([0.0, 0.0, 0.0], &entities);
    assert!(visible.contains_key(&1));
    assert!(visible.contains_key(&2));
    assert!(!visible.contains_key(&3));
}

#[test]
fn udp_transport_loopback_roundtrip() {
    let mut srv = UdpTransport::bind(SERVER_PEER, "127.0.0.1:0").expect("bind server");
    let mut cli = UdpTransport::bind(PeerId(1), "127.0.0.1:0").expect("bind client");
    let srv_addr = srv.local_addr().expect("srv addr");
    let cli_addr = cli.local_addr().expect("cli addr");
    srv.register_peer(PeerId(1), cli_addr);
    cli.register_peer(SERVER_PEER, srv_addr);

    cli.send(SERVER_PEER, b"hello-gera-net".to_vec())
        .expect("cli send");
    // Brief poll loop for loopback kernel delivery.
    let mut received = Vec::new();
    for _ in 0..50 {
        received = srv.recv().expect("srv recv");
        if !received.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].0, PeerId(1));
    assert_eq!(received[0].1, b"hello-gera-net");
}

#[test]
fn net_simulation_is_100_percent_deterministic() {
    let scene = sample_scene();
    let inputs = vec![
        InputEvent {
            tick: 0,
            action: "move_a".to_owned(),
            pressed: true,
            axis: None,
            client_id: Some(0),
        },
        InputEvent {
            tick: 3,
            action: "move_b".to_owned(),
            pressed: true,
            axis: None,
            client_id: Some(1),
        },
    ];
    let cfg = NetSimConfig {
        clients: 2,
        ticks: 20,
        budget_ticks: 30,
        network: NetworkProfile {
            latency_ticks: 2,
            jitter_ticks: 1,
            packet_loss_pct: 10.0,
            duplicate_pct: 3.0,
            reorder_pct: 5.0,
            seed: 999,
        },
        ..NetSimConfig::default()
    };
    let r1 = run_net_simulation(&scene, &inputs, &cfg).expect("run 1");
    let r2 = run_net_simulation(&scene, &inputs, &cfg).expect("run 2");
    assert_eq!(r1.server_hash, r2.server_hash);
    assert_eq!(r1.client_hashes, r2.client_hashes);
    assert_eq!(r1.packets_sent, r2.packets_sent);
    assert_eq!(r1.packets_dropped, r2.packets_dropped);
    assert_eq!(r1.bytes_sent, r2.bytes_sent);
    assert_eq!(r1.rollback_count, r2.rollback_count);
    assert_eq!(r1.ticks_to_converge, r2.ticks_to_converge);
}
