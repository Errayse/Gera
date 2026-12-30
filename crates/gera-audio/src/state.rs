//! Компактное бинарное состояние аудиодвижка (`GAU1`) для контрольных точек и реплеев.
//!
//! Сохраняется всё, что влияет на следующий отрендеренный сэмпл: голоса SoA-пула
//! (фазы, огибающие, генераторы шума, состояния биквадов), шины с дакингом и
//! метриками, журнал событий, накопленный PCM и его хэш. Восстановленный движок
//! продолжает рендер побитово так же, как исходный.

use std::collections::BTreeMap;

use crate::{AudioEngine, Biquad, Bus, DuckState, NoiseRng, VoicePool, Waveform};

const MAGIC: &[u8; 4] = b"GAU1";

/// Ошибка декодирования состояния.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioStateError(pub String);

impl std::fmt::Display for AudioStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "audio state: {}", self.0)
    }
}

impl std::error::Error for AudioStateError {}

fn err(s: &str) -> AudioStateError {
    AudioStateError(s.to_owned())
}

#[derive(Default)]
struct W(Vec<u8>);

impl W {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn b(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    fn u64(&mut self, v: u64) {
        // LEB128: счётчики и индексы обычно малы.
        let mut v = v;
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.0.push(byte);
                break;
            }
            self.0.push(byte | 0x80);
        }
    }
    fn raw64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn bytes(&mut self, v: &[u8]) {
        self.u64(v.len() as u64);
        self.0.extend_from_slice(v);
    }
    fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }
    fn f32s(&mut self, v: &[f32]) {
        self.u64(v.len() as u64);
        for &x in v {
            self.f32(x);
        }
    }
    fn u64s(&mut self, v: &[u64]) {
        self.u64(v.len() as u64);
        for &x in v {
            self.u64(x);
        }
    }
    fn json<T: serde::Serialize>(&mut self, v: &T) -> Result<(), AudioStateError> {
        let b = serde_json::to_vec(v).map_err(|e| AudioStateError(e.to_string()))?;
        self.bytes(&b);
        Ok(())
    }
}

struct R<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], AudioStateError> {
        let end = self.p.checked_add(n).ok_or_else(|| err("переполнение"))?;
        let s = self.d.get(self.p..end).ok_or_else(|| err("неожиданный конец"))?;
        self.p = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, AudioStateError> {
        Ok(self.take(1)?[0])
    }
    fn b(&mut self) -> Result<bool, AudioStateError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(err("некорректный bool")),
        }
    }
    fn u64(&mut self) -> Result<u64, AudioStateError> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            v |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(err("слишком длинный LEB128"))
    }
    fn len(&mut self, elem: usize) -> Result<usize, AudioStateError> {
        let n = self.u64()? as usize;
        if n.saturating_mul(elem.max(1)) > self.d.len() - self.p {
            return Err(err("длина больше данных"));
        }
        Ok(n)
    }
    fn raw64(&mut self) -> Result<u64, AudioStateError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn f32(&mut self) -> Result<f32, AudioStateError> {
        let s = self.take(4)?;
        Ok(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn bytes(&mut self) -> Result<&'a [u8], AudioStateError> {
        let n = self.len(1)?;
        self.take(n)
    }
    fn str(&mut self) -> Result<String, AudioStateError> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| err("некорректный UTF-8"))
    }
    fn f32s(&mut self) -> Result<Vec<f32>, AudioStateError> {
        let n = self.len(4)?;
        (0..n).map(|_| self.f32()).collect()
    }
    fn u64s(&mut self) -> Result<Vec<u64>, AudioStateError> {
        let n = self.len(1)?;
        (0..n).map(|_| self.u64()).collect()
    }
    fn json<T: serde::de::DeserializeOwned>(&mut self) -> Result<T, AudioStateError> {
        serde_json::from_slice(self.bytes()?).map_err(|e| AudioStateError(e.to_string()))
    }
}

fn wave_code(w: Waveform) -> u8 {
    match w {
        Waveform::Sine => 0,
        Waveform::Triangle => 1,
        Waveform::Saw => 2,
        Waveform::Square => 3,
        Waveform::WhiteNoise => 4,
        Waveform::PinkNoise => 5,
    }
}

fn wave_from(c: u8) -> Result<Waveform, AudioStateError> {
    Ok(match c {
        0 => Waveform::Sine,
        1 => Waveform::Triangle,
        2 => Waveform::Saw,
        3 => Waveform::Square,
        4 => Waveform::WhiteNoise,
        5 => Waveform::PinkNoise,
        _ => return Err(err("неизвестная форма волны")),
    })
}

fn put_index(w: &mut W, m: &BTreeMap<String, usize>) {
    w.u64(m.len() as u64);
    for (k, v) in m {
        w.str(k);
        w.u64(*v as u64);
    }
}

fn get_index(r: &mut R<'_>) -> Result<BTreeMap<String, usize>, AudioStateError> {
    let n = r.len(2)?;
    let mut m = BTreeMap::new();
    for _ in 0..n {
        let k = r.str()?;
        m.insert(k, r.u64()? as usize);
    }
    Ok(m)
}

impl AudioEngine {
    /// Закодировать полное состояние движка вместе с записанным PCM.
    pub fn encode_state(&self) -> Result<Vec<u8>, AudioStateError> {
        self.encode_state_with(true)
    }

    /// Закодировать состояние; `include_pcm = false` опускает накопленную запись PCM
    /// (вывод для WAV-экспорта), сохраняя всё, что нужно для бит-в-бит продолжения:
    /// голоса, шины, RNG, тик, `pcm_hash`, счётчики и последний блок.
    pub fn encode_state_with(&self, include_pcm: bool) -> Result<Vec<u8>, AudioStateError> {
        let mut w = W::default();
        w.0.extend_from_slice(MAGIC);
        w.json(&self.config)?;
        w.json(&self.recipes)?;
        put_index(&mut w, &self.recipe_index);
        w.u64(self.buses.len() as u64);
        for b in &self.buses {
            w.str(&b.name);
            w.u64(b.output.map_or(0, |o| o as u64 + 1));
            w.f32(b.gain);
            w.b(b.mute);
            w.b(b.limiter);
            match &b.duck {
                None => w.u8(0),
                Some(d) => {
                    w.u8(1);
                    w.u64(d.source as u64);
                    for v in [d.threshold, d.amount_db, d.attack_coef, d.release_coef, d.envelope, d.reduction_db] {
                        w.f32(v);
                    }
                }
            }
            w.f32s(&b.left);
            w.f32s(&b.right);
            w.f32(b.rms_db);
            w.f32(b.peak_db);
            w.f32(b.max_peak_db);
            w.b(b.clipped);
        }
        put_index(&mut w, &self.bus_index);
        w.u64s(&self.order.iter().map(|&o| o as u64).collect::<Vec<_>>());
        let v = &self.voices;
        let n = v.capacity();
        w.u64(n as u64);
        for i in 0..n {
            w.b(v.active[i]);
            if !v.active[i] {
                continue;
            }
            for x in [v.recipe[i], v.layer[i], v.bus[i]] {
                w.u64(u64::from(x));
            }
            for x in [v.start_sample[i], v.age[i], v.length[i], v.note_len[i], v.sweep_len[i]] {
                w.u64(x);
            }
            for x in [v.phase[i], v.fm_phase[i], v.gain_l[i], v.gain_r[i], v.freq0[i], v.freq1[i], v.fm_rate[i], v.fm_depth[i]] {
                w.f32(x);
            }
            w.u8(wave_code(v.generator[i]));
            let a = v.adsr[i];
            for x in [a.attack, a.decay, a.sustain, a.release] {
                w.f32(x);
            }
            w.raw64(v.rng[i].state);
            for x in v.pink[i] {
                w.f32(x);
            }
            let f = v.filter[i];
            for x in [f.b0, f.b1, f.b2, f.a1, f.a2, f.x1, f.x2, f.y1, f.y2] {
                w.f32(x);
            }
            w.b(f.enabled);
        }
        w.json(&self.listener)?;
        w.u64(self.tick);
        w.u64(self.rendered_samples);
        w.u64(self.play_counter);
        w.json(&self.events)?;
        w.u64(self.event_counts.len() as u64);
        for (k, c) in &self.event_counts {
            w.str(k);
            w.u64(*c as u64);
        }
        if include_pcm {
            w.u8(1);
            w.f32s(&self.recorded);
        } else {
            w.u8(0);
        }
        w.raw64(self.pcm_hash);
        w.b(self.clipping_detected);
        w.f32s(&self.block);
        Ok(w.0)
    }

    /// Восстановить движок из `encode_state`.
    pub fn decode_state(bytes: &[u8]) -> Result<Self, AudioStateError> {
        if bytes.len() < 4 || &bytes[..4] != MAGIC {
            return Err(err("неверная сигнатура GAU1"));
        }
        let mut r = R { d: bytes, p: 4 };
        let config: crate::AudioConfig = r.json()?;
        let mut e = AudioEngine::new(config);
        e.recipes = r.json()?;
        e.recipe_index = get_index(&mut r)?;
        let nb = r.len(8)?;
        let mut buses = Vec::with_capacity(nb);
        for _ in 0..nb {
            let name = r.str()?;
            let output = match r.u64()? {
                0 => None,
                o => Some(o as usize - 1),
            };
            let gain = r.f32()?;
            let mute = r.b()?;
            let limiter = r.b()?;
            let duck = match r.u8()? {
                0 => None,
                1 => Some(DuckState {
                    source: r.u64()? as usize,
                    threshold: r.f32()?,
                    amount_db: r.f32()?,
                    attack_coef: r.f32()?,
                    release_coef: r.f32()?,
                    envelope: r.f32()?,
                    reduction_db: r.f32()?,
                }),
                _ => return Err(err("некорректный дакинг")),
            };
            buses.push(Bus {
                name,
                output,
                gain,
                mute,
                limiter,
                duck,
                left: r.f32s()?,
                right: r.f32s()?,
                rms_db: r.f32()?,
                peak_db: r.f32()?,
                max_peak_db: r.f32()?,
                clipped: r.b()?,
            });
        }
        e.buses = buses;
        e.bus_index = get_index(&mut r)?;
        e.order = r.u64s()?.into_iter().map(|o| o as usize).collect();
        let n = r.len(1)?;
        let mut v = VoicePool::with_capacity(n);
        for i in 0..n {
            v.active[i] = r.b()?;
            if !v.active[i] {
                continue;
            }
            v.recipe[i] = u32::try_from(r.u64()?).map_err(|_| err("индекс рецепта"))?;
            v.layer[i] = u32::try_from(r.u64()?).map_err(|_| err("индекс слоя"))?;
            v.bus[i] = u32::try_from(r.u64()?).map_err(|_| err("индекс шины"))?;
            v.start_sample[i] = r.u64()?;
            v.age[i] = r.u64()?;
            v.length[i] = r.u64()?;
            v.note_len[i] = r.u64()?;
            v.sweep_len[i] = r.u64()?;
            v.phase[i] = r.f32()?;
            v.fm_phase[i] = r.f32()?;
            v.gain_l[i] = r.f32()?;
            v.gain_r[i] = r.f32()?;
            v.freq0[i] = r.f32()?;
            v.freq1[i] = r.f32()?;
            v.fm_rate[i] = r.f32()?;
            v.fm_depth[i] = r.f32()?;
            v.generator[i] = wave_from(r.u8()?)?;
            v.adsr[i] = crate::Adsr {
                attack: r.f32()?,
                decay: r.f32()?,
                sustain: r.f32()?,
                release: r.f32()?,
            };
            v.rng[i] = NoiseRng { state: r.raw64()? };
            v.pink[i] = [r.f32()?, r.f32()?, r.f32()?];
            v.filter[i] = Biquad {
                b0: r.f32()?,
                b1: r.f32()?,
                b2: r.f32()?,
                a1: r.f32()?,
                a2: r.f32()?,
                x1: r.f32()?,
                x2: r.f32()?,
                y1: r.f32()?,
                y2: r.f32()?,
                enabled: r.b()?,
            };
        }
        e.voices = v;
        e.listener = r.json()?;
        e.tick = r.u64()?;
        e.rendered_samples = r.u64()?;
        e.play_counter = r.u64()?;
        e.events = r.json()?;
        let nc = r.len(2)?;
        let mut counts = BTreeMap::new();
        for _ in 0..nc {
            let k = r.str()?;
            counts.insert(k, r.u64()? as usize);
        }
        e.event_counts = counts;
        e.recorded = match r.u8()? {
            0 => Vec::new(),
            1 => r.f32s()?,
            _ => return Err(err("некорректный флаг PCM")),
        };
        e.pcm_hash = r.raw64()?;
        e.clipping_detected = r.b()?;
        e.block = r.f32s()?;
        if r.p != bytes.len() {
            return Err(err("лишние байты после состояния"));
        }
        if e.order.iter().any(|&o| o >= e.buses.len())
            || e.buses.iter().any(|b| b.output.is_some_and(|o| o >= e.buses.len()))
            || e.voices.recipe.iter().zip(&e.voices.active).any(|(&r, &a)| a && r as usize >= e.recipes.len())
            || e.voices.bus.iter().zip(&e.voices.active).any(|(&b, &a)| a && b as usize >= e.buses.len())
        {
            return Err(err("индексы вне диапазона"));
        }
        Ok(e)
    }
}
