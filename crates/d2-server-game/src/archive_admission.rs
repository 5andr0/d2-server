//! State-3 admission for a client in an application-owned generated world.

use crate::{
    admission_readiness::{self, ControlledPlayer, RealizedNeighbor, RoomSnapshot},
    multi_peer::Peer,
    room_population::LoadedAct,
};

use crate::preset_resources::{archive_runtime::ArchiveRoomRuntime, room_graph::RoomId};

/// An installed runtime or an immutable snapshot of its ordered neighbors.
pub(crate) trait InstalledNeighborhoods {
    fn neighbors(&self, room: RoomId) -> Option<(&[RoomId], &[RoomId])>;
}

impl InstalledNeighborhoods for ArchiveRoomRuntime<'_> {
    fn neighbors(&self, room: RoomId) -> Option<(&[RoomId], &[RoomId])> {
        ArchiveRoomRuntime::neighbors(self, room)
    }
}

/// Sample the client's current room after its update. The caller must take
/// the room, activation runtime, and population list from the same live world
/// generation, and keep population rows in sync with removal/reinstallation.
/// The resolver reads the current control link or unit table on demand.
pub(crate) fn owner_ready_for_load_complete<A>(
    peer: Peer,
    expected: ControlledPlayer,
    current_room: Option<RoomId>,
    runtime: &impl InstalledNeighborhoods,
    population: &LoadedAct<A, RoomId>,
    resolve: impl FnOnce() -> Option<ControlledPlayer>,
) -> bool {
    if expected.owner != peer {
        return false;
    }
    let Some((logical, active)) = current_room.and_then(|room| runtime.neighbors(room)) else {
        return false;
    };
    if logical.len() != active.len() {
        return false;
    }
    let Ok(expected_count) = u32::try_from(logical.len()) else {
        return false;
    };

    // Each realized occurrence refers to exactly one active population row.
    // Missing or ambiguous rows cannot establish the population bit.
    let realized: Vec<_> = active
        .iter()
        .map(|&room| {
            let mut rows = population.rooms.iter().filter(|row| row.id == room);
            let initialized =
                matches!((rows.next(), rows.next()), (Some(row), None) if row.initialized);
            RealizedNeighbor { room, initialized }
        })
        .collect();
    admission_readiness::evaluate(
        RoomSnapshot {
            expected_count,
            realized: &realized,
        },
        expected,
        resolve,
    )
    .is_ok()
}
