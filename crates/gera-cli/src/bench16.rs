//! Бенчмарки Этапа 16 (`gera bench --phase16`).

use std::time::Instant;

use gera_character::{demo_scenario, run_scenario};
use gera_net::crypto;
use gera_test::phase16::{GpuLodArgs, NetCharacterArgs, OpenWorldArgs, gpu_lod, net_character, open_world};
use serde_json::{Value, json};

fn e(x: impl std::fmt::Display) -> String {
    x.to_string()
}

fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

pub fn run() -> Value {
    match bench() {
        Ok(v) => v,
        Err(error) => json!({"error": error}),
    }
}

fn crypto_bench() -> Value {
    let key = [7u8; 32];
    let msg = vec![0x5a_u8; 1024];
    let n = 4096u64;
    let t = Instant::now();
    let mut last = Vec::new();
    for i in 0..n {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&i.to_le_bytes());
        last = crypto::seal(&key, &nonce, b"hdr", &msg);
    }
    let seal_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let mut ok = 0u64;
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&(n - 1).to_le_bytes());
    for _ in 0..n {
        if crypto::open(&key, &nonce, b"hdr", &last).is_some() {
            ok += 1;
        }
    }
    let open_s = t.elapsed().as_secs_f64();
    let mb = (n as f64 * 1024.0) / (1024.0 * 1024.0);
    json!({
        "packet_bytes": 1024,
        "packets": n,
        "seal_mb_s": mb / seal_s.max(1e-9),
        "open_mb_s": mb / open_s.max(1e-9),
        "seal_us_per_packet": seal_s * 1e6 / n as f64,
        "opened": ok,
    })
}

fn bench() -> Result<Value, String> {
    let lod = gpu_lod(&GpuLodArgs { grid: Some(24), timed_frames: Some(10), gpu_page_slots: Some(256), ..GpuLodArgs::default() });
    let dir = std::env::temp_dir().join(format!("gera-bench16-{}", std::process::id()));
    let ow = open_world(&OpenWorldArgs { dir: Some(dir.to_string_lossy().into_owned()), ..OpenWorldArgs::default() });
    let _ = std::fs::remove_dir_all(&dir);
    let s = demo_scenario();
    let mut run_ms = Vec::new();
    let mut last = None;
    for _ in 0..3 {
        let t = Instant::now();
        let (r, _) = run_scenario(&s).map_err(e)?;
        run_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        last = Some(r);
    }
    let r = last.ok_or("нет прогона")?;
    let net = net_character(&NetCharacterArgs::default())?;
    Ok(json!({
        "phase16": {
            "gpu_lod": lod.unwrap_or_else(|x| json!({"error": x})),
            "open_world": ow.unwrap_or_else(|x| json!({"error": x})),
            "character": {
                "ticks": s.ticks,
                "scenario_run_ms_median": median(run_ms.clone()),
                "tick_us_median_incl_replay_checks": median(run_ms) * 1000.0 / s.ticks as f64,
                "state_sha256": r.state_sha256,
                "ragdoll_ticks": r.ragdoll_ticks,
                "replay_matched": r.replay_matched,
                "phase16": r.phase16,
            },
            "net_character": net,
            "crypto_chacha20_poly1305": crypto_bench(),
        }
    }))
}
