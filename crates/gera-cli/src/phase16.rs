//! CLI Этапа 16: gpu-lod, open-world, ragdoll, net-character.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use gera_test::phase16::{GpuLodArgs, NetCharacterArgs, OpenWorldArgs, RagdollArgs};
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
    p.as_ref().map(|p| p.to_string_lossy().into_owned())
}

#[derive(Debug, Args)]
pub struct GpuLodCli {
    /// Сетка экземпляров N×N.
    #[arg(long)]
    pub grid: Option<u32>,
    #[arg(long)]
    pub detail: Option<u32>,
    #[arg(long)]
    pub width: Option<u32>,
    #[arg(long)]
    pub height: Option<u32>,
    /// Кадры со сверкой против CPU-эталона.
    #[arg(long)]
    pub frames: Option<u32>,
    /// Замеряемые кадры без чтения GPU→CPU.
    #[arg(long)]
    pub timed_frames: Option<u32>,
    /// Бюджет CPU-памяти страниц, байт.
    #[arg(long)]
    pub memory_bytes: Option<usize>,
    /// Слоты GPU-пула страниц.
    #[arg(long)]
    pub gpu_page_slots: Option<usize>,
    /// Полный отчёт по кадрам.
    #[arg(long)]
    pub full: bool,
}

pub fn run_gpu_lod(a: GpuLodCli) -> ExitCode {
    finish(gera_test::phase16::gpu_lod(&GpuLodArgs {
        grid: a.grid,
        detail: a.detail,
        width: a.width,
        height: a.height,
        frames: a.frames,
        timed_frames: a.timed_frames,
        memory_bytes: a.memory_bytes,
        gpu_page_slots: a.gpu_page_slots,
        full: a.full,
    }))
}

#[derive(Debug, Args)]
pub struct OpenWorldCli {
    /// Каталог для .gpk (по умолчанию — временный).
    #[arg(long)]
    pub dir: Option<PathBuf>,
    #[arg(long)]
    pub detail: Option<u32>,
    /// Стартовая координата X, м.
    #[arg(long, allow_hyphen_values = true)]
    pub start_x: Option<f64>,
    /// Стартовая координата Z, м.
    #[arg(long, allow_hyphen_values = true)]
    pub start_z: Option<f64>,
    /// Шаг камеры за кадр, м.
    #[arg(long)]
    pub step: Option<f64>,
    #[arg(long)]
    pub frames: Option<u32>,
    #[arg(long)]
    pub timed_frames: Option<u32>,
    #[arg(long)]
    pub memory_bytes: Option<usize>,
    #[arg(long)]
    pub gpu_page_slots: Option<usize>,
    #[arg(long)]
    pub full: bool,
}

pub fn run_open_world(a: OpenWorldCli) -> ExitCode {
    let start = match (a.start_x, a.start_z) {
        (None, None) => None,
        (x, z) => Some([x.unwrap_or(1.0e7), z.unwrap_or(-3.0e6)]),
    };
    finish(gera_test::phase16::open_world(&OpenWorldArgs {
        dir: path(&a.dir),
        detail: a.detail,
        start,
        step: a.step,
        frames: a.frames,
        timed_frames: a.timed_frames,
        memory_bytes: a.memory_bytes,
        gpu_page_slots: a.gpu_page_slots,
        full: a.full,
    }))
}

#[derive(Debug, Args)]
pub struct RagdollCli {
    /// Сценарий персонажа (JSON).
    #[arg(long)]
    pub scenario: Option<PathBuf>,
    /// Допуск расхождения шарниров, м.
    #[arg(long)]
    pub max_anchor_error: Option<f32>,
    /// Допуск превышения пределов swing/twist, рад.
    #[arg(long)]
    pub max_limit_excess: Option<f32>,
}

pub fn run_ragdoll(a: RagdollCli) -> ExitCode {
    finish(gera_test::phase16::ragdoll(&RagdollArgs {
        scenario: path(&a.scenario),
        max_anchor_error: a.max_anchor_error,
        max_limit_excess: a.max_limit_excess,
    }))
}

#[derive(Debug, Args)]
pub struct NetCharacterCli {
    #[arg(long)]
    pub scenario: Option<PathBuf>,
    #[arg(long)]
    pub ticks: Option<u64>,
    /// Потери пакетов, %.
    #[arg(long)]
    pub loss_pct: Option<f32>,
    #[arg(long)]
    pub latency_ticks: Option<u32>,
    #[arg(long)]
    pub jitter_ticks: Option<u32>,
    /// Тик намеренной порчи второго клиента (-1 — без порчи).
    #[arg(long, allow_hyphen_values = true)]
    pub corrupt_tick: Option<i64>,
    #[arg(long)]
    pub seed: Option<u64>,
}

pub fn run_net_character(a: NetCharacterCli) -> ExitCode {
    finish(gera_test::phase16::net_character(&NetCharacterArgs {
        scenario: path(&a.scenario),
        ticks: a.ticks,
        loss_pct: a.loss_pct,
        latency_ticks: a.latency_ticks,
        jitter_ticks: a.jitter_ticks,
        corrupt_tick: a.corrupt_tick,
        seed: a.seed,
    }))
}
