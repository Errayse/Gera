#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Открытый мир Этапа 16: .gpk на диске, сжатые страницы, тайлы с Floating Origin, GPU-LOD.

use gera_assets::open_world::{OpenWorldConfig, run_open_world};

#[test]
fn open_world_streams_from_disk_with_floating_origin_deterministically() {
    let cfg = OpenWorldConfig { frames: 10, timed_frames: 1, width: 160, height: 120, ..Default::default() };
    let dir = std::env::temp_dir().join(format!("gera-ow-{}", std::process::id()));
    let a = run_open_world(&cfg, &dir.join("a")).unwrap();
    let b = run_open_world(&cfg, &dir.join("b")).unwrap();
    for f in &a.frames {
        eprintln!("{f:?}");
    }
    eprintln!("ratio={:.3} decode={:.1}MB/s disk_pages={} bytes={} evicted={} max_res={} budget={} shifts={} rebuilds={} prec={:?}", a.compression_ratio, a.page_decode_mb_s, a.disk_pages_loaded, a.disk_bytes_read, a.pages_evicted, a.max_resident_bytes, a.memory_budget_bytes, a.origin_shifts, a.rebuilds, a.precision);
    assert!(a.ok, "{a:?}");
    assert_eq!(a.run_hash, b.run_hash);
    assert_eq!(std::fs::read(&a.gpk_path).unwrap(), std::fs::read(&b.gpk_path).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}
