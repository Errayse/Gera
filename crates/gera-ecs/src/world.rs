use std::any::TypeId;
use std::collections::{BTreeMap, HashMap};

use crate::entity::{Entity, EntityAllocator};
use crate::resources::Resources;
use crate::sparse_set::{ComponentStorage, SparseSet, TagSet};

/// Self-contained Data-Oriented ECS World holding entities, SoA component columns,
/// lightweight sparse-set tags, and singleton resources.
///
/// Zero external dependencies, `unsafe_code = "forbid"`, O(1) component access,
/// and split-borrow multi-column mutable iteration via `storages_mut_2`.
#[derive(Default)]
pub struct World {
    allocator: EntityAllocator,
    storages: Vec<Box<dyn ComponentStorage>>,
    storage_indices: HashMap<TypeId, usize>,
    tags: BTreeMap<String, TagSet>,
    resources: Resources,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pre-allocate space for `additional` entities.
    pub fn reserve_entities(&mut self, additional: usize) {
        self.allocator.reserve(additional);
    }

    /// Spawn a new empty entity.
    #[inline]
    pub fn spawn(&mut self) -> Entity {
        self.allocator.allocate()
    }

    /// Despawn an entity and remove all of its components and tags.
    /// Returns `true` if the entity was alive.
    pub fn despawn(&mut self, entity: Entity) -> bool {
        if !self.allocator.deallocate(entity) {
            return false;
        }
        for storage in &mut self.storages {
            storage.remove_entity(entity);
        }
        for tag_set in self.tags.values_mut() {
            tag_set.remove(entity);
        }
        true
    }

    /// Check whether `entity` is currently alive.
    #[inline]
    pub fn is_alive(&self, entity: Entity) -> bool {
        self.allocator.is_alive(entity)
    }

    /// Total number of currently alive entities.
    #[inline]
    pub fn entity_count(&self) -> usize {
        self.allocator.len()
    }

    /// Iterate over all currently live entities in ascending slot order.
    pub fn entities(&self) -> impl Iterator<Item = Entity> + '_ {
        self.allocator.iter_alive()
    }

    /// Remove all entities, components, and tags while preserving registered resources.
    pub fn clear_entities(&mut self) {
        self.allocator.clear();
        for storage in &mut self.storages {
            storage.clear();
        }
        for tag_set in self.tags.values_mut() {
            tag_set.clear();
        }
    }

    /// Add a lightweight sparse-set tag to a live `entity` without migrating component columns.
    pub fn add_tag(&mut self, entity: Entity, tag: impl Into<String>) -> bool {
        if !self.allocator.is_alive(entity) {
            return false;
        }
        self.tags.entry(tag.into()).or_default().insert(entity)
    }

    /// Remove a sparse-set tag from `entity`.
    pub fn remove_tag(&mut self, entity: Entity, tag: &str) -> bool {
        self.tags
            .get_mut(tag)
            .is_some_and(|set| set.remove(entity))
    }

    /// Check whether a live `entity` has `tag`.
    #[inline]
    pub fn has_tag(&self, entity: Entity, tag: &str) -> bool {
        if !self.allocator.is_alive(entity) {
            return false;
        }
        self.tags.get(tag).is_some_and(|set| set.contains(entity))
    }

    /// Contiguous slice of all live entities bearing `tag`.
    #[inline]
    pub fn entities_with_tag(&self, tag: &str) -> &[Entity] {
        self.tags.get(tag).map_or(&[], TagSet::entities)
    }

    fn ensure_storage_index<T: Send + Sync + 'static>(&mut self) -> usize {
        let tid = TypeId::of::<T>();
        if let Some(&idx) = self.storage_indices.get(&tid) {
            return idx;
        }
        let idx = self.storages.len();
        self.storages.push(Box::new(SparseSet::<T>::new()));
        self.storage_indices.insert(tid, idx);
        idx
    }

    /// Insert or overwrite component `T` on a live entity.
    /// Returns `None` if the entity is not alive or had no previous value of `T`.
    #[inline]
    pub fn insert<T: Send + Sync + 'static>(&mut self, entity: Entity, component: T) -> Option<T> {
        if !self.allocator.is_alive(entity) {
            return None;
        }
        let idx = self.ensure_storage_index::<T>();
        let storage = self
            .storages
            .get_mut(idx)?
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()?;
        storage.insert(entity, component)
    }

    /// Remove component `T` from `entity`.
    #[inline]
    pub fn remove<T: Send + Sync + 'static>(&mut self, entity: Entity) -> Option<T> {
        let &idx = self.storage_indices.get(&TypeId::of::<T>())?;
        let storage = self
            .storages
            .get_mut(idx)?
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()?;
        storage.remove(entity)
    }

    /// Borrow component `T` for `entity`.
    #[inline]
    pub fn get<T: Send + Sync + 'static>(&self, entity: Entity) -> Option<&T> {
        if !self.allocator.is_alive(entity) {
            return None;
        }
        self.storage::<T>()?.get(entity)
    }

    /// Mutably borrow component `T` for `entity`.
    #[inline]
    pub fn get_mut<T: Send + Sync + 'static>(&mut self, entity: Entity) -> Option<&mut T> {
        if !self.allocator.is_alive(entity) {
            return None;
        }
        self.storage_mut::<T>()?.get_mut(entity)
    }

    /// Borrow the contiguous SoA `SparseSet<T>` column if registered.
    #[inline]
    pub fn storage<T: Send + Sync + 'static>(&self) -> Option<&SparseSet<T>> {
        let &idx = self.storage_indices.get(&TypeId::of::<T>())?;
        self.storages
            .get(idx)?
            .as_any()
            .downcast_ref::<SparseSet<T>>()
    }

    /// Mutably borrow the contiguous SoA `SparseSet<T>` column if registered.
    #[inline]
    pub fn storage_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut SparseSet<T>> {
        let &idx = self.storage_indices.get(&TypeId::of::<T>())?;
        self.storages
            .get_mut(idx)?
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()
    }

    /// Simultaneously and safely borrow two distinct component columns mutably in `O(1)`
    /// with zero heap allocations (via `slice::split_at_mut`).
    ///
    /// Returns `None` if `A` and `B` are the same type or either column has not been registered.
    #[inline]
    pub fn storages_mut_2<A, B>(&mut self) -> Option<(&mut SparseSet<A>, &mut SparseSet<B>)>
    where
        A: Send + Sync + 'static,
        B: Send + Sync + 'static,
    {
        let idx_a = *self.storage_indices.get(&TypeId::of::<A>())?;
        let idx_b = *self.storage_indices.get(&TypeId::of::<B>())?;
        if idx_a == idx_b {
            return None;
        }

        if idx_a < idx_b {
            let (left, right) = self.storages.split_at_mut(idx_b);
            let sa = left
                .get_mut(idx_a)?
                .as_any_mut()
                .downcast_mut::<SparseSet<A>>()?;
            let sb = right
                .first_mut()?
                .as_any_mut()
                .downcast_mut::<SparseSet<B>>()?;
            Some((sa, sb))
        } else {
            let (left, right) = self.storages.split_at_mut(idx_a);
            let sb = left
                .get_mut(idx_b)?
                .as_any_mut()
                .downcast_mut::<SparseSet<B>>()?;
            let sa = right
                .first_mut()?
                .as_any_mut()
                .downcast_mut::<SparseSet<A>>()?;
            Some((sa, sb))
        }
    }

    /// Iterate mutably over all entities possessing both `A` and `B`.
    /// Uses a direct linear SIMD-friendly slice pass when both columns share identical entity order.
    #[inline]
    pub fn for_each_mut_2<A, B, F>(&mut self, mut f: F)
    where
        A: Send + Sync + 'static,
        B: Send + Sync + 'static,
        F: FnMut(Entity, &mut A, &mut B),
    {
        let Some((sa, sb)) = self.storages_mut_2::<A, B>() else {
            return;
        };
        if sa.len() == sb.len() && sa.is_identity_order() && sb.is_identity_order() {
            let (entities, a_slice) = sa.split_mut();
            let b_slice = sb.as_mut_slice();
            for ((&entity, a), b) in entities.iter().zip(a_slice.iter_mut()).zip(b_slice.iter_mut()) {
                f(entity, a, b);
            }
            return;
        }
        if sa.len() <= sb.len() {
            for (entity, a) in sa.iter_mut() {
                if let Some(b) = sb.get_mut(entity) {
                    f(entity, a, b);
                }
            }
        } else {
            for (entity, b) in sb.iter_mut() {
                if let Some(a) = sa.get_mut(entity) {
                    f(entity, a, b);
                }
            }
        }
    }

    /// Iterate mutably over `A` and immutably over `B` for all entities possessing both.
    /// Fast-paths into a contiguous slice zip when entity order matches (enabling LLVM SIMD).
    #[inline]
    pub fn for_each_mut_2_ref<A, B, F>(&mut self, mut f: F)
    where
        A: Send + Sync + 'static,
        B: Send + Sync + 'static,
        F: FnMut(&mut A, &B),
    {
        let Some((sa, sb)) = self.storages_mut_2::<A, B>() else {
            return;
        };
        if sa.len() == sb.len() && sa.is_identity_order() && sb.is_identity_order() {
            for (a, b) in sa.as_mut_slice().iter_mut().zip(sb.as_slice().iter()) {
                f(a, b);
            }
            return;
        }
        if sa.len() <= sb.len() {
            for (entity, a) in sa.iter_mut() {
                if let Some(b) = sb.get(entity) {
                    f(a, b);
                }
            }
        } else {
            for (entity, b) in sb.iter() {
                if let Some(a) = sa.get_mut(entity) {
                    f(a, b);
                }
            }
        }
    }

    /// Access the underlying `Resources` container.
    #[inline]
    pub fn resources(&self) -> &Resources {
        &self.resources
    }

    /// Mutably access the underlying `Resources` container.
    #[inline]
    pub fn resources_mut(&mut self) -> &mut Resources {
        &mut self.resources
    }

    /// Insert or replace a singleton resource `R`.
    pub fn insert_resource<R: Send + Sync + 'static>(&mut self, resource: R) -> Option<R> {
        self.resources.insert(resource)
    }

    /// Borrow a singleton resource `R`.
    #[inline]
    pub fn get_resource<R: Send + Sync + 'static>(&self) -> Option<&R> {
        self.resources.get::<R>()
    }

    /// Mutably borrow a singleton resource `R`.
    #[inline]
    pub fn get_resource_mut<R: Send + Sync + 'static>(&mut self) -> Option<&mut R> {
        self.resources.get_mut::<R>()
    }

    /// Remove and return a singleton resource `R`.
    pub fn remove_resource<R: Send + Sync + 'static>(&mut self) -> Option<R> {
        self.resources.remove::<R>()
    }

    /// Number of registered component columns.
    pub fn column_count(&self) -> usize {
        self.storages.len()
    }
}
