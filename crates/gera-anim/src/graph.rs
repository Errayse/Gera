//! Детерминированные анимационные графы: машина состояний, 1D-blend и плавные переходы.
//!
//! Время состояний хранится в целых «милли-тиках» (1/1000 тика симуляции), поэтому
//! скорость воспроизведения не вносит накопления ошибок плавающей точки, а состояние
//! графа сериализуется побитово для контрольных точек и rollback.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::clip::AnimClip;
use crate::error::AnimError;
use crate::sampler::{LocalPose, blend_linear, sample_clip};
use crate::skeleton::Skeleton;

fn bad(s: impl Into<String>) -> AnimError {
    AnimError::InvalidGraph(s.into())
}

/// Параметр графа (скорость, флаг «на земле» и т.п.; флаги — 0.0/1.0).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnimParamSpec {
    pub name: String,
    #[serde(default)]
    pub default: f32,
}

/// Точка 1D-смешивания.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BlendPointSpec {
    pub value: f32,
    pub clip: String,
}

fn one() -> f32 {
    1.0
}

/// Движение состояния.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MotionSpec {
    /// Один клип с множителем скорости.
    Clip {
        clip: String,
        #[serde(default = "one")]
        speed: f32,
    },
    /// Линейное смешивание соседних клипов по параметру (blend space 1D).
    Blend1d {
        parameter: String,
        points: Vec<BlendPointSpec>,
    },
    /// Позу задаёт внешняя система (например, ragdoll); граф выдаёт bind-позу.
    External,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnimStateSpec {
    pub name: String,
    pub motion: MotionSpec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Gt,
    Ge,
    Lt,
    Le,
    Eq,
    Ne,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConditionSpec {
    pub parameter: String,
    pub op: CompareOp,
    pub value: f32,
}

/// Переход: проверяется в порядке объявления, первый подходящий срабатывает.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TransitionSpec {
    /// Исходное состояние или `*` (из любого).
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub conditions: Vec<ConditionSpec>,
    /// Длительность плавного перехода в тиках.
    #[serde(default)]
    pub duration_ticks: u32,
}

/// Декларативный анимационный граф (JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AnimGraphSpec {
    pub name: String,
    #[serde(default)]
    pub parameters: Vec<AnimParamSpec>,
    pub states: Vec<AnimStateSpec>,
    #[serde(default)]
    pub transitions: Vec<TransitionSpec>,
    pub initial: String,
}

impl AnimGraphSpec {
    pub fn json_schema() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(AnimGraphSpec)).unwrap_or(serde_json::Value::Null)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Motion {
    Clip { clip: usize, speed_milli: u64 },
    Blend { param: usize, points: Vec<(f32, usize)> },
    External,
}

#[derive(Debug, Clone, PartialEq)]
struct Transition {
    from: Option<usize>,
    to: usize,
    conditions: Vec<(usize, CompareOp, f32)>,
    duration: u32,
}

/// Скомпилированный граф: имена разрешены в индексы клипов и параметров.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimGraph {
    pub spec: AnimGraphSpec,
    params: BTreeMap<String, usize>,
    states: Vec<Motion>,
    transitions: Vec<Transition>,
    initial: usize,
}

/// Состояние графа для контрольных точек.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnimGraphState {
    pub current: u32,
    /// Состояние, из которого идёт плавный переход.
    pub previous: Option<u32>,
    pub fade_tick: u32,
    pub fade_len: u32,
    /// Время текущего и предыдущего состояний в 1/1000 тика.
    pub time_milli: u64,
    pub previous_time_milli: u64,
    pub params: Vec<f32>,
    pub transitions_taken: u64,
}

impl AnimGraphState {
    pub fn hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325_u64;
        let mut put = |b: &[u8]| {
            for &x in b {
                h ^= u64::from(x);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        put(&self.current.to_le_bytes());
        put(&self.previous.unwrap_or(u32::MAX).to_le_bytes());
        put(&self.fade_tick.to_le_bytes());
        put(&self.fade_len.to_le_bytes());
        put(&self.time_milli.to_le_bytes());
        put(&self.previous_time_milli.to_le_bytes());
        for p in &self.params {
            put(&p.to_bits().to_le_bytes());
        }
        put(&self.transitions_taken.to_le_bytes());
        h
    }
}

impl AnimGraph {
    /// Скомпилировать граф для набора клипов (по имени `AnimClip::name`).
    pub fn compile(spec: &AnimGraphSpec, clips: &[AnimClip]) -> Result<Self, AnimError> {
        let clip_index: BTreeMap<&str, usize> = clips.iter().enumerate().map(|(i, c)| (c.name.as_str(), i)).collect();
        let mut params = BTreeMap::new();
        for (i, p) in spec.parameters.iter().enumerate() {
            if !p.default.is_finite() || params.insert(p.name.clone(), i).is_some() {
                return Err(bad(format!("параметр '{}' повторяется или некорректен", p.name)));
            }
        }
        let mut names = BTreeMap::new();
        for (i, s) in spec.states.iter().enumerate() {
            if names.insert(s.name.as_str(), i).is_some() {
                return Err(bad(format!("состояние '{}' повторяется", s.name)));
            }
        }
        let clip = |n: &str| clip_index.get(n).copied().ok_or_else(|| bad(format!("нет клипа '{n}'")));
        let param = |n: &str| params.get(n).copied().ok_or_else(|| bad(format!("нет параметра '{n}'")));
        let mut states = Vec::new();
        for s in &spec.states {
            states.push(match &s.motion {
                MotionSpec::Clip { clip: c, speed } => {
                    if !speed.is_finite() || *speed < 0.0 || *speed > 16.0 {
                        return Err(bad(format!("скорость состояния '{}' вне 0..16", s.name)));
                    }
                    Motion::Clip {
                        clip: clip(c)?,
                        speed_milli: (speed * 1000.0).round() as u64,
                    }
                }
                MotionSpec::Blend1d { parameter, points } => {
                    if points.is_empty() {
                        return Err(bad(format!("пустой blend в '{}'", s.name)));
                    }
                    let mut pts = Vec::new();
                    for p in points {
                        if !p.value.is_finite() {
                            return Err(bad("некорректное значение точки blend"));
                        }
                        pts.push((p.value, clip(&p.clip)?));
                    }
                    if pts.windows(2).any(|w| w[1].0 <= w[0].0) {
                        return Err(bad(format!("точки blend '{}' должны возрастать", s.name)));
                    }
                    Motion::Blend {
                        param: param(parameter)?,
                        points: pts,
                    }
                }
                MotionSpec::External => Motion::External,
            });
        }
        let state = |n: &str| names.get(n).copied().ok_or_else(|| bad(format!("нет состояния '{n}'")));
        let mut transitions = Vec::new();
        for t in &spec.transitions {
            let mut conditions = Vec::new();
            for c in &t.conditions {
                if !c.value.is_finite() {
                    return Err(bad("некорректное значение условия"));
                }
                conditions.push((param(&c.parameter)?, c.op, c.value));
            }
            transitions.push(Transition {
                from: if t.from == "*" { None } else { Some(state(&t.from)?) },
                to: state(&t.to)?,
                conditions,
                duration: t.duration_ticks.min(600),
            });
        }
        Ok(Self {
            spec: spec.clone(),
            initial: state(&spec.initial)?,
            params,
            states,
            transitions,
        })
    }

    pub fn initial_state(&self) -> AnimGraphState {
        AnimGraphState {
            current: self.initial as u32,
            previous: None,
            fade_tick: 0,
            fade_len: 0,
            time_milli: 0,
            previous_time_milli: 0,
            params: self.spec.parameters.iter().map(|p| p.default).collect(),
            transitions_taken: 0,
        }
    }

    pub fn param_index(&self, name: &str) -> Option<usize> {
        self.params.get(name).copied()
    }

    pub fn state_name(&self, s: &AnimGraphState) -> &str {
        self.spec.states.get(s.current as usize).map_or("", |s| s.name.as_str())
    }

    /// Установить параметр (неизвестные имена и не-конечные значения игнорируются).
    pub fn set_param(&self, s: &mut AnimGraphState, name: &str, value: f32) {
        if let Some(i) = self.param_index(name)
            && value.is_finite()
            && let Some(p) = s.params.get_mut(i)
        {
            *p = value;
        }
    }

    fn speed(&self, state: usize) -> u64 {
        match self.states.get(state) {
            Some(Motion::Clip { speed_milli, .. }) => *speed_milli,
            _ => 1000,
        }
    }

    /// Продвинуть граф на один тик: проверить переходы и время.
    pub fn step(&self, s: &mut AnimGraphState) -> Result<(), AnimError> {
        if s.current as usize >= self.states.len() || s.params.len() != self.spec.parameters.len() {
            return Err(bad("состояние графа не соответствует графу"));
        }
        let cur = s.current as usize;
        let fired = self.transitions.iter().find(|t| {
            t.to != cur
                && t.from.is_none_or(|f| f == cur)
                && t.conditions.iter().all(|&(p, op, v)| {
                    let x = s.params[p];
                    match op {
                        CompareOp::Gt => x > v,
                        CompareOp::Ge => x >= v,
                        CompareOp::Lt => x < v,
                        CompareOp::Le => x <= v,
                        CompareOp::Eq => x == v,
                        CompareOp::Ne => x != v,
                    }
                })
        });
        if let Some(t) = fired {
            s.previous = (t.duration > 0).then_some(s.current);
            s.previous_time_milli = s.time_milli;
            s.current = t.to as u32;
            s.time_milli = 0;
            s.fade_tick = 0;
            s.fade_len = t.duration;
            s.transitions_taken += 1;
        }
        s.time_milli = s.time_milli.saturating_add(self.speed(s.current as usize));
        if let Some(p) = s.previous {
            s.previous_time_milli = s.previous_time_milli.saturating_add(self.speed(p as usize));
            s.fade_tick += 1;
            if s.fade_tick >= s.fade_len {
                s.previous = None;
                s.fade_len = 0;
                s.fade_tick = 0;
            }
        }
        Ok(())
    }

    fn motion_pose(
        &self,
        skeleton: &Skeleton,
        clips: &[AnimClip],
        state: usize,
        time_milli: u64,
        params: &[f32],
        sim_hz: u16,
    ) -> Result<LocalPose, AnimError> {
        let tick = time_milli / 1000;
        let get = |i: usize| clips.get(i).ok_or_else(|| bad("индекс клипа вне диапазона"));
        match self.states.get(state).ok_or_else(|| bad("состояние вне диапазона"))? {
            Motion::External => Ok(LocalPose::from_bind_pose(skeleton)),
            Motion::Clip { clip, .. } => Ok(sample_clip(skeleton, get(*clip)?, tick, sim_hz)),
            Motion::Blend { param, points } => {
                let x = params.get(*param).copied().unwrap_or(0.0);
                let (first, last) = (points[0], points[points.len() - 1]);
                if x <= first.0 || points.len() == 1 {
                    return Ok(sample_clip(skeleton, get(first.1)?, tick, sim_hz));
                }
                if x >= last.0 {
                    return Ok(sample_clip(skeleton, get(last.1)?, tick, sim_hz));
                }
                let k = points.windows(2).position(|w| x < w[1].0).unwrap_or(0);
                let (a, b) = (points[k], points[k + 1]);
                let w = (x - a.0) / (b.0 - a.0);
                let pa = sample_clip(skeleton, get(a.1)?, tick, sim_hz);
                let pb = sample_clip(skeleton, get(b.1)?, tick, sim_hz);
                blend_linear(&pa, &pb, w)
            }
        }
    }

    /// Вычислить локальную позу графа, включая плавный переход.
    pub fn evaluate(
        &self,
        skeleton: &Skeleton,
        clips: &[AnimClip],
        s: &AnimGraphState,
        sim_hz: u16,
    ) -> Result<LocalPose, AnimError> {
        let cur = self.motion_pose(skeleton, clips, s.current as usize, s.time_milli, &s.params, sim_hz)?;
        match s.previous {
            Some(p) if s.fade_len > 0 => {
                let prev = self.motion_pose(skeleton, clips, p as usize, s.previous_time_milli, &s.params, sim_hz)?;
                blend_linear(&prev, &cur, s.fade_tick as f32 / s.fade_len as f32)
            }
            _ => Ok(cur),
        }
    }
}

/// Граф персонажа по умолчанию: idle ↔ locomotion (blend по скорости) ↔ jump ↔ ragdoll.
pub fn default_character_graph() -> AnimGraphSpec {
    let p = |n: &str, d: f32| AnimParamSpec {
        name: n.to_owned(),
        default: d,
    };
    let c = |parameter: &str, op: CompareOp, value: f32| ConditionSpec {
        parameter: parameter.to_owned(),
        op,
        value,
    };
    let t = |from: &str, to: &str, conditions: Vec<ConditionSpec>, d: u32| TransitionSpec {
        from: from.to_owned(),
        to: to.to_owned(),
        conditions,
        duration_ticks: d,
    };
    AnimGraphSpec {
        name: "character".to_owned(),
        parameters: vec![p("speed", 0.0), p("grounded", 1.0), p("ragdoll", 0.0)],
        states: vec![
            AnimStateSpec {
                name: "idle".to_owned(),
                motion: MotionSpec::Clip {
                    clip: "wave".to_owned(),
                    speed: 0.5,
                },
            },
            AnimStateSpec {
                name: "locomotion".to_owned(),
                motion: MotionSpec::Blend1d {
                    parameter: "speed".to_owned(),
                    points: vec![
                        BlendPointSpec {
                            value: 0.0,
                            clip: "wave".to_owned(),
                        },
                        BlendPointSpec {
                            value: 4.0,
                            clip: "walk".to_owned(),
                        },
                    ],
                },
            },
            AnimStateSpec {
                name: "jump".to_owned(),
                motion: MotionSpec::Clip {
                    clip: "walk".to_owned(),
                    speed: 2.0,
                },
            },
            AnimStateSpec {
                name: "ragdoll".to_owned(),
                motion: MotionSpec::External,
            },
        ],
        transitions: vec![
            t("*", "ragdoll", vec![c("ragdoll", CompareOp::Gt, 0.5)], 0),
            t("idle", "jump", vec![c("grounded", CompareOp::Lt, 0.5)], 4),
            t("locomotion", "jump", vec![c("grounded", CompareOp::Lt, 0.5)], 4),
            t("jump", "locomotion", vec![c("grounded", CompareOp::Gt, 0.5)], 6),
            t("idle", "locomotion", vec![c("speed", CompareOp::Gt, 0.2)], 8),
            t("locomotion", "idle", vec![c("speed", CompareOp::Le, 0.2)], 8),
        ],
        initial: "idle".to_owned(),
    }
}
