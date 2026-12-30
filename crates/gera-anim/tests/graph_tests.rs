#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Анимационный граф (Этап 15).

use gera_anim::{
    AnimGraph, AnimGraphSpec, default_character_graph, pose_hash, procedural_humanoid, procedural_walk_clip,
    procedural_wave_clip,
};

fn run() -> (Vec<String>, Vec<u64>, u64) {
    let sk = procedural_humanoid();
    let clips = vec![procedural_walk_clip(&sk), procedural_wave_clip(&sk)];
    let g = AnimGraph::compile(&default_character_graph(), &clips).unwrap();
    let mut s = g.initial_state();
    let mut names = Vec::new();
    let mut hashes = Vec::new();
    for t in 0..240u32 {
        let speed = if (40..160).contains(&t) { (t - 40) as f32 * 0.05 } else { 0.0 };
        g.set_param(&mut s, "speed", speed.min(4.0));
        g.set_param(&mut s, "grounded", if (100..120).contains(&t) { 0.0 } else { 1.0 });
        g.set_param(&mut s, "ragdoll", if t >= 220 { 1.0 } else { 0.0 });
        g.step(&mut s).unwrap();
        let pose = g.evaluate(&sk, &clips, &s, 60).unwrap();
        names.push(g.state_name(&s).to_owned());
        hashes.push(u64::from_str_radix(&pose_hash(&pose), 16).unwrap() ^ s.hash());
    }
    (names, hashes, s.transitions_taken)
}

#[test]
fn graph_walks_through_states_deterministically() {
    let (names, hashes, taken) = run();
    for want in ["idle", "locomotion", "jump", "ragdoll"] {
        assert!(names.iter().any(|n| n == want), "{want} не достигнуто");
    }
    assert!(taken >= 5, "{taken}");
    assert_eq!(names[239], "ragdoll");
    assert_eq!(run().1, hashes);
}

#[test]
fn graph_json_roundtrip_and_validation() {
    let spec = default_character_graph();
    let json = serde_json::to_string(&spec).unwrap();
    let back: AnimGraphSpec = serde_json::from_str(&json).unwrap();
    assert_eq!(back, spec);
    let sk = procedural_humanoid();
    let clips = vec![procedural_walk_clip(&sk)];
    assert!(AnimGraph::compile(&spec, &clips).is_err(), "нет клипа wave");
    assert!(AnimGraphSpec::json_schema()["properties"]["states"].is_object());
}
