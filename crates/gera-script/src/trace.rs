//! Ограниченная трассировка инструкций ВМ. Не влияет на результат симуляции.

use std::cell::RefCell;
use std::collections::VecDeque;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TraceEntry {
    /// Последовательный номер записи в сессии.
    pub seq: u64,
    pub tick: u64,
    pub script: String,
    pub entity: String,
    pub pc: usize,
    /// Узел графа или идентификатор оператора.
    pub node: String,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Изменения этого запуска отменены из-за ошибки.
    pub rolled_back: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TraceMode {
    #[default]
    Off,
    /// Только запись полей, состояния, события и ошибки.
    Effects,
    /// Все инструкции.
    Instructions,
}

#[derive(Debug, Clone, Default)]
pub struct ScriptTracer {
    pub mode: TraceMode,
    pub entries: VecDeque<TraceEntry>,
    pub capacity: usize,
    pub next_seq: u64,
    pub dropped: u64,
    /// Фильтр имени сущности.
    pub entity: Option<String>,
    /// Фильтр внутреннего имени скрипта.
    pub script: Option<String>,
    /// Узлы, для которых фиксируется срабатывание (имя узла -> последнее срабатывание).
    pub watch_nodes: Vec<String>,
    pub node_hit: Option<TraceEntry>,
}

impl ScriptTracer {
    pub fn active(&self) -> bool {
        self.mode != TraceMode::Off || !self.watch_nodes.is_empty()
    }
    pub fn push(&mut self, mut e: TraceEntry) {
        if self.entity.as_ref().is_some_and(|f| f != &e.entity)
            || self.script.as_ref().is_some_and(|f| f != &e.script)
        {
            return;
        }
        if self.node_hit.is_none() && self.watch_nodes.iter().any(|n| n == &e.node) {
            self.node_hit = Some(e.clone());
        }
        if self.mode == TraceMode::Off {
            return;
        }
        let cap = self.capacity.max(1);
        while self.entries.len() >= cap {
            self.entries.pop_front();
            self.dropped += 1;
        }
        e.seq = self.next_seq;
        self.next_seq += 1;
        self.entries.push_back(e);
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<ScriptTracer>> = const { RefCell::new(None) };
}

pub(crate) fn is_active() -> bool {
    ACTIVE.with(|a| a.borrow().is_some())
}

/// Выполнить функцию с активной трассировкой на текущем потоке.
pub fn capture<R>(tracer: &mut ScriptTracer, f: impl FnOnce() -> R) -> R {
    if !tracer.active() {
        return f();
    }
    let previous = ACTIVE.with(|a| a.borrow_mut().replace(std::mem::take(tracer)));
    let guard = RestoreGuard(previous);
    let result = f();
    let current = ACTIVE.with(|a| a.borrow_mut().take()).unwrap_or_default();
    *tracer = current;
    drop(guard);
    result
}

struct RestoreGuard(Option<ScriptTracer>);

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        ACTIVE.with(|a| {
            *a.borrow_mut() = prev;
        });
    }
}

thread_local! {
    static PENDING: RefCell<Option<TraceEntry>> = const { RefCell::new(None) };
}

pub(crate) fn with_bool(f: impl FnOnce(&ScriptTracer) -> bool) -> bool {
    ACTIVE.with(|a| a.borrow().as_ref().is_some_and(f))
}
pub(crate) fn with_seq() -> u64 {
    ACTIVE.with(|a| a.borrow().as_ref().map_or(0, |t| t.next_seq))
}
pub(crate) fn clear_pending() {
    PENDING.with(|p| *p.borrow_mut() = None);
}
pub(crate) fn set_lazy(_pc: usize) {
    clear_pending();
}
pub(crate) fn set_pending(e: TraceEntry) {
    PENDING.with(|p| *p.borrow_mut() = Some(e));
}
pub(crate) fn has_pending() -> bool {
    PENDING.with(|p| p.borrow().is_some())
}
pub(crate) fn finish_value(v: Option<f64>) {
    PENDING.with(|p| {
        if let Some(e) = p.borrow_mut().as_mut() {
            e.value = v;
        }
    });
}
pub(crate) fn flush(error: Option<String>) {
    let pending = PENDING.with(|p| p.borrow_mut().take());
    if let Some(mut e) = pending {
        if error.is_some() {
            e.value = None;
            e.error = error;
        }
        ACTIVE.with(|a| {
            if let Some(t) = a.borrow_mut().as_mut() {
                t.push(e);
            }
        });
    }
}
pub(crate) fn mark_rollback(start: u64) {
    ACTIVE.with(|a| {
        if let Some(t) = a.borrow_mut().as_mut() {
            for e in t.entries.iter_mut().rev() {
                if e.seq < start {
                    break;
                }
                e.rolled_back = true;
            }
        }
    });
}
