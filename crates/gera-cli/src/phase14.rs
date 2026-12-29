//! CLI Этапа 14: единый рантайм, live-инспекция и запечённые кластеры.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Subcommand};
use gera_script::app::{UnifiedOptions, UnifiedSave};
use gera_script::trace::TraceMode;
use gera_test::clusters::ClusterArgs;
use gera_test::live::{LiveArgs, LiveSessions, UnifiedRunArgs};
use gera_test::unified::{Breakpoint, LiveSession, TraceQuery};
use serde_json::{Value, json};

fn finish(r: Result<Value, String>) -> ExitCode {
    match r {
        Ok(v) => {
            let failed = v.get("ok") == Some(&Value::Bool(false));
            let code = super::print_json(&v);
            if failed { ExitCode::from(1) } else { code }
        }
        Err(e) => {
            eprintln!("{}", json!({"ok": false, "error": e}));
            ExitCode::from(2)
        }
    }
}

fn path_string(p: Option<PathBuf>) -> Result<Option<String>, String> {
    p.map(|p| {
        p.into_os_string()
            .into_string()
            .map_err(|_| "путь должен быть в UTF-8".to_owned())
    })
    .transpose()
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum TraceArg {
    Off,
    Effects,
    Instructions,
}

impl From<TraceArg> for TraceMode {
    fn from(t: TraceArg) -> Self {
        match t {
            TraceArg::Off => Self::Off,
            TraceArg::Effects => Self::Effects,
            TraceArg::Instructions => Self::Instructions,
        }
    }
}

#[derive(Debug, Args)]
pub struct UnifiedCli {
    /// JSON-сценарий; без пути используется встроенная демонстрация.
    pub path: Option<PathBuf>,
    /// Число тиков (при --load — число дополнительных тиков).
    #[arg(long)]
    pub ticks: Option<u64>,
    #[arg(long)]
    pub seed: Option<u64>,
    /// Каталог scene.json и *.script.json с наблюдением за hot-reload.
    #[arg(long, conflicts_with_all = ["path", "load"])]
    pub watch: Option<PathBuf>,
    /// Выполнить только локальную симуляцию без сети.
    #[arg(long)]
    pub local: bool,
    /// Загрузить контрольную точку и продолжить выполнение.
    #[arg(long, conflicts_with = "path")]
    pub load: Option<PathBuf>,
    /// Сохранить конечное локальное состояние в файл.
    #[arg(long)]
    pub save: Option<PathBuf>,
    /// Записать трассировку локальной симуляции.
    #[arg(long, value_enum)]
    pub trace: Option<TraceArg>,
    #[arg(long, default_value_t = 100)]
    pub trace_limit: usize,
    /// Вывести поколения ассетов локальной симуляции.
    #[arg(long)]
    pub assets: bool,
    /// Вывести текущий сценарий в JSON без выполнения.
    #[arg(long)]
    pub dump_scenario: bool,
    /// Вывести только стабильные хэши и счётчики для проверки детерминизма.
    #[arg(long)]
    pub summary: bool,
    /// Вывести JSON Schema сценария.
    #[arg(long)]
    pub schema: bool,
}

fn run_unified(a: UnifiedCli) -> Result<Value, String> {
    if a.schema {
        return Ok(schema::<gera_test::unified::UnifiedScenario>());
    }
    let path = path_string(a.path)?;
    let (mut scenario, base) = gera_test::live::resolve(&UnifiedRunArgs {
        path,
        ..Default::default()
    })?;
    if let Some(seed) = a.seed {
        scenario.seed = seed;
    }
    let local = a.local
        || a.watch.is_some()
        || a.load.is_some()
        || a.save.is_some()
        || a.trace.is_some()
        || a.assets;
    if a.load.is_none()
        && let Some(t) = a.ticks
    {
        if local && t == 0 {
            return Err("ticks должен быть больше нуля".to_owned());
        }
        if local {
            // Будущие события сохраняются в контрольной точке при ранней остановке.
            scenario.ticks = scenario.ticks.max(t);
        } else {
            scenario.ticks = t;
        }
    }
    if a.dump_scenario {
        return serde_json::to_value(&scenario).map_err(|e| e.to_string());
    }
    if !local {
        let r = gera_test::unified::run_verified(&scenario, &base)?;
        let ok = r.matched && r.script_errors == 0 && r.network.desyncs == 0;
        if a.summary {
            return Ok(json!({
                "ok": ok,
                "ticks": r.ticks,
                "state_hash": r.state_hash,
                "reference_hash": r.reference_hash,
                "timeline_hash": r.timeline_hash,
                "matched": r.matched,
                "reloads_applied": r.reloads_applied,
                "reloads_rejected": r.reloads_rejected,
                "script_errors": r.script_errors,
                "network": r.network,
            }));
        }
        let mut v = serde_json::to_value(r).map_err(|e| e.to_string())?;
        v["ok"] = json!(ok);
        return Ok(v);
    }

    let mut s = if let Some(load) = &a.load {
        let bytes = std::fs::read(load).map_err(|e| format!("{}: {e}", load.display()))?;
        let saved: UnifiedSave = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        LiveSession::new(saved.restore()?, base)
    } else if let Some(dir) = &a.watch {
        gera_test::unified::live_from_directory(
            dir,
            UnifiedOptions::default(),
            a.seed.unwrap_or(42),
        )?
    } else {
        let app = gera_test::unified::start(&scenario, &base, true)?;
        LiveSession::new(app, base)
    };
    if let Some(t) = a.trace {
        s.configure_trace(t.into(), Some(100_000), None, None)?;
    }
    let ticks = if a.load.is_some() {
        a.ticks.unwrap_or(0)
    } else {
        a.ticks.unwrap_or(scenario.ticks)
    };
    if ticks > 100_000 {
        return Err("ticks не должен превышать 100000".to_owned());
    }
    let mut remaining = ticks;
    let mut stop = Value::Null;
    while remaining > 0 {
        if a.watch.is_some() {
            s.poll_watch()?;
        }
        let n = if a.watch.is_some() {
            1
        } else {
            remaining.min(10_000)
        };
        stop = s.advance(n, true)?;
        remaining -= stop["advanced"].as_u64().unwrap_or(n);
        if stop["stop_reason"] == "exception" {
            break;
        }
    }
    let mut out = json!({
        "ok": stop["stop_reason"] != "exception",
        "state": gera_test::unified::inspect(&s.app)?,
        "stop": stop,
    });
    if a.summary {
        out = json!({
            "ok": out["ok"],
            "tick": s.app.clock().tick,
            "state_hash": gera_test::unified::hash_hex(&s.app),
        });
    }
    if a.trace.is_some() {
        out["trace"] = s.trace(&TraceQuery {
            limit: Some(a.trace_limit),
            ..Default::default()
        })?;
    }
    if a.assets {
        out["assets"] = s.assets(None, false)?;
    }
    if let Some(save) = &a.save {
        out["saved"] = s.save_file(save)?;
    }
    Ok(out)
}

pub fn run_unified_cmd(a: UnifiedCli) -> ExitCode {
    finish(run_unified(a))
}

#[derive(Debug, Args)]
pub struct LiveCli {
    /// JSON-сценарий; сессия создаётся на паузе.
    pub path: Option<PathBuf>,
    /// Каталог с наблюдаемыми сценой и скриптами.
    #[arg(long, conflicts_with = "path")]
    pub watch: Option<PathBuf>,
    /// Файл JSONL с командами; без файла команды читаются из stdin.
    #[arg(long)]
    pub commands: Option<PathBuf>,
    /// Сразу не создавать сессию: первая команда должна быть start.
    #[arg(long)]
    pub empty: bool,
    /// Остановиться после указанного числа выполненных тиков.
    #[arg(long)]
    pub break_tick: Vec<u64>,
    /// Остановиться на событии скрипта.
    #[arg(long)]
    pub break_event: Vec<String>,
    #[arg(long, value_enum, default_value = "effects")]
    pub trace: TraceArg,
}

/// Интерактивная сессия: одна JSON-команда на строку, один JSON-ответ на строку.
pub fn run_live(a: LiveCli) -> ExitCode {
    let result = (|| -> Result<(), String> {
        let mut sessions = LiveSessions::default();
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let mut emit = |v: &Value| -> Result<(), String> {
            writeln!(out, "{v}").map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())
        };
        if !a.empty {
            let mut breakpoints: Vec<Breakpoint> = a
                .break_tick
                .iter()
                .map(|&t| Breakpoint {
                    tick: Some(t),
                    ..Default::default()
                })
                .collect();
            breakpoints.extend(a.break_event.into_iter().map(|event| Breakpoint {
                event: Some(event),
                ..Default::default()
            }));
            let v = sessions.call(LiveArgs {
                action: Some("start".to_owned()),
                path: path_string(a.path)?,
                directory: path_string(a.watch)?,
                trace_mode: Some(a.trace.into()),
                breakpoints,
                ..Default::default()
            })?;
            emit(&v)?;
        }
        let input: Box<dyn BufRead> = if let Some(p) = a.commands {
            Box::new(std::io::BufReader::new(
                std::fs::File::open(&p).map_err(|e| format!("{}: {e}", p.display()))?,
            ))
        } else {
            Box::new(std::io::BufReader::new(std::io::stdin()))
        };
        let mut errors = 0;
        for (i, line) in input.lines().enumerate() {
            let line = line.map_err(|e| e.to_string())?;
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let command = if line.starts_with('{') {
                serde_json::from_str::<LiveArgs>(line).map_err(|e| e.to_string())
            } else {
                // Краткая форма для человека: step 5, pause, inspect, resume 10.
                let mut parts = line.split_whitespace();
                let action = parts.next().unwrap_or_default().to_owned();
                let ticks = parts
                    .next()
                    .map(|t| t.parse::<u64>().map_err(|e| e.to_string()))
                    .transpose();
                ticks.map(|ticks| LiveArgs {
                    action: Some(action),
                    ticks,
                    ..Default::default()
                })
            };
            match command.and_then(|c| sessions.call(c)) {
                Ok(v) => emit(&v)?,
                Err(e) => {
                    errors += 1;
                    emit(&json!({"ok": false, "line": i + 1, "error": e}))?;
                }
            }
        }
        if errors > 0 {
            return Err(format!("команд с ошибками: {errors}"));
        }
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}", json!({"ok": false, "error": e}));
            ExitCode::from(2)
        }
    }
}

#[derive(Debug, Args)]
pub struct BakeCli {
    /// Исходный .gpk или сцена; без пути — демонстрационная сфера.
    pub path: Option<PathBuf>,
    #[arg(long)]
    pub out: PathBuf,
    /// Запечь только указанный меш.
    #[arg(long)]
    pub mesh: Option<String>,
}

#[derive(Debug, Args)]
pub struct InspectClustersCli {
    pub path: Option<PathBuf>,
    /// Имя DAG в архиве.
    #[arg(long)]
    pub asset: Option<String>,
}

#[derive(Debug, Args)]
pub struct CullCli {
    /// .gpk с запечённым DAG.
    pub path: Option<PathBuf>,
    #[arg(long)]
    pub asset: Option<String>,
    /// auto, gpu или cpu.
    #[arg(long, default_value = "auto")]
    pub backend: String,
    #[arg(long)]
    pub tri_budget: Option<u32>,
    #[arg(long)]
    pub repeat: Option<u32>,
    #[arg(long)]
    pub memory_kib: Option<usize>,
    #[arg(long)]
    pub out_png: Option<PathBuf>,
    /// Убрать измерения времени из отчёта.
    #[arg(long)]
    pub stable: bool,
}

#[derive(Debug, Subcommand)]
pub enum ClustersCli {
    /// Запечь DAG кластеров в .gpk, сохранив исходные ассеты.
    Bake(BakeCli),
    /// Прочитать метаданные запечённого DAG без перестроения.
    Inspect(InspectClustersCli),
    /// Асинхронно загрузить страницы и сравнить GPU- и CPU-отсечение.
    Cull(CullCli),
}

pub fn run_clusters(a: ClustersCli) -> ExitCode {
    finish((|| {
        let mut stable = false;
        let args = match a {
            ClustersCli::Bake(b) => ClusterArgs {
                action: Some("bake".to_owned()),
                path: path_string(b.path)?,
                out: path_string(Some(b.out))?,
                mesh: b.mesh,
                ..Default::default()
            },
            ClustersCli::Inspect(i) => ClusterArgs {
                action: Some("inspect".to_owned()),
                path: path_string(i.path)?,
                asset: i.asset,
                ..Default::default()
            },
            ClustersCli::Cull(c) => {
                stable = c.stable;
                ClusterArgs {
                    action: Some("cull".to_owned()),
                    path: path_string(c.path)?,
                    asset: c.asset,
                    backend: Some(c.backend),
                    triangle_budget: c.tri_budget,
                    repeat: c.repeat,
                    memory_kib: c.memory_kib,
                    out_png: path_string(c.out_png)?,
                    ..Default::default()
                }
            }
        };
        let v = gera_test::clusters::call(&args)?;
        Ok(if stable {
            gera_test::live::deterministic_cluster_report(v)
        } else {
            v
        })
    })())
}

pub fn schema<T: schemars::JsonSchema>() -> Value {
    serde_json::to_value(schemars::schema_for!(T)).unwrap_or(Value::Null)
}

/// Схема файловой контрольной точки единого рантайма.
pub fn save_schema() -> Value {
    let obj = json!({"type": "object"});
    let arr = json!({"type": "array"});
    let nullable = |t: &str| json!({"type": [t, "null"]});
    let properties = json!({
        "format": {"const": "gera-unified-save-1"},
        "options": schema::<UnifiedOptions>(),
        "config": obj,
        "clock": obj,
        "gravity": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3},
        "next_entity_id": {"type": "integer", "minimum": 0},
        "entities": {"type": "array", "items": {"type": "object", "required": ["id", "name", "transform"]}},
        "cameras": arr,
        "lights": arr,
        "mechanics": arr,
        "pending_inputs": arr,
        "active_inputs": obj,
        "input_log": arr,
        "emitted_events": arr,
        "audio_scene": nullable("object"),
        "contacts": arr,
        "vfs": obj,
        "scripts": {
            "type": "object",
            "required": ["epoch", "state", "incoming", "event_count", "event_hash", "error_count"],
            "properties": {
                "epoch": {"type": "integer", "minimum": 0},
                "state": {"type": "object", "description": "Сущность -> скрипт -> переменная -> Q32.32"},
                "incoming": arr,
                "event_count": {"type": "integer", "minimum": 0},
                "event_hash": {"type": "integer", "minimum": 0},
                "error_count": {"type": "integer", "minimum": 0},
                "last_error": nullable("object")
            }
        },
        "rng": {"type": ["array", "null"], "items": {"type": "integer", "minimum": 0}, "minItems": 2, "maxItems": 2}
    });
    let required: Vec<String> = properties
        .as_object()
        .map(|o| o.keys().filter(|k| k.as_str() != "rng").cloned().collect())
        .unwrap_or_default();
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Gera unified file checkpoint",
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties
    })
}

pub fn rollback_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Gera rollback packet",
        "description": "JSON-полезная нагрузка после 4-байтовой сигнатуры GRB1",
        "type": "object",
        "additionalProperties": false,
        "required": ["frames"],
        "properties": {
            "frames": {
                "type": "array",
                "maxItems": 1024,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["tick", "inputs", "state_hash"],
                    "properties": {
                        "tick": {"type": "integer", "minimum": 0},
                        "inputs": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["tick", "action", "pressed"],
                                "properties": {
                                    "tick": {"type": "integer", "minimum": 0},
                                    "action": {"type": "string"},
                                    "pressed": {"type": "boolean"},
                                    "axis": {"type": ["array", "null"], "items": {"type": "number"}, "minItems": 2, "maxItems": 2},
                                    "client_id": {"type": ["integer", "null"], "minimum": 0, "maximum": 255}
                                }
                            }
                        },
                        "asset_changes": {"type": "array", "items": {}},
                        "state_hash": {"type": "integer", "minimum": 0}
                    }
                }
            }
        }
    })
}

/// JSON-описание декодированных метаданных бинарной секции GCD1.
pub fn cluster_dag_schema() -> Value {
    let u = json!({"type": "integer", "minimum": 0});
    let ints = json!({"type": "array", "items": u});
    let sphere = json!({"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4});
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Gera baked cluster DAG metadata",
        "description": "Декодированные метаданные little-endian секции GCD1 в .gpk v1, AssetKind::ClusterDag = 9",
        "type": "object",
        "required": ["magic", "version", "levels", "original_triangles", "bounds", "build_hash", "clusters", "groups", "pages"],
        "properties": {
            "magic": {"const": "GCD1"},
            "version": {"const": 1},
            "levels": u,
            "original_triangles": u,
            "bounds": sphere,
            "build_hash": {"type": "string", "pattern": "^[0-9a-f]{32}$"},
            "clusters": {"type": "array", "items": {
                "type": "object",
                "required": ["id", "level", "producer", "consumer", "triangle_count", "bounds", "page"],
                "properties": {
                    "id": u, "level": u,
                    "producer": {"type": ["integer", "null"], "minimum": 0},
                    "consumer": {"type": ["integer", "null"], "minimum": 0},
                    "triangle_count": u, "bounds": sphere, "page": u
                }
            }},
            "groups": {"type": "array", "items": {
                "type": "object",
                "required": ["id", "level", "children", "parents", "error", "page", "bounds"],
                "properties": {
                    "id": u, "level": u, "children": ints, "parents": ints,
                    "error": {"type": "number", "minimum": 0}, "page": u, "bounds": sphere
                }
            }},
            "pages": {"type": "array", "items": {
                "type": "object",
                "required": ["id", "clusters", "encoded_bytes", "decoded_bytes", "pinned", "checksum"],
                "properties": {
                    "id": u, "clusters": ints, "encoded_bytes": u,
                    "decoded_bytes": u, "pinned": {"type": "boolean"}, "checksum": u
                }
            }}
        }
    })
}
