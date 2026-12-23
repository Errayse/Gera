use std::any::{Any, TypeId};
use std::collections::HashMap;

/// Type-safe storage for singleton global resources inside a `World`.
#[derive(Default)]
pub struct Resources {
    map: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Resources {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a singleton resource `R`. Returns the previous value if any.
    pub fn insert<R: Send + Sync + 'static>(&mut self, resource: R) -> Option<R> {
        self.map
            .insert(TypeId::of::<R>(), Box::new(resource))
            .and_then(|prev| prev.downcast::<R>().ok().map(|b| *b))
    }

    /// Borrow a singleton resource `R`.
    #[inline]
    pub fn get<R: Send + Sync + 'static>(&self) -> Option<&R> {
        self.map
            .get(&TypeId::of::<R>())
            .and_then(|r| r.downcast_ref::<R>())
    }

    /// Mutably borrow a singleton resource `R`.
    #[inline]
    pub fn get_mut<R: Send + Sync + 'static>(&mut self) -> Option<&mut R> {
        self.map
            .get_mut(&TypeId::of::<R>())
            .and_then(|r| r.downcast_mut::<R>())
    }

    /// Remove and return a singleton resource `R`.
    pub fn remove<R: Send + Sync + 'static>(&mut self) -> Option<R> {
        self.map
            .remove(&TypeId::of::<R>())
            .and_then(|prev| prev.downcast::<R>().ok().map(|b| *b))
    }

    /// Check whether resource `R` is registered.
    #[inline]
    pub fn contains<R: Send + Sync + 'static>(&self) -> bool {
        self.map.contains_key(&TypeId::of::<R>())
    }

    /// Number of registered resources.
    #[inline]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }
}
