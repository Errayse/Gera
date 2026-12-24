//! `gera-ecs` — Pure-Rust Data-Oriented SoA + Sparse-Set ECS kernel for Gera.
//!
//! Designed for maximum performance (contiguous `SparseSet<T>` SoA columns, fast-path SIMD
//! linear iteration, lightweight `TagSet` markers, zero-allocation tick loop) and deterministic
//! AI-native verification (staged DAG `Schedule` with `ScheduleMode::Deterministic`,
//! `ScheduleMode::Randomized(seed)`, parallel conflict-free `ExecutionWave`s, and FIFO `CommandBuffer`).

pub mod command;
pub mod entity;
pub mod resources;
pub mod schedule;
pub mod sparse_set;
pub mod world;

pub use command::CommandBuffer;
pub use entity::{Entity, EntityAllocator, EntityId};
pub use resources::Resources;
pub use schedule::{EcsError, ExecutionWave, Schedule, ScheduleMode, Stage, SystemAccess};
pub use sparse_set::{SparseSet, TagSet};
pub use world::World;
