//! Room and player checks for a client waiting in admission state 3.

use std::num::NonZeroU32;

use crate::multi_peer::Peer;

/// One entry in the current room's realized near-room list, in source order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RealizedNeighbor<R> {
    pub room: R,
    /// Whether bit 0 of the realized room's flags is set.
    pub initialized: bool,
}

/// Taken from the client's current room after its single-client update.
#[derive(Debug)]
pub struct RoomSnapshot<'a, R> {
    /// Logical near-room count, including unrealized neighbors.
    pub expected_count: u32,
    pub realized: &'a [RealizedNeighbor<R>],
}

/// The assigned player unit and the exact peer connection that owns it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlledPlayer {
    pub owner: Peer,
    pub unit_id: NonZeroU32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Waiting {
    CountMismatch {
        expected: u32,
        realized: usize,
    },
    /// Index of the first unset population flag in the supplied list.
    UninitializedNeighbor {
        index: usize,
    },
    ControlledPlayerUnresolved,
}

/// Evaluate the room and then query the current controlled-player binding once.
/// A successful result allows the existing dispatch to queue LoadComplete.
pub fn evaluate<R>(
    room: RoomSnapshot<'_, R>,
    expected: ControlledPlayer,
    resolve: impl FnOnce() -> Option<ControlledPlayer>,
) -> Result<(), Waiting> {
    let realized = room.realized.len();
    if u32::try_from(realized) != Ok(room.expected_count) {
        return Err(Waiting::CountMismatch {
            expected: room.expected_count,
            realized,
        });
    }
    if let Some(index) = room
        .realized
        .iter()
        .position(|neighbor| !neighbor.initialized)
    {
        return Err(Waiting::UninitializedNeighbor { index });
    }
    if resolve() != Some(expected) {
        return Err(Waiting::ControlledPlayerUnresolved);
    }
    Ok(())
}
