//! Компилятор графа скрипта в регистровый байткод и детерминированная ВМ.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use gera_ecs::{Entity, World};
use serde::{Deserialize, Serialize};

use crate::spec::{BinaryOp, Capabilities, ExprOp, Fixed, Operand, ScriptSpec, Statement, UnaryOp};

/// Структурированная ошибка для ИИ-агента.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptError {
    pub code: String,
    pub script: String,
    pub node: String,
    pub message: String,
    pub hint: String,
    pub entity: Option<String>,
    pub tick: Option<u64>,
    pub pc: Option<usize>,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] скрипт '{}', узел '{}': {}",
            self.code, self.script, self.node, self.message
        )?;
        if let Some(e) = &self.entity {
            write!(f, " (сущность '{e}'")?;
            if let Some(t) = self.tick {
                write!(f, ", тик {t}")?;
            }
            write!(f, ")")?;
        }
        if !self.hint.is_empty() {
            write!(f, "; подсказка: {}", self.hint)?;
        }
        Ok(())
    }
}
impl std::error::Error for ScriptError {}

pub type ScriptResult<T> = Result<T, Box<ScriptError>>;

fn err(
    code: &str,
    script: &str,
    node: &str,
    message: impl Into<String>,
    hint: impl Into<String>,
) -> Box<ScriptError> {
    Box::new(ScriptError {
        code: code.to_owned(),
        script: script.to_owned(),
        node: node.to_owned(),
        message: message.into(),
        hint: hint.into(),
        entity: None,
        tick: None,
        pc: None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Arg {
    Reg(u16),
    Const(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Op {
    Read {
        dst: u16,
        field: u16,
        default: Option<i64>,
    },
    ReadEntity {
        dst: u16,
        entity: u16,
        field: u16,
        default: Option<i64>,
    },
    Tick {
        dst: u16,
    },
    GetState {
        dst: u16,
        state: u16,
    },
    Binary {
        dst: u16,
        kind: BinaryOpSerde,
        a: Arg,
        b: Arg,
    },
    Unary {
        dst: u16,
        kind: UnaryOpSerde,
        a: Arg,
    },
    Select {
        dst: u16,
        condition: Arg,
        a: Arg,
        b: Arg,
    },
    Event {
        dst: u16,
        event: u16,
        sum: bool,
    },
    Random {
        dst: u16,
    },
    CountTag {
        dst: u16,
        tag: u16,
    },
    Write {
        field: u16,
        src: Arg,
    },
    SetState {
        state: u16,
        src: Arg,
    },
    Emit {
        event: u16,
        src: Arg,
    },
    Jump {
        to: usize,
    },
    JumpIfZero {
        condition: Arg,
        to: usize,
    },
    LoopStart {
        slot: u16,
        count: Arg,
        end: usize,
    },
    LoopNext {
        slot: u16,
        start: usize,
    },
}

// Компактные внутренние коды операций.
type BinaryOpSerde = u8;
type UnaryOpSerde = u8;

#[derive(Debug, Clone, Copy, Serialize)]
struct Instruction {
    op: Op,
    source: u32,
}

/// Скомпилированная неизменяемая программа.
#[derive(Debug, Clone)]
pub struct Program {
    name: String,
    target: String,
    fuel_per_entity: u64,
    fuel_per_tick: u64,
    initial_state: Vec<(String, Fixed)>,
    capabilities: Capabilities,
    strings: Vec<String>,
    sources: Vec<String>,
    code: Vec<Instruction>,
    registers: usize,
    loops: usize,
    hash: String,
}

#[derive(Default)]
struct SourceInfo;
const _: () = {
    let _ = std::mem::size_of::<SourceInfo>();
};

struct Compiler<'a> {
    spec: &'a ScriptSpec,
    strings: Vec<String>,
    sources: Vec<String>,
    code: Vec<Instruction>,
    node_regs: BTreeMap<String, u16>,
    loops: usize,
    statement_ids: BTreeSet<String>,
    statement_count: usize,
}

fn bin_code(k: BinaryOp) -> u8 {
    k as u8
}
fn un_code(k: UnaryOp) -> u8 {
    k as u8
}

fn dependencies(e: &ExprOp) -> Vec<&Operand> {
    match e {
        ExprOp::Binary { a, b, .. } | ExprOp::Select { a, b, .. } => {
            let mut v = vec![a, b];
            if let ExprOp::Select { condition, .. } = e {
                v.push(condition);
            }
            v
        }
        ExprOp::Unary { a, .. } => vec![a],
        _ => Vec::new(),
    }
}

impl<'a> Compiler<'a> {
    fn fail(&self, code: &str, node: &str, msg: impl Into<String>, hint: &str) -> Box<ScriptError> {
        err(code, &self.spec.name, node, msg, hint)
    }

    fn intern(&mut self, s: &str) -> ScriptResult<u16> {
        if let Some(i) = self.strings.iter().position(|x| x == s) {
            return Ok(i as u16);
        }
        if self.strings.len() >= usize::from(u16::MAX) {
            return Err(self.fail("limit", "$", "слишком много имён", "уменьшите скрипт"));
        }
        self.strings.push(s.to_owned());
        Ok((self.strings.len() - 1) as u16)
    }

    fn fixed(&self, node: &str, v: f64) -> ScriptResult<i64> {
        Fixed::from_f64(v).map(|f| f.0).ok_or_else(|| {
            self.fail(
                "number_range",
                node,
                format!("число {v} не представимо в Q32.32"),
                "используйте конечное число в диапазоне примерно (-2147483648, 2147483648)",
            )
        })
    }

    fn require(&self, node: &str, kind: &str, list: &[String], name: &str) -> ScriptResult<()> {
        if list.iter().any(|x| x == name) {
            Ok(())
        } else {
            Err(self.fail(
                "capability_denied",
                node,
                format!("нет разрешения capabilities.{kind} для '{name}'"),
                &format!("добавьте '{name}' в capabilities.{kind}"),
            ))
        }
    }

    fn arg(&self, node: &str, o: &Operand) -> ScriptResult<Arg> {
        match o {
            Operand::Literal(v) => Ok(Arg::Const(self.fixed(node, *v)?)),
            Operand::Node(n) => self
                .node_regs
                .get(n)
                .copied()
                .map(Arg::Reg)
                .ok_or_else(|| {
                    self.fail(
                        "unknown_node",
                        node,
                        format!("неизвестный узел выражения '{n}'"),
                        "проверьте идентификаторы в nodes; строки в операндах обозначают ссылки на узлы",
                    )
                }),
        }
    }

    fn emit(&mut self, source: u32, op: Op) -> ScriptResult<usize> {
        if self.code.len() >= 100_000 {
            return Err(self.fail(
                "limit",
                "$",
                "байткод превышает 100000 инструкций",
                "разделите скрипт на несколько частей",
            ));
        }
        self.code.push(Instruction { op, source });
        Ok(self.code.len() - 1)
    }

    fn source(&mut self, id: &str) -> u32 {
        self.sources.push(id.to_owned());
        (self.sources.len() - 1) as u32
    }

    fn validate_graph(&self) -> ScriptResult<()> {
        // Итеративный DFS для обнаружения циклов без переполнения стека.
        let mut state: BTreeMap<&str, u8> = BTreeMap::new();
        for start in self.spec.nodes.keys() {
            if state.get(start.as_str()) == Some(&2) {
                continue;
            }
            let mut stack: Vec<(&str, usize)> = vec![(start.as_str(), 0)];
            state.insert(start.as_str(), 1);
            while let Some(&(n, idx)) = stack.last() {
                let expr = &self.spec.nodes[n];
                let deps = dependencies(expr);
                if idx < deps.len() {
                    if let Some(top) = stack.last_mut() {
                        top.1 += 1;
                    }
                    match deps[idx] {
                        Operand::Literal(v) => {
                            self.fixed(n, *v)?;
                        }
                        Operand::Node(d) => {
                            let Some((key, _)) = self.spec.nodes.get_key_value(d) else {
                                self.arg(n, &Operand::Node(d.clone()))?;
                                continue;
                            };
                            match state.get(key.as_str()).copied().unwrap_or(0) {
                                1 => {
                                    return Err(self.fail(
                                        "cycle",
                                        n,
                                        format!("цикл в графе выражений через узел '{key}'"),
                                        "для значения между итерациями используйте set_state и get_state",
                                    ));
                                }
                                0 => {
                                    state.insert(key.as_str(), 1);
                                    stack.push((key.as_str(), 0));
                                }
                                _ => {}
                            }
                        }
                    }
                } else {
                    state.insert(n, 2);
                    stack.pop();
                }
            }
        }
        Ok(())
    }

    fn check_caps(&self) -> ScriptResult<()> {
        let c = &self.spec.capabilities;
        for (id, e) in &self.spec.nodes {
            match e {
                ExprOp::Read { field, .. } | ExprOp::ReadEntity { field, .. } => {
                    self.require(id, "read", &c.read, field)?;
                }
                ExprOp::GetState { name } => {
                    if !self.spec.state.contains_key(name) {
                        return Err(self.fail(
                            "unknown_state",
                            id,
                            format!("состояние '{name}' не объявлено"),
                            "объявите начальное значение в state",
                        ));
                    }
                }
                ExprOp::EventCount { event } | ExprOp::EventSum { event } => {
                    self.require(id, "listen", &c.listen, event)?;
                }
                ExprOp::CountTag { tag } => self.require(id, "count_tags", &c.count_tags, tag)?,
                ExprOp::Const { value } => {
                    self.fixed(id, *value)?;
                }
                _ => {}
            }
            if let ExprOp::Read {
                default: Some(d), ..
            }
            | ExprOp::ReadEntity {
                default: Some(d), ..
            } = e
            {
                self.fixed(id, *d)?;
            }
        }
        Ok(())
    }

    fn prepare(&mut self, roots: &[&Operand], node: &str) -> ScriptResult<()> {
        let mut visited = BTreeSet::new();
        // Итеративный postorder.
        for root in roots {
            let Operand::Node(n) = root else {
                self.arg(node, root)?;
                continue;
            };
            self.arg(node, root)?;
            let mut stack: Vec<(String, bool)> = vec![(n.clone(), false)];
            while let Some((id, expanded)) = stack.pop() {
                if expanded {
                    if visited.insert(id.clone()) {
                        self.emit_expr(&id)?;
                    }
                    continue;
                }
                if visited.contains(&id) {
                    continue;
                }
                stack.push((id.clone(), true));
                let expr = self.spec.nodes[&id].clone();
                let deps = dependencies(&expr);
                for d in deps.into_iter().rev() {
                    if let Operand::Node(child) = d
                        && !visited.contains(child)
                    {
                        stack.push((child.clone(), false));
                    }
                }
            }
        }
        Ok(())
    }

    fn emit_expr(&mut self, id: &str) -> ScriptResult<()> {
        let e = self.spec.nodes[id].clone();
        let dst = self.node_regs[id];
        let src = self.source(id);
        let default = |c: &Self, d: &Option<f64>| -> ScriptResult<Option<i64>> {
            d.map(|v| c.fixed(id, v)).transpose()
        };
        let op = match &e {
            ExprOp::Const { value } => {
                // Константа передаётся через сложение с нулём: сохраняем единый регистровый вид.
                Op::Binary {
                    dst,
                    kind: bin_code(BinaryOp::Add),
                    a: Arg::Const(self.fixed(id, *value)?),
                    b: Arg::Const(0),
                }
            }
            ExprOp::Tick {} => Op::Tick { dst },
            ExprOp::Read { field, default: d } => Op::Read {
                dst,
                field: self.intern(field)?,
                default: default(self, d)?,
            },
            ExprOp::ReadEntity {
                entity,
                field,
                default: d,
            } => Op::ReadEntity {
                dst,
                entity: self.intern(entity)?,
                field: self.intern(field)?,
                default: default(self, d)?,
            },
            ExprOp::GetState { name } => Op::GetState {
                dst,
                state: self.state_index(id, name)?,
            },
            ExprOp::Binary { kind, a, b } => Op::Binary {
                dst,
                kind: bin_code(*kind),
                a: self.arg(id, a)?,
                b: self.arg(id, b)?,
            },
            ExprOp::Unary { kind, a } => Op::Unary {
                dst,
                kind: un_code(*kind),
                a: self.arg(id, a)?,
            },
            ExprOp::Select { condition, a, b } => Op::Select {
                dst,
                condition: self.arg(id, condition)?,
                a: self.arg(id, a)?,
                b: self.arg(id, b)?,
            },
            ExprOp::EventCount { event } => Op::Event {
                dst,
                event: self.intern(event)?,
                sum: false,
            },
            ExprOp::EventSum { event } => Op::Event {
                dst,
                event: self.intern(event)?,
                sum: true,
            },
            ExprOp::Random {} => Op::Random { dst },
            ExprOp::CountTag { tag } => Op::CountTag {
                dst,
                tag: self.intern(tag)?,
            },
        };
        self.emit(src, op)?;
        Ok(())
    }

    fn state_index(&self, node: &str, name: &str) -> ScriptResult<u16> {
        self.spec
            .state
            .keys()
            .position(|k| k == name)
            .map(|i| i as u16)
            .ok_or_else(|| {
                self.fail(
                    "unknown_state",
                    node,
                    format!("состояние '{name}' не объявлено"),
                    "объявите начальное значение в state",
                )
            })
    }

    fn set_target(&mut self, at: usize, target: usize) {
        match &mut self.code[at].op {
            Op::Jump { to } | Op::JumpIfZero { to, .. } => *to = target,
            Op::LoopStart { end, .. } => *end = target,
            _ => {}
        }
    }

    fn block(&mut self, body: &[Statement], depth: usize) -> ScriptResult<()> {
        if depth > 64 {
            return Err(self.fail(
                "limit",
                "$",
                "вложенность управляющих инструкций больше 64",
                "упростите вложенность",
            ));
        }
        for s in body {
            self.statement_count += 1;
            if self.statement_count > 10_000 {
                return Err(self.fail(
                    "limit",
                    s.id(),
                    "слишком много инструкций",
                    "уменьшите скрипт",
                ));
            }
            let id = s.id();
            if id.is_empty() || !self.statement_ids.insert(id.to_owned()) {
                return Err(self.fail(
                    "duplicate_statement",
                    id,
                    "идентификатор инструкции пуст или повторяется",
                    "задайте каждой инструкции body уникальный непустой id",
                ));
            }
            let src = self.source(id);
            match s {
                Statement::Write { field, value, .. } => {
                    self.require(id, "write", &self.spec.capabilities.write, field)?;
                    self.prepare(&[value], id)?;
                    let field = self.intern(field)?;
                    let src_arg = self.arg(id, value)?;
                    self.emit(
                        src,
                        Op::Write {
                            field,
                            src: src_arg,
                        },
                    )?;
                }
                Statement::SetState { name, value, .. } => {
                    let state = self.state_index(id, name)?;
                    self.prepare(&[value], id)?;
                    let v = self.arg(id, value)?;
                    self.emit(src, Op::SetState { state, src: v })?;
                }
                Statement::Emit { event, value, .. } => {
                    self.require(id, "emit", &self.spec.capabilities.emit, event)?;
                    self.prepare(&[value], id)?;
                    let event = self.intern(event)?;
                    let v = self.arg(id, value)?;
                    self.emit(src, Op::Emit { event, src: v })?;
                }
                Statement::If {
                    condition,
                    then,
                    otherwise,
                    ..
                } => {
                    self.prepare(&[condition], id)?;
                    let c = self.arg(id, condition)?;
                    let branch = self.emit(
                        src,
                        Op::JumpIfZero {
                            condition: c,
                            to: 0,
                        },
                    )?;
                    self.block(then, depth + 1)?;
                    let jump = self.emit(src, Op::Jump { to: 0 })?;
                    let else_at = self.code.len();
                    self.set_target(branch, else_at);
                    self.block(otherwise, depth + 1)?;
                    let end = self.code.len();
                    self.set_target(jump, end);
                }
                Statement::Repeat { count, body, .. } => {
                    self.prepare(&[count], id)?;
                    let count = self.arg(id, count)?;
                    let slot = self.loops as u16;
                    self.loops += 1;
                    let init = self.emit(
                        src,
                        Op::LoopStart {
                            slot,
                            count,
                            end: 0,
                        },
                    )?;
                    let body_start = self.code.len();
                    self.block(body, depth + 1)?;
                    self.emit(
                        src,
                        Op::LoopNext {
                            slot,
                            start: body_start,
                        },
                    )?;
                    let end = self.code.len();
                    self.set_target(init, end);
                }
                Statement::While {
                    condition, body, ..
                } => {
                    let start = self.code.len();
                    self.prepare(&[condition], id)?;
                    let c = self.arg(id, condition)?;
                    // Пустая константа в условии всё равно должна расходовать топливо.
                    let branch = self.emit(
                        src,
                        Op::JumpIfZero {
                            condition: c,
                            to: 0,
                        },
                    )?;
                    self.block(body, depth + 1)?;
                    self.emit(src, Op::Jump { to: start })?;
                    let end = self.code.len();
                    self.set_target(branch, end);
                }
            }
        }
        Ok(())
    }
}

/// Хэш FNV-1a для внутреннего состояния.
#[derive(Debug, Clone, Copy)]
pub struct StableHash(pub u64);

impl Default for StableHash {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}
impl StableHash {
    pub fn bytes(&mut self, b: &[u8]) {
        self.0 = {
            let mut h = self.0;
            for &x in b {
                h ^= u64::from(x);
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
            }
            h
        };
    }
    pub fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.bytes(s.as_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    pub fn hex(self) -> String {
        format!("{:016x}", self.0)
    }
}

impl Program {
    pub fn parse(bytes: &[u8]) -> ScriptResult<Self> {
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(err(
                "limit",
                "$",
                "$",
                "размер скрипта превышает 4 МиБ",
                "уменьшите файл",
            ));
        }
        let spec: ScriptSpec = serde_json::from_slice(bytes).map_err(|e| {
            err(
                "parse_error",
                "$",
                "$",
                e.to_string(),
                "проверьте формат по schemas/script.schema.json",
            )
        })?;
        Self::compile(&spec)
    }

    pub fn compile(spec: &ScriptSpec) -> ScriptResult<Self> {
        if spec.schema_version != "1" {
            return Err(err(
                "schema_version",
                &spec.name,
                "$",
                format!("неподдерживаемая версия '{}'", spec.schema_version),
                "используйте schema_version: \"1\"",
            ));
        }
        if spec.name.is_empty() {
            return Err(err(
                "invalid_name",
                &spec.name,
                "$",
                "имя скрипта пусто",
                "задайте name",
            ));
        }
        if spec.fuel_per_entity == 0
            || spec.fuel_per_entity > 10_000_000
            || spec.fuel_per_tick == 0
            || spec.fuel_per_tick > 100_000_000
        {
            return Err(err(
                "fuel_limit",
                &spec.name,
                "$",
                "недопустимый лимит топлива",
                "fuel_per_entity: 1..=10000000; fuel_per_tick: 1..=100000000",
            ));
        }
        if spec.nodes.len() > 4096 || spec.state.len() > 1024 {
            return Err(err(
                "limit",
                &spec.name,
                "$",
                "слишком много узлов (максимум 4096) или переменных state (максимум 1024)",
                "разделите скрипт",
            ));
        }
        let mut c = Compiler {
            spec,
            strings: Vec::new(),
            sources: Vec::new(),
            code: Vec::new(),
            node_regs: spec
                .nodes
                .keys()
                .enumerate()
                .map(|(i, k)| (k.clone(), i as u16))
                .collect(),
            loops: 0,
            statement_ids: BTreeSet::new(),
            statement_count: 0,
        };
        c.validate_graph()?;
        c.check_caps()?;
        // Проверяем возможность представления литералов и ссылки даже в неиспользуемых местах.
        c.block(&spec.body, 0)?;
        let mut initial_state = Vec::new();
        for (k, v) in &spec.state {
            initial_state.push((k.clone(), Fixed(c.fixed("$", *v)?)));
        }
        let mut p = Self {
            name: spec.name.clone(),
            target: spec.target.clone(),
            fuel_per_entity: spec.fuel_per_entity,
            fuel_per_tick: spec.fuel_per_tick,
            initial_state,
            capabilities: spec.capabilities.clone(),
            strings: c.strings,
            sources: c.sources,
            code: c.code,
            registers: spec.nodes.len(),
            loops: c.loops,
            hash: String::new(),
        };
        let canonical = serde_json::to_vec(&(
            &p.name,
            &p.target,
            p.fuel_per_entity,
            p.fuel_per_tick,
            &p.initial_state
                .iter()
                .map(|(k, v)| (k, v.0))
                .collect::<Vec<_>>(),
            &p.capabilities,
            &p.strings,
            &p.code,
            p.registers,
            p.loops,
        ))
        .map_err(|e| err("internal", &spec.name, "$", e.to_string(), ""))?;
        let mut h = StableHash::default();
        h.bytes(b"gera-script-v1");
        h.bytes(&canonical);
        p.hash = h.hex();
        Ok(p)
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    /// Есть ли в программе узел или оператор с таким идентификатором.
    pub fn has_source(&self, node: &str) -> bool {
        self.sources.iter().any(|s| s == node)
    }
    /// Перенести значения состояния на текущую версию программы.
    pub fn migrated_values(
        &self,
        old: &BTreeMap<String, crate::spec::Fixed>,
    ) -> BTreeMap<String, crate::spec::Fixed> {
        self.initial_state
            .iter()
            .map(|(k, v)| (k.clone(), old.get(k).copied().unwrap_or(*v)))
            .collect()
    }
    pub fn target(&self) -> &str {
        &self.target
    }
    pub fn script_hash(&self) -> &str {
        &self.hash
    }
    pub fn instruction_count(&self) -> usize {
        self.code.len()
    }
    pub fn register_count(&self) -> usize {
        self.registers
    }
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Текстовый дизассемблер с привязкой к узлам.
    pub fn disassemble(&self) -> Vec<String> {
        self.code
            .iter()
            .enumerate()
            .map(|(i, ins)| {
                let source = self
                    .sources
                    .get(ins.source as usize)
                    .map_or("?", String::as_str);
                format!("{i:04} [{source}] {:?}", ins.op)
            })
            .collect()
    }
}

/// Компонент ECS, доступный скриптам через узкий API.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptEntity {
    pub name: String,
    pub fields: BTreeMap<String, Fixed>,
    /// Состояние: имя скрипта -> переменная -> значение.
    pub state: BTreeMap<String, BTreeMap<String, Fixed>>,
}

/// Событие скриптовой песочницы.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptEvent {
    pub name: String,
    pub source: String,
    pub value: Fixed,
    pub tick: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRunReport {
    pub script: String,
    pub entities: usize,
    pub fuel_used: u64,
    pub events: usize,
}

/// Найти сущности скриптов в детерминированном порядке имён.
pub fn script_entities(world: &World) -> Vec<Entity> {
    let mut out: Vec<(Entity, &str)> = world
        .entities()
        .filter_map(|e| world.get::<ScriptEntity>(e).map(|s| (e, s.name.as_str())))
        .collect();
    out.sort_by(|a, b| a.1.cmp(b.1));
    out.into_iter().map(|(e, _)| e).collect()
}

/// Создать скриптовую сущность в ECS.
pub fn spawn_script_entity(
    world: &mut World,
    name: impl Into<String>,
    tags: &[String],
    fields: BTreeMap<String, Fixed>,
) -> ScriptResult<Entity> {
    let name = name.into();
    if world
        .entities()
        .any(|e| world.get::<ScriptEntity>(e).is_some_and(|s| s.name == name))
    {
        return Err(err(
            "duplicate_entity",
            "$",
            "$",
            format!("сущность '{name}' уже существует"),
            "используйте уникальные имена сущностей",
        ));
    }
    let e = world.spawn();
    world.insert(
        e,
        ScriptEntity {
            name,
            fields,
            state: BTreeMap::new(),
        },
    );
    for t in tags {
        world.add_tag(e, t.clone());
    }
    Ok(e)
}

fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn checked(v: i128) -> Result<i64, (&'static str, &'static str)> {
    i64::try_from(v).map_err(|_| ("overflow", "переполнение числа Q32.32"))
}

fn boolean(v: bool) -> i64 {
    if v { Fixed::ONE.0 } else { 0 }
}

fn binary(kind: u8, a: i64, b: i64) -> Result<i64, (&'static str, &'static str)> {
    let (x, y) = (i128::from(a), i128::from(b));
    match kind {
        0 => checked(x + y),
        1 => checked(x - y),
        2 => checked((x * y) >> 32),
        3 | 4 => {
            if b == 0 {
                return Err(("division_by_zero", "деление на ноль"));
            }
            if kind == 3 {
                checked((x << 32) / y)
            } else {
                checked(x % y)
            }
        }
        5 => Ok(a.min(b)),
        6 => Ok(a.max(b)),
        7 => Ok(boolean(a == b)),
        8 => Ok(boolean(a != b)),
        9 => Ok(boolean(a < b)),
        10 => Ok(boolean(a <= b)),
        11 => Ok(boolean(a > b)),
        12 => Ok(boolean(a >= b)),
        13 => Ok(boolean(a != 0 && b != 0)),
        14 => Ok(boolean(a != 0 || b != 0)),
        _ => Err(("internal", "неизвестная бинарная операция")),
    }
}

fn isqrt(n: u128) -> u128 {
    if n == 0 {
        return 0;
    }
    let bits = 128 - n.leading_zeros();
    let mut x = 1_u128 << bits.div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

fn unary(kind: u8, a: i64) -> Result<i64, (&'static str, &'static str)> {
    match kind {
        0 => checked(-i128::from(a)),
        1 => checked(i128::from(a).abs()),
        2 => Ok(boolean(a == 0)),
        3 => Ok(a & !0xffff_ffff_i64),
        4 => {
            if a < 0 {
                return Err(("math_domain", "квадратный корень из отрицательного числа"));
            }
            checked(isqrt((a as u128) << 32) as i128)
        }
        _ => Err(("internal", "неизвестная унарная операция")),
    }
}

/// Контекст одного запуска программы.
pub struct ExecutionContext<'a> {
    pub tick: u64,
    pub seed: u64,
    pub incoming: &'a [ScriptEvent],
}

pub const MAX_EVENTS_PER_TICK: usize = 10_000;

impl Program {
    /// Выполнить программу атомарно: при ошибке изменения ECS и события этого запуска откатываются.
    pub fn execute(
        &self,
        world: &mut World,
        ctx: &ExecutionContext<'_>,
        outgoing: &mut Vec<ScriptEvent>,
    ) -> ScriptResult<ScriptRunReport> {
        let entities = script_entities(world);
        let mut names: BTreeMap<String, Entity> = BTreeMap::new();
        for &e in &entities {
            if let Some(s) = world.get::<ScriptEntity>(e) {
                names.insert(s.name.clone(), e);
            }
        }
        let mut undo: Vec<(Entity, ScriptEntity)> = Vec::new();
        let trace_start = crate::trace::with_seq();
        let event_start = outgoing.len();
        let mut fuel_total = 0_u64;
        let mut report = ScriptRunReport {
            script: self.name.clone(),
            ..Default::default()
        };
        let mut regs = vec![0_i64; self.registers];
        let mut loops = vec![0_u64; self.loops];

        for e in entities {
            if self.target != "*" && !world.has_tag(e, &self.target) {
                continue;
            }
            let Some(original) = world.get::<ScriptEntity>(e).cloned() else {
                continue;
            };
            let mut local = original.clone();
            if !local.state.contains_key(&self.name) {
                local.state.insert(
                    self.name.clone(),
                    self.initial_state.iter().cloned().collect(),
                );
            }
            let available = self
                .fuel_per_entity
                .min(self.fuel_per_tick.saturating_sub(fuel_total));
            let mut used = 0_u64;
            let result = self.run_entity(
                world, &names, &mut local, ctx, outgoing, &mut regs, &mut loops, available,
                &mut used,
            );
            fuel_total += used;
            if let Err(mut er) = result {
                for (ue, previous) in undo.into_iter().rev() {
                    world.insert(ue, previous);
                }
                outgoing.truncate(event_start);
                crate::trace::mark_rollback(trace_start);
                er.entity = Some(original.name);
                er.tick = Some(ctx.tick);
                return Err(er);
            }
            world.insert(e, local);
            undo.push((e, original));
            report.entities += 1;
        }
        report.fuel_used = fuel_total;
        report.events = outgoing.len() - event_start;
        Ok(report)
    }

    fn get(regs: &[i64], a: Arg) -> i64 {
        match a {
            Arg::Reg(r) => regs.get(r as usize).copied().unwrap_or(0),
            Arg::Const(c) => c,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_entity(
        &self,
        world: &World,
        names: &BTreeMap<String, Entity>,
        local: &mut ScriptEntity,
        ctx: &ExecutionContext<'_>,
        outgoing: &mut Vec<ScriptEvent>,
        regs: &mut [i64],
        loops: &mut [u64],
        available: u64,
        used: &mut u64,
    ) -> ScriptResult<()> {
        if !crate::trace::is_active() {
            return self.run_entity_inner(
                world, names, local, ctx, outgoing, regs, loops, available, used,
            );
        }
        crate::trace::clear_pending();
        let result = self.run_entity_inner(
            world, names, local, ctx, outgoing, regs, loops, available, used,
        );
        let error = result.as_ref().err().map(|e| e.to_string());
        if !crate::trace::has_pending()
            && let Err(e) = &result
        {
            crate::trace::set_pending(crate::trace::TraceEntry {
                seq: 0,
                tick: ctx.tick,
                script: self.name.clone(),
                entity: local.name.clone(),
                pc: e.pc.unwrap_or(0),
                node: e.node.clone(),
                op: "error".to_owned(),
                field: None,
                value: None,
                error: None,
                rolled_back: false,
            });
        }
        crate::trace::flush(error);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn run_entity_inner(
        &self,
        world: &World,
        names: &BTreeMap<String, Entity>,
        local: &mut ScriptEntity,
        ctx: &ExecutionContext<'_>,
        outgoing: &mut Vec<ScriptEvent>,
        regs: &mut [i64],
        loops: &mut [u64],
        available: u64,
        used: &mut u64,
    ) -> ScriptResult<()> {
        let mut pc = 0usize;
        let mut random_counter = 0_u64;
        let tracing = crate::trace::is_active();
        loop {
            if tracing {
                crate::trace::flush(None);
            }
            if pc >= self.code.len() {
                break;
            }
            let ins = self.code[pc];
            let current_pc = pc;
            let fail = |code: &str, message: String, hint: &str| {
                let mut e = err(
                    code,
                    &self.name,
                    self.sources
                        .get(ins.source as usize)
                        .map_or("?", String::as_str),
                    message,
                    hint,
                );
                e.pc = Some(current_pc);
                e
            };
            let cost = match ins.op {
                Op::Event { .. } => 1 + (ctx.incoming.len() as u64 / 64),
                Op::CountTag { tag, .. } => {
                    1 + (world.entities_with_tag(&self.strings[tag as usize]).len() as u64 / 64)
                }
                _ => 1,
            };
            if used.saturating_add(cost) > available {
                return Err(fail(
                    "out_of_fuel",
                    format!("исчерпан лимит топлива ({available} инструкций для этой сущности)"),
                    "проверьте условие выхода из цикла или увеличьте fuel_per_entity / fuel_per_tick",
                ));
            }
            *used += cost;
            pc += 1;
            if tracing {
                self.begin_trace(current_pc, ins, local, ctx.tick, regs);
            }
            let s = |i: u16| self.strings[i as usize].as_str();
            match ins.op {
                Op::Read {
                    dst,
                    field,
                    default,
                } => {
                    let v = local.fields.get(s(field)).map(|v| v.0).or(default);
                    regs[dst as usize] = v.ok_or_else(|| {
                        fail(
                            "missing_field",
                            format!("у сущности '{}' нет поля '{}'", local.name, s(field)),
                            "добавьте числовое поле в components сущности или задайте default",
                        )
                    })?;
                }
                Op::ReadEntity {
                    dst,
                    entity,
                    field,
                    default,
                } => {
                    let en = s(entity);
                    let data = if en == local.name {
                        Some(&*local)
                    } else {
                        names.get(en).and_then(|&e| world.get::<ScriptEntity>(e))
                    };
                    let v = data
                        .and_then(|d| d.fields.get(s(field)))
                        .map(|v| v.0)
                        .or(default);
                    regs[dst as usize] = v.ok_or_else(|| {
                        fail(
                            "missing_field",
                            format!("у сущности '{en}' нет поля '{}'", s(field)),
                            "проверьте имя сущности и поле или задайте default",
                        )
                    })?;
                }
                Op::Tick { dst } => {
                    let v = i64::try_from(ctx.tick)
                        .ok()
                        .and_then(Fixed::from_i64)
                        .ok_or_else(|| {
                            fail(
                                "overflow",
                                "номер тика не представим в Q32.32".to_owned(),
                                "используйте меньший номер тика",
                            )
                        })?;
                    regs[dst as usize] = v.0;
                }
                Op::GetState { dst, state } => {
                    let key = &self.initial_state[state as usize].0;
                    regs[dst as usize] = local
                        .state
                        .get(&self.name)
                        .and_then(|m| m.get(key))
                        .copied()
                        .unwrap_or(self.initial_state[state as usize].1)
                        .0;
                }
                Op::Binary { dst, kind, a, b } => {
                    let (x, y) = (Self::get(regs, a), Self::get(regs, b));
                    regs[dst as usize] = binary(kind, x, y).map_err(|(code, msg)| {
                        fail(
                            code,
                            msg.to_owned(),
                            "проверьте диапазоны значений и делитель; изменения скрипта отменены",
                        )
                    })?;
                }
                Op::Unary { dst, kind, a } => {
                    regs[dst as usize] =
                        unary(kind, Self::get(regs, a)).map_err(|(code, msg)| {
                            fail(
                                code,
                                msg.to_owned(),
                                "проверьте допустимый диапазон аргумента",
                            )
                        })?;
                }
                Op::Select {
                    dst,
                    condition,
                    a,
                    b,
                } => {
                    regs[dst as usize] = if Self::get(regs, condition) != 0 {
                        Self::get(regs, a)
                    } else {
                        Self::get(regs, b)
                    };
                }
                Op::Event { dst, event, sum } => {
                    let name = s(event);
                    let mut acc = 0_i128;
                    for ev in ctx.incoming {
                        if ev.name == name {
                            acc += if sum {
                                i128::from(ev.value.0)
                            } else {
                                i128::from(Fixed::ONE.0)
                            };
                        }
                    }
                    regs[dst as usize] = checked(acc).map_err(|(code, msg)| {
                        fail(code, msg.to_owned(), "уменьшите число или значения событий")
                    })?;
                }
                Op::Random { dst } => {
                    let mut h = StableHash::default();
                    h.u64(ctx.seed);
                    h.u64(ctx.tick);
                    h.str(&self.name);
                    h.str(&local.name);
                    h.u64(random_counter);
                    random_counter += 1;
                    let mut x = h.0;
                    regs[dst as usize] = (splitmix(&mut x) >> 32) as i64;
                }
                Op::CountTag { dst, tag } => {
                    let mut count = 0_i64;
                    for &e in world.entities_with_tag(s(tag)) {
                        if world.get::<ScriptEntity>(e).is_some() {
                            count += 1;
                        }
                    }
                    regs[dst as usize] = Fixed::from_i64(count).unwrap_or(Fixed::ZERO).0;
                }
                Op::Write { field, src } => {
                    local
                        .fields
                        .insert(s(field).to_owned(), Fixed(Self::get(regs, src)));
                }
                Op::SetState { state, src } => {
                    let key = &self.initial_state[state as usize].0;
                    local
                        .state
                        .entry(self.name.clone())
                        .or_default()
                        .insert(key.clone(), Fixed(Self::get(regs, src)));
                }
                Op::Emit { event, src } => {
                    if outgoing.len() >= MAX_EVENTS_PER_TICK {
                        return Err(fail(
                            "event_limit",
                            format!("превышен лимит {MAX_EVENTS_PER_TICK} событий за тик"),
                            "уменьшите частоту генерации событий",
                        ));
                    }
                    outgoing.push(ScriptEvent {
                        name: s(event).to_owned(),
                        source: local.name.clone(),
                        value: Fixed(Self::get(regs, src)),
                        tick: ctx.tick,
                    });
                }
                Op::Jump { to } => pc = to,
                Op::JumpIfZero { condition, to } => {
                    if Self::get(regs, condition) == 0 {
                        pc = to;
                    }
                }
                Op::LoopStart { slot, count, end } => {
                    let v = Self::get(regs, count);
                    if v < 0 || v & 0xffff_ffff != 0 {
                        return Err(fail(
                            "invalid_loop_count",
                            format!(
                                "число повторений должно быть целым неотрицательным, получено {}",
                                Fixed(v).to_f64()
                            ),
                            "передайте в count целое число >= 0",
                        ));
                    }
                    loops[slot as usize] = (v >> 32) as u64;
                    if v == 0 {
                        pc = end;
                    }
                }
                Op::LoopNext { slot, start } => {
                    let l = &mut loops[slot as usize];
                    *l = l.saturating_sub(1);
                    if *l > 0 {
                        pc = start;
                    }
                }
            }
            if tracing {
                crate::trace::finish_value(self.trace_value(ins.op, regs, local));
            }
        }
        Ok(())
    }
}

impl Program {
    fn begin_trace(
        &self,
        pc: usize,
        ins: Instruction,
        local: &ScriptEntity,
        tick: u64,
        _regs: &[i64],
    ) {
        use crate::trace::TraceMode;
        let node = self
            .sources
            .get(ins.source as usize)
            .map_or("?", String::as_str);
        let relevant = crate::trace::with_bool(|t| {
            t.mode == TraceMode::Instructions
                || (t.mode == TraceMode::Effects
                    && matches!(
                        ins.op,
                        Op::Write { .. } | Op::SetState { .. } | Op::Emit { .. }
                    ))
                || t.watch_nodes.iter().any(|n| n == node)
        });
        // Ошибки всё равно должны попадать в трассировку: сохраняем минимальную запись.
        let (op, field) = match ins.op {
            Op::Read { field, .. } => ("read", Some(self.strings[field as usize].as_str())),
            Op::ReadEntity { field, .. } => {
                ("read_entity", Some(self.strings[field as usize].as_str()))
            }
            Op::Tick { .. } => ("tick", None),
            Op::GetState { state, .. } => (
                "get_state",
                Some(self.initial_state[state as usize].0.as_str()),
            ),
            Op::Binary { .. } => ("binary", None),
            Op::Unary { .. } => ("unary", None),
            Op::Select { .. } => ("select", None),
            Op::Event { event, .. } => ("event", Some(self.strings[event as usize].as_str())),
            Op::Random { .. } => ("random", None),
            Op::CountTag { tag, .. } => ("count_tag", Some(self.strings[tag as usize].as_str())),
            Op::Write { field, .. } => ("write", Some(self.strings[field as usize].as_str())),
            Op::SetState { state, .. } => (
                "set_state",
                Some(self.initial_state[state as usize].0.as_str()),
            ),
            Op::Emit { event, .. } => ("emit", Some(self.strings[event as usize].as_str())),
            Op::Jump { .. } => ("jump", None),
            Op::JumpIfZero { .. } => ("branch", None),
            Op::LoopStart { .. } => ("loop_start", None),
            Op::LoopNext { .. } => ("loop_next", None),
        };
        if !relevant {
            crate::trace::set_lazy(pc);
            return;
        }
        crate::trace::set_pending(crate::trace::TraceEntry {
            seq: 0,
            tick,
            script: self.name.clone(),
            entity: local.name.clone(),
            pc,
            node: node.to_owned(),
            op: op.to_owned(),
            field: field.map(str::to_owned),
            value: None,
            error: None,
            rolled_back: false,
        });
    }

    fn trace_value(&self, op: Op, regs: &[i64], _local: &ScriptEntity) -> Option<f64> {
        let dst = match op {
            Op::Read { dst, .. }
            | Op::ReadEntity { dst, .. }
            | Op::Tick { dst }
            | Op::GetState { dst, .. }
            | Op::Binary { dst, .. }
            | Op::Unary { dst, .. }
            | Op::Select { dst, .. }
            | Op::Event { dst, .. }
            | Op::Random { dst }
            | Op::CountTag { dst, .. } => return Some(Fixed(regs[dst as usize]).to_f64()),
            Op::Write { src, .. } | Op::SetState { src, .. } | Op::Emit { src, .. } => src,
            Op::JumpIfZero { condition, .. } => condition,
            Op::LoopStart { count, .. } => count,
            Op::Jump { .. } | Op::LoopNext { .. } => return None,
        };
        Some(Fixed(Self::get(regs, dst)).to_f64())
    }
}

impl Program {
    /// Перенести состояние сущностей на эту версию программы.
    pub fn migrate_state(&self, world: &mut World, preserve: bool) {
        for e in script_entities(world) {
            if let Some(s) = world.get_mut::<ScriptEntity>(e)
                && let Some(old) = s.state.remove(&self.name)
            {
                let mut next: BTreeMap<String, Fixed> =
                    self.initial_state.iter().cloned().collect();
                if preserve {
                    for (k, v) in &mut next {
                        if let Some(prev) = old.get(k) {
                            *v = *prev;
                        }
                    }
                }
                s.state.insert(self.name.clone(), next);
            }
        }
    }
}
