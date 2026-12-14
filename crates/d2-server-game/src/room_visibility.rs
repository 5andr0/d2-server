//! Recipient-local visibility during a live update of an already placed player.
//! The caller owns world state and packet dispatch. Room keys identify realized
//! room instances, including across levels, independently of their map coordinates.

use crate::multi_peer::Peer;
use d2_gs::monsters::UnitRef;

/// One room's delete list, unit update list and resident list, each in head-first order.
/// Live unit handles identify instances. Delete records retain only type and GUID.
#[derive(Clone, Copy, Debug)]
pub struct RoomView<'a, R, U> {
    pub room: R,
    pub deletes: &'a [UnitRef],
    pub dirty: &'a [U],
    pub residents: &'a [U],
}

/// An existing center and its complete realized adjacency list in server order.
#[derive(Clone, Copy, Debug)]
pub struct Neighborhood<'a, R, U> {
    pub center: R,
    pub adjacent: &'a [RoomView<'a, R, U>],
}

#[derive(Clone, Copy, Debug)]
pub struct Observer<U> {
    pub peer: Peer,
    /// Live handle and delete-record identity of the same controlled unit.
    pub controlled: U,
    pub controlled_id: UnitRef,
    /// The client's act has a first level, enabling adjacent dirty-unit dispatch.
    pub act_has_first_level: bool,
}

/// Synchronous calls for one recipient. Dispatch and initialization can each
/// produce zero or more packets according to the unit and recipient state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VisibilityEffect<R, U> {
    PreviousDelete(R, UnitRef),
    DispatchDirty(R, U),
    /// Boundary for changed stats, inventory, the room ticker and area-change
    /// hooks. The caller also owns room-data swaps before the membership diff.
    AfterPreviousUpdates,
    Reveal(R),
    /// Add membership; room-count-dependent monster rescheduling belongs here.
    AddClient(R),
    InitResident(R, U),
    RemoveResident(R, U),
    /// Remove membership; last-client monster timer handling belongs here.
    RemoveClient(R),
    Hide(R),
    /// Refresh the controlled player's position after hiding its former center.
    UpdateControlledPosition(R),
    SetClientRoom(R),
}

/// Compute visibility during a client update and room change. Both centers must already be
/// realized. Joining, relocation and warping have separate entry paths.
///
/// The caller supplies stable snapshots of the lists at their respective passes.
/// Reachability, unit handler internals, level portal flags and the frame tail
/// belong to the caller. A shared room still participates in the old-room passes.
pub fn update_live_visibility<R: Copy + Eq, U: Copy + Eq>(
    observer: Observer<U>,
    old: Neighborhood<'_, R, U>,
    new: Neighborhood<'_, R, U>,
    mut apply: impl FnMut(Peer, VisibilityEffect<R, U>),
) {
    use VisibilityEffect::*;

    let mut emit = |effect| apply(observer.peer, effect);
    for view in old.adjacent {
        for &deleted in view.deletes {
            if deleted != observer.controlled_id {
                emit(PreviousDelete(view.room, deleted));
            }
        }
    }

    if observer.act_has_first_level {
        for view in old.adjacent {
            for &unit in view.dirty {
                emit(DispatchDirty(view.room, unit));
            }
        }
    }
    emit(AfterPreviousUpdates);

    if old.center == new.center {
        return;
    }

    // Each occurrence is tested against the opposite list. Repeated entries
    // on just one side retain their original callback positions.
    for view in new.adjacent {
        if old.adjacent.iter().any(|old| old.room == view.room) {
            continue;
        }
        emit(Reveal(view.room));
        emit(AddClient(view.room));
        for &unit in view.residents {
            if unit != observer.controlled {
                emit(InitResident(view.room, unit));
            }
        }
    }

    for view in old.adjacent {
        if new.adjacent.iter().any(|new| new.room == view.room) {
            continue;
        }
        for &unit in view.residents {
            emit(RemoveResident(view.room, unit));
        }
        emit(RemoveClient(view.room));
        emit(Hide(view.room));
        if view.room == old.center {
            emit(UpdateControlledPosition(view.room));
        }
    }
    emit(SetClientRoom(new.center));
}
