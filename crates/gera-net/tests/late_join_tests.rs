#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Поздний вход, фрагментация и единый rollback по UDP loopback (Этап 15).

use gera_character::{create_app, demo_scenario, scenario_inputs};
use gera_net::rollback::RollbackServer;
use gera_net::session::{
    InputPacket, LateJoinConfig, decode_input_packet, decode_late_join, encode_input_packet, encode_late_join,
    run_udp_late_join,
};

#[test]
fn late_join_snapshot_roundtrip_and_corruption() {
    let s = demo_scenario();
    let mut server = RollbackServer::new(create_app(&s).unwrap(), 32);
    for t in 0..50 {
        server.step(&scenario_inputs(&s, t)).unwrap();
    }
    let snap = server.late_join_snapshot().unwrap();
    let bytes = encode_late_join(&snap);
    assert_eq!(decode_late_join(&bytes).unwrap(), snap);
    let mut bad = bytes.clone();
    bad[20] ^= 1;
    assert!(decode_late_join(&bad).is_err());
    let c = gera_net::rollback::RollbackClient::join(create_app(&s).unwrap(), &snap, 32).unwrap();
    assert_eq!(c.app().unified_state_hash(), server.app().unified_state_hash());

    let p = InputPacket { client_tick: 7, inputs: scenario_inputs(&s, 10) };
    assert_eq!(decode_input_packet(&encode_input_packet(&p)).unwrap(), p);
}

#[test]
fn udp_loopback_late_join_converges() {
    let s = demo_scenario();
    let cfg = LateJoinConfig { ticks: 200, join_tick: 90, ..LateJoinConfig::default() };
    let rep = run_udp_late_join(&cfg, &|| create_app(&s), &|t| scenario_inputs(&s, t)).unwrap();
    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
    assert!(rep.synced, "клиенты сошлись с сервером");
    assert_eq!(rep.desyncs, 0);
    assert!(rep.snapshot_fragments > 1, "снимок фрагментирован");
    assert!(rep.nacks >= 1 && rep.fragments_resent >= 1, "пропуск восстановлен через GNK1");
    assert!(rep.clients.iter().all(|c| c.final_hash == rep.server_hash));
}
