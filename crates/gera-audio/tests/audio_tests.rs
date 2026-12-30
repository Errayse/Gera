#![allow(clippy::expect_used)]
//! Unit tests for the deterministic headless audio engine.

use gera_audio::{
    Adsr, AudioConfig, AudioEngine, BusConfig, DuckConfig, Filter, FilterKind, Listener,
    PlayParams, Rolloff, SfxLayer, SfxRecipe, Waveform, encode_wav_i16,
};

fn recipe(name: &str, bus: &str, layers: Vec<SfxLayer>) -> SfxRecipe {
    SfxRecipe {
        name: name.to_owned(),
        bus: bus.to_owned(),
        gain: 1.0,
        spatial: false,
        rolloff: Rolloff::Inverse,
        min_distance: 1.0,
        max_distance: 50.0,
        layers,
    }
}

fn layer(generator: Waveform) -> SfxLayer {
    SfxLayer {
        generator,
        duration: 1.0,
        adsr: Adsr {
            attack: 0.001,
            decay: 0.01,
            sustain: 0.8,
            release: 0.05,
        },
        ..SfxLayer::default()
    }
}

fn render(engine: &mut AudioEngine, ticks: usize) -> Vec<f32> {
    for _ in 0..ticks {
        engine.render_tick();
    }
    engine.recorded().to_vec()
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

fn scenario(seed: u64) -> Vec<f32> {
    let mut e = AudioEngine::new(AudioConfig {
        seed,
        ..AudioConfig::default()
    });
    for (name, wave) in [
        ("sine", Waveform::Sine),
        ("tri", Waveform::Triangle),
        ("saw", Waveform::Saw),
        ("sq", Waveform::Square),
        ("white", Waveform::WhiteNoise),
        ("pink", Waveform::PinkNoise),
    ] {
        let mut l = layer(wave);
        if name == "saw" {
            l.filter = Some(Filter {
                kind: FilterKind::LowPass,
                cutoff_hz: 800.0,
                q: 1.0,
            });
            l.pitch_sweep = Some(gera_audio::PitchSweep {
                to: 110.0,
                time: Some(0.5),
            });
        }
        e.register_recipe(recipe(name, "sfx", vec![l]));
    }
    for (i, name) in ["sine", "tri", "saw", "sq", "white", "pink"]
        .iter()
        .enumerate()
    {
        for _ in 0..i {
            e.render_tick();
        }
        e.play(name, &PlayParams::default());
    }
    render(&mut e, 90)
}

#[test]
fn renders_fixed_block_and_silence_when_idle() {
    let mut e = AudioEngine::new(AudioConfig::default());
    let block = e.render_tick().to_vec();
    assert_eq!(block.len(), 2 * 800);
    assert!(block.iter().all(|s| *s == 0.0));
    assert_eq!(e.tick(), 1);
}

#[test]
fn bitwise_determinism_for_same_seed() {
    let a = scenario(42);
    let b = scenario(42);
    assert_eq!(a.len(), b.len());
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
    assert!(rms(&a) > 0.01, "scenario should produce sound");
}

#[test]
fn different_seed_changes_noise_but_not_oscillators() {
    let a = scenario(1);
    let b = scenario(2);
    assert_ne!(a, b, "noise generators depend on the seed");

    let osc = |seed: u64| {
        let mut e = AudioEngine::new(AudioConfig {
            seed,
            ..AudioConfig::default()
        });
        e.register_recipe(recipe("s", "sfx", vec![layer(Waveform::Sine)]));
        e.play("s", &PlayParams::default());
        render(&mut e, 10)
    };
    assert_eq!(osc(1), osc(999));
}

#[test]
fn adsr_release_ends_voice() {
    let mut e = AudioEngine::new(AudioConfig::default());
    let mut l = layer(Waveform::Sine);
    l.duration = 0.1;
    e.register_recipe(recipe("blip", "sfx", vec![l]));
    e.play("blip", &PlayParams::default());
    e.render_tick();
    assert_eq!(e.active_voice_count(), 1);
    render(&mut e, 20);
    assert_eq!(e.active_voice_count(), 0);
    let tail = &e.recorded()[e.recorded().len() - 100..];
    assert!(tail.iter().all(|s| *s == 0.0));
}

#[test]
fn filters_attenuate_expected_bands() {
    let energy = |filter: Option<Filter>, freq: f32| {
        let mut e = AudioEngine::new(AudioConfig::default());
        let mut l = layer(Waveform::Sine);
        l.frequency = freq;
        l.filter = filter;
        e.register_recipe(recipe("t", "sfx", vec![l]));
        e.play("t", &PlayParams::default());
        rms(&render(&mut e, 30))
    };
    let lp = Some(Filter {
        kind: FilterKind::LowPass,
        cutoff_hz: 500.0,
        q: 0.707,
    });
    let hp = Some(Filter {
        kind: FilterKind::HighPass,
        cutoff_hz: 2000.0,
        q: 0.707,
    });
    let bp = Some(Filter {
        kind: FilterKind::BandPass,
        cutoff_hz: 1000.0,
        q: 2.0,
    });
    assert!(energy(lp, 6000.0) < 0.2 * energy(None, 6000.0));
    assert!(energy(lp, 100.0) > 0.8 * energy(None, 100.0));
    assert!(energy(hp, 100.0) < 0.2 * energy(None, 100.0));
    assert!(energy(bp, 1000.0) > 3.0 * energy(bp, 60.0));
}

#[test]
fn bus_mute_and_gain() {
    let run = |mute: bool, gain: f32| {
        let mut e = AudioEngine::new(AudioConfig::default());
        e.set_bus(&BusConfig {
            gain,
            mute,
            ..BusConfig::new("sfx")
        });
        e.register_recipe(recipe("s", "sfx", vec![layer(Waveform::Sine)]));
        e.play("s", &PlayParams::default());
        rms(&render(&mut e, 20))
    };
    let full = run(false, 1.0);
    assert!(full > 0.1);
    assert_eq!(run(true, 1.0), 0.0);
    assert!((run(false, 0.5) / full - 0.5).abs() < 0.01);
}

#[test]
fn sidechain_ducking_reduces_target_bus() {
    let run = |duck: bool, play_sfx: bool| {
        let mut e = AudioEngine::new(AudioConfig::default());
        let mut music = BusConfig::new("music");
        if duck {
            music.duck = Some(DuckConfig {
                source: "sfx".to_owned(),
                threshold_db: -40.0,
                amount_db: 18.0,
                attack_ms: 5.0,
                release_ms: 200.0,
            });
        }
        e.set_bus(&music);
        e.register_recipe(recipe("pad", "music", vec![layer(Waveform::Sine)]));
        e.register_recipe(recipe("hit", "sfx", vec![layer(Waveform::Saw)]));
        e.play("pad", &PlayParams::default());
        if play_sfx {
            e.play("hit", &PlayParams::default());
        }
        render(&mut e, 30);
        let info = e.inspect();
        let m = info.buses.iter().find(|b| b.name == "music");
        m.map(|b| (b.rms_db, b.duck_gain_reduction_db))
            .unwrap_or((0.0, 0.0))
    };
    let (plain, _) = run(false, true);
    let (ducked, reduction) = run(true, true);
    let (duck_idle, idle_reduction) = run(true, false);
    assert!(ducked < plain - 6.0, "ducked {ducked} vs plain {plain}");
    assert!(reduction > 6.0, "reduction {reduction}");
    assert!(
        idle_reduction < 0.5,
        "no ducking without source: {idle_reduction}"
    );
    assert!((duck_idle - run(false, false).0).abs() < 0.5);
}

#[test]
fn master_limiter_prevents_clipping() {
    let run = |limiter: bool| {
        let mut e = AudioEngine::new(AudioConfig {
            master_limiter: limiter,
            ..AudioConfig::default()
        });
        let mut l = layer(Waveform::Square);
        l.gain = 3.0;
        e.register_recipe(recipe("loud", "sfx", vec![l, l]));
        e.play("loud", &PlayParams::default());
        render(&mut e, 10);
        let peak = e.recorded().iter().fold(0.0f32, |m, s| m.max(s.abs()));
        (peak, e.clipping_detected())
    };
    let (peak_limited, clipped_limited) = run(true);
    let (peak_raw, clipped_raw) = run(false);
    assert!(peak_raw > 1.0 && clipped_raw);
    assert!(peak_limited <= 1.0, "limited peak {peak_limited}");
    assert!(!clipped_limited);
}

fn spatial_run(pos: [f32; 3], rolloff: Rolloff) -> (f32, f32) {
    let mut e = AudioEngine::new(AudioConfig::default());
    e.set_listener(Listener::default());
    let mut r = recipe("beep", "sfx", vec![layer(Waveform::Sine)]);
    r.spatial = true;
    r.rolloff = rolloff;
    e.register_recipe(r);
    e.play(
        "beep",
        &PlayParams {
            position: Some(pos),
            ..PlayParams::default()
        },
    );
    let data = render(&mut e, 20);
    let left: Vec<f32> = data.iter().step_by(2).copied().collect();
    let right: Vec<f32> = data.iter().skip(1).step_by(2).copied().collect();
    (rms(&left), rms(&right))
}

#[test]
fn spatial_distance_attenuation() {
    let (near_l, near_r) = spatial_run([0.0, 0.0, -1.0], Rolloff::Inverse);
    let (far_l, far_r) = spatial_run([0.0, 0.0, -10.0], Rolloff::Inverse);
    let near = near_l + near_r;
    let far = far_l + far_r;
    assert!(
        (far / near - 0.1).abs() < 0.01,
        "inverse rolloff ratio {}",
        far / near
    );

    let (lin_far_l, lin_far_r) = spatial_run([0.0, 0.0, -50.0], Rolloff::Linear);
    assert!(lin_far_l + lin_far_r < 1e-6);

    let (none_far_l, none_far_r) = spatial_run([0.0, 0.0, -50.0], Rolloff::None);
    assert!((none_far_l + none_far_r - near).abs() < 0.01);
}

#[test]
fn spatial_stereo_panning() {
    // Listener looks down -Z, so +X is to the right.
    let (rl, rr) = spatial_run([5.0, 0.0, 0.0], Rolloff::None);
    let (ll, lr) = spatial_run([-5.0, 0.0, 0.0], Rolloff::None);
    assert!(rr > 5.0 * rl, "right source: L {rl} R {rr}");
    assert!(ll > 5.0 * lr, "left source: L {ll} R {lr}");
    let (cl, cr) = spatial_run([0.0, 0.0, -5.0], Rolloff::None);
    assert!((cl - cr).abs() < 1e-4);
}

#[test]
fn wav_export_has_valid_header() {
    let mut e = AudioEngine::new(AudioConfig::default());
    e.register_recipe(recipe("s", "sfx", vec![layer(Waveform::Triangle)]));
    e.play("s", &PlayParams::default());
    render(&mut e, 6);
    let wav = e.wav_bytes();
    assert_eq!(&wav[..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[36..40], b"data");
    let data_len = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize;
    assert_eq!(data_len, e.recorded().len() * 2);
    assert_eq!(wav.len(), 44 + data_len);
    let sr = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
    assert_eq!(sr, 48_000);
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 2);
    assert_eq!(
        encode_wav_i16(&[2.0, -2.0], 8000, 1)[44..48],
        [0xff, 0x7f, 0x01, 0x80]
    );
}

#[test]
fn inspection_reports_events_buses_and_voices() {
    let mut e = AudioEngine::new(AudioConfig::default());
    e.register_recipe(recipe(
        "s",
        "ambient",
        vec![layer(Waveform::Sine), layer(Waveform::Saw)],
    ));
    e.play(
        "s",
        &PlayParams {
            source_entity: Some("tower".to_owned()),
            ..PlayParams::default()
        },
    );
    e.play("missing", &PlayParams::default());
    e.render_tick();
    let info = e.inspect();
    assert!(info.headless);
    assert_eq!(info.active_voice_count, 2);
    assert_eq!(info.events.len(), 2);
    assert!(info.events[1].dropped);
    assert_eq!(info.event_counts.get("s"), Some(&1));
    let ambient = info.buses.iter().find(|b| b.name == "ambient");
    assert!(ambient.is_some_and(|b| b.peak_db > -20.0));
    assert_eq!(info.buses.len(), 5);
    let json = serde_json::to_value(&info);
    assert!(json.is_ok());
}

#[test]
fn custom_bus_routes_to_master() {
    let mut e = AudioEngine::new(AudioConfig::default());
    e.set_bus(&BusConfig::new("ui"));
    e.register_recipe(recipe("click", "ui", vec![layer(Waveform::Square)]));
    e.play("click", &PlayParams::default());
    render(&mut e, 5);
    assert!(e.bus_max_peak_db("ui").is_some_and(|p| p > -20.0));
    assert!(e.bus_max_peak_db("master").is_some_and(|p| p > -20.0));
    assert!(e.bus_names().contains(&"ui".to_owned()));
}

#[test]
fn binary_state_roundtrip_continues_bit_identically() {
    let mut e = AudioEngine::new(AudioConfig {
        seed: 7,
        ..AudioConfig::default()
    });
    let mut duck = BusConfig::new("music");
    duck.duck = Some(DuckConfig {
        source: "sfx".to_owned(),
        threshold_db: -30.0,
        amount_db: -12.0,
        attack_ms: 10.0,
        release_ms: 200.0,
    });
    e.set_bus(&duck);
    let mut saw = layer(Waveform::Saw);
    saw.filter = Some(Filter {
        kind: FilterKind::LowPass,
        cutoff_hz: 900.0,
        q: 0.9,
    });
    e.register_recipe(recipe("saw", "sfx", vec![saw, layer(Waveform::PinkNoise)]));
    e.register_recipe(recipe("pad", "music", vec![layer(Waveform::Triangle)]));
    e.play("pad", &PlayParams::default());
    for _ in 0..7 {
        e.render_tick();
    }
    e.play("saw", &PlayParams::default());
    for _ in 0..5 {
        e.render_tick();
    }
    let bytes = e.encode_state().expect("encode");
    let mut restored = AudioEngine::decode_state(&bytes).expect("decode");
    assert_eq!(restored.encode_state().expect("re-encode"), bytes);
    for engine in [&mut e, &mut restored] {
        engine.play("saw", &PlayParams::default());
        for _ in 0..20 {
            engine.render_tick();
        }
    }
    assert_eq!(e.pcm_hash_hex(), restored.pcm_hash_hex());
    assert_eq!(e.recorded(), restored.recorded());
    assert_eq!(e.inspect(), restored.inspect());
    assert!(AudioEngine::decode_state(&bytes[..bytes.len() - 3]).is_err());
}
