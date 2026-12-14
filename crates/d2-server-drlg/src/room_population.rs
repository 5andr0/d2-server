//! Room population for a finite set of loaded acts in server traversal order.

/// Caller-owned act state. Rooms are stored in active-list order, starting at its head.
pub struct LoadedAct<A, R> {
    pub id: A,
    pub dirty: bool,
    pub rooms: Vec<ActiveRoom<R>>,
}

/// The two independent room flags used by the population pass.
pub struct ActiveRoom<R> {
    pub id: R,
    pub initialized: bool,
    pub inactive_restore_processed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopulationStep {
    TryWandering,
    SpawnPreparedEntrants,
    RestoreInactive,
    PopulateObjects,
    SpawnActors,
}

/// Process each dirty act in slice order and clear its latch after its last room.
///
/// The caller supplies only loaded acts and handles each effect before returning
/// from the callback. Room flags are committed after the callbacks for that room.
/// The borrowed lists have fixed membership and order for this pass. Live list
/// changes and reentry on the same state are outside this interface.
pub fn populate_dirty_acts<A, R>(
    acts: &mut [LoadedAct<A, R>],
    mut apply: impl FnMut(&A, &ActiveRoom<R>, PopulationStep),
) {
    for act in acts {
        if !act.dirty {
            continue;
        }

        for room in &mut act.rooms {
            apply(&act.id, room, PopulationStep::TryWandering);
            if !room.initialized {
                apply(&act.id, room, PopulationStep::SpawnPreparedEntrants);
                apply(&act.id, room, PopulationStep::RestoreInactive);
                apply(&act.id, room, PopulationStep::PopulateObjects);
                apply(&act.id, room, PopulationStep::SpawnActors);
                room.initialized = true;
                room.inactive_restore_processed = true;
            } else if !room.inactive_restore_processed {
                apply(&act.id, room, PopulationStep::RestoreInactive);
                room.inactive_restore_processed = true;
            }
        }
        act.dirty = false;
    }
}
