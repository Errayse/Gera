#![allow(clippy::expect_used, clippy::unwrap_used)]
use gera_render::gpu_driven::{LargeWorldConfig, run_large_world};

#[test]
fn gpu_driven_small_world() {
    let cfg = LargeWorldConfig { grid: 4, detail: 16, frames: 3, timed_frames: 2, width: 160, height: 120, ..Default::default() };
    let r = run_large_world(&cfg).expect("run");
    assert!(r.ok);
}

#[test]
#[ignore]
fn gpu_driven_big_probe() {
    let cfg = LargeWorldConfig { grid: 24, detail: 48, frames: 4, ..Default::default() };
    let r = run_large_world(&cfg).expect("run");
    for f in &r.frames { let v = f.frame.validation.as_ref().unwrap(); println!("cand={} early={} late={} occ={} fr={} miss={} split={} fb={:?} tris={} loaded={} batches={} multi={} gpu_ms={:.2}", f.frame.candidates, v.early, v.late, v.occluded, v.frustum_culled, v.comparison.missing_on_gpu, v.pass_split_exact, v.feedback, f.selection_triangles, f.stream.loaded_pages, f.stream.batches.len(), f.stream.multi_dag_batches, f.frame.gpu_frame_ms); }
    println!("ok={} build={:.1} noreadback={:.2}ms evicted={}", r.ok, r.dag_build_ms, r.no_readback_frame_ms, r.pages_evicted);
}
