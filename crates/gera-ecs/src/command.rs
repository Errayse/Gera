use crate::entity::Entity;
use crate::world::World;

type DeferredOp = Box<dyn FnOnce(&mut World) + Send>;

/// Deferred deterministic command buffer for structural ECS mutations
/// (`spawn`, `despawn`, `insert`, `remove`, `add_tag`, `remove_tag`).
///
/// Commands are queued during system iteration and applied in strict FIFO order
/// via `CommandBuffer::apply`. Operations targeting dead entities are safely ignored.
#[derive(Default)]
pub struct CommandBuffer {
    ops: Vec<DeferredOp>,
}

impl CommandBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Queue spawning a new entity and initializing it via `init(world, entity)`.
    pub fn spawn_with<F>(&mut self, init: F)
    where
        F: FnOnce(&mut World, Entity) + Send + 'static,
    {
        self.ops.push(Box::new(move |world| {
            let e = world.spawn();
            init(world, e);
        }));
    }

    /// Queue despawning `entity`.
    pub fn despawn(&mut self, entity: Entity) {
        self.ops.push(Box::new(move |world| {
            world.despawn(entity);
        }));
    }

    /// Queue inserting component `T` onto `entity`.
    pub fn insert<T: Send + Sync + 'static>(&mut self, entity: Entity, component: T) {
        self.ops.push(Box::new(move |world| {
            world.insert(entity, component);
        }));
    }

    /// Queue removing component `T` from `entity`.
    pub fn remove<T: Send + Sync + 'static>(&mut self, entity: Entity) {
        self.ops.push(Box::new(move |world| {
            world.remove::<T>(entity);
        }));
    }

    /// Queue adding a sparse-set tag onto `entity`.
    pub fn add_tag(&mut self, entity: Entity, tag: impl Into<String>) {
        let tag = tag.into();
        self.ops.push(Box::new(move |world| {
            world.add_tag(entity, tag);
        }));
    }

    /// Queue removing a sparse-set tag from `entity`.
    pub fn remove_tag(&mut self, entity: Entity, tag: impl Into<String>) {
        let tag = tag.into();
        self.ops.push(Box::new(move |world| {
            world.remove_tag(entity, &tag);
        }));
    }

    /// Apply all queued commands to `world` in deterministic FIFO order and clear the buffer.
    pub fn apply(&mut self, world: &mut World) {
        for op in self.ops.drain(..) {
            op(world);
        }
    }

    /// Discard all queued commands without applying them.
    pub fn clear(&mut self) {
        self.ops.clear();
    }
}
