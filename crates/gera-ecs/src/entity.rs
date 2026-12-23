use std::fmt;

/// Compact 64-bit generational entity handle (`index: u32` + `generation: u32`).
///
/// The generation counter increments every time a slot is recycled, preventing
/// stale handles (ABA bugs) from ever accessing a newly spawned entity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Entity {
    index: u32,
    generation: u32,
}

impl Entity {
    /// Construct an `Entity` from raw parts.
    #[inline]
    pub const fn from_parts(index: u32, generation: u32) -> Self {
        Self { index, generation }
    }

    /// Zero-based dense slot index in the entity allocator.
    #[inline]
    pub const fn index(self) -> u32 {
        self.index
    }

    /// Generation counter for ABA protection.
    #[inline]
    pub const fn generation(self) -> u32 {
        self.generation
    }

    /// Pack into a stable 64-bit integer (`generation << 32 | index`).
    #[inline]
    pub const fn to_bits(self) -> u64 {
        ((self.generation as u64) << 32) | (self.index as u64)
    }

    /// Unpack from a 64-bit integer produced by `to_bits`.
    #[inline]
    pub const fn from_bits(bits: u64) -> Self {
        Self {
            index: bits as u32,
            generation: (bits >> 32) as u32,
        }
    }
}

impl fmt::Debug for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Entity({}v{})", self.index, self.generation)
    }
}

impl fmt::Display for Entity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}v{}", self.index, self.generation)
    }
}

#[derive(Debug, Clone, Copy)]
struct SlotMeta {
    generation: u32,
    alive: bool,
}

/// O(1) generational entity allocator with free-list recycling.
#[derive(Debug, Default, Clone)]
pub struct EntityAllocator {
    slots: Vec<SlotMeta>,
    free_list: Vec<u32>,
    alive_count: usize,
}

impl EntityAllocator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pre-allocate capacity for `additional` entities.
    pub fn reserve(&mut self, additional: usize) {
        self.slots.reserve(additional);
    }

    /// Allocate a fresh generational `Entity`.
    #[inline]
    pub fn allocate(&mut self) -> Entity {
        self.alive_count += 1;
        if let Some(index) = self.free_list.pop()
            && let Some(slot) = self.slots.get_mut(index as usize)
        {
            slot.alive = true;
            return Entity::from_parts(index, slot.generation);
        }

        let index = self.slots.len() as u32;
        self.slots.push(SlotMeta {
            generation: 1,
            alive: true,
        });
        Entity::from_parts(index, 1)
    }

    /// Deallocate an entity if it is currently alive and matches the generation.
    /// Returns `true` if the entity was alive and has been despawned.
    #[inline]
    pub fn deallocate(&mut self, entity: Entity) -> bool {
        let Some(slot) = self.slots.get_mut(entity.index as usize) else {
            return false;
        };
        if !slot.alive || slot.generation != entity.generation {
            return false;
        }
        slot.alive = false;
        slot.generation = slot.generation.wrapping_add(1);
        if slot.generation == 0 {
            slot.generation = 1;
        }
        self.free_list.push(entity.index);
        self.alive_count -= 1;
        true
    }

    /// Check whether an `Entity` handle currently refers to a live entity.
    #[inline]
    pub fn is_alive(&self, entity: Entity) -> bool {
        self.slots
            .get(entity.index as usize)
            .is_some_and(|slot| slot.alive && slot.generation == entity.generation)
    }

    /// Number of currently live entities.
    #[inline]
    pub fn len(&self) -> usize {
        self.alive_count
    }

    /// Returns `true` if no entities are currently alive.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.alive_count == 0
    }

    /// Clear all entities and reset the allocator.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.free_list.clear();
        self.alive_count = 0;
    }

    /// Iterate over all currently live entities in ascending slot order.
    pub fn iter_alive(&self) -> impl Iterator<Item = Entity> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                slot.alive
                    .then_some(Entity::from_parts(idx as u32, slot.generation))
            })
    }
}

/// Alias for 64-bit generational entity handle (`index: u32` + `generation: u32`).
pub type EntityId = Entity;
