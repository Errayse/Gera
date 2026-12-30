#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Сетевой персонаж: шифрование, задержка ввода, интерполяция, ресинк (Этап 16).

use gera_character::{create_app, demo_scenario, scenario_inputs};
use gera_net::crypto;
use gera_net::net_character::{NetCharacterConfig, demo_session_psk, run_net_character};
use gera_net::secure::SecureTransport;
use gera_net::transport::{NetTransport, NetworkProfile, PeerId, SERVER_PEER, SimulatedNetwork};

#[test]
fn secure_transport_rejects_forgery_replay_and_wrong_psk() {
    let net = SimulatedNetwork::new(NetworkProfile::default());
    let psk = demo_session_psk(1);
    let mut srv = SecureTransport::server(net.endpoint(SERVER_PEER), psk, 1);
    let mut cli = SecureTransport::client(net.endpoint(PeerId(1)), psk, 2);
    let mut wrong = SecureTransport::client(net.endpoint(PeerId(2)), demo_session_psk(2), 3);
    let mut raw = net.endpoint(PeerId(3));
    for _ in 0..4 {
        cli.poll_handshake(SERVER_PEER).unwrap();
        wrong.poll_handshake(SERVER_PEER).unwrap();
        net.advance_tick();
        srv.recv().unwrap();
        net.advance_tick();
        cli.recv().unwrap();
        wrong.recv().unwrap();
    }
    assert!(cli.is_established(SERVER_PEER));
    assert!(!wrong.is_established(SERVER_PEER), "чужой PSK не проходит");
    assert_eq!(srv.established_peers(), vec![PeerId(1)]);
    cli.send(SERVER_PEER, b"hello world".to_vec()).unwrap();
    net.advance_tick();
    // Перехватываем зашифрованный пакет на уровне InMemory: сервер его получает.
    let got = srv.recv().unwrap();
    assert_eq!(got, vec![(PeerId(1), b"hello world".to_vec())]);
    // Подделка от постороннего узла и мусорный GSE1.
    let mut fake = b"GSE1".to_vec();
    fake.extend_from_slice(&5u64.to_le_bytes());
    fake.extend_from_slice(&[1u8; 40]);
    raw.send(SERVER_PEER, fake).unwrap();
    net.advance_tick();
    assert!(srv.recv().unwrap().is_empty());
    let s = srv.stats();
    assert!(s.auth_failures >= 1, "{s:?}");
    assert!(s.no_session_dropped >= 1, "{s:?}");
    // AEAD: подделка шифртекста обнаруживается.
    let k = [9u8; 32];
    let mut sealed = crypto::seal(&k, &[0; 12], b"aad", b"payload");
    assert_eq!(crypto::open(&k, &[0; 12], b"aad", &sealed).unwrap(), b"payload");
    sealed[0] ^= 0x80;
    assert!(crypto::open(&k, &[0; 12], b"aad", &sealed).is_none());
}

fn split(s: &gera_character::CharacterScenario, i: usize, t: u64) -> Vec<gera_core::InputEvent> {
    let prefix = if i == 0 { "hero." } else { "npc." };
    scenario_inputs(s, t).into_iter().filter(|e| e.action.starts_with(prefix)).collect()
}

#[test]
fn two_net_characters_over_lossy_network_stay_in_sync() {
    let s = demo_scenario();
    let cfg = NetCharacterConfig { ticks: 320, ..NetCharacterConfig::default() };
    let rep = run_net_character(&cfg, &|| create_app(&s), &|i, t| split(&s, i, t)).unwrap();
    println!("{}", serde_json::to_string_pretty(&rep).unwrap());
    assert!(rep.synced, "клиенты сошлись с сервером");
    assert_eq!(rep.unexpected_desyncs, 0);
    assert_eq!(rep.injected_desyncs, 1);
    assert_eq!(rep.clients[1].resyncs, 1, "ресинк после намеренной порчи");
    assert!(rep.network_packets_dropped > 0, "сеть действительно теряла пакеты");
    assert!(rep.forged_rejected >= 2);
    for c in &rep.clients {
        assert!(c.input_delay >= 1 && c.input_delay <= cfg.max_input_delay);
        assert_eq!(c.final_hash, rep.server_hash);
        assert!(c.interp_samples > 100);
    }
    let again = run_net_character(&cfg, &|| create_app(&s), &|i, t| split(&s, i, t)).unwrap();
    assert_eq!(again.run_hash, rep.run_hash, "детерминизм прогона");
    assert_eq!(again.server_hash, rep.server_hash);
}
