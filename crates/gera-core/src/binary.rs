//! Компактные бинарные контрольные точки `GCP1` (Этап 15).
//!
//! Горячие данные (часы, ГСЧ, сущности, ввод, события, контакты) кодируются
//! вручную: LEB128 для целых, сырые биты f32/f64, таблица строк для действий ввода.
//! Холодные редко меняющиеся описания (камеры, свет, механики, сцена аудио, меши,
//! материалы, компоненты) — вложенный JSON внутри бинарного контейнера. Полное
//! состояние аудиодвижка — секция `GAU1` из `gera-audio`, состояние расширения —
//! байты, которые кодирует само расширение. В конце — FNV-1a 64 всего файла.

use std::collections::BTreeMap;

use crate::clock::FixedClock;
use crate::rng::WorldRng;
use crate::types::{ContactRecord, EmittedEvent, EntityCheckpoint, EntityId, InputEvent, WorldCheckpoint};
use crate::unified::{AppExtension, ExtensionCheckpoint};
use crate::{GeraConfig, GeraError};

pub const CHECKPOINT_MAGIC: &[u8; 4] = b"GCP1";
pub const CHECKPOINT_VERSION: u16 = 1;

fn err(s: impl Into<String>) -> GeraError {
    GeraError::Unified(format!("бинарная контрольная точка: {}", s.into()))
}

/// FNV-1a 64.
pub fn fnv64(data: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Потоковый бинарный писатель (LEB128 + little-endian).
#[derive(Debug, Default, Clone)]
pub struct BinWriter(pub Vec<u8>);

impl BinWriter {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn bool(&mut self, v: bool) {
        self.0.push(u8::from(v));
    }
    pub fn uv(&mut self, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                self.0.push(byte);
                return;
            }
            self.0.push(byte | 0x80);
        }
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32s<const N: usize>(&mut self, v: &[f32; N]) {
        for &x in v {
            self.f32(x);
        }
    }
    pub fn bytes(&mut self, v: &[u8]) {
        self.uv(v.len() as u64);
        self.0.extend_from_slice(v);
    }
    pub fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }
    pub fn json<T: serde::Serialize + ?Sized>(&mut self, v: &T) -> Result<(), GeraError> {
        let b = serde_json::to_vec(v).map_err(|e| err(e.to_string()))?;
        self.bytes(&b);
        Ok(())
    }
}

/// Читатель с проверкой границ.
#[derive(Debug, Clone)]
pub struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], GeraError> {
        let end = self.pos.checked_add(n).ok_or_else(|| err("переполнение"))?;
        let s = self.data.get(self.pos..end).ok_or_else(|| err("неожиданный конец данных"))?;
        self.pos = end;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, GeraError> {
        Ok(self.take(1)?[0])
    }
    pub fn bool(&mut self) -> Result<bool, GeraError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(err("некорректный bool")),
        }
    }
    pub fn uv(&mut self) -> Result<u64, GeraError> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8()?;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(err("слишком длинный LEB128"))
    }
    /// Длина массива с защитой от раздувания: каждый элемент занимает минимум `min` байт.
    pub fn len(&mut self, min: usize) -> Result<usize, GeraError> {
        let n = self.uv()? as usize;
        if n.saturating_mul(min.max(1)) > self.remaining() {
            return Err(err("длина больше оставшихся данных"));
        }
        Ok(n)
    }
    pub fn u64(&mut self) -> Result<u64, GeraError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(a))
    }
    pub fn u16(&mut self) -> Result<u16, GeraError> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    pub fn f32(&mut self) -> Result<f32, GeraError> {
        let s = self.take(4)?;
        Ok(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub fn f64(&mut self) -> Result<f64, GeraError> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.take(8)?);
        Ok(f64::from_le_bytes(a))
    }
    pub fn f32s<const N: usize>(&mut self) -> Result<[f32; N], GeraError> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32()?;
        }
        Ok(out)
    }
    pub fn bytes(&mut self) -> Result<&'a [u8], GeraError> {
        let n = self.len(1)?;
        self.take(n)
    }
    pub fn str(&mut self) -> Result<String, GeraError> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|_| err("некорректный UTF-8"))
    }
    pub fn json<T: serde::de::DeserializeOwned>(&mut self) -> Result<T, GeraError> {
        serde_json::from_slice(self.bytes()?).map_err(|e| err(e.to_string()))
    }
}

/// Таблица строк для повторяющихся имён действий ввода.
#[derive(Default)]
struct Strings {
    index: BTreeMap<String, u64>,
    list: Vec<String>,
}

impl Strings {
    fn id(&mut self, s: &str) -> u64 {
        if let Some(&i) = self.index.get(s) {
            return i;
        }
        let i = self.list.len() as u64;
        self.index.insert(s.to_owned(), i);
        self.list.push(s.to_owned());
        i
    }
}

fn put_input(w: &mut BinWriter, s: &mut Strings, i: &InputEvent) {
    w.uv(i.tick);
    w.uv(s.id(&i.action));
    let flags = u8::from(i.pressed) | (u8::from(i.axis.is_some()) << 1) | (u8::from(i.client_id.is_some()) << 2);
    w.u8(flags);
    if let Some(a) = i.axis {
        w.f32s(&a);
    }
    if let Some(c) = i.client_id {
        w.u8(c);
    }
}

fn get_input(r: &mut BinReader<'_>, strings: &[String]) -> Result<InputEvent, GeraError> {
    let tick = r.uv()?;
    let action = strings
        .get(r.uv()? as usize)
        .ok_or_else(|| err("индекс строки вне таблицы"))?
        .clone();
    let flags = r.u8()?;
    if flags & !7 != 0 {
        return Err(err("некорректные флаги ввода"));
    }
    let axis = if flags & 2 != 0 { Some(r.f32s::<2>()?) } else { None };
    let client_id = if flags & 4 != 0 { Some(r.u8()?) } else { None };
    Ok(InputEvent {
        tick,
        action,
        pressed: flags & 1 != 0,
        axis,
        client_id,
    })
}

/// Кодировать последовательность вводов компактно (используется и в реплеях).
pub fn encode_inputs(w: &mut BinWriter, inputs: &[&InputEvent]) {
    let mut s = Strings::default();
    let mut body = BinWriter::default();
    for i in inputs {
        put_input(&mut body, &mut s, i);
    }
    w.uv(s.list.len() as u64);
    for x in &s.list {
        w.str(x);
    }
    w.uv(inputs.len() as u64);
    w.0.extend_from_slice(&body.0);
}

pub fn decode_inputs(r: &mut BinReader<'_>) -> Result<Vec<InputEvent>, GeraError> {
    let ns = r.len(1)?;
    let mut strings = Vec::with_capacity(ns);
    for _ in 0..ns {
        strings.push(r.str()?);
    }
    let n = r.len(3)?;
    (0..n).map(|_| get_input(r, &strings)).collect()
}

fn put_entity(w: &mut BinWriter, e: &EntityCheckpoint) -> Result<(), GeraError> {
    w.uv(e.id.0);
    w.str(&e.name);
    w.uv(e.tags.len() as u64);
    for t in &e.tags {
        w.str(t);
    }
    w.f32s(&e.transform.position);
    w.f32s(&e.transform.rotation_deg);
    w.f32s(&e.transform.scale);
    w.f32s(&e.local_aabb.min);
    w.f32s(&e.local_aabb.max);
    let cold = e.mesh.is_some() || e.material.is_some() || !e.components.is_empty();
    let flags = u8::from(e.velocity.is_some()) | (u8::from(e.dynamic) << 1) | (u8::from(cold) << 2);
    w.u8(flags);
    if let Some(v) = e.velocity {
        w.f32s(&v);
    }
    w.f32(e.gravity_scale);
    if cold {
        w.json(&(&e.mesh, &e.material, &e.components))?;
    }
    Ok(())
}

fn get_entity(r: &mut BinReader<'_>) -> Result<EntityCheckpoint, GeraError> {
    let id = EntityId(r.uv()?);
    let name = r.str()?;
    let nt = r.len(1)?;
    let mut tags = Vec::with_capacity(nt);
    for _ in 0..nt {
        tags.push(r.str()?);
    }
    let transform = crate::types::Transform3d {
        position: r.f32s()?,
        rotation_deg: r.f32s()?,
        scale: r.f32s()?,
    };
    let local_aabb = crate::types::Aabb3d {
        min: r.f32s()?,
        max: r.f32s()?,
    };
    let flags = r.u8()?;
    if flags & !7 != 0 {
        return Err(err("некорректные флаги сущности"));
    }
    let velocity = if flags & 1 != 0 { Some(r.f32s::<3>()?) } else { None };
    let gravity_scale = r.f32()?;
    let (mesh, material, components) = if flags & 4 != 0 {
        r.json()?
    } else {
        (None, None, BTreeMap::new())
    };
    Ok(EntityCheckpoint {
        id,
        name,
        tags,
        transform,
        local_aabb,
        velocity,
        dynamic: flags & 2 != 0,
        gravity_scale,
        mesh,
        material,
        components,
    })
}

fn put_contact(w: &mut BinWriter, c: &ContactRecord) {
    w.uv(c.entity_a.0);
    w.uv(c.entity_b.0);
    w.str(&c.name_a);
    w.str(&c.name_b);
    w.f32s(&c.normal);
    w.f32(c.penetration);
    w.f32s(&c.point);
    w.bool(c.is_sensor);
}

fn get_contact(r: &mut BinReader<'_>) -> Result<ContactRecord, GeraError> {
    Ok(ContactRecord {
        entity_a: EntityId(r.uv()?),
        entity_b: EntityId(r.uv()?),
        name_a: r.str()?,
        name_b: r.str()?,
        normal: r.f32s()?,
        penetration: r.f32()?,
        point: r.f32s()?,
        is_sensor: r.bool()?,
    })
}

/// Закодировать контрольную точку. Состояние расширения кодирует само расширение.
pub fn encode_checkpoint(cp: &WorldCheckpoint, ext: Option<&dyn AppExtension>) -> Result<Vec<u8>, GeraError> {
    let mut w = BinWriter::default();
    w.0.extend_from_slice(CHECKPOINT_MAGIC);
    w.u16(CHECKPOINT_VERSION);
    // Конфигурация и часы.
    w.u16(cp.config.fixed_hz);
    w.u64(cp.config.seed);
    w.f32s(&cp.config.gravity);
    match cp.config.schedule_shuffle_seed {
        Some(s) => {
            w.u8(1);
            w.u64(s);
        }
        None => w.u8(0),
    }
    w.uv(cp.clock.tick);
    w.u16(cp.clock.fixed_hz);
    w.f32(cp.clock.dt_secs);
    w.f64(cp.clock.elapsed_secs);
    w.f32s(&cp.gravity);
    w.u64(cp.rng.seed());
    w.uv(cp.rng.word_pos());
    w.uv(cp.next_entity_id);
    w.uv(cp.entities.len() as u64);
    for e in &cp.entities {
        put_entity(&mut w, e)?;
    }
    // Холодные описания сцены.
    w.json(&(&cp.cameras, &cp.lights, &cp.mechanics, &cp.audio_scene))?;
    // Ввод: одна таблица строк на все очереди.
    let active: Vec<(&String, &InputEvent)> = cp.active_inputs.iter().collect();
    let mut all: Vec<&InputEvent> = cp.pending_inputs.iter().collect();
    all.extend(active.iter().map(|(_, e)| *e));
    all.extend(cp.input_log.iter());
    w.uv(cp.pending_inputs.len() as u64);
    w.uv(active.len() as u64);
    for (k, _) in &active {
        w.str(k);
    }
    encode_inputs(&mut w, &all);
    w.uv(cp.emitted_events.len() as u64);
    for e in &cp.emitted_events {
        w.uv(e.tick);
        w.str(&e.name);
        match &e.payload {
            Some(p) => {
                w.u8(1);
                w.json(p)?;
            }
            None => w.u8(0),
        }
    }
    match &cp.audio {
        Some(a) => {
            w.u8(1);
            let bytes = a.encode_state_with(false).map_err(|e| err(e.to_string()))?;
            w.bytes(&bytes);
        }
        None => w.u8(0),
    }
    match &cp.extension {
        Some(x) => {
            let e = ext.ok_or_else(|| err("состояние расширения без подключённого расширения"))?;
            w.u8(1);
            w.bool(x.xpbd);
            w.u64(x.checksum());
            let bytes = e.encode_checkpoint(x)?;
            w.bytes(&bytes);
        }
        None => w.u8(0),
    }
    match &cp.xpbd_contacts {
        Some(c) => {
            w.u8(1);
            w.uv(c.len() as u64);
            for x in c {
                put_contact(&mut w, x);
            }
        }
        None => w.u8(0),
    }
    let sum = fnv64(&w.0);
    w.u64(sum);
    Ok(w.0)
}

/// Декодировать контрольную точку; расширение должно быть того же типа, что при записи.
pub fn decode_checkpoint(bytes: &[u8], ext: Option<&dyn AppExtension>) -> Result<WorldCheckpoint, GeraError> {
    if bytes.len() < 14 || &bytes[..4] != CHECKPOINT_MAGIC {
        return Err(err("неверная сигнатура GCP1"));
    }
    let (body, tail) = bytes.split_at(bytes.len() - 8);
    let mut t = [0u8; 8];
    t.copy_from_slice(tail);
    if fnv64(body) != u64::from_le_bytes(t) {
        return Err(err("контрольная сумма не совпадает"));
    }
    let mut r = BinReader::new(&body[4..]);
    let version = r.u16()?;
    if version != CHECKPOINT_VERSION {
        return Err(err(format!("неподдерживаемая версия {version}")));
    }
    let fixed_hz = r.u16()?;
    let seed = r.u64()?;
    let gravity = r.f32s()?;
    let schedule_shuffle_seed = match r.u8()? {
        0 => None,
        1 => Some(r.u64()?),
        _ => return Err(err("некорректный флаг")),
    };
    let config = GeraConfig {
        fixed_hz,
        seed,
        gravity,
        schedule_shuffle_seed,
    };
    let clock = FixedClock {
        tick: r.uv()?,
        fixed_hz: r.u16()?,
        dt_secs: r.f32()?,
        elapsed_secs: r.f64()?,
    };
    let world_gravity = r.f32s()?;
    let rng_seed = r.u64()?;
    let rng = WorldRng::restore(rng_seed, r.uv()?);
    let next_entity_id = r.uv()?;
    let ne = r.len(40)?;
    let mut entities = Vec::with_capacity(ne);
    for _ in 0..ne {
        entities.push(get_entity(&mut r)?);
    }
    let (cameras, lights, mechanics, audio_scene) = r.json()?;
    let n_pending = r.uv()? as usize;
    let n_active = r.len(1)?;
    let mut keys = Vec::with_capacity(n_active);
    for _ in 0..n_active {
        keys.push(r.str()?);
    }
    let mut all = decode_inputs(&mut r)?.into_iter();
    if all.len() < n_pending + n_active {
        return Err(err("недостаточно событий ввода"));
    }
    let pending_inputs: Vec<InputEvent> = all.by_ref().take(n_pending).collect();
    let mut active_inputs = BTreeMap::new();
    for k in keys {
        let e = all.next().ok_or_else(|| err("нет активного ввода"))?;
        active_inputs.insert(k, e);
    }
    let input_log: Vec<InputEvent> = all.collect();
    let nev = r.len(3)?;
    let mut emitted_events = Vec::with_capacity(nev);
    for _ in 0..nev {
        let tick = r.uv()?;
        let name = r.str()?;
        let payload = match r.u8()? {
            0 => None,
            1 => Some(r.json()?),
            _ => return Err(err("некорректный флаг события")),
        };
        emitted_events.push(EmittedEvent { tick, name, payload });
    }
    let audio = match r.u8()? {
        0 => None,
        1 => Some(gera_audio::AudioEngine::decode_state(r.bytes()?).map_err(|e| err(e.to_string()))?),
        _ => return Err(err("некорректный флаг аудио")),
    };
    let extension = match r.u8()? {
        0 => None,
        1 => {
            let xpbd = r.bool()?;
            let checksum = r.u64()?;
            let data = r.bytes()?;
            let e = ext.ok_or_else(|| err("для состояния расширения нужно подключённое расширение"))?;
            let cp = e.decode_checkpoint(data)?;
            if cp.checksum() != checksum || cp.xpbd != xpbd {
                return Err(err("контрольная сумма расширения не совпадает"));
            }
            Some(cp)
        }
        _ => return Err(err("некорректный флаг расширения")),
    };
    let xpbd_contacts = match r.u8()? {
        0 => None,
        1 => {
            let n = r.len(8)?;
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(get_contact(&mut r)?);
            }
            Some(v)
        }
        _ => return Err(err("некорректный флаг контактов")),
    };
    if r.remaining() != 0 {
        return Err(err("лишние байты"));
    }
    Ok(WorldCheckpoint {
        config,
        clock,
        gravity: world_gravity,
        rng,
        next_entity_id,
        entities,
        cameras,
        lights,
        mechanics,
        pending_inputs,
        active_inputs,
        input_log,
        emitted_events,
        audio,
        audio_scene,
        extension,
        xpbd_contacts,
    })
}

/// Вспомогательная функция для расширений: обернуть их состояние.
pub fn extension_checkpoint<T: crate::unified::ExtensionState>(state: T, xpbd: bool) -> ExtensionCheckpoint {
    ExtensionCheckpoint::new(state, xpbd)
}
