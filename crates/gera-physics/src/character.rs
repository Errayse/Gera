//! Детерминированный кинематический контроллер персонажа (капсула) поверх `gera-physics`.
//!
//! Подход «collide and slide» по образцу Rapier `KinematicCharacterController` и
//! Jolt `CharacterVirtual`, но без недетерминированных запросов: перемещение делится
//! на подшаги не длиннее половины радиуса, после каждого подшага капсула выталкивается
//! из статических тел в фиксированном порядке `BodyHandle`. Поддерживаются ограничение
//! уклона, автоподъём на ступени, прилипание к земле и прыжок.

use gera_math::{Aabb, Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

use crate::{BodyType, ColliderShape, PhysicsWorld, collide_shapes};

/// Параметры капсулы и движения.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterConfig {
    pub radius: f32,
    /// Половина высоты цилиндрической части (ось Y).
    pub half_height: f32,
    /// Максимальный уклон, по которому можно идти, в градусах.
    pub max_slope_deg: f32,
    /// Максимальная высота автоподъёма на ступень.
    pub step_height: f32,
    /// Расстояние прилипания к земле при спуске.
    pub snap_distance: f32,
    pub move_speed: f32,
    pub jump_speed: f32,
    /// Доля управления в воздухе (0..1 за секунду).
    pub air_control: f32,
    pub gravity: [f32; 3],
    /// Итерации выталкивания на подшаг.
    pub max_iterations: u32,
}

impl Default for CharacterConfig {
    fn default() -> Self {
        Self {
            radius: 0.35,
            half_height: 0.55,
            max_slope_deg: 46.0,
            step_height: 0.32,
            snap_distance: 0.25,
            move_speed: 4.0,
            jump_speed: 5.5,
            air_control: 2.0,
            gravity: [0.0, -9.81, 0.0],
            max_iterations: 4,
        }
    }
}

impl CharacterConfig {
    pub fn shape(&self) -> ColliderShape {
        ColliderShape::Capsule {
            radius: self.radius,
            half_height: self.half_height,
        }
    }
    fn min_ground_y(&self) -> f32 {
        self.max_slope_deg.clamp(0.0, 89.0).to_radians().cos()
    }
    pub fn validate(&self) -> Result<(), String> {
        let all = [
            self.radius,
            self.half_height,
            self.max_slope_deg,
            self.step_height,
            self.snap_distance,
            self.move_speed,
            self.jump_speed,
            self.air_control,
        ];
        if all.iter().any(|v| !v.is_finite() || *v < 0.0)
            || self.radius <= 0.0
            || !self.gravity.iter().all(|v| v.is_finite())
            || self.max_iterations == 0
            || self.max_iterations > 32
        {
            return Err("некорректные параметры контроллера персонажа".to_owned());
        }
        Ok(())
    }
}

/// Полное состояние контроллера (входит в контрольные точки и rollback).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CharacterState {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub grounded: bool,
    pub ground_normal: [f32; 3],
    /// Тики в воздухе подряд.
    pub air_ticks: u32,
}

impl CharacterState {
    pub fn at(position: [f32; 3]) -> Self {
        Self {
            position,
            velocity: [0.0; 3],
            grounded: false,
            ground_normal: [0.0, 1.0, 0.0],
            air_ticks: 0,
        }
    }
    /// Детерминированный хэш по битам полей.
    pub fn hash_into(&self, h: &mut u64) {
        let mut put = |b: &[u8]| {
            for &x in b {
                *h ^= u64::from(x);
                *h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        for v in self.position.iter().chain(&self.velocity).chain(&self.ground_normal) {
            put(&v.to_bits().to_le_bytes());
        }
        put(&[u8::from(self.grounded)]);
        put(&self.air_ticks.to_le_bytes());
    }
}

/// Ввод одного тика.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CharacterInput {
    /// Желаемое направление в плоскости XZ (длина ограничивается 1).
    pub move_xz: [f32; 2],
    pub jump: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct CharacterStepReport {
    pub contacts: u32,
    pub stepped: bool,
    pub snapped: bool,
    pub jumped: bool,
    pub landed: bool,
}

struct Move {
    pos: Vec3,
    vel: Vec3,
    ground: Option<Vec3>,
    wall: bool,
    contacts: u32,
    /// Нормали контактов последнего подшага (наружу из препятствий).
    normals: Vec<Vec3>,
}

fn capsule_aabb(cfg: &CharacterConfig, p: Vec3, pad: f32) -> Aabb {
    let e = Vec3::new(cfg.radius, cfg.radius + cfg.half_height, cfg.radius) + Vec3::splat(pad);
    Aabb {
        min: p - e,
        max: p + e,
    }
}

/// Вытолкнуть капсулу из статических и кинематических тел.
/// Минимальная вертикальная составляющая нормали контакта с кромкой, считающегося опорой.
const EDGE_SUPPORT_Y: f32 = 0.3;

fn depenetrate(world: &PhysicsWorld, cfg: &CharacterConfig, m: &mut Move) {
    let shape = cfg.shape();
    let min_ground = cfg.min_ground_y();
    let b = world.bodies();
    for _ in 0..cfg.max_iterations {
        let mut any = false;
        for h in world.query_aabb(capsule_aabb(cfg, m.pos, 0.01)) {
            let i = h.0 as usize;
            if b.body_types[i] == BodyType::Dynamic || b.is_sensors[i] {
                continue;
            }
            let Some((normal, pen, _)) =
                collide_shapes(shape, m.pos, Quat::IDENTITY, b.shapes[i], b.positions[i], b.rotations[i])
            else {
                continue;
            };
            if pen <= 1e-6 || !normal.is_finite() {
                continue;
            }
            // normal направлена от капсулы к телу: выталкиваем в обратную сторону.
            let out = -normal;
            m.pos += out * pen;
            m.contacts += 1;
            m.normals.push(out);
            any = true;
            let into = m.vel.dot(out);
            if into < 0.0 {
                m.vel -= out * into;
            }
            // Кромка коробки (нормаль не совпадает ни с одной гранью): опора, если
            // контакт под нижней полусферой — так капсула стоит на краю ступени.
            let edge = match b.shapes[i] {
                ColliderShape::Aabb { .. } | ColliderShape::Obb { .. } => {
                    let l = b.rotations[i].inverse() * out;
                    l.abs().max_element() < 0.999
                }
                _ => false,
            };
            if out.y >= min_ground || (edge && out.y >= EDGE_SUPPORT_Y) {
                m.ground = Some(m.ground.map_or(out, |g| if out.y > g.y { out } else { g }));
            } else if out.y.abs() < 0.3 {
                m.wall = true;
            }
        }
        if !any {
            break;
        }
    }
}

/// Сдвинуть капсулу на `delta` подшагами с выталкиванием.
fn slide(world: &PhysicsWorld, cfg: &CharacterConfig, pos: Vec3, vel: Vec3, delta: Vec3) -> Move {
    let mut m = Move {
        pos,
        vel,
        ground: None,
        wall: false,
        contacts: 0,
        normals: Vec::new(),
    };
    let len = delta.length();
    let max_step = (cfg.radius * 0.5).max(1e-3);
    let steps = ((len / max_step).ceil() as u32).clamp(1, 64);
    let mut dir = delta / steps as f32;
    for _ in 0..steps {
        m.pos += dir;
        m.normals.clear();
        depenetrate(world, cfg, &mut m);
        // Скольжение: убрать из оставшегося перемещения составляющую, направленную в препятствие.
        for &n in &m.normals {
            let into = dir.dot(n);
            if into < 0.0 {
                dir -= n * into;
            }
        }
    }
    m
}

/// Опустить капсулу вертикально до первого контакта (без бокового выталкивания,
/// чтобы скруглённое дно не соскальзывало с кромки ступени). Возвращает последнюю
/// свободную позицию и нормаль опоры, если поверхность не круче `max_slope_deg`.
fn probe_ground(world: &PhysicsWorld, cfg: &CharacterConfig, pos: Vec3, depth: f32) -> Option<(Vec3, Vec3)> {
    if !(depth.is_finite() && depth > 0.0) {
        return None;
    }
    let n = ((depth / 0.01).ceil() as u32).clamp(1, 256);
    let dy = depth / n as f32;
    let mut p = pos;
    for _ in 0..n {
        let next = p - Vec3::new(0.0, dy, 0.0);
        let mut m = Move {
            pos: next,
            vel: Vec3::ZERO,
            ground: None,
            wall: false,
            contacts: 0,
            normals: Vec::new(),
        };
        depenetrate(world, cfg, &mut m);
        if let Some(g) = m.ground {
            return Some((p, g));
        }
        // Под капсулой слишком крутая поверхность; только боковые контакты — опускаемся дальше.
        if m.normals.iter().any(|n| n.y > 0.05) {
            return None;
        }
        p = next;
    }
    None
}

/// Выполнить один фиксированный тик контроллера.
pub fn step_character(
    world: &PhysicsWorld,
    cfg: &CharacterConfig,
    state: &mut CharacterState,
    input: &CharacterInput,
    dt: f32,
) -> CharacterStepReport {
    let mut rep = CharacterStepReport::default();
    if !(dt.is_finite() && dt > 0.0) || cfg.validate().is_err() {
        return rep;
    }
    let mut mv = Vec2::from_array(input.move_xz);
    if !mv.is_finite() {
        mv = Vec2::ZERO;
    }
    if mv.length_squared() > 1.0 {
        mv = mv.normalize();
    }
    let desired = Vec3::new(mv.x, 0.0, mv.y) * cfg.move_speed;
    let g = Vec3::from_array(cfg.gravity);
    let mut vel = Vec3::from_array(state.velocity);
    let pos = Vec3::from_array(state.position);
    let was_grounded = state.grounded;
    if was_grounded {
        vel.x = desired.x;
        vel.z = desired.z;
        vel.y = 0.0;
        if input.jump {
            vel.y = cfg.jump_speed;
            rep.jumped = true;
        }
    } else {
        let k = (cfg.air_control * dt).min(1.0);
        vel.x += (desired.x - vel.x) * k;
        vel.z += (desired.z - vel.z) * k;
        vel += g * dt;
    }
    let delta = vel * dt;
    let mut m = slide(world, cfg, pos, vel, delta);
    // Автоподъём: на земле упёрлись в стену — пробуем пройти выше и опуститься.
    if was_grounded && !rep.jumped && m.wall && cfg.step_height > 0.0 {
        let horiz = Vec3::new(delta.x, 0.0, delta.z);
        let up = slide(world, cfg, pos, vel, Vec3::new(0.0, cfg.step_height, 0.0));
        let fwd = slide(world, cfg, up.pos, vel, horiz);
        let dir = horiz.normalize_or_zero();
        let progress = |p: Vec3| (p - pos).dot(dir);
        if let Some((dpos, dn)) = probe_ground(world, cfg, fwd.pos, cfg.step_height + cfg.snap_distance)
            && dpos.y > pos.y + 1e-3
            && progress(dpos) > progress(m.pos) + 1e-4
        {
            let contacts = m.contacts + up.contacts + fwd.contacts + 1;
            m = Move {
                pos: dpos,
                vel: Vec3::new(vel.x, 0.0, vel.z),
                ground: Some(dn),
                wall: fwd.wall,
                contacts,
                normals: Vec::new(),
            };
            rep.stepped = true;
        }
    }
    // Прилипание к земле при спуске со склона или ступени.
    if m.ground.is_none()
        && was_grounded
        && !rep.jumped
        && let Some((p, n)) = probe_ground(world, cfg, m.pos, cfg.snap_distance)
    {
        m.pos = p;
        m.ground = Some(n);
        m.vel.y = 0.0;
        rep.snapped = true;
    }
    if m.ground.is_none() && m.vel.y <= 0.0 {
        // Короткая проба: стоим ли на опоре (контакт мог не возникнуть при нулевом шаге).
        if let Some((_, n)) = probe_ground(world, cfg, m.pos, 0.02) {
            m.ground = Some(n);
        }
    }
    rep.contacts = m.contacts;
    state.position = m.pos.to_array();
    match m.ground {
        // Небольшая положительная вертикальная скорость возникает при проекции на кромку.
        Some(n) if !rep.jumped && m.vel.y <= 0.5 => {
            rep.landed = !was_grounded;
            state.grounded = true;
            state.ground_normal = n.to_array();
            m.vel.y = 0.0;
            state.air_ticks = 0;
        }
        _ => {
            state.grounded = false;
            state.ground_normal = [0.0, 1.0, 0.0];
            state.air_ticks = state.air_ticks.saturating_add(1);
        }
    }
    state.velocity = m.vel.to_array();
    rep
}


/// Динамическое тело, с которым взаимодействует контроллер (AABB).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DynamicProxy {
    pub id: u64,
    pub center: [f32; 3],
    pub half_extents: [f32; 3],
    pub velocity: [f32; 3],
    pub mass: f32,
}

/// Итог взаимодействия контроллера с динамическими телами за тик.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PushReport {
    pub pushed: u32,
    /// Суммарный импульс, переданный телам, Н·с.
    pub impulse: f32,
}

/// Толкание динамических тел капсулой (Этап 16): раздвижение по обратным массам
/// и неупругий обмен импульсом вдоль нормали контакта. Персонаж меняется только по XZ,
/// чтобы не ломать опору; тела получают полную поправку.
pub fn push_dynamic_bodies(
    cfg: &CharacterConfig,
    state: &mut CharacterState,
    character_mass: f32,
    bodies: &mut [DynamicProxy],
) -> PushReport {
    let mut rep = PushReport::default();
    let mc = character_mass.max(1e-3);
    let shape = ColliderShape::Capsule {
        radius: cfg.radius,
        half_height: cfg.half_height,
    };
    for b in bodies.iter_mut() {
        if b.mass.is_nan() || b.mass <= 0.0 {
            continue;
        }
        let mut pc = Vec3::from_array(state.position);
        let mut pb = Vec3::from_array(b.center);
        let Some((normal, pen, _)) = collide_shapes(
            shape,
            pc,
            Quat::IDENTITY,
            ColliderShape::Aabb {
                half_extents: Vec3::from_array(b.half_extents),
            },
            pb,
            Quat::IDENTITY,
        ) else {
            continue;
        };
        if pen.is_nan() || pen <= 0.0 || !normal.is_finite() {
            continue;
        }
        // Горизонтальная нормаль: толкаем вбок, не подбрасываем.
        let n = Vec3::new(normal.x, 0.0, normal.z).normalize_or_zero();
        if n == Vec3::ZERO {
            continue;
        }
        let mb = b.mass;
        let (kc, kb) = (mb / (mc + mb), mc / (mc + mb));
        pb += n * pen * kb;
        pc -= n * pen * kc;
        let mut vc = Vec3::from_array(state.velocity);
        let mut vb = Vec3::from_array(b.velocity);
        let rel = (vc - vb).dot(n);
        if rel > 0.0 {
            let j = rel * mc * mb / (mc + mb);
            vb += n * (j / mb);
            vc -= n * (j / mc);
            rep.impulse += j;
        }
        state.position = [pc.x, state.position[1], pc.z];
        state.velocity = [vc.x, state.velocity[1], vc.z];
        b.center = pb.to_array();
        b.velocity = vb.to_array();
        rep.pushed += 1;
    }
    rep
}
