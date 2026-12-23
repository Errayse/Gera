use std::any::Any;

use crate::entity::Entity;

const SENTINEL: u32 = u32::MAX;

/// Type-erased component column stored inside `World`.
pub(crate) trait ComponentStorage: Send + Sync + 'static {
    fn remove_entity(&mut self, entity: Entity);
    fn clear(&mut self);
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// Contiguous Structure-of-Arrays (SoA) sparse set for a single component type `T`.
///
/// - `O(1)` insert, lookup, and swap-remove.
/// - `dense_data` is a contiguous `Vec<T>` for L1/L2 cache prefetching and LLVM SIMD auto-vectorization.
/// - `dense_entities` stays strictly parallel to `dense_data`.
#[derive(Debug, Clone)]
pub struct SparseSet<T> {
    sparse: Vec<u32>,
    dense_entities: Vec<Entity>,
    dense_data: Vec<T>,
    identity_order: bool,
}

impl<T> Default for SparseSet<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> SparseSet<T> {
    pub fn new() -> Self {
        Self {
            sparse: Vec::new(),
            dense_entities: Vec::new(),
            dense_data: Vec::new(),
            identity_order: true,
        }
    }

    pub fn with_capacity(cap: usize) -> Self {
        Self {
            sparse: Vec::new(),
            dense_entities: Vec::with_capacity(cap),
            dense_data: Vec::with_capacity(cap),
            identity_order: true,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.dense_data.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.dense_data.is_empty()
    }

    /// Insert or replace component `value` for `entity`. Returns the previous value if replaced.
    #[inline]
    pub fn insert(&mut self, entity: Entity, value: T) -> Option<T> {
        let idx = entity.index() as usize;
        if idx >= self.sparse.len() {
            self.sparse.resize(idx + 1, SENTINEL);
        }

        let dense_idx = self.sparse[idx];
        if dense_idx != SENTINEL {
            let d = dense_idx as usize;
            if let Some(existing_entity) = self.dense_entities.get_mut(d) {
                *existing_entity = entity;
            }
            if let Some(slot) = self.dense_data.get_mut(d) {
                return Some(std::mem::replace(slot, value));
            }
        }

        let new_dense_idx = self.dense_data.len() as u32;
        if entity.index() != new_dense_idx || entity.generation() != 1 {
            self.identity_order = false;
        }
        self.sparse[idx] = new_dense_idx;
        self.dense_entities.push(entity);
        self.dense_data.push(value);
        None
    }

    /// Remove the component for `entity` in `O(1)` time using swap-remove.
    #[inline]
    pub fn remove(&mut self, entity: Entity) -> Option<T> {
        let idx = entity.index() as usize;
        let dense_idx = *self.sparse.get(idx)?;
        if dense_idx == SENTINEL {
            return None;
        }
        let d = dense_idx as usize;
        if self.dense_entities.get(d).copied() != Some(entity) {
            return None;
        }

        self.identity_order = false;
        self.sparse[idx] = SENTINEL;
        self.dense_entities.swap_remove(d);
        let removed = self.dense_data.swap_remove(d);

        if let Some(&moved_entity) = self.dense_entities.get(d) {
            let moved_idx = moved_entity.index() as usize;
            if let Some(slot) = self.sparse.get_mut(moved_idx) {
                *slot = dense_idx;
            }
        }

        Some(removed)
    }

    /// Check whether `entity` currently holds this component.
    #[inline]
    pub fn contains(&self, entity: Entity) -> bool {
        let Some(&dense_idx) = self.sparse.get(entity.index() as usize) else {
            return false;
        };
        if dense_idx == SENTINEL {
            return false;
        }
        self.dense_entities.get(dense_idx as usize).copied() == Some(entity)
    }

    /// Borrow the component for `entity`.
    #[inline]
    pub fn get(&self, entity: Entity) -> Option<&T> {
        let &dense_idx = self.sparse.get(entity.index() as usize)?;
        if dense_idx == SENTINEL {
            return None;
        }
        let d = dense_idx as usize;
        if self.dense_entities.get(d).copied() != Some(entity) {
            return None;
        }
        self.dense_data.get(d)
    }

    /// Mutably borrow the component for `entity`.
    #[inline]
    pub fn get_mut(&mut self, entity: Entity) -> Option<&mut T> {
        let &dense_idx = self.sparse.get(entity.index() as usize)?;
        if dense_idx == SENTINEL {
            return None;
        }
        let d = dense_idx as usize;
        if self.dense_entities.get(d).copied() != Some(entity) {
            return None;
        }
        self.dense_data.get_mut(d)
    }

    /// Contiguous slice of packed entities matching `as_slice()`.
    #[inline]
    pub fn entities(&self) -> &[Entity] {
        &self.dense_entities
    }

    /// Contiguous slice of packed component values (cache-friendly / SIMD-ready).
    #[inline]
    pub fn as_slice(&self) -> &[T] {
        &self.dense_data
    }

    /// Contiguous mutable slice of packed component values.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.dense_data
    }

    /// Borrow both `entities` and `as_mut_slice` simultaneously.
    #[inline]
    pub fn split_mut(&mut self) -> (&[Entity], &mut [T]) {
        (&self.dense_entities, &mut self.dense_data)
    }

    /// Iterate over `(Entity, &T)` in dense memory order.
    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.dense_entities
            .iter()
            .copied()
            .zip(self.dense_data.iter())
    }

    /// Iterate over `(Entity, &mut T)` in dense memory order.
    #[inline]
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (Entity, &mut T)> {
        self.dense_entities
            .iter()
            .copied()
            .zip(self.dense_data.iter_mut())
    }

    /// Remove all components from this column.
    /// Returns `true` when `dense_entities[i] == Entity::from_parts(i, 1)` for every `i`.
    /// Checked in O(1) to enable zero-overhead SIMD linear joins across SoA columns.
    #[inline]
    pub fn is_identity_order(&self) -> bool {
        self.identity_order
    }

    pub fn clear(&mut self) {
        self.sparse.fill(SENTINEL);
        self.dense_entities.clear();
        self.dense_data.clear();
        self.identity_order = true;
    }
}

impl<T: Send + Sync + 'static> ComponentStorage for SparseSet<T> {
    fn remove_entity(&mut self, entity: Entity) {
        let _ = self.remove(entity);
    }

    fn clear(&mut self) {
        SparseSet::clear(self);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

/// Lightweight sparse-set tag/marker storage (zero component data payload).
/// Allows adding/removing tags on entities in `O(1)` without migrating component columns.
#[derive(Debug, Default, Clone)]
pub struct TagSet {
    sparse: Vec<u32>,
    dense_entities: Vec<Entity>,
}

impl TagSet {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.dense_entities.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.dense_entities.is_empty()
    }

    /// Mark `entity` with this tag. Returns `true` if newly added.
    #[inline]
    pub fn insert(&mut self, entity: Entity) -> bool {
        let idx = entity.index() as usize;
        if idx >= self.sparse.len() {
            self.sparse.resize(idx + 1, SENTINEL);
        }
        let dense_idx = self.sparse[idx];
        if dense_idx != SENTINEL {
            let d = dense_idx as usize;
            if self.dense_entities.get(d).copied() == Some(entity) {
                return false;
            }
            if let Some(slot) = self.dense_entities.get_mut(d) {
                *slot = entity;
                return true;
            }
        }
        let new_dense_idx = self.dense_entities.len() as u32;
        self.sparse[idx] = new_dense_idx;
        self.dense_entities.push(entity);
        true
    }

    /// Remove this tag from `entity` in `O(1)`. Returns `true` if it was present.
    #[inline]
    pub fn remove(&mut self, entity: Entity) -> bool {
        let idx = entity.index() as usize;
        let Some(&dense_idx) = self.sparse.get(idx) else {
            return false;
        };
        if dense_idx == SENTINEL {
            return false;
        }
        let d = dense_idx as usize;
        if self.dense_entities.get(d).copied() != Some(entity) {
            return false;
        }
        self.sparse[idx] = SENTINEL;
        self.dense_entities.swap_remove(d);
        if let Some(&moved_entity) = self.dense_entities.get(d)
            && let Some(slot) = self.sparse.get_mut(moved_entity.index() as usize)
        {
            *slot = dense_idx;
        }
        true
    }

    #[inline]
    pub fn contains(&self, entity: Entity) -> bool {
        let Some(&dense_idx) = self.sparse.get(entity.index() as usize) else {
            return false;
        };
        if dense_idx == SENTINEL {
            return false;
        }
        self.dense_entities.get(dense_idx as usize).copied() == Some(entity)
    }

    #[inline]
    pub fn entities(&self) -> &[Entity] {
        &self.dense_entities
    }

    pub fn clear(&mut self) {
        self.sparse.fill(SENTINEL);
        self.dense_entities.clear();
    }
}
