//! Declarative audio integration: maps `gera-schema` audio specs onto the `gera-audio` engine.

use gera_audio::{
    Adsr, AudioConfig, AudioEngine, BusConfig, DuckConfig, Filter, FilterKind, Fm, PitchSweep,
    Rolloff, SfxLayer, SfxRecipe,
};
use gera_schema::{AudioSpec, FilterKindSpec, RolloffSpec, WaveformSpec};

/// Build a headless audio engine configured from a scene's optional `audio` section.
pub fn engine_from_spec(spec: Option<&AudioSpec>, fixed_hz: u16, seed: u64) -> AudioEngine {
    let mut config = AudioConfig {
        fixed_hz,
        seed,
        ..AudioConfig::default()
    };
    if let Some(a) = spec {
        config.sample_rate = a.sample_rate.clamp(8_000, 192_000);
        config.master_gain = a.master_gain.max(0.0);
        config.master_limiter = a.master_limiter;
    }
    let mut engine = AudioEngine::new(config);
    if let Some(a) = spec {
        // Buses without duck first, then ducking buses (their source index must exist).
        for bus in a.buses.iter().filter(|b| b.duck.is_none()) {
            engine.set_bus(&map_bus(bus));
        }
        for bus in a.buses.iter().filter(|b| b.duck.is_some()) {
            engine.set_bus(&map_bus(bus));
        }
        for sfx in &a.sfx {
            engine.register_recipe(SfxRecipe {
                name: sfx.name.clone(),
                bus: sfx.bus.clone(),
                gain: sfx.gain,
                spatial: sfx.spatial,
                rolloff: match sfx.rolloff {
                    RolloffSpec::Inverse => Rolloff::Inverse,
                    RolloffSpec::Linear => Rolloff::Linear,
                    RolloffSpec::None => Rolloff::None,
                },
                min_distance: sfx.min_distance,
                max_distance: sfx.max_distance,
                layers: sfx
                    .layers
                    .iter()
                    .map(|l| SfxLayer {
                        generator: match l.generator {
                            WaveformSpec::Sine => gera_audio::Waveform::Sine,
                            WaveformSpec::Triangle => gera_audio::Waveform::Triangle,
                            WaveformSpec::Saw => gera_audio::Waveform::Saw,
                            WaveformSpec::Square => gera_audio::Waveform::Square,
                            WaveformSpec::WhiteNoise => gera_audio::Waveform::WhiteNoise,
                            WaveformSpec::PinkNoise => gera_audio::Waveform::PinkNoise,
                        },
                        frequency: l.frequency,
                        gain: l.gain,
                        duration: l.duration,
                        delay: l.delay,
                        adsr: Adsr {
                            attack: l.adsr.attack,
                            decay: l.adsr.decay,
                            sustain: l.adsr.sustain,
                            release: l.adsr.release,
                        },
                        pitch_sweep: l.pitch_sweep.map(|p| PitchSweep {
                            to: p.to,
                            time: p.time,
                        }),
                        fm: l.fm.map(|f| Fm {
                            rate_hz: f.rate_hz,
                            depth_hz: f.depth_hz,
                        }),
                        filter: l.filter.map(|f| Filter {
                            kind: match f.kind {
                                FilterKindSpec::LowPass => FilterKind::LowPass,
                                FilterKindSpec::HighPass => FilterKind::HighPass,
                                FilterKindSpec::BandPass => FilterKind::BandPass,
                            },
                            cutoff_hz: f.cutoff_hz,
                            q: f.q,
                        }),
                    })
                    .collect(),
            });
        }
    }
    engine
}

fn map_bus(bus: &gera_schema::AudioBusSpec) -> BusConfig {
    BusConfig {
        name: bus.name.clone(),
        output: bus.output.clone(),
        gain: bus.gain.max(0.0),
        mute: bus.mute,
        duck: bus.duck.as_ref().map(|d| DuckConfig {
            source: d.source.clone(),
            threshold_db: d.threshold_db,
            amount_db: d.amount_db,
            attack_ms: d.attack_ms,
            release_ms: d.release_ms,
        }),
        limiter: bus.limiter,
    }
}
