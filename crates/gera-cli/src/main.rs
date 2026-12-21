mod spec_docs;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use gera_schema::{
    Diagnostic, Severity, ValidationReport, load_project_file, load_scene_file, load_test_file,
    project_json_schema, scene_json_schema, test_json_schema, validate_project, validate_scene,
    validate_test,
};
use spec_docs::{SpecTopic, render_topic};

#[derive(Debug, Parser)]
#[command(
    name = "gera",
    version,
    about = "Gera — AI-native game engine CLI (schema spec, fast validation, schema export)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print compact, token-efficient engine specification or Draft 2020-12 JSON Schema
    Spec {
        #[arg(long, value_enum, default_value_t = SpecTopic::All)]
        topic: SpecTopic,
        /// Output full JSON Schema instead of compact text guide
        #[arg(long)]
        json_schema: bool,
    },
    /// Statically validate a Gera scene, project, or test file (< 100 ms, no Bevy startup)
    Validate {
        /// Path to a .json or .ron spec file
        path: PathBuf,
        #[arg(long, value_enum, default_value_t = SpecKind::Auto)]
        kind: SpecKind,
        /// Emit structured JSON validation report
        #[arg(long)]
        json: bool,
        /// Print nothing on success (0 tokens when valid)
        #[arg(long, short)]
        quiet: bool,
    },
    /// Export Draft 2020-12 JSON Schemas (project, scene, test) to a directory
    SchemaExport {
        #[arg(long, default_value = "schemas")]
        out_dir: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SpecKind {
    Auto,
    Scene,
    Project,
    Test,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Spec { topic, json_schema } => run_spec(topic, json_schema),
        Command::Validate {
            path,
            kind,
            json,
            quiet,
        } => run_validate(&path, kind, json, quiet),
        Command::SchemaExport { out_dir } => run_schema_export(&out_dir),
    }
}

fn run_spec(topic: SpecTopic, json_schema: bool) -> ExitCode {
    if json_schema {
        let schema = match topic {
            SpecTopic::Test => test_json_schema(),
            SpecTopic::All
            | SpecTopic::Scene
            | SpecTopic::Mechanics
            | SpecTopic::Selectors
            | SpecTopic::Net
            | SpecTopic::Sculta => scene_json_schema(),
        };
        match serde_json::to_string_pretty(&schema) {
            Ok(text) => {
                println!("{text}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("failed to serialize JSON schema: {err}");
                ExitCode::from(2)
            }
        }
    } else {
        println!("{}", render_topic(topic));
        ExitCode::SUCCESS
    }
}

fn detect_kind(path: &Path) -> SpecKind {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if file_name.contains("project") {
        SpecKind::Project
    } else if file_name.contains("test") {
        SpecKind::Test
    } else {
        SpecKind::Scene
    }
}

fn run_validate(path: &Path, kind: SpecKind, json: bool, quiet: bool) -> ExitCode {
    let resolved_kind = match kind {
        SpecKind::Auto => detect_kind(path),
        explicit => explicit,
    };

    let report_res = match resolved_kind {
        SpecKind::Scene | SpecKind::Auto => load_scene_file(path).map(|s| validate_scene(&s)),
        SpecKind::Project => load_project_file(path).map(|p| validate_project(&p)),
        SpecKind::Test => load_test_file(path).map(|t| validate_test(&t)),
    };

    match report_res {
        Ok(report) => emit_report(&report, json, quiet),
        Err(err) => {
            let parse_report = ValidationReport {
                valid: false,
                error_count: 1,
                warning_count: 0,
                diagnostics: vec![Diagnostic {
                    code: "E_PARSE_ERROR".to_owned(),
                    severity: Severity::Error,
                    path: path.display().to_string(),
                    message: err.to_string(),
                    hint: Some(
                        "Check JSON/RON syntax and run 'gera spec --json-schema' to verify field names."
                            .to_owned(),
                    ),
                }],
            };
            let _ = emit_report(&parse_report, json, false);
            ExitCode::from(2)
        }
    }
}

fn emit_report(report: &ValidationReport, json: bool, quiet: bool) -> ExitCode {
    if report.valid {
        if json {
            if let Ok(text) = serde_json::to_string(report) {
                println!("{text}");
            }
        } else if !quiet {
            if report.warning_count == 0 {
                println!("OK");
            } else {
                println!("OK ({} warning(s))", report.warning_count);
                for diag in &report.diagnostics {
                    print_text_diag(diag);
                }
            }
        }
        ExitCode::SUCCESS
    } else {
        if json {
            if let Ok(text) = serde_json::to_string_pretty(report) {
                println!("{text}");
            }
        } else {
            for diag in &report.diagnostics {
                print_text_diag(diag);
            }
        }
        ExitCode::from(1)
    }
}

fn print_text_diag(diag: &Diagnostic) {
    let sev = match diag.severity {
        Severity::Error => "ERROR",
        Severity::Warning => "WARN",
    };
    eprintln!("[{sev}] {} @ {}: {}", diag.code, diag.path, diag.message);
    if let Some(hint) = &diag.hint {
        eprintln!("  hint: {hint}");
    }
}

fn run_schema_export(out_dir: &Path) -> ExitCode {
    if let Err(err) = fs::create_dir_all(out_dir) {
        eprintln!("failed to create {}: {err}", out_dir.display());
        return ExitCode::from(2);
    }

    let entries = [
        ("project.schema.json", project_json_schema()),
        ("scene.schema.json", scene_json_schema()),
        ("test.schema.json", test_json_schema()),
    ];

    for (filename, schema) in entries {
        let dest = out_dir.join(filename);
        match serde_json::to_string_pretty(&schema) {
            Ok(text) => {
                if let Err(err) = fs::write(&dest, format!("{text}\n")) {
                    eprintln!("failed to write {}: {err}", dest.display());
                    return ExitCode::from(2);
                }
            }
            Err(err) => {
                eprintln!("failed to serialize {filename}: {err}");
                return ExitCode::from(2);
            }
        }
    }

    println!("Exported 3 JSON schemas to {}", out_dir.display());
    ExitCode::SUCCESS
}
