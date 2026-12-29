//! CLI Этапа 13: скрипты, hot-reload и виртуальная геометрия.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::Args;
use gera_assets::{AssetVfs, ReloadKind};
use gera_render::GeraRenderer;
use gera_render::virtual_geometry::StreamConfig;
use gera_script::scenario::{start_scenario, reload_json_schema, report_runtime, load_scenario, demo_scenario, run_scenario};
use gera_script::{Fixed, HotRuntime, Program, ReloadPolicy, RuntimeBindings};
use serde_json::json;

#[derive(Debug, Args)]
pub struct ScriptArgs {
    /// Путь к .script.json; без пути используется встроенный демонстрационный скрипт.
    pub path: Option<PathBuf>,
    /// Сцена JSON/RON с сущностями для скрипта.
    #[arg(long)]
    pub scene: Option<PathBuf>,
    /// Число фиксированных тиков.
    #[arg(long, default_value_t = 20)]
    pub ticks: u64,
    #[arg(long, default_value_t = 42)]
    pub seed: u64,
    /// Только проверить и скомпилировать скрипт.
    #[arg(long)]
    pub check: bool,
    /// Включить дизассемблированный байткод в JSON.
    #[arg(long)]
    pub disasm: bool,
    /// Вывести Draft 2020-12 JSON Schema скрипта.
    #[arg(long)]
    pub schema: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum PolicyArg {
    Preserve,
    Reset,
}

#[derive(Debug, Args)]
pub struct ReloadArgs {
    /// JSON-сценарий hot-reload; без пути используется встроенная демонстрация.
    pub path: Option<PathBuf>,
    /// Переопределить число тиков.
    #[arg(long)]
    pub ticks: Option<u64>,
    /// Политика состояния: preserve или reset.
    #[arg(long, value_enum)]
    pub policy: Option<PolicyArg>,
    /// Наблюдать каталог с scene.json, hud.ui.json, *.script.json и patch.gpk.
    #[arg(long)]
    pub watch: Option<PathBuf>,
    /// Пауза между тиками при наблюдении, миллисекунды.
    #[arg(long, default_value_t = 0)]
    pub interval_ms: u64,
    /// Повторить запуск и проверить совпадение детерминированных хэшей.
    #[arg(long)]
    pub verify: bool,
    /// Вывести Draft 2020-12 JSON Schema сценария hot-reload.
    #[arg(long)]
    pub schema: bool,
}

fn finish(r: Result<serde_json::Value, String>, code: u8) -> ExitCode {
    match r {
        Ok(v) => super::print_json(&v),
        Err(e) => {
            eprintln!("{}", json!({"ok": false, "error": e}));
            ExitCode::from(code)
        }
    }
}

pub fn run_script(a: ScriptArgs) -> ExitCode {
    finish(script(a), 2)
}

fn script(a: ScriptArgs) -> Result<serde_json::Value, String> {
    if a.schema {
        return Ok(gera_script::script_json_schema());
    }
    let path = a.path.as_ref().map(|p| p.to_string_lossy().into_owned());
    let scene = a.scene.as_ref().map(|p| p.to_string_lossy().into_owned());
    let mut s = gera_test::phase13::script_scenario(path.as_deref(), scene.as_deref(), a.ticks)?;
    s.seed = a.seed;
    let source = s
        .initial
        .iter()
        .find(|c| c.kind.as_deref() == Some("script"))
        .and_then(|c| c.json.as_ref())
        .ok_or_else(|| "нет скрипта".to_owned())?;
    let bytes = serde_json::to_vec(source).map_err(|e| e.to_string())?;
    let p = match Program::parse(&bytes) {
        Ok(p) => p,
        Err(e) => {
            return Err(serde_json::to_string(&*e).unwrap_or_else(|_| e.to_string()));
        }
    };
    let mut out = json!({
        "ok": true,
        "script": p.name(),
        "script_hash": p.script_hash(),
        "instructions": p.instruction_count(),
        "registers": p.register_count(),
    });
    if a.disasm {
        out["bytecode"] = json!(p.disassemble());
    }
    if !a.check {
        let mut rt = start_scenario(&s, Path::new("."))?;
        let mut fuel = 0;
        let mut events = Vec::new();
        while rt.tick() < s.ticks {
            let current_tick = rt.tick();
            for e in s.events.iter().filter(|e| e.tick == current_tick) {
                let v = Fixed::from_f64(e.value).ok_or("значение события вне диапазона")?;
                rt.send_event(e.event.clone(), v);
            }
            let report = rt.step()?;
            fuel += report.scripts.iter().map(|r| r.fuel_used).sum::<u64>();
            events.extend(report.events);
        }
        out["ticks"] = json!(rt.tick());
        out["fuel_used"] = json!(fuel);
        out["event_count"] = json!(events.len());
        out["snapshot"] = json!(rt.snapshot());
    }
    Ok(out)
}

pub fn run_reload(a: ReloadArgs) -> ExitCode {
    finish(reload(a), 2)
}

fn reload(a: ReloadArgs) -> Result<serde_json::Value, String> {
    if a.schema {
        return Ok(reload_json_schema());
    }
    let policy = a.policy.map(|p| match p {
        PolicyArg::Preserve => ReloadPolicy::Preserve,
        PolicyArg::Reset => ReloadPolicy::Reset,
    });
    if let Some(dir) = a.watch {
        if a.path.is_some() {
            return Err("--watch нельзя совмещать с файлом сценария".to_owned());
        }
        if a.verify {
            return Err(
                "--verify доступен только для детерминированного сценария без --watch".to_owned(),
            );
        }
        let ticks = a.ticks.unwrap_or(60);
        if ticks == 0 || ticks > 100_000 {
            return Err("ticks должен быть в диапазоне 1..=100000".to_owned());
        }
        let mut vfs = AssetVfs::new();
        vfs.mount_loose_dir(&dir);
        vfs.enable_hot_reload().map_err(|e| e.to_string())?;
        let mut names: Vec<String> = vfs
            .versioned_assets()
            .into_iter()
            .map(|v| v.name)
            .filter(|n| n == "scene.json" || n == "hud.ui.json" || n.ends_with(".script.json"))
            .collect();
        names.sort();
        for n in names {
            let kind = ReloadKind::infer(&n);
            vfs.watch_asset(n.clone(), dir.join(&n), kind, false)
                .map_err(|e| e.to_string())?;
        }
        let overlay = dir.join("patch.gpk");
        if overlay.is_file() {
            // Начальный оверлей применяем до первого тика через очередь.
            let bytes = std::fs::read(&overlay).map_err(|e| e.to_string())?;
            vfs.queue_reload(
                0,
                "initial-patch",
                gera_assets::ReloadChange::SetOverlay {
                    label: "patch.gpk".to_owned(),
                    bytes,
                },
            )
            .map_err(|e| e.to_string())?;
        }
        vfs.watch_asset("patch.gpk", &overlay, ReloadKind::Raw, true)
            .map_err(|e| e.to_string())?;
        let mut rt = HotRuntime::new(
            vfs,
            RuntimeBindings::default(),
            policy.unwrap_or_default(),
            42,
        )
        .map_err(|e| e.to_string())?;
        for tick in 0..ticks {
            if a.interval_ms > 0 {
                std::thread::sleep(Duration::from_millis(a.interval_ms));
            }
            rt.vfs_mut().poll_watched(tick).map_err(|e| e.to_string())?;
            rt.step()?;
        }
        return serde_json::to_value(report_runtime(&mut rt)?).map_err(|e| e.to_string());
    }

    let (mut s, base) = match &a.path {
        Some(p) => load_scenario(p)?,
        None => (demo_scenario(), PathBuf::from(".")),
    };
    if let Some(t) = a.ticks {
        s.ticks = t;
    }
    if let Some(p) = policy {
        s.policy = p;
    }
    let first = run_scenario(&s, &base)?;
    let mut out = serde_json::to_value(&first).map_err(|e| e.to_string())?;
    if a.verify {
        let second = run_scenario(&s, &base)?;
        let same = first.reload_hash == second.reload_hash
            && first.snapshot.state_hash == second.snapshot.state_hash;
        if !same {
            return Err("повторный запуск дал другие хэши".to_owned());
        }
        out["deterministic"] = json!(true);
    }
    Ok(out)
}

#[derive(Debug, Args, Default)]
pub struct VirtualArgs {
    /// Рендерить через DAG кластерных LOD и Visibility Buffer (сцена demo — встроенная)
    #[arg(long)]
    pub virtual_geometry: bool,
    /// Жёсткий бюджет треугольников на кадр
    #[arg(long, requires = "virtual_geometry", default_value_t = 10_000)]
    pub tri_budget: u32,
    /// Допустимая экранная ошибка LOD в пикселях
    #[arg(long, requires = "virtual_geometry", default_value_t = 1.0)]
    pub lod_error: f32,
    /// Имя меша из .gpk для виртуальной геометрии
    #[arg(long, requires = "virtual_geometry")]
    pub vg_mesh: Option<String>,
    /// Масштаб расстояния камеры до цели
    #[arg(long, requires = "virtual_geometry", default_value_t = 1.0)]
    pub vg_distance: f32,
    /// Лимит памяти резидентных страниц, КиБ
    #[arg(long, requires = "virtual_geometry", default_value_t = 65536)]
    pub vg_memory_kib: usize,
}

pub struct RenderParams<'a> {
    pub scene: &'a Path,
    pub camera: Option<&'a str>,
    pub width: u32,
    pub height: u32,
    pub ticks: u64,
    pub seed: u64,
    pub hz: u16,
    pub out: &'a Path,
    pub manifest: Option<&'a Path>,
    pub ddgi: bool,
    pub vis_mode: &'a str,
    pub reference: Option<&'a Path>,
}

pub fn run_virtual_render(p: RenderParams<'_>, a: &VirtualArgs) -> ExitCode {
    finish(virtual_render(p, a), 2)
}

fn virtual_render(p: RenderParams<'_>, a: &VirtualArgs) -> Result<serde_json::Value, String> {
    let t0 = std::time::Instant::now();
    let stream = StreamConfig {
        memory_bytes: a.vg_memory_kib.saturating_mul(1024),
        ..Default::default()
    };
    let mut prepared = gera_test::virtual_scene::load_virtual_scene(
        Some(p.scene),
        a.vg_mesh.as_deref(),
        p.camera,
        p.ticks,
        p.seed,
        p.hz,
        stream,
    )?;
    let build_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let req = gera_test::virtual_scene::VirtualRenderRequest {
        width: p.width,
        height: p.height,
        triangle_budget: a.tri_budget,
        error_threshold: a.lod_error,
        mode: gera_test::virtual_scene::parse_vis_mode(p.vis_mode)?,
        ddgi: p.ddgi,
        distance_scale: a.vg_distance,
    };
    let mut renderer = GeraRenderer::new().map_err(|e| e.to_string())?;
    let (frame, preload_frames) =
        gera_test::virtual_scene::render_prepared(&mut renderer, &mut prepared, &req)?;
    let png =
        gera_render::encode_png_rgba(frame.image.width, frame.image.height, &frame.image.rgba)
            .map_err(|e| e.to_string())?;
    std::fs::write(p.out, &png).map_err(|e| format!("{}: {e}", p.out.display()))?;
    let mut out = json!({
        "ok": true,
        "output": p.out,
        "png_sha256": gera_assets::sha256_hex(&png),
        "build_ms": build_ms,
        "preload_stream_frames": preload_frames,
        "frame": frame.stats,
        "assets": prepared.scene.assets.iter().map(|d| d.summary()).collect::<Vec<_>>(),
        "warnings": prepared.warnings,
    });
    if let Some(reference) = p.reference {
        let bytes =
            std::fs::read(reference).map_err(|e| format!("{}: {e}", reference.display()))?;
        let (w, h, rgba) = gera_render::decode_png_rgba(&bytes).map_err(|e| e.to_string())?;
        if w != frame.image.width || h != frame.image.height {
            return Err("размер эталонного PNG не совпадает с кадром".to_owned());
        }
        let diff = gera_render::compare_rgba8(
            &rgba,
            &frame.image.rgba,
            w,
            h,
            &gera_render::ImageTolerances::default(),
        )
        .map_err(|e| e.to_string())?;
        out["reference"] = serde_json::to_value(diff).map_err(|e| e.to_string())?;
    }
    if let Some(m) = p.manifest {
        let text = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
        std::fs::write(m, format!("{text}\n")).map_err(|e| format!("{}: {e}", m.display()))?;
    }
    Ok(out)
}
