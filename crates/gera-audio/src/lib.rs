//! gera-audio — deterministic, headless procedural audio engine for Gera.
//!
//! - No system audio device is opened: rendering happens offline into fixed-size stereo f32 blocks.
//! - Voices live in a fixed-capacity SoA pool (no allocation while rendering).
//! - Declarative multi-layer SFX recipes: oscillators, noise, ADSR, pitch sweep, FM, biquad filters.
//! - Bus graph (master, sfx, music, ambient, voice + custom) with gain, mute, sidechain ducking and
//!   a tanh soft-clip limiter.
//! - 3D positioning: inverse/linear distance rolloff and equal-power stereo panning.
//! - AI-native inspection metrics (per-bus RMS/peak dBFS, clipping, event log) and WAV export.

use std::collections::BTreeMap;

pub mod state;
pub use state::AudioStateError;

use serde::{Deserialize, Serialize};

/// Silence floor used when reporting levels in dBFS.
pub const SILENCE_DB: f32 = -120.0;

pub const MASTER: &str = "master";

// ---------------------------------------------------------------------------
// Declarative recipes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Waveform {
    #[default]
    Sine,
    Triangle,
    Saw,
    Square,
    WhiteNoise,
    PinkNoise,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Adsr {
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
}

impl Default for Adsr {
    fn default() -> Self {
        Self {
            attack: 0.005,
            decay: 0.05,
            sustain: 0.7,
            release: 0.1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PitchSweep {
    pub to: f32,
    /// Glide time in seconds; defaults to the layer duration.
    pub time: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Fm {
    pub rate_hz: f32,
    pub depth_hz: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    LowPass,
    HighPass,
    BandPass,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Filter {
    pub kind: FilterKind,
    pub cutoff_hz: f32,
    pub q: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SfxLayer {
    pub generator: Waveform,
    pub frequency: f32,
    pub gain: f32,
    /// Duration of the note (attack + decay + sustain) in seconds; release is added after.
    pub duration: f32,
    pub delay: f32,
    pub adsr: Adsr,
    pub pitch_sweep: Option<PitchSweep>,
    pub fm: Option<Fm>,
    pub filter: Option<Filter>,
}

impl Default for SfxLayer {
    fn default() -> Self {
        Self {
            generator: Waveform::Sine,
            frequency: 440.0,
            gain: 1.0,
            duration: 0.25,
            delay: 0.0,
            adsr: Adsr::default(),
            pitch_sweep: None,
            fm: None,
            filter: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rolloff {
    #[default]
    Inverse,
    Linear,
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SfxRecipe {
    pub name: String,
    pub bus: String,
    pub gain: f32,
    pub spatial: bool,
    pub rolloff: Rolloff,
    pub min_distance: f32,
    pub max_distance: f32,
    pub layers: Vec<SfxLayer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DuckConfig {
    pub source: String,
    pub threshold_db: f32,
    pub amount_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusConfig {
    pub name: String,
    pub output: Option<String>,
    pub gain: f32,
    pub mute: bool,
    pub duck: Option<DuckConfig>,
    pub limiter: bool,
}

impl BusConfig {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            output: None,
            gain: 1.0,
            mute: false,
            duck: None,
            limiter: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub fixed_hz: u16,
    pub seed: u64,
    pub max_voices: usize,
    pub master_gain: f32,
    pub master_limiter: bool,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            fixed_hz: 60,
            seed: 0,
            max_voices: 128,
            master_gain: 1.0,
            master_limiter: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Listener and play parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Listener {
    pub position: [f32; 3],
    /// Unit forward vector.
    pub forward: [f32; 3],
    /// Unit up vector.
    pub up: [f32; 3],
}

impl Default for Listener {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayParams {
    pub position: Option<[f32; 3]>,
    pub gain: Option<f32>,
    /// Entity name the sound is attached to (for the event log).
    pub source_entity: Option<String>,
}

// ---------------------------------------------------------------------------
// Inspection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BusMetrics {
    pub name: String,
    pub gain: f32,
    pub mute: bool,
    /// RMS of the last rendered block, dBFS.
    pub rms_db: f32,
    /// Peak of the last rendered block, dBFS.
    pub peak_db: f32,
    /// Maximum peak over the whole run, dBFS.
    pub max_peak_db: f32,
    /// Current sidechain ducking gain reduction, dB (>= 0).
    pub duck_gain_reduction_db: f32,
    pub clipped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioEventRecord {
    pub tick: u64,
    pub sfx: String,
    pub bus: String,
    pub source_entity: Option<String>,
    pub position: Option<[f32; 3]>,
    pub gain: f32,
    pub voices: usize,
    /// True if the event was dropped because the voice pool was full.
    pub dropped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveVoice {
    pub voice: usize,
    pub sfx: String,
    pub bus: String,
    pub layer: usize,
    pub age_samples: u64,
}

/// AI-native audio state snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioInspection {
    pub headless: bool,
    pub sample_rate: u32,
    pub tick: u64,
    pub rendered_samples: u64,
    pub active_voice_count: usize,
    pub voices: Vec<ActiveVoice>,
    pub buses: Vec<BusMetrics>,
    pub clipping_detected: bool,
    pub events: Vec<AudioEventRecord>,
    pub event_counts: BTreeMap<String, usize>,
    pub pcm_hash: String,
}

// ---------------------------------------------------------------------------
// DSP helpers
// ---------------------------------------------------------------------------

#[inline]
fn db_to_gain(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}

#[inline]
fn gain_to_db(g: f32) -> f32 {
    if g <= 1e-6 {
        SILENCE_DB
    } else {
        (20.0 * g.log10()).max(SILENCE_DB)
    }
}

/// Deterministic xorshift64* PRNG.
#[derive(Debug, Clone)]
struct NoiseRng {
    state: u64,
}

impl NoiseRng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15 | 1,
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [-1, 1).
    fn next_bipolar(&mut self) -> f32 {
        let v = (self.next_u64() >> 40) as f32 / 16_777_216.0;
        v * 2.0 - 1.0
    }
}

fn fnv1a(hash: u64, bytes: &[u8]) -> u64 {
    let mut h = hash;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
    enabled: bool,
}

impl Biquad {
    /// RBJ Audio EQ Cookbook coefficients.
    fn design(filter: &Filter, sample_rate: f32) -> Self {
        let nyquist = sample_rate * 0.5;
        let fc = filter.cutoff_hz.clamp(10.0, nyquist * 0.98);
        let q = filter.q.max(0.05);
        let w0 = std::f32::consts::TAU * fc / sample_rate;
        let (sin_w, cos_w) = w0.sin_cos();
        let alpha = sin_w / (2.0 * q);
        let (b0, b1, b2) = match filter.kind {
            FilterKind::LowPass => ((1.0 - cos_w) * 0.5, 1.0 - cos_w, (1.0 - cos_w) * 0.5),
            FilterKind::HighPass => ((1.0 + cos_w) * 0.5, -(1.0 + cos_w), (1.0 + cos_w) * 0.5),
            FilterKind::BandPass => (alpha, 0.0, -alpha),
        };
        let a0 = 1.0 + alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: (-2.0 * cos_w) / a0,
            a2: (1.0 - alpha) / a0,
            enabled: true,
            ..Self::default()
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        if !self.enabled {
            return x;
        }
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = if y.is_finite() { y } else { 0.0 };
        self.y1
    }
}

#[inline]
fn soft_clip(x: f32) -> f32 {
    // Transparent below ~0.8, smoothly saturating towards +-1.
    let knee = 0.8;
    let a = x.abs();
    if a <= knee {
        x
    } else {
        let shaped = knee + (1.0 - knee) * ((a - knee) / (1.0 - knee)).tanh();
        shaped.copysign(x)
    }
}

// ---------------------------------------------------------------------------
// SoA voice pool
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct VoicePool {
    active: Vec<bool>,
    recipe: Vec<u32>,
    layer: Vec<u32>,
    bus: Vec<u32>,
    start_sample: Vec<u64>,
    age: Vec<u64>,
    length: Vec<u64>,
    note_len: Vec<u64>,
    phase: Vec<f32>,
    fm_phase: Vec<f32>,
    gain_l: Vec<f32>,
    gain_r: Vec<f32>,
    freq0: Vec<f32>,
    freq1: Vec<f32>,
    sweep_len: Vec<u64>,
    fm_rate: Vec<f32>,
    fm_depth: Vec<f32>,
    generator: Vec<Waveform>,
    adsr: Vec<Adsr>,
    rng: Vec<NoiseRng>,
    pink: Vec<[f32; 3]>,
    filter: Vec<Biquad>,
}

impl VoicePool {
    fn with_capacity(n: usize) -> Self {
        Self {
            active: vec![false; n],
            recipe: vec![0; n],
            layer: vec![0; n],
            bus: vec![0; n],
            start_sample: vec![0; n],
            age: vec![0; n],
            length: vec![0; n],
            note_len: vec![0; n],
            phase: vec![0.0; n],
            fm_phase: vec![0.0; n],
            gain_l: vec![0.0; n],
            gain_r: vec![0.0; n],
            freq0: vec![0.0; n],
            freq1: vec![0.0; n],
            sweep_len: vec![1; n],
            fm_rate: vec![0.0; n],
            fm_depth: vec![0.0; n],
            generator: vec![Waveform::Sine; n],
            adsr: vec![Adsr::default(); n],
            rng: vec![NoiseRng::new(1); n],
            pink: vec![[0.0; 3]; n],
            filter: vec![Biquad::default(); n],
        }
    }

    fn capacity(&self) -> usize {
        self.active.len()
    }

    fn free_slot(&self) -> Option<usize> {
        self.active.iter().position(|a| !a)
    }

    fn envelope(&self, v: usize, age: u64, sr: f32) -> f32 {
        let adsr = self.adsr[v];
        let t = age as f32 / sr;
        let note = self.note_len[v] as f32 / sr;
        let attack = adsr.attack.max(0.0);
        let decay = adsr.decay.max(0.0);
        let sustain = adsr.sustain.clamp(0.0, 1.0);
        let release = adsr.release.max(0.0);
        let level_at = |t: f32| -> f32 {
            if t < attack {
                if attack <= 0.0 { 1.0 } else { t / attack }
            } else if t < attack + decay {
                if decay <= 0.0 {
                    sustain
                } else {
                    1.0 - (1.0 - sustain) * (t - attack) / decay
                }
            } else {
                sustain
            }
        };
        if t < note {
            level_at(t)
        } else if release <= 0.0 {
            0.0
        } else {
            let start = level_at(note);
            (start * (1.0 - (t - note) / release)).max(0.0)
        }
    }

    fn oscillator(&mut self, v: usize, freq: f32, sr: f32) -> f32 {
        let phase = self.phase[v];
        let out = match self.generator[v] {
            Waveform::Sine => (phase * std::f32::consts::TAU).sin(),
            Waveform::Triangle => 4.0 * (phase - 0.5).abs() - 1.0,
            Waveform::Saw => 2.0 * phase - 1.0,
            Waveform::Square => {
                if phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            Waveform::WhiteNoise => self.rng[v].next_bipolar(),
            Waveform::PinkNoise => {
                let w = self.rng[v].next_bipolar();
                let p = &mut self.pink[v];
                // Paul Kellet economy pink filter.
                p[0] = 0.99765 * p[0] + w * 0.099_046;
                p[1] = 0.96300 * p[1] + w * 0.296_516_4;
                p[2] = 0.57000 * p[2] + w * 1.052_691_3;
                ((p[0] + p[1] + p[2] + w * 0.1848) * 0.2).clamp(-1.0, 1.0)
            }
        };
        let mut next = phase + freq.max(0.0) / sr;
        if next >= 1.0 {
            next -= next.floor();
        }
        self.phase[v] = next;
        out
    }
}

// ---------------------------------------------------------------------------
// Buses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Bus {
    name: String,
    output: Option<usize>,
    gain: f32,
    mute: bool,
    limiter: bool,
    duck: Option<DuckState>,
    left: Vec<f32>,
    right: Vec<f32>,
    rms_db: f32,
    peak_db: f32,
    max_peak_db: f32,
    clipped: bool,
}

#[derive(Debug, Clone)]
struct DuckState {
    source: usize,
    threshold: f32,
    amount_db: f32,
    attack_coef: f32,
    release_coef: f32,
    envelope: f32,
    reduction_db: f32,
}

// ---------------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------------

/// Deterministic headless audio engine.
#[derive(Debug, Clone)]
pub struct AudioEngine {
    config: AudioConfig,
    recipes: Vec<SfxRecipe>,
    recipe_index: BTreeMap<String, usize>,
    buses: Vec<Bus>,
    bus_index: BTreeMap<String, usize>,
    order: Vec<usize>,
    voices: VoicePool,
    listener: Listener,
    tick: u64,
    rendered_samples: u64,
    play_counter: u64,
    events: Vec<AudioEventRecord>,
    event_counts: BTreeMap<String, usize>,
    recorded: Vec<f32>,
    pcm_hash: u64,
    clipping_detected: bool,
    block: Vec<f32>,
}

impl AudioEngine {
    /// Create a headless engine with the built-in buses.
    pub fn new(config: AudioConfig) -> Self {
        let frames = Self::block_frames_for(config.sample_rate, config.fixed_hz);
        let mut engine = Self {
            voices: VoicePool::with_capacity(config.max_voices.max(1)),
            config,
            recipes: Vec::new(),
            recipe_index: BTreeMap::new(),
            buses: Vec::new(),
            bus_index: BTreeMap::new(),
            order: Vec::new(),
            listener: Listener::default(),
            tick: 0,
            rendered_samples: 0,
            play_counter: 0,
            events: Vec::new(),
            event_counts: BTreeMap::new(),
            recorded: Vec::new(),
            pcm_hash: 0xcbf2_9ce4_8422_2325,
            clipping_detected: false,
            block: Vec::new(),
        };
        for name in [MASTER, "sfx", "music", "ambient", "voice"] {
            let mut bus = BusConfig::new(name);
            if name == MASTER {
                bus.limiter = engine.config.master_limiter;
                bus.gain = engine.config.master_gain;
            }
            engine.configure_bus(&bus, frames);
        }
        engine.recompute_order();
        engine
    }

    fn block_frames_for(sample_rate: u32, fixed_hz: u16) -> usize {
        (sample_rate / u32::from(fixed_hz.max(1))).max(1) as usize
    }

    /// Frames per fixed tick.
    pub fn block_frames(&self) -> usize {
        Self::block_frames_for(self.config.sample_rate, self.config.fixed_hz)
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    pub fn config(&self) -> &AudioConfig {
        &self.config
    }

    fn configure_bus(&mut self, cfg: &BusConfig, frames: usize) {
        let output = if cfg.name == MASTER {
            None
        } else {
            let target = cfg.output.as_deref().unwrap_or(MASTER);
            self.bus_index.get(target).copied().or(Some(0))
        };
        let duck = cfg.duck.as_ref().and_then(|d| {
            let source = *self.bus_index.get(&d.source)?;
            let sr = self.config.sample_rate as f32;
            let coef = |ms: f32| {
                let samples = (ms.max(0.01) * 0.001 * sr).max(1.0);
                (-1.0 / samples).exp()
            };
            Some(DuckState {
                source,
                threshold: db_to_gain(d.threshold_db),
                amount_db: d.amount_db.max(0.0),
                attack_coef: coef(d.attack_ms),
                release_coef: coef(d.release_ms),
                envelope: 0.0,
                reduction_db: 0.0,
            })
        });
        if let Some(&idx) = self.bus_index.get(&cfg.name) {
            let bus = &mut self.buses[idx];
            bus.gain = cfg.gain;
            bus.mute = cfg.mute;
            bus.limiter = cfg.limiter;
            if cfg.output.is_some() {
                bus.output = output;
            }
            if duck.is_some() {
                bus.duck = duck;
            }
        } else {
            self.bus_index.insert(cfg.name.clone(), self.buses.len());
            self.buses.push(Bus {
                name: cfg.name.clone(),
                output,
                gain: cfg.gain,
                mute: cfg.mute,
                limiter: cfg.limiter,
                duck,
                left: vec![0.0; frames],
                right: vec![0.0; frames],
                rms_db: SILENCE_DB,
                peak_db: SILENCE_DB,
                max_peak_db: SILENCE_DB,
                clipped: false,
            });
        }
    }

    /// Add or update a bus.
    pub fn set_bus(&mut self, cfg: &BusConfig) {
        let frames = self.block_frames();
        self.configure_bus(cfg, frames);
        self.recompute_order();
    }

    fn recompute_order(&mut self) {
        // Children before parents: repeatedly append buses whose output is already placed, reversed.
        let n = self.buses.len();
        let mut depth = vec![0usize; n];
        for i in 0..n {
            let mut d = 0;
            let mut cur = self.buses[i].output;
            while let Some(o) = cur {
                d += 1;
                if d > n {
                    break;
                }
                cur = self.buses[o].output;
            }
            depth[i] = d;
        }
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| depth[b].cmp(&depth[a]).then(a.cmp(&b)));
        self.order = order;
    }

    pub fn bus_names(&self) -> Vec<String> {
        self.buses.iter().map(|b| b.name.clone()).collect()
    }

    pub fn has_recipe(&self, name: &str) -> bool {
        self.recipe_index.contains_key(name)
    }

    pub fn register_recipe(&mut self, recipe: SfxRecipe) {
        if let Some(&idx) = self.recipe_index.get(&recipe.name) {
            self.recipes[idx] = recipe;
        } else {
            self.recipe_index
                .insert(recipe.name.clone(), self.recipes.len());
            self.recipes.push(recipe);
        }
    }

    pub fn set_listener(&mut self, listener: Listener) {
        self.listener = listener;
    }

    pub fn listener(&self) -> &Listener {
        &self.listener
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    fn spatial_gains(&self, recipe: &SfxRecipe, position: Option<[f32; 3]>) -> (f32, f32) {
        let (Some(pos), true) = (position, recipe.spatial) else {
            let g = std::f32::consts::FRAC_1_SQRT_2;
            return (g, g);
        };
        let l = &self.listener;
        let d = [
            pos[0] - l.position[0],
            pos[1] - l.position[1],
            pos[2] - l.position[2],
        ];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let min_d = recipe.min_distance.max(1e-3);
        let max_d = recipe.max_distance.max(min_d + 1e-3);
        let atten = match recipe.rolloff {
            Rolloff::Inverse => min_d / dist.max(min_d),
            Rolloff::Linear => (1.0 - (dist - min_d).max(0.0) / (max_d - min_d)).clamp(0.0, 1.0),
            Rolloff::None => 1.0,
        };
        // Right vector = normalize(forward x up).
        let f = l.forward;
        let u = l.up;
        let mut right = [
            f[1] * u[2] - f[2] * u[1],
            f[2] * u[0] - f[0] * u[2],
            f[0] * u[1] - f[1] * u[0],
        ];
        let rl = (right[0] * right[0] + right[1] * right[1] + right[2] * right[2]).sqrt();
        if rl > 1e-6 {
            for r in &mut right {
                *r /= rl;
            }
        } else {
            right = [1.0, 0.0, 0.0];
        }
        let pan = if dist > 1e-6 {
            ((d[0] * right[0] + d[1] * right[1] + d[2] * right[2]) / dist).clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let angle = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
        (atten * angle.cos(), atten * angle.sin())
    }

    /// Trigger an SFX recipe at the current tick. Returns the number of voices started.
    pub fn play(&mut self, name: &str, params: &PlayParams) -> usize {
        self.play_counter += 1;
        let Some(&recipe_idx) = self.recipe_index.get(name) else {
            self.events.push(AudioEventRecord {
                tick: self.tick,
                sfx: name.to_owned(),
                bus: String::new(),
                source_entity: params.source_entity.clone(),
                position: params.position,
                gain: params.gain.unwrap_or(1.0),
                voices: 0,
                dropped: true,
            });
            return 0;
        };
        let recipe = self.recipes[recipe_idx].clone();
        let bus = self
            .bus_index
            .get(&recipe.bus)
            .copied()
            .or_else(|| self.bus_index.get("sfx").copied())
            .unwrap_or(0);
        let gain = recipe.gain * params.gain.unwrap_or(1.0);
        let (gl, gr) = self.spatial_gains(&recipe, params.position);
        let sr = self.config.sample_rate as f32;
        let mut started = 0usize;
        for (layer_idx, layer) in recipe.layers.iter().enumerate() {
            let Some(v) = self.voices.free_slot() else {
                break;
            };
            let delay = (layer.delay.max(0.0) * sr) as u64;
            let note_len = ((layer.duration.max(0.0) * sr) as u64).max(1);
            let release = (layer.adsr.release.max(0.0) * sr) as u64;
            let seed = fnv1a(
                fnv1a(
                    fnv1a(0xcbf2_9ce4_8422_2325, &self.config.seed.to_le_bytes()),
                    recipe.name.as_bytes(),
                ),
                &self.play_counter.to_le_bytes(),
            ) ^ (layer_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let p = &mut self.voices;
            p.active[v] = true;
            p.recipe[v] = recipe_idx as u32;
            p.layer[v] = layer_idx as u32;
            p.bus[v] = bus as u32;
            p.start_sample[v] = self.rendered_samples + delay;
            p.age[v] = 0;
            p.note_len[v] = note_len;
            p.length[v] = note_len + release;
            p.phase[v] = 0.0;
            p.fm_phase[v] = 0.0;
            let lg = gain * layer.gain;
            p.gain_l[v] = lg * gl;
            p.gain_r[v] = lg * gr;
            p.freq0[v] = layer.frequency;
            p.freq1[v] = layer.pitch_sweep.map_or(layer.frequency, |s| s.to);
            let sweep_time = layer
                .pitch_sweep
                .and_then(|s| s.time)
                .unwrap_or(layer.duration + layer.adsr.release);
            p.sweep_len[v] = ((sweep_time.max(0.0) * sr) as u64).max(1);
            p.fm_rate[v] = layer.fm.map_or(0.0, |f| f.rate_hz);
            p.fm_depth[v] = layer.fm.map_or(0.0, |f| f.depth_hz);
            p.generator[v] = layer.generator;
            p.adsr[v] = layer.adsr;
            p.rng[v] = NoiseRng::new(seed);
            p.pink[v] = [0.0; 3];
            p.filter[v] = layer
                .filter
                .map_or_else(Biquad::default, |f| Biquad::design(&f, sr));
            started += 1;
        }
        *self.event_counts.entry(recipe.name.clone()).or_insert(0) += 1;
        self.events.push(AudioEventRecord {
            tick: self.tick,
            sfx: recipe.name.clone(),
            bus: self.buses[bus].name.clone(),
            source_entity: params.source_entity.clone(),
            position: params.position,
            gain,
            voices: started,
            dropped: started < recipe.layers.len(),
        });
        started
    }

    /// Render exactly one fixed-tick block and return interleaved stereo samples.
    pub fn render_tick(&mut self) -> &[f32] {
        let frames = self.block_frames();
        let sr = self.config.sample_rate as f32;
        for bus in &mut self.buses {
            if bus.left.len() != frames {
                bus.left.resize(frames, 0.0);
                bus.right.resize(frames, 0.0);
            }
            bus.left.fill(0.0);
            bus.right.fill(0.0);
        }

        let block_start = self.rendered_samples;
        let block_end = block_start + frames as u64;
        for v in 0..self.voices.capacity() {
            if !self.voices.active[v] {
                continue;
            }
            if self.voices.start_sample[v] >= block_end {
                continue;
            }
            let bus = self.voices.bus[v] as usize;
            for i in 0..frames {
                let abs = block_start + i as u64;
                if abs < self.voices.start_sample[v] {
                    continue;
                }
                let age = abs - self.voices.start_sample[v];
                if age >= self.voices.length[v] {
                    self.voices.active[v] = false;
                    break;
                }
                let env = self.voices.envelope(v, age, sr);
                let sweep_t =
                    (age.min(self.voices.sweep_len[v])) as f32 / self.voices.sweep_len[v] as f32;
                let mut freq =
                    self.voices.freq0[v] + (self.voices.freq1[v] - self.voices.freq0[v]) * sweep_t;
                if self.voices.fm_depth[v] != 0.0 {
                    let m = (self.voices.fm_phase[v] * std::f32::consts::TAU).sin();
                    freq += m * self.voices.fm_depth[v];
                    let mut fp = self.voices.fm_phase[v] + self.voices.fm_rate[v] / sr;
                    if fp >= 1.0 {
                        fp -= fp.floor();
                    }
                    self.voices.fm_phase[v] = fp;
                }
                let raw = self.voices.oscillator(v, freq, sr);
                let filtered = self.voices.filter[v].process(raw);
                let s = filtered * env;
                self.buses[bus].left[i] += s * self.voices.gain_l[v];
                self.buses[bus].right[i] += s * self.voices.gain_r[v];
            }
            if self.voices.active[v] {
                let progressed = block_end.saturating_sub(self.voices.start_sample[v]);
                self.voices.age[v] = progressed;
                if progressed >= self.voices.length[v] {
                    self.voices.active[v] = false;
                }
            }
        }

        // Sidechain detection uses pre-mix source peaks; process in dependency order (children first).
        let order = self.order.clone();
        for &b in &order {
            let duck_gain = self.compute_duck(b, frames);
            let bus = &mut self.buses[b];
            let gain = if bus.mute { 0.0 } else { bus.gain } * duck_gain;
            let mut sum_sq = 0.0f64;
            let mut peak = 0.0f32;
            let mut clipped = false;
            for i in 0..frames {
                let mut l = bus.left[i] * gain;
                let mut r = bus.right[i] * gain;
                if bus.limiter {
                    l = soft_clip(l);
                    r = soft_clip(r);
                }
                if l.abs() > 1.0 || r.abs() > 1.0 {
                    clipped = true;
                }
                bus.left[i] = l;
                bus.right[i] = r;
                peak = peak.max(l.abs()).max(r.abs());
                sum_sq += f64::from(l) * f64::from(l) + f64::from(r) * f64::from(r);
            }
            let rms = (sum_sq / (2.0 * frames as f64)).sqrt() as f32;
            bus.rms_db = gain_to_db(rms);
            bus.peak_db = gain_to_db(peak);
            bus.max_peak_db = bus.max_peak_db.max(bus.peak_db);
            bus.clipped |= clipped;
            // Output clipping is measured on the master bus (the signal that leaves the engine).
            if b == 0 {
                self.clipping_detected |= clipped;
            }

            if let Some(out) = bus.output {
                let src_l = self.buses[b].left.clone();
                let src_r = self.buses[b].right.clone();
                let target = &mut self.buses[out];
                for i in 0..frames {
                    target.left[i] += src_l[i];
                    target.right[i] += src_r[i];
                }
            }
        }

        self.block.clear();
        self.block.reserve(frames * 2);
        let master = &self.buses[0];
        for i in 0..frames {
            self.block.push(master.left[i]);
            self.block.push(master.right[i]);
        }
        for s in &self.block {
            self.pcm_hash = fnv1a(self.pcm_hash, &s.to_bits().to_le_bytes());
        }
        self.recorded.extend_from_slice(&self.block);
        self.rendered_samples = block_end;
        self.tick += 1;
        &self.block
    }

    fn compute_duck(&mut self, b: usize, frames: usize) -> f32 {
        let Some(duck) = self.buses[b].duck.clone() else {
            return 1.0;
        };
        let src = &self.buses[duck.source];
        let mut src_peak = 0.0f32;
        for i in 0..frames {
            src_peak = src_peak.max(src.left[i].abs()).max(src.right[i].abs());
        }
        let mut d = duck;
        let coef = if src_peak > d.envelope {
            d.attack_coef
        } else {
            d.release_coef
        };
        d.envelope = src_peak + coef * (d.envelope - src_peak);
        let reduction = if d.envelope > d.threshold && d.threshold > 0.0 {
            let over_db = 20.0 * (d.envelope / d.threshold).log10();
            over_db.min(d.amount_db)
        } else {
            0.0
        };
        d.reduction_db = reduction;
        self.buses[b].duck = Some(d);
        db_to_gain(-reduction)
    }

    /// Last rendered block (interleaved stereo).
    pub fn last_block(&self) -> &[f32] {
        &self.block
    }

    /// All rendered samples since creation (interleaved stereo).
    pub fn recorded(&self) -> &[f32] {
        &self.recorded
    }

    pub fn events(&self) -> &[AudioEventRecord] {
        &self.events
    }

    pub fn event_count(&self, sfx: &str) -> usize {
        self.event_counts.get(sfx).copied().unwrap_or(0)
    }

    pub fn active_voice_count(&self) -> usize {
        self.voices.active.iter().filter(|a| **a).count()
    }

    pub fn bus_max_peak_db(&self, bus: &str) -> Option<f32> {
        self.bus_index.get(bus).map(|&i| self.buses[i].max_peak_db)
    }

    pub fn clipping_detected(&self) -> bool {
        self.clipping_detected
    }

    pub fn pcm_hash_hex(&self) -> String {
        format!("{:016x}", self.pcm_hash)
    }

    /// AI-native inspection snapshot.
    pub fn inspect(&self) -> AudioInspection {
        let voices = (0..self.voices.capacity())
            .filter(|&v| self.voices.active[v])
            .map(|v| ActiveVoice {
                voice: v,
                sfx: self
                    .recipes
                    .get(self.voices.recipe[v] as usize)
                    .map(|r| r.name.clone())
                    .unwrap_or_default(),
                bus: self
                    .buses
                    .get(self.voices.bus[v] as usize)
                    .map(|b| b.name.clone())
                    .unwrap_or_default(),
                layer: self.voices.layer[v] as usize,
                age_samples: self.voices.age[v],
            })
            .collect::<Vec<_>>();
        AudioInspection {
            headless: true,
            sample_rate: self.config.sample_rate,
            tick: self.tick,
            rendered_samples: self.rendered_samples,
            active_voice_count: voices.len(),
            voices,
            buses: self
                .buses
                .iter()
                .map(|b| BusMetrics {
                    name: b.name.clone(),
                    gain: b.gain,
                    mute: b.mute,
                    rms_db: b.rms_db,
                    peak_db: b.peak_db,
                    max_peak_db: b.max_peak_db,
                    duck_gain_reduction_db: b.duck.as_ref().map_or(0.0, |d| d.reduction_db),
                    clipped: b.clipped,
                })
                .collect(),
            clipping_detected: self.clipping_detected,
            events: self.events.clone(),
            event_counts: self.event_counts.clone(),
            pcm_hash: self.pcm_hash_hex(),
        }
    }

    /// Encode all recorded audio as 16-bit PCM WAV.
    pub fn wav_bytes(&self) -> Vec<u8> {
        encode_wav_i16(&self.recorded, self.config.sample_rate, 2)
    }
}

/// Encode interleaved f32 samples as a 16-bit PCM WAV file.
pub fn encode_wav_i16(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}
