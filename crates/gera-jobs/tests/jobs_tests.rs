use std::sync::atomic::{AtomicU64, Ordering};

use gera_jobs::{JobMode, JobPool};

#[test]
fn deterministic_and_parallel_produce_identical_sums() {
    let data: Vec<u64> = (1..=100_000).collect();

    let det_pool = JobPool::deterministic();
    let det_partials = det_pool.parallel_map_chunks(data.len(), 1024, |s, e| {
        data[s..e].iter().copied().sum::<u64>()
    });

    let par_pool = JobPool::parallel(4);
    let par_partials = par_pool.parallel_map_chunks(data.len(), 1024, |s, e| {
        data[s..e].iter().copied().sum::<u64>()
    });

    assert_eq!(det_partials, par_partials);
    let total: u64 = par_partials.into_iter().sum();
    assert_eq!(total, 100_000 * 100_001 / 2);
}

#[test]
fn parallel_for_chunks_visits_every_element_once() {
    let pool = JobPool::new(JobMode::Parallel(4));
    let sum = AtomicU64::new(0);
    pool.parallel_for_chunks(10_000, 128, |s, e| {
        let local: u64 = (s as u64..e as u64).sum();
        sum.fetch_add(local, Ordering::Relaxed);
    });
    assert_eq!(sum.load(Ordering::Relaxed), 9_999 * 10_000 / 2);
}

#[test]
fn empty_and_single_chunk_edge_cases() {
    let pool = JobPool::parallel(4);
    let empty: Vec<usize> = pool.parallel_map_chunks(0, 64, |s, e| e - s);
    assert!(empty.is_empty());

    let single = pool.parallel_map_chunks(10, 64, |s, e| e - s);
    assert_eq!(single, vec![10]);
}
