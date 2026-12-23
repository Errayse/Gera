use std::collections::{BTreeMap, VecDeque};
use std::fmt;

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
                write!(f, "system '{system}' depends on unknown system '{dependency}'")
            }
            Self::ScheduleCycle(nodes) => {
                write!(f, "cyclic dependency detected in schedule: {}", nodes.join(", "))
            }
        }
    }
}

impl std::error::Error for EcsError {}

type SystemFn = Box<dyn FnMut(&mut World) + Send>;

struct SystemNode {
    name: String,
    stage: Stage,
    after: Vec<String>,
    run: SystemFn,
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

/// Staged deterministic DAG system scheduler with cycle detection and optional
/// `ScheduleMode::Randomized(seed)` tie-breaking.
#[derive(Default)]
pub struct Schedule {
    nodes: Vec<SystemNode>,
    order: Vec<usize>,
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

    /// Register a system in `Stage::FixedUpdate` with optional `after` dependencies.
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

    /// Register a system in an explicit `Stage` with optional `after` dependencies.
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
            run: Box::new(run),
        });
        self.dirty = true;
        Ok(self)
    }

    /// Resolve the staged topological execution order and validate that the DAG is acyclic.
    pub fn build(&mut self) -> Result<&[usize], EcsError> {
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
        self.dirty = false;
        Ok(&self.order)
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

    /// Execute all systems in resolved staged topological order.
    /// Zero heap allocations when `build()` has already been called.
    pub fn run(&mut self, world: &mut World) -> Result<(), EcsError> {
        if self.dirty {
            self.build()?;
        }
        for &idx in &self.order {
            if let Some(node) = self.nodes.get_mut(idx) {
                (node.run)(world);
            }
        }
        Ok(())
    }
}
