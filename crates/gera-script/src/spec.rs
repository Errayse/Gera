//! Декларативный JSON-формат детерминированных игровых скриптов.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Число с фиксированной точкой Q32.32.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fixed(pub i64);

impl Fixed {
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(1_i64 << 32);

    /// Преобразовать конечное число; округление к ближайшему.
    pub fn from_f64(v: f64) -> Option<Self> {
        if !v.is_finite() {
            return None;
        }
        let scaled = (v * 4_294_967_296.0).round();
        if scaled < i64::MIN as f64 || scaled >= 9_223_372_036_854_775_808.0 {
            return None;
        }
        Some(Self(scaled as i64))
    }

    pub fn to_f64(self) -> f64 {
        self.0 as f64 / 4_294_967_296.0
    }

    pub fn from_i64(v: i64) -> Option<Self> {
        v.checked_mul(1_i64 << 32).map(Self)
    }
}

impl Serialize for Fixed {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(self.to_f64())
    }
}

impl<'de> Deserialize<'de> for Fixed {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = f64::deserialize(d)?;
        Self::from_f64(v).ok_or_else(|| serde::de::Error::custom("число вне диапазона Q32.32"))
    }
}

/// Операнд: числовая константа или идентификатор узла выражения.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Operand {
    Literal(f64),
    Node(String),
}

impl From<f64> for Operand {
    fn from(v: f64) -> Self {
        Self::Literal(v)
    }
}

impl From<&str> for Operand {
    fn from(v: &str) -> Self {
        Self::Node(v.to_owned())
    }
}

/// Бинарная операция.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Min,
    Max,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

/// Унарная операция.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnaryOp {
    Neg,
    Abs,
    Not,
    Floor,
    Sqrt,
}

/// Узел графа выражений.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExprOp {
    Const {
        value: f64,
    },
    Tick {},
    /// Прочитать числовое поле текущей сущности ECS.
    Read {
        field: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<f64>,
    },
    /// Прочитать поле другой сущности по имени.
    ReadEntity {
        entity: String,
        field: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default: Option<f64>,
    },
    GetState {
        name: String,
    },
    Binary {
        kind: BinaryOp,
        a: Operand,
        b: Operand,
    },
    Unary {
        kind: UnaryOp,
        a: Operand,
    },
    /// Выбрать a, если condition != 0, иначе b.
    Select {
        condition: Operand,
        a: Operand,
        b: Operand,
    },
    EventCount {
        event: String,
    },
    EventSum {
        event: String,
    },
    /// Детерминированное псевдослучайное число в [0, 1).
    Random {},
    /// Число сущностей с тегом.
    CountTag {
        tag: String,
    },
}

/// Инструкция управления. Идентификатор id используется в диагностике.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Statement {
    Write {
        id: String,
        field: String,
        value: Operand,
    },
    SetState {
        id: String,
        name: String,
        value: Operand,
    },
    Emit {
        id: String,
        event: String,
        value: Operand,
    },
    If {
        id: String,
        condition: Operand,
        then: Vec<Statement>,
        #[serde(default, rename = "else")]
        otherwise: Vec<Statement>,
    },
    Repeat {
        id: String,
        count: Operand,
        body: Vec<Statement>,
    },
    While {
        id: String,
        condition: Operand,
        body: Vec<Statement>,
    },
}

impl Statement {
    pub fn id(&self) -> &str {
        match self {
            Self::Write { id, .. }
            | Self::SetState { id, .. }
            | Self::Emit { id, .. }
            | Self::If { id, .. }
            | Self::Repeat { id, .. }
            | Self::While { id, .. } => id,
        }
    }
}

/// Разрешения песочницы. Пустой список запрещает соответствующий доступ.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Capabilities {
    pub read: Vec<String>,
    pub write: Vec<String>,
    pub emit: Vec<String>,
    pub listen: Vec<String>,
    pub count_tags: Vec<String>,
}

fn default_version() -> String {
    "1".to_owned()
}
fn default_target() -> String {
    "*".to_owned()
}
fn default_fuel() -> u64 {
    10_000
}
fn default_tick_fuel() -> u64 {
    1_000_000
}

/// Корневой документ скрипта. Выполняется для каждой подходящей сущности на каждом тике.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScriptSpec {
    #[serde(default = "default_version")]
    pub schema_version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Тег сущностей или "*" для всех сущностей с ScriptEntity.
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default = "default_fuel")]
    pub fuel_per_entity: u64,
    #[serde(default = "default_tick_fuel")]
    pub fuel_per_tick: u64,
    #[serde(default)]
    pub state: BTreeMap<String, f64>,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub nodes: BTreeMap<String, ExprOp>,
    pub body: Vec<Statement>,
}

/// Схема скрипта или сценария hot-reload с сохранением исходного порядка полей.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(transparent)]
pub struct ScriptSchema(schemars::Schema);

impl ScriptSchema {
    pub fn script() -> Self {
        Self(schemars::schema_for!(ScriptSpec))
    }

    pub fn reload() -> Self {
        Self(schemars::schema_for!(crate::scenario::ReloadScenario))
    }
}

pub fn script_json_schema() -> serde_json::Value {
    serde_json::to_value(schemars::schema_for!(ScriptSpec)).unwrap_or(serde_json::Value::Null)
}
