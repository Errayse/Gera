#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Детерминизм персонажа, GCP1/GRP1, анимация и ragdoll (Этап 15).

use gera_character::{CharacterRuntime, create_app, decode_state, demo_scenario, encode_state, run_scenario, scenario_inputs};

#[test]
fn demo_double_run_is_bit_identical() {
    let s = demo_scenario();
    let (a, art_a) = run_scenario(&s).unwrap();
    let (b, art_b) = run_scenario(&s).unwrap();
    println!("{}", serde_json::to_string_pretty(&a).unwrap());
    assert_eq!(a, b);
    assert_eq!(art_a.checkpoint, art_b.checkpoint);
    assert_eq!(art_a.replay, art_b.replay);
    assert_eq!(a.state_sha256.len(), 64);
    assert!(a.jumps >= 1, "прыжок");
    assert!(a.landings >= 1, "приземление");
    assert!(a.ragdoll_ticks > 0, "ragdoll");
    for st in ["idle", "locomotion", "jump", "ragdoll"] {
        assert!(a.anim_states_visited.iter().any(|v| v == st), "состояние {st}: {:?}", a.anim_states_visited);
    }
    assert!(a.replay_matched, "реплей");
    assert!(a.mid_resume_matched, "возобновление из GCP1");
    assert!(a.checkpoint_has_audio, "аудио в GCP1");
}

#[test]
fn hero_climbs_step_and_is_stopped_by_wall() {
    let s = demo_scenario();
    let mut app = create_app(&s).unwrap();
    let mut max_y = 0.0_f32;
    let mut min_z = 0.0_f32;
    for _ in 0..105 {
        let t = app.clock().tick;
        for i in scenario_inputs(&s, t) {
            app.inject_input(i);
        }
        app.step_tick();
        let h = &CharacterRuntime::get(&app).unwrap().state().slots[0];
        max_y = max_y.max(h.controller.position[1]);
        min_z = min_z.min(h.controller.position[2]);
    }
    assert!(max_y > 1.1, "поднялся на ступень: {max_y}");
    assert!(min_z > -8.6, "стена остановила: {min_z}");
    let ent = app.entity_states().into_iter().find(|e| e.name == "hero").unwrap();
    let h = &CharacterRuntime::get(&app).unwrap().state().slots[0];
    assert_eq!(ent.transform.position, h.controller.position, "сущность синхронизирована");
}

#[test]
fn binary_state_roundtrip_and_corruption() {
    let s = demo_scenario();
    let mut app = create_app(&s).unwrap();
    for _ in 0..320 {
        let t = app.clock().tick;
        for i in scenario_inputs(&s, t) {
            app.inject_input(i);
        }
        app.step_tick();
    }
    let st = CharacterRuntime::get(&app).unwrap().state().clone();
    assert!(st.slots[0].ragdoll.is_some());
    let bytes = encode_state(&st);
    assert_eq!(decode_state(&bytes).unwrap(), st);
    assert!(decode_state(&bytes[..bytes.len() - 3]).is_err());

    let cp = app.save_binary_checkpoint().unwrap();
    let mut bad = cp.clone();
    let mid = bad.len() / 2;
    bad[mid] ^= 0x5a;
    assert!(app.decode_binary_checkpoint(&bad).is_err(), "FNV-трейлер ловит порчу");
    let h = app.unified_state_hash();
    let mut other = create_app(&s).unwrap();
    other.restore_binary_checkpoint(&cp).unwrap();
    assert_eq!(other.unified_state_hash(), h);
    app.step_ticks(30);
    other.step_ticks(30);
    assert_eq!(other.unified_state_hash(), app.unified_state_hash());
}

#[test]
fn phase16_foot_ik_ragdoll_writeback_and_push() {
    let s = gera_character::demo_scenario();
    let (rep, _) = gera_character::run_scenario(&s).unwrap();
    let p = rep.phase16;
    eprintln!("{p:?} replay={} resume={}", rep.replay_matched, rep.mid_resume_matched);
    assert!(rep.replay_matched && rep.mid_resume_matched);
    assert!(p.ik_solves > 0 && p.ik_max_error < 1e-3, "{p:?}");
    assert!(p.writeback_frames > 0 && p.writeback_max_error < 0.02, "{p:?}");
    assert!(p.ragdoll_max_swing_excess < 0.15 && p.ragdoll_max_twist_excess < 0.15, "{p:?}");
    assert!(p.pushes > 0 && p.push_impulse > 0.0, "{p:?}");
}

