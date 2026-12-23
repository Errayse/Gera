//! `gera-jobs` — lightweight, zero-dependency job executor for Gera.
//!
//! Features:
//! - `JobMode::Parallel(n_threads)`: scoped worker threads with lock-free atomic chunk
//!   stealing for dynamic load balancing and zero heap contention.
//! - `JobMode::DeterministicSingleThread`: strictly sequential execution in the calling
//!   thread for bit-exact reproducible simulations and CI tests.
//! - `unsafe_code = "forbid"`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Execution policy for `JobPool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobMode {
    /// Execute chunks across up to `n` worker threads (clamped to >= 1).
    Parallel(usize),
    /// Execute all chunks sequentially on the calling thread in ascending order.
    DeterministicSingleThread,
}

impl JobMode {
    /// Detect available hardware parallelism, falling back to 1.
    pub fn auto_parallel() -> Self {
        let threads = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);
        Self::Parallel(threads)
    }
}

/// Lightweight work-stealing chunk job executor.
#[derive(Debug, Clone)]
pub struct JobPool {
    mode: JobMode,
}

impl Default for JobPool {
    fn default() -> Self {
        Self::new(JobMode::auto_parallel())
    }
}

impl JobPool {
    pub fn new(mode: JobMode) -> Self {
        let normalized = match mode {
            JobMode::Parallel(n) => JobMode::Parallel(n.max(1)),
            JobMode::DeterministicSingleThread => JobMode::DeterministicSingleThread,
        };
        Self { mode: normalized }
    }

    pub fn parallel(threads: usize) -> Self {
        Self::new(JobMode::Parallel(threads))
    }

    pub fn deterministic() -> Self {
        Self::new(JobMode::DeterministicSingleThread)
    }

    #[inline]
    pub fn mode(&self) -> JobMode {
        self.mode
    }

    #[inline]
    pub fn worker_count(&self) -> usize {
        match self.mode {
            JobMode::Parallel(n) => n,
            JobMode::DeterministicSingleThread => 1,
        }
    }

    /// Partition `0..total_items` into chunks of size `chunk_size` and run `f(start, end)`
    /// across the pool using lock-free atomic work stealing.
    pub fn parallel_for_chunks<F>(&self, total_items: usize, chunk_size: usize, f: F)
    where
        F: Fn(usize, usize) + Sync,
    {
        if total_items == 0 {
            return;
        }
        let step = chunk_size.max(1);
        let num_chunks = total_items.div_ceil(step);

        let workers = match self.mode {
            JobMode::DeterministicSingleThread => 1,
            JobMode::Parallel(n) => n.min(num_chunks),
        };

        if workers <= 1 {
            for chunk_idx in 0..num_chunks {
                let start = chunk_idx * step;
                let end = (start + step).min(total_items);
                f(start, end);
            }
            return;
        }

        let next_chunk = AtomicUsize::new(0);
        let f_ref = &f;

        std::thread::scope(|scope| {
            // Spawn `workers - 1` helper threads and also participate on the calling thread.
            for _ in 1..workers {
                scope.spawn(|| {
                    loop {
                        let idx = next_chunk.fetch_add(1, Ordering::Relaxed);
                        if idx >= num_chunks {
                            break;
                        }
                        let start = idx * step;
                        let end = (start + step).min(total_items);
                        f_ref(start, end);
                    }
                });
            }

            loop {
                let idx = next_chunk.fetch_add(1, Ordering::Relaxed);
                if idx >= num_chunks {
                    break;
                }
                let start = idx * step;
                let end = (start + step).min(total_items);
                f_ref(start, end);
            }
        });
    }

    /// Map each chunk `(start, end)` to a value `T`, returning results in strictly
    /// deterministic chunk index order regardless of thread completion order.
    pub fn parallel_map_chunks<T, F>(&self, total_items: usize, chunk_size: usize, f: F) -> Vec<T>
    where
        T: Send,
        F: Fn(usize, usize) -> T + Sync,
    {
        if total_items == 0 {
            return Vec::new();
        }
        let step = chunk_size.max(1);
        let num_chunks = total_items.div_ceil(step);

        if self.worker_count() <= 1 || num_chunks <= 1 {
            let mut out = Vec::with_capacity(num_chunks);
            for chunk_idx in 0..num_chunks {
                let start = chunk_idx * step;
                let end = (start + step).min(total_items);
                out.push(f(start, end));
            }
            return out;
        }

        let slots: Vec<Mutex<Option<T>>> = (0..num_chunks).map(|_| Mutex::new(None)).collect();
        self.parallel_for_chunks(total_items, step, |start, end| {
            let chunk_idx = start / step;
            let value = f(start, end);
            if let Ok(mut guard) = slots[chunk_idx].lock() {
                *guard = Some(value);
            }
        });

        let mut out = Vec::with_capacity(num_chunks);
        for slot in slots {
            if let Ok(mut guard) = slot.into_inner()
                && let Some(v) = guard.take()
            {
                out.push(v);
            }
        }
        out
    }
}
