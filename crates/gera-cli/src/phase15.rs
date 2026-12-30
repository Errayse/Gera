//! CLI Этапа 15: gpu-frame, character, replay, late-join.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use gera_test::phase15::{CharacterArgs, GpuFrameArgs, LateJoinArgs, ReplayArgs};
use serde_json::Value;

fn finish(r: Result<Value, String>) -> ExitCode {
    match r {
        Ok(v) => {
            let failed = v.get("ok") == Some(&Value::Bool(false));
            match serde_json::to_string_pretty(&v) {
                Ok(s) => println!("{s}"),
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            }
            if failed { ExitCode::from(1) } else { ExitCode::SUCCESS }
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

fn path(p: &Option<PathBuf>) -> Option<String> {
    p.as_ref().map(|p| p.display().to_string())
}

#[derive(Debug, Args)]
pub struct GpuFrameCli {
    /// Сетка экземпляров N×N.
    #[arg(long)]
    pub grid: Option<u32>,
    /// Детализация исходных мешей.
    #[arg(long)]
    pub detail: Option<u32>,
    #[arg(long)]
    pub width: Option<u32>,
    #[arg(long)]
    pub height: Option<u32>,
    /// Кадры с проверкой против CPU-эталона.
    #[arg(long)]
    pub frames: Option<u32>,
    /// Замеряемые кадры без чтения GPU→CPU.
    #[arg(long)]
    pub timed_frames: Option<u32>,
    /// Бюджет GPU-памяти страниц, МиБ.
    #[arg(long)]
    pub memory_mb: Option<usize>,
    /// Полный отчёт по каждому кадру.
    #[arg(long)]
    pub full: bool,
    /// Записать PNG с раскраской VisBuffer последнего проверенного кадра.
    #[arg(long)]
    pub png: Option<PathBuf>,
    /// Вывести JSON Schema аргументов.
    #[arg(long)]
    pub schema: bool,
}

pub fn run_gpu_frame(a: GpuFrameCli) -> ExitCode {
    if a.schema {
        return finish(Ok(crate::phase14::schema::<GpuFrameArgs>()));
    }
    finish(gera_test::phase15::gpu_frame(&GpuFrameArgs {
        grid: a.grid,
        detail: a.detail,
        width: a.width,
        height: a.height,
        frames: a.frames,
        timed_frames: a.timed_frames,
        memory_bytes: a.memory_mb.map(|m| m * 1024 * 1024),
        triangle_budget: None,
        full: a.full,
        png: path(&a.png),
    }))
}

#[derive(Debug, Args)]
pub struct CharacterCli {
    /// JSON-сценарий персонажа; без пути — встроенная демонстрация.
    pub path: Option<PathBuf>,
    /// Число прогонов для проверки детерминизма.
    #[arg(long, default_value_t = 2)]
    pub runs: u32,
    /// Записать итоговую бинарную точку GCP1.
    #[arg(long)]
    pub checkpoint_out: Option<PathBuf>,
    /// Записать реплей GRP1.
    #[arg(long)]
    pub replay_out: Option<PathBuf>,
    /// Вывести JSON Schema сценария.
    #[arg(long)]
    pub schema: bool,
    /// Вывести встроенный демо-сценарий как JSON-шаблон.
    #[arg(long)]
    pub print_demo: bool,
}

pub fn run_character(a: CharacterCli) -> ExitCode {
    if a.print_demo {
        return finish(serde_json::to_value(gera_character::demo_scenario()).map_err(|e| e.to_string()));
    }
    if a.schema {
        return finish(Ok(crate::phase14::schema::<gera_character::CharacterScenario>()));
    }
    finish(gera_test::phase15::character(&CharacterArgs {
        scenario: path(&a.path),
        runs: Some(a.runs),
        checkpoint_out: path(&a.checkpoint_out),
        replay_out: path(&a.replay_out),
    }))
}

#[derive(Debug, Args)]
pub struct ReplayCli {
    /// Файл реплея GRP1; без него реплей записывается и проверяется заново.
    pub replay: Option<PathBuf>,
    /// Сценарий, которым записан реплей.
    #[arg(long)]
    pub scenario: Option<PathBuf>,
}

pub fn run_replay(a: ReplayCli) -> ExitCode {
    finish(gera_test::phase15::replay(&ReplayArgs {
        scenario: path(&a.scenario),
        replay: path(&a.replay),
    }))
}

#[derive(Debug, Args)]
pub struct LateJoinCli {
    /// Сценарий персонажа.
    #[arg(long)]
    pub scenario: Option<PathBuf>,
    #[arg(long)]
    pub ticks: Option<u64>,
    #[arg(long)]
    pub join_tick: Option<u64>,
    /// Индекс фрагмента снимка, теряемого при первой отправке (-1 — без потерь).
    #[arg(long, allow_hyphen_values = true)]
    pub drop_fragment: Option<i32>,
}

pub fn run_late_join(a: LateJoinCli) -> ExitCode {
    finish(gera_test::phase15::late_join(&LateJoinArgs {
        scenario: path(&a.scenario),
        ticks: a.ticks,
        join_tick: a.join_tick,
        drop_fragment: a.drop_fragment,
    }))
}
