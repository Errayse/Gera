use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use gera_jobs::JobPool;

use crate::command::CommandBuffer;
use crate::world::World;

/// Explicit execution stages ordered strictly: `PreUpdate` -> `FixedUpdate` -> `Update` -> `PostUpdate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    PreUpdate = 0,
    FixedUpdate = 1,
    Update = 2,
    PostUpdate = 3,
}

impl Stage {
    pub const ALL: [Self; 4] = [
        Self::PreUpdate,
        Self::FixedUpdate,
        Self::Update,
        Self::PostUpdate,
    ];
}

/// Execution ordering mode for `Schedule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleMode {
    /// Strict FIFO topological order (100% reproducible).
    Deterministic,
    /// Randomized tie-breaking among ready systems using a deterministic SplitMix64 seed
    /// to surface hidden system-order dependencies during testing.
    Randomized(u64),
}

/// Errors that can occur when building a deterministic `Schedule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EcsError {
    DuplicateSystem(String),
    UnknownDependency { system: String, dependency: String },
    ScheduleCycle(Vec<String>),
}

impl fmt::Display for EcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateSystem(name) => write!(f, "duplicate system name '{name}'"),
            Self::UnknownDependency { system, dependency } => {
                write!(
                    f,
                    "system '{system}' depends on unknown system '{dependency}'"
                )
            }
            Self::ScheduleCycle(nodes) => {
                write!(
                    f,
                    "cyclic dependency detected in schedule: {}",
                    nodes.join(", ")
                )
            }
        }
    }
}

impl std::error::Error for EcsError {}

/// Declared component/resource access signature for parallel DAG wave conflict detection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemAccess {
    pub reads: BTreeSet<TypeId>,
    pub writes: BTreeSet<TypeId>,
    pub exclusive: bool,
}

impl SystemAccess {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn exclusive() -> Self {
        Self {
            reads: BTreeSet::new(),
            writes: BTreeSet::new(),
            exclusive: true,
        }
    }

    pub fn read<T: 'static>(mut self) -> Self {
        self.reads.insert(TypeId::of::<T>());
        self
    }

    pub fn write<T: 'static>(mut self) -> Self {
        self.writes.insert(TypeId::of::<T>());
        self
    }

    /// Returns `true` if `self` and `other` cannot safely execute in the same parallel wave
    /// (exclusive system, Write/Write conflict, or Read/Write conflict).
    pub fn conflicts_with(&self, other: &Self) -> bool {
        if self.exclusive || other.exclusive {
            return true;
        }
        if !self.writes.is_disjoint(&other.writes) {
            return true;
        }
        if !self.writes.is_disjoint(&other.reads) {
            return true;
        }
        if !self.reads.is_disjoint(&other.writes) {
            return true;
        }
        false
    }
}

/// A deterministic, conflict-free wave of systems scheduled to execute together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionWave {
    pub stage: Stage,
    pub system_indices: Vec<usize>,
    pub system_names: Vec<String>,
    pub parallel_safe: bool,
}

type ExclusiveSystemFn = Box<dyn FnMut(&mut World) + Send>;
type ParallelSystemFn = Box<dyn Fn(&World) -> CommandBuffer + Send + Sync>;

enum SystemKind {
    Exclusive(ExclusiveSystemFn),
    Parallel(ParallelSystemFn),
}

struct SystemNode {
    name: String,
    stage: Stage,
    after: Vec<String>,
    access: SystemAccess,
    kind: SystemKind,
}

/// Minimal deterministic SplitMix64 PRNG (zero external deps) for `ScheduleMode::Randomized`.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// Staged deterministic DAG system scheduler with cycle detection, conflict-free
/// parallel `ExecutionWave` partitioning, and optional `ScheduleMode::Randomized(seed)`.
#[derive(Default)]
pub struct Schedule {
    nodes: Vec<SystemNode>,
    order: Vec<usize>,
    waves: Vec<ExecutionWave>,
    shuffle_seed: Option<u64>,
    dirty: bool,
}

impl Schedule {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set scheduling mode (`Deterministic` or `Randomized(seed)`).
    pub fn set_mode(&mut self, mode: ScheduleMode) -> &mut Self {
        self.shuffle_seed = match mode {
            ScheduleMode::Deterministic => None,
            ScheduleMode::Randomized(seed) => Some(seed),
        };
        self.dirty = true;
        self
    }

    /// Current scheduling mode.
    pub fn mode(&self) -> ScheduleMode {
        match self.shuffle_seed {
            None => ScheduleMode::Deterministic,
            Some(seed) => ScheduleMode::Randomized(seed),
        }
    }

    /// Builder-style configuration for `ScheduleMode`.
    pub fn with_mode(mut self, mode: ScheduleMode) -> Self {
        self.set_mode(mode);
        self
    }

    /// Builder-style configuration for optional `shuffle_seed`.
    pub fn with_shuffle_seed(mut self, seed: Option<u64>) -> Self {
        self.set_shuffle_seed(seed);
        self
    }

    /// Configure optional `shuffle_seed` for randomized topological tie-breaking.
    pub fn set_shuffle_seed(&mut self, seed: Option<u64>) -> &mut Self {
        self.shuffle_seed = seed;
        self.dirty = true;
        self
    }

    /// Register an exclusive system in `Stage::FixedUpdate` with optional `after` dependencies.
    pub fn add_system<F>(
        &mut self,
        name: impl Into<String>,
        after: &[&str],
        run: F,
    ) -> Result<&mut Self, EcsError>
    where
        F: FnMut(&mut World) + Send + 'static,
    {
        self.add_system_in_stage(Stage::FixedUpdate, name, after, run)
    }

    /// Register an exclusive system in an explicit `Stage` with optional `after` dependencies.
    pub fn add_system_in_stage<F>(
        &mut self,
        stage: Stage,
        name: impl Into<String>,
        after: &[&str],
        run: F,
    ) -> Result<&mut Self, EcsError>
    where
        F: FnMut(&mut World) + Send + 'static,
    {
        let name = name.into();
        if self.nodes.iter().any(|n| n.name == name) {
            return Err(EcsError::DuplicateSystem(name));
        }
        self.nodes.push(SystemNode {
            name,
            stage,
            after: after.iter().map(|s| (*s).to_string()).collect(),
            access: SystemAccess::exclusive(),
            kind: SystemKind::Exclusive(Box::new(run)),
        });
        self.dirty = true;
        Ok(self)
    }

    /// Register a read-only parallel system returning a `CommandBuffer` whose commands are
    /// applied in strict canonical system order after the wave completes.
    pub fn add_parallel_system<F>(
        &mut self,
        stage: Stage,
        name: impl Into<String>,
        after: &[&str],
        access: SystemAccess,
        run: F,
    ) -> Result<&mut Self, EcsError>
    where
        F: Fn(&World) -> CommandBuffer + Send + Sync + 'static,
    {
        let name = name.into();
        if self.nodes.iter().any(|n| n.name == name) {
            return Err(EcsError::DuplicateSystem(name));
        }
        self.nodes.push(SystemNode {
            name,
            stage,
            after: after.iter().map(|s| (*s).to_string()).collect(),
            access,
            kind: SystemKind::Parallel(Box::new(run)),
        });
        self.dirty = true;
        Ok(self)
    }

    fn build_dependency_graph(&self) -> Result<(Vec<usize>, Vec<Vec<usize>>), EcsError> {
        let count = self.nodes.len();
        let mut name_to_idx = BTreeMap::new();
        for (i, node) in self.nodes.iter().enumerate() {
            name_to_idx.insert(node.name.as_str(), i);
        }

        let mut in_degree = vec![0usize; count];
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); count];

        for (i, node) in self.nodes.iter().enumerate() {
            for dep in &node.after {
                let Some(&dep_idx) = name_to_idx.get(dep.as_str()) else {
                    return Err(EcsError::UnknownDependency {
                        system: node.name.clone(),
                        dependency: dep.clone(),
                    });
                };
                dependents[dep_idx].push(i);
                in_degree[i] += 1;
            }
        }
        Ok((in_degree, dependents))
    }

    /// Resolve the staged topological execution order and validate that the DAG is acyclic.
    pub fn build(&mut self) -> Result<&[usize], EcsError> {
        let count = self.nodes.len();
        let (mut in_degree, dependents) = self.build_dependency_graph()?;

        let mut rng = self.shuffle_seed.map(SplitMix64::new);
        let mut order = Vec::with_capacity(count);

        for stage in Stage::ALL {
            let mut ready: Vec<usize> = (0..count)
                .filter(|&i| self.nodes[i].stage == stage && in_degree[i] == 0)
                .collect();

            if let Some(ref mut prng) = rng {
                while !ready.is_empty() {
                    let pick = (prng.next_u64() as usize) % ready.len();
                    let current = ready.swap_remove(pick);
                    order.push(current);
                    for &next in &dependents[current] {
                        in_degree[next] -= 1;
                        if in_degree[next] == 0 && self.nodes[next].stage == stage {
                            ready.push(next);
                        }
                    }
                }
            } else {
                let mut queue: VecDeque<usize> = ready.into();
                while let Some(current) = queue.pop_front() {
                    order.push(current);
                    for &next in &dependents[current] {
                        in_degree[next] -= 1;
                        if in_degree[next] == 0 && self.nodes[next].stage == stage {
                            queue.push_back(next);
                        }
                    }
                }
            }
        }

        if order.len() != count {
            let stuck: Vec<String> = (0..count)
                .filter(|&i| in_degree[i] > 0)
                .map(|i| self.nodes[i].name.clone())
                .collect();
            return Err(EcsError::ScheduleCycle(stuck));
        }

        self.order = order;
        self.waves = self.compute_waves()?;
        self.dirty = false;
        Ok(&self.order)
    }

    fn compute_waves(&self) -> Result<Vec<ExecutionWave>, EcsError> {
        let count = self.nodes.len();
        let (mut in_degree, dependents) = self.build_dependency_graph()?;
        let mut rng = self.shuffle_seed.map(SplitMix64::new);
        let mut waves = Vec::new();
        let mut scheduled = 0usize;

        for stage in Stage::ALL {
            let mut ready: Vec<usize> = (0..count)
                .filter(|&i| self.nodes[i].stage == stage && in_degree[i] == 0)
                .collect();

            while !ready.is_empty() {
                // Optionally shuffle tie-breaking order among ready nodes
                if let Some(ref mut prng) = rng {
                    for i in (1..ready.len()).rev() {
                        let j = (prng.next_u64() as usize) % (i + 1);
                        ready.swap(i, j);
                    }
                }

                let first = ready.remove(0);
                let first_is_parallel = matches!(self.nodes[first].kind, SystemKind::Parallel(_))
                    && !self.nodes[first].access.exclusive;

                let mut wave_indices = vec![first];

                if first_is_parallel {
                    let mut remaining = Vec::with_capacity(ready.len());
                    for candidate in ready {
                        let cand_parallel =
                            matches!(self.nodes[candidate].kind, SystemKind::Parallel(_))
                                && !self.nodes[candidate].access.exclusive;
                        let conflicts = wave_indices.iter().any(|&w| {
                            self.nodes[w].access.conflicts_with(&self.nodes[candidate].access)
                        });
                        if cand_parallel && !conflicts {
                            wave_indices.push(candidate);
                        } else {
                            remaining.push(candidate);
                        }
                    }
                    ready = remaining;
                }

                // Canonicalize parallel wave order by ascending system index for bitwise determinism
                if first_is_parallel {
                    wave_indices.sort_unstable();
                }

                scheduled += wave_indices.len();
                let system_names = wave_indices
                    .iter()
                    .map(|&i| self.nodes[i].name.clone())
                    .collect();

                for &done in &wave_indices {
                    for &next in &dependents[done] {
                        in_degree[next] -= 1;
                        if in_degree[next] == 0 && self.nodes[next].stage == stage {
                            ready.push(next);
                        }
                    }
                }

                waves.push(ExecutionWave {
                    stage,
                    parallel_safe: first_is_parallel,
                    system_indices: wave_indices,
                    system_names,
                });
            }
        }

        if scheduled != count {
            let stuck: Vec<String> = (0..count)
                .filter(|&i| in_degree[i] > 0)
                .map(|i| self.nodes[i].name.clone())
                .collect();
            return Err(EcsError::ScheduleCycle(stuck));
        }

        Ok(waves)
    }

    /// Build and return deterministic conflict-free execution waves.
    pub fn build_waves(&mut self) -> Result<Vec<ExecutionWave>, EcsError> {
        if self.dirty {
            self.build()?;
        }
        Ok(self.waves.clone())
    }

    /// Names of systems in their resolved execution order.
    pub fn execution_order(&mut self) -> Result<Vec<&str>, EcsError> {
        if self.dirty {
            self.build()?;
        }
        Ok(self
            .order
            .iter()
            .filter_map(|&i| self.nodes.get(i).map(|n| n.name.as_str()))
            .collect())
    }

    /// Execute all systems sequentially in resolved staged topological order.
    pub fn run(&mut self, world: &mut World) -> Result<(), EcsError> {
        if self.dirty {
            self.build()?;
        }
        for &idx in &self.order {
            if let Some(node) = self.nodes.get_mut(idx) {
                match &mut node.kind {
                    SystemKind::Exclusive(f) => f(world),
                    SystemKind::Parallel(f) => {
                        let mut cb = f(world);
                        cb.apply(world);
                    }
                }
            }
        }
        Ok(())
    }

    /// Execute all waves, running parallel-safe waves concurrently on `pool` and applying
    /// their `CommandBuffer`s in strict canonical system order for 100% bitwise determinism.
    pub fn run_parallel(&mut self, world: &mut World, pool: &JobPool) -> Result<(), EcsError> {
        if self.dirty {
            self.build()?;
        }

        for wave in &self.waves {
            if wave.parallel_safe && wave.system_indices.len() > 1 {
                let fns: Vec<&ParallelSystemFn> = wave
                    .system_indices
                    .iter()
                    .filter_map(|&sys_idx| match &self.nodes[sys_idx].kind {
                        SystemKind::Parallel(f) => Some(f),
                        SystemKind::Exclusive(_) => None,
                    })
                    .collect();
                let world_ref: &World = world;

                let mut buffers: Vec<CommandBuffer> =
                    pool.parallel_map_chunks(fns.len(), 1, |start, end| {
                        let mut merged = CommandBuffer::new();
                        for f in &fns[start..end] {
                            merged = f(world_ref);
                        }
                        merged
                    });

                for cb in &mut buffers {
                    cb.apply(world);
                }
            } else {
                for &idx in &wave.system_indices {
                    if let Some(node) = self.nodes.get_mut(idx) {
                        match &mut node.kind {
                            SystemKind::Exclusive(f) => f(world),
                            SystemKind::Parallel(f) => {
                                let mut cb = f(world);
                                cb.apply(world);
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::Entity;
    use gera_jobs::JobMode;

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Pos(f32);
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Vel(f32);
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Health(i32);
    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Score(u64);

    #[test]
    fn system_access_conflict_detection() {
        let r_pos = SystemAccess::new().read::<Pos>();
        let r_pos_2 = SystemAccess::new().read::<Pos>();
        let w_pos = SystemAccess::new().write::<Pos>();
        let w_vel = SystemAccess::new().write::<Vel>();
        let excl = SystemAccess::exclusive();

        assert!(!r_pos.conflicts_with(&r_pos_2));
        assert!(!r_pos.conflicts_with(&w_vel));
        assert!(!w_pos.conflicts_with(&w_vel));
        assert!(r_pos.conflicts_with(&w_pos));
        assert!(w_pos.conflicts_with(&r_pos));
        assert!(w_pos.conflicts_with(&w_pos));
        assert!(excl.conflicts_with(&r_pos));
        assert!(r_pos.conflicts_with(&excl));
    }

    #[test]
    fn parallel_waves_are_grouped_and_bitwise_identical_single_vs_parallel() {
        let build_world_and_schedule = || -> Result<(World, Schedule), EcsError> {
            let mut world = World::new();
            for i in 0..200_u32 {
                let e = world.spawn();
                world.insert(e, Pos(i as f32 * 0.5));
                world.insert(e, Vel(1.25));
                world.insert(e, Health(100));
                world.insert(e, Score(0));
            }

            let mut sched = Schedule::new();
            // Two conflict-free parallel systems in FixedUpdate:
            // sys_move reads Pos+Vel, writes Pos (via CommandBuffer)
            sched.add_parallel_system(
                Stage::FixedUpdate,
                "sys_move",
                &[],
                SystemAccess::new().read::<Vel>().write::<Pos>(),
                |w: &World| {
                    let mut cb = CommandBuffer::new();
                    for e in w.entities() {
                        if let (Some(p), Some(v)) = (w.get::<Pos>(e), w.get::<Vel>(e)) {
                            cb.insert(e, Pos(p.0 + v.0));
                        }
                    }
                    cb
                },
            )?;

            // sys_regen reads Health, writes Health & Score (disjoint from Pos & Vel!)
            sched.add_parallel_system(
                Stage::FixedUpdate,
                "sys_regen",
                &[],
                SystemAccess::new().write::<Health>().write::<Score>(),
                |w: &World| {
                    let mut cb = CommandBuffer::new();
                    for e in w.entities() {
                        if let (Some(h), Some(s)) = (w.get::<Health>(e), w.get::<Score>(e)) {
                            cb.insert(e, Health(h.0 + 1));
                            cb.insert(e, Score(s.0 + 10));
                        }
                    }
                    cb
                },
            )?;

            // Dependent system after both
            sched.add_parallel_system(
                Stage::FixedUpdate,
                "sys_bonus",
                &["sys_move", "sys_regen"],
                SystemAccess::new().read::<Pos>().write::<Score>(),
                |w: &World| {
                    let mut cb = CommandBuffer::new();
                    for e in w.entities() {
                        if let (Some(p), Some(s)) = (w.get::<Pos>(e), w.get::<Score>(e)) {
                            cb.insert(e, Score(s.0 + (p.0 as u64)));
                        }
                    }
                    cb
                },
            )?;

            Ok((world, sched))
        };

        let Ok((mut w_st, mut s_st)) = build_world_and_schedule() else {
            panic!("schedule setup failed");
        };
        let Ok((mut w_mt, mut s_mt)) = build_world_and_schedule() else {
            panic!("schedule setup failed");
        };

        let Ok(waves) = s_st.build_waves() else {
            panic!("build_waves failed");
        };
        assert_eq!(waves.len(), 2, "expected 2 waves: [sys_move, sys_regen] then [sys_bonus]");
        assert!(waves[0].parallel_safe);
        assert_eq!(waves[0].system_names, vec!["sys_move", "sys_regen"]);
        assert_eq!(waves[1].system_names, vec!["sys_bonus"]);

        let pool_st = JobPool::new(JobMode::DeterministicSingleThread);
        let pool_mt = JobPool::new(JobMode::Parallel(4));

        for _ in 0..5 {
            assert!(s_st.run_parallel(&mut w_st, &pool_st).is_ok());
            assert!(s_mt.run_parallel(&mut w_mt, &pool_mt).is_ok());
        }

        let entities_st: Vec<Entity> = w_st.entities().collect();
        let entities_mt: Vec<Entity> = w_mt.entities().collect();
        assert_eq!(entities_st, entities_mt);
        for e in entities_st {
            assert_eq!(w_st.get::<Pos>(e), w_mt.get::<Pos>(e));
            assert_eq!(w_st.get::<Health>(e), w_mt.get::<Health>(e));
            assert_eq!(w_st.get::<Score>(e), w_mt.get::<Score>(e));
        }
    }
}
