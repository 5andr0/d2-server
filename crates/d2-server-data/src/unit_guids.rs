//! Each game assigns GUIDs from a separate counter for each unit type.
//! World population, summons, hirelings and item creation share one [`UnitGuids`]
//! so units of the same type receive distinct IDs across acts. Hosts without
//! shared counters keep their own.

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

use crate::seed::streams::UnitType;

/// Shared GUID counters indexed by [`UnitType`].
#[derive(Clone, Debug, Default)]
pub struct UnitGuids(Arc<[AtomicU32; 6]>);

impl UnitGuids {
    /// Counters starting at the game stream's values.
    pub fn starting_at(counters: impl Fn(UnitType) -> u32) -> Self {
        let guids = Self::default();
        for unit_type in [UnitType::Player, UnitType::Monster, UnitType::Object, UnitType::Missile, UnitType::Item, UnitType::Tile] {
            guids.set(unit_type, counters(unit_type));
        }
        guids
    }

    /// Advance this type's counter, restarting at 1 to skip the reserved `u32::MAX`.
    pub fn next(&self, unit_type: UnitType) -> u32 {
        let counter = &self.0[unit_type as usize];
        let mut next = counter.load(Ordering::Relaxed).wrapping_add(1);
        if next == u32::MAX {
            next = 1;
        }
        counter.store(next, Ordering::Relaxed);
        next
    }

    /// The last GUID given out.
    pub fn last(&self, unit_type: UnitType) -> u32 {
        self.0[unit_type as usize].load(Ordering::Relaxed)
    }

    pub fn set(&self, unit_type: UnitType, value: u32) {
        self.0[unit_type as usize].store(value, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn increments_per_type_and_skips_minus_one() {
        let guids = UnitGuids::starting_at(|unit_type| if unit_type == UnitType::Item { u32::MAX - 1 } else { 0 });
        let shared = guids.clone();
        assert_eq!(guids.next(UnitType::Monster), 1);
        assert_eq!(shared.next(UnitType::Monster), 2);
        assert_eq!(shared.next(UnitType::Item), 1, "UnitsIncrementUnitGUIDCounter skips -1");
        assert_eq!(guids.last(UnitType::Item), 1);
        assert_eq!(guids.last(UnitType::Object), 0);
    }
}

/// Assign a process-wide sequence number when a unit enters a room.
/// Sorting units and objects together by descending sequence reproduces
/// the room's newest-first order even when separate systems own them.
pub fn next_room_link() -> u64 {
    static CLOCK: AtomicU64 = AtomicU64::new(0);
    CLOCK.fetch_add(1, Ordering::Relaxed) + 1
}
