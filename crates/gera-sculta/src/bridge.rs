//! External-process bridge to the \`sculta\` CLI.
//!
//! Gera never links \`sculta-core\` (GPL-3.0-or-later): the modeling engine is invoked strictly
//! as a child process, which keeps the license boundary at the process boundary.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Fallback location of the Sculta binary on this machine.
pub const DEFAULT_SCULTA_FALLBACK: &str = "/home/box/.local/bin/sculta";
/// Environment variable overriding the Sculta binary path.
pub const SCULTA_BIN_ENV: &str = "GERA_SCULTA_BIN";

#[derive(Debug, Error)]
pub enum ScultaError {
    #[error(
        "Sculta binary not found (searched explicit path, $GERA_SCULTA_BIN, PATH, {DEFAULT_SCULTA_FALLBACK})"
    )]
    BinaryNotFound,
    #[error("failed to run Sculta '{binary}': {source}")]
    Spawn {
        binary: String,
        #[source]
        source: std::io::Error,
    },
    #[error("Sculta exited with code {code}: {message}")]
    Failed { code: i32, message: String },
    #[error("Sculta did not produce output GLB '{0}'")]
    MissingOutput(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Glb(#[from] crate::glb::GlbError),
    #[error("asset '{0}' not found")]
    AssetNotFound(String),
    #[error("invalid asset reference: {0}")]
    InvalidAsset(String),
    #[error("cache error: {0}")]
    Cache(String),
}

/// Options passed to \`sculta eval\`. Part of the cache key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScultaOptions {
    /// \`pipe\` or \`compact\`.
    pub dialect: Option<String>,
    /// Model unit: \`m|cm|mm|um|in|ft\`.
    pub unit: Option<String>,
    /// \`origin|center|base\`.
    pub pivot: Option<String>,
    /// Enforce watertight manifold geometry (\`--strict\`, default true).
    pub strict: bool,
    /// Smooth shading angle in degrees (\`--smooth DEG\`).
    pub smooth: Option<f32>,
    /// Run deterministic craftsmanship lint (\`--critique\`).
    pub critique: bool,
    /// Export all named parts (\`--scene\`, default true).
    pub scene: bool,
    /// Export only the last-modified part (\`--scene\` off) — overrides \`scene\`.
    pub final_part_only: bool,
    /// Optional Sculta studio preview PNG path (\`--render\`). Not part of the cache key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_render: Option<PathBuf>,
    /// Preview view for \`preview_render\`: quad|front|back|right|left|top|iso.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_view: Option<String>,
}

impl Default for ScultaOptions {
    fn default() -> Self {
        Self {
            dialect: None,
            unit: None,
            pivot: None,
            strict: true,
            smooth: None,
            critique: false,
            scene: true,
            final_part_only: false,
            preview_render: None,
            preview_view: None,
        }
    }
}

impl ScultaOptions {
    /// Canonical representation that affects geometry (preview options excluded).
    pub fn cache_repr(&self) -> String {
        format!(
            "dialect={:?};unit={:?};pivot={:?};strict={};smooth={:?};critique={};scene={};final_only={}",
            self.dialect,
            self.unit,
            self.pivot,
            self.strict,
            self.smooth.map(f32::to_bits),
            self.critique,
            self.scene,
            self.final_part_only
        )
    }

    fn apply_args(&self, cmd: &mut Command) {
        if let Some(d) = &self.dialect {
            cmd.arg("--dialect").arg(d);
        }
        if let Some(u) = &self.unit {
            cmd.arg("--unit").arg(u);
        }
        if let Some(p) = &self.pivot {
            cmd.arg("--pivot").arg(p);
        }
        cmd.arg(if self.strict {
            "--strict"
        } else {
            "--no-strict"
        });
        if let Some(s) = self.smooth {
            cmd.arg("--smooth").arg(format!("{s}"));
        }
        if self.critique {
            cmd.arg("--critique");
        }
        if self.scene && !self.final_part_only {
            cmd.arg("--scene");
        }
        if let Some(png) = &self.preview_render {
            cmd.arg("--render").arg(png);
            if let Some(v) = &self.preview_view {
                cmd.arg("--view").arg(v);
            }
        }
        cmd.arg("--json");
    }
}

/// Locate the Sculta binary: explicit path → \`GERA_SCULTA_BIN\` → \`sculta\` in \`PATH\` → fallback.
pub fn find_sculta_binary(explicit: Option<&Path>) -> Result<PathBuf, ScultaError> {
    if let Some(p) = explicit {
        return if p.is_file() {
            Ok(p.to_path_buf())
        } else {
            Err(ScultaError::BinaryNotFound)
        };
    }
    if let Some(env_path) = std::env::var_os(SCULTA_BIN_ENV) {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Ok(p);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("sculta");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    let fallback = PathBuf::from(DEFAULT_SCULTA_FALLBACK);
    if fallback.is_file() {
        return Ok(fallback);
    }
    Err(ScultaError::BinaryNotFound)
}

/// Query \`sculta --version\` (trimmed first line).
pub fn sculta_version(binary: &Path) -> Result<String, ScultaError> {
    let output = Command::new(binary)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|source| ScultaError::Spawn {
            binary: binary.display().to_string(),
            source,
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(text.lines().next().unwrap_or("").trim().to_owned())
}

/// Result of one \`sculta eval\` invocation.
#[derive(Debug, Clone)]
pub struct ScultaEvalOutput {
    pub glb: Vec<u8>,
    pub stdout_json: Option<serde_json::Value>,
    pub stderr: String,
}

/// Prepend \`name = value\` assignments for declarative Sculta params.
pub fn apply_params(source: &str, params: &BTreeMap<String, f32>) -> String {
    if params.is_empty() {
        return source.to_owned();
    }
    let mut out = String::new();
    for (k, v) in params {
        out.push_str(&format!("{k} = {v}\n"));
    }
    out.push_str(source);
    out
}

/// Run \`sculta eval\` on in-memory script source and return the produced GLB bytes.
pub fn eval_script_to_glb(
    binary: &Path,
    source: &str,
    options: &ScultaOptions,
    work_dir: &Path,
) -> Result<ScultaEvalOutput, ScultaError> {
    std::fs::create_dir_all(work_dir)?;
    let stamp = std::process::id();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let script_path = work_dir.join(format!(".tmp-{stamp}-{nonce}.sculta"));
    let out_path = work_dir.join(format!(".tmp-{stamp}-{nonce}.glb"));
    std::fs::write(&script_path, source)?;

    let mut cmd = Command::new(binary);
    cmd.arg("eval");
    options.apply_args(&mut cmd);
    cmd.arg("--out").arg(&out_path).arg(&script_path);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = cmd.output().map_err(|source| ScultaError::Spawn {
        binary: binary.display().to_string(),
        source,
    });
    let _ = std::fs::remove_file(&script_path);
    let output = match output {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_file(&out_path);
            return Err(e);
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        let _ = std::fs::remove_file(&out_path);
        let message: String = if stderr.trim().is_empty() {
            stdout.trim().chars().take(2000).collect()
        } else {
            stderr.trim().chars().take(2000).collect()
        };
        return Err(ScultaError::Failed {
            code: output.status.code().unwrap_or(-1),
            message,
        });
    }
    let glb = std::fs::read(&out_path)
        .map_err(|_| ScultaError::MissingOutput(out_path.display().to_string()))?;
    let _ = std::fs::remove_file(&out_path);
    Ok(ScultaEvalOutput {
        glb,
        stdout_json: serde_json::from_str(stdout.trim()).ok(),
        stderr,
    })
}
