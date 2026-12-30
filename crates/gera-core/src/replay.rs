//! Запись и воспроизведение игровых сессий `GRP1` (Этап 15).
//!
//! Реплей = бинарная контрольная точка `GCP1` начала + канонически упорядоченный
//! ввод каждого тика + хэш единого состояния после тика. Воспроизведение
//! восстанавливает контрольную точку, подаёт ввод и сверяет хэш каждого тика,
//! поэтому первая рассинхронизация указывается с точностью до тика.

use serde::{Deserialize, Serialize};

use crate::binary::{BinReader, BinWriter, decode_inputs, encode_inputs, fnv64};
use crate::types::InputEvent;
use crate::{GeraApp, GeraError};

pub const REPLAY_MAGIC: &[u8; 4] = b"GRP1";

fn err(s: impl Into<String>) -> GeraError {
    GeraError::Unified(format!("реплей: {}", s.into()))
}

/// Канонический порядок вводов тика (совпадает с GRB1).
pub fn canonical_tick_inputs(tick: u64, inputs: &[InputEvent]) -> Vec<InputEvent> {
    let mut out: Vec<InputEvent> = inputs
        .iter()
        .cloned()
        .map(|mut i| {
            i.tick = tick;
            i
        })
        .collect();
    out.sort_by(|a, b| {
        a.client_id
            .cmp(&b.client_id)
            .then_with(|| a.action.cmp(&b.action))
            .then_with(|| a.pressed.cmp(&b.pressed))
    });
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayFrame {
    pub tick: u64,
    pub inputs: Vec<InputEvent>,
    pub state_hash: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Replay {
    /// Начальная контрольная точка GCP1.
    pub initial: Vec<u8>,
    pub start_tick: u64,
    pub frames: Vec<ReplayFrame>,
}

/// Результат проверки реплея.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReplayReport {
    pub ticks: u64,
    pub start_tick: u64,
    pub matched: bool,
    pub first_mismatch: Option<u64>,
    pub final_hash: String,
    pub expected_final_hash: String,
    pub bytes: usize,
    pub checkpoint_bytes: usize,
}

/// Записывает ввод и хэши каждого тика.
#[derive(Debug, Clone)]
pub struct ReplayRecorder {
    replay: Replay,
}

impl ReplayRecorder {
    pub fn start(app: &GeraApp) -> Result<Self, GeraError> {
        Ok(Self {
            replay: Replay {
                initial: app.save_binary_checkpoint()?,
                start_tick: app.clock().tick,
                frames: Vec::new(),
            },
        })
    }

    /// Выполнить тик с вводом и записать его.
    pub fn step(&mut self, app: &mut GeraApp, inputs: &[InputEvent]) {
        let tick = app.clock().tick;
        let inputs = canonical_tick_inputs(tick, inputs);
        for i in &inputs {
            app.inject_input(i.clone());
        }
        app.step_tick();
        self.replay.frames.push(ReplayFrame {
            tick,
            inputs,
            state_hash: app.unified_state_hash(),
        });
    }

    pub fn finish(self) -> Replay {
        self.replay
    }
}

pub fn encode_replay(r: &Replay) -> Vec<u8> {
    let mut w = BinWriter::default();
    w.0.extend_from_slice(REPLAY_MAGIC);
    w.bytes(&r.initial);
    w.uv(r.start_tick);
    w.uv(r.frames.len() as u64);
    let all: Vec<&InputEvent> = r.frames.iter().flat_map(|f| f.inputs.iter()).collect();
    for f in &r.frames {
        w.uv(f.inputs.len() as u64);
        w.u64(f.state_hash);
    }
    encode_inputs(&mut w, &all);
    let sum = fnv64(&w.0);
    w.u64(sum);
    w.0
}

pub fn decode_replay(bytes: &[u8]) -> Result<Replay, GeraError> {
    if bytes.len() < 12 || &bytes[..4] != REPLAY_MAGIC {
        return Err(err("неверная сигнатура GRP1"));
    }
    let (body, tail) = bytes.split_at(bytes.len() - 8);
    let mut t = [0u8; 8];
    t.copy_from_slice(tail);
    if fnv64(body) != u64::from_le_bytes(t) {
        return Err(err("контрольная сумма не совпадает"));
    }
    let mut r = BinReader::new(&body[4..]);
    let initial = r.bytes()?.to_vec();
    let start_tick = r.uv()?;
    let n = r.len(9)?;
    let mut heads = Vec::with_capacity(n);
    for _ in 0..n {
        heads.push((r.uv()? as usize, r.u64()?));
    }
    let mut inputs = decode_inputs(&mut r)?.into_iter();
    let mut frames = Vec::with_capacity(n);
    for (k, (count, state_hash)) in heads.into_iter().enumerate() {
        let tick = start_tick + k as u64;
        let ins: Vec<InputEvent> = inputs.by_ref().take(count).collect();
        if ins.len() != count || ins.iter().any(|i| i.tick != tick) {
            return Err(err(format!("ввод тика {tick} повреждён")));
        }
        frames.push(ReplayFrame {
            tick,
            inputs: ins,
            state_hash,
        });
    }
    if inputs.next().is_some() || r.remaining() != 0 {
        return Err(err("лишние данные"));
    }
    Ok(Replay {
        initial,
        start_tick,
        frames,
    })
}

/// Воспроизвести реплей в приложении с тем же расширением и сверить каждый тик.
pub fn verify_replay(app: &mut GeraApp, replay: &Replay) -> Result<ReplayReport, GeraError> {
    app.restore_binary_checkpoint(&replay.initial)?;
    if app.clock().tick != replay.start_tick {
        return Err(err("тик контрольной точки не совпадает с началом реплея"));
    }
    let mut rep = ReplayReport {
        start_tick: replay.start_tick,
        checkpoint_bytes: replay.initial.len(),
        matched: true,
        ..ReplayReport::default()
    };
    for f in &replay.frames {
        for i in &f.inputs {
            app.inject_input(i.clone());
        }
        app.step_tick();
        rep.ticks += 1;
        if rep.first_mismatch.is_none() && app.unified_state_hash() != f.state_hash {
            rep.first_mismatch = Some(f.tick);
            rep.matched = false;
        }
    }
    rep.final_hash = format!("{:016x}", app.unified_state_hash());
    rep.expected_final_hash = replay
        .frames
        .last()
        .map(|f| format!("{:016x}", f.state_hash))
        .unwrap_or_else(|| rep.final_hash.clone());
    rep.bytes = encode_replay(replay).len();
    Ok(rep)
}
