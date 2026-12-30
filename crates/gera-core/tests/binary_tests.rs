#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Бинарные контрольные точки GCP1 и реплеи GRP1 (Этап 15).

use gera_core::replay::{ReplayRecorder, decode_replay, encode_replay, verify_replay};
use gera_core::{Aabb3d, EntitySpawn, GeraApp, GeraConfig, InputEvent, Transform3d};
use gera_schema::{AudioSpec, MechanicSpec};

fn app() -> GeraApp {
    let mut app = GeraApp::headless(GeraConfig { seed: 7, ..GeraConfig::default() }).unwrap();
    app.spawn_entity(EntitySpawn {
        transform: Transform3d { position: [0.0, -0.5, 0.0], ..Transform3d::default() },
        local_aabb: Aabb3d { min: [-10.0, -0.5, -10.0], max: [10.0, 0.5, 10.0] },
        ..EntitySpawn::new("floor")
    })
    .unwrap();
    app.spawn_entity(EntitySpawn {
        transform: Transform3d { position: [0.0, 3.0, 0.0], ..Transform3d::default() },
        local_aabb: Aabb3d { min: [-0.5; 3], max: [0.5; 3] },
        dynamic: true,
        velocity: Some([0.5, 0.0, 0.0]),
        ..EntitySpawn::new("crate")
    })
    .unwrap();
    let audio: AudioSpec = serde_json::from_value(serde_json::json!({
        "sfx": [{ "name": "beep", "layers": [{ "frequency": 440.0, "duration": 0.5 }] }]
    }))
    .unwrap();
    app.configure_audio(Some(&audio));
    let m: MechanicSpec = serde_json::from_value(serde_json::json!({
        "name": "beep_on_fire", "trigger": { "kind": "on_input", "action": "fire" },
        "actions": [{ "kind": "play_sfx", "sfx": "beep" }, { "kind": "emit_event", "name": "fired" }]
    }))
    .unwrap();
    app.register_mechanic(m);
    app
}

fn input(tick: u64, pressed: bool) -> InputEvent {
    InputEvent { tick, action: "fire".to_owned(), pressed, axis: Some([0.25, -1.0]), client_id: Some(3) }
}

fn script(t: u64) -> Vec<InputEvent> {
    match t {
        10 | 40 => vec![input(t, true)],
        12 | 42 => vec![input(t, false)],
        _ => Vec::new(),
    }
}

#[test]
fn gcp1_roundtrip_continues_bit_identically_with_audio() {
    let mut a = app();
    for t in 0..30 {
        for i in script(t) {
            a.inject_input(i);
        }
        a.step_tick();
    }
    let bytes = a.save_binary_checkpoint().unwrap();
    assert_eq!(&bytes[..4], b"GCP1");
    let cp = a.decode_binary_checkpoint(&bytes).unwrap();
    assert!(cp.audio.is_some(), "аудио в точке");
    assert_eq!(cp.clock.tick, 30);

    let mut b = app();
    b.restore_binary_checkpoint(&bytes).unwrap();
    assert_eq!(b.unified_state_hash(), a.unified_state_hash());
    for t in 30..90 {
        for i in script(t) {
            a.inject_input(i.clone());
            b.inject_input(i);
        }
        a.step_tick();
        b.step_tick();
        assert_eq!(a.unified_state_hash(), b.unified_state_hash(), "тик {t}");
    }
    assert_eq!(a.audio_inspection(), b.audio_inspection());
    // Кодирование детерминировано.
    assert_eq!(a.save_binary_checkpoint().unwrap(), b.save_binary_checkpoint().unwrap());
}

#[test]
fn gcp1_rejects_corruption_and_truncation() {
    let mut a = app();
    a.step_ticks(20);
    let bytes = a.save_binary_checkpoint().unwrap();
    for pos in [4, bytes.len() / 3, bytes.len() / 2, bytes.len() - 9] {
        let mut bad = bytes.clone();
        bad[pos] ^= 0x41;
        assert!(a.decode_binary_checkpoint(&bad).is_err(), "порча в {pos}");
    }
    assert!(a.decode_binary_checkpoint(&bytes[..bytes.len() / 2]).is_err());
    assert!(a.decode_binary_checkpoint(b"GCP1").is_err());
}

#[test]
fn grp1_replay_records_and_verifies() {
    let mut a = app();
    let mut rec = ReplayRecorder::start(&a).unwrap();
    for t in 0..80 {
        rec.step(&mut a, &script(t));
    }
    let replay = rec.finish();
    let bytes = encode_replay(&replay);
    assert_eq!(&bytes[..4], b"GRP1");
    let back = decode_replay(&bytes).unwrap();
    assert_eq!(back, replay);
    let mut fresh = app();
    let rep = verify_replay(&mut fresh, &back).unwrap();
    assert!(rep.matched && rep.first_mismatch.is_none(), "{rep:?}");
    assert_eq!(rep.final_hash, format!("{:016x}", a.unified_state_hash()));

    // Подменённый ввод обнаруживается на первом расходящемся тике.
    let mut tampered = back.clone();
    tampered.frames[40].inputs.clear();
    let mut fresh = app();
    let rep = verify_replay(&mut fresh, &tampered).unwrap();
    assert!(!rep.matched);
    assert_eq!(rep.first_mismatch, Some(40));
    let mut bad = bytes.clone();
    let n = bad.len();
    bad[n - 12] ^= 1;
    assert!(decode_replay(&bad).is_err());
}
