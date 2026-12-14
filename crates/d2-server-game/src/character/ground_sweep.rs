//! Drive the scalar owner's ground items from accepted frames. The shared room lists track action
//! stamps, sweep every 1500 frames and deliver deletions to the previous room's viewers.

use crate::{
    accepted_frame::FrameEffect,
    ground_item_sweep::{OwnerGroundItems, OwnerView, StampedUnit},
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    room_population::{ActiveRoom, LoadedAct},
};
use d2_gs::{d2gs_messages::ServerMessage, monsters::{ServerUnitId, UnitRef}};

use crate::tile_collision::RoomIdentity;

const ITEM: u8 = 4;
const PLAYER: u8 = 0;
// The scalar world has one connection; the adapter addresses it alone.
const OWNER: Peer = Peer {
    identity: PeerIdentity(0),
    connection: ConnectionId(0),
};
// The owner world loads one act. Its inactive item lists stay empty.
const ACT_SLOT: usize = 0;
// State 4 marks a loaded, in-game client.
const IN_GAME: u8 = 4;

/// One admission's ground items. Dropping it releases undelivered deletes.
pub(super) struct ScalarGroundSweep {
    items: OwnerGroundItems<RoomIdentity>,
    // The last label this world ran. A non-consecutive label has no previous view.
    last_frame: Option<i32>,
}

impl Default for ScalarGroundSweep {
    fn default() -> Self {
        Self {
            items: OwnerGroundItems::new(OWNER, Vec::new(), Default::default())
                .expect("an empty world has no duplicates"),
            last_frame: None,
        }
    }
}

impl ScalarGroundSweep {
    /// Link a dropped item at the head of its room list with its action stamp.
    /// A deadline the signed frame stamp cannot hold is never swept.
    pub(super) fn drop_item(&mut self, room: RoomIdentity, item_id: u32, deadline: Option<u64>) {
        let stamp = deadline.and_then(|deadline| i32::try_from(deadline).ok());
        let linked = self.items.drop_ground_item(
            room,
            StampedUnit {
                unit: item(item_id),
                stamp: stamp.unwrap_or(0),
                data: (),
            },
        );
        debug_assert!(linked.is_ok(), "the authored item is linked once");
    }

    pub(super) fn pick_up(&mut self, room: RoomIdentity, item_id: u32) {
        self.items.take_ground_item(room, ServerUnitId(item_id));
    }

    pub(super) fn holds(&self, room: RoomIdentity, item_id: u32) -> bool {
        self.items
            .residents(room)
            .iter()
            .any(|entry| entry.unit == item(item_id))
    }

    /// Deliver pending deletions to the previous frame's room before clearing them and moving.
    pub(super) fn observe(
        &mut self,
        frame: u64,
        owner_id: u32,
        old_center: RoomIdentity,
        old_adjacent: &[RoomIdentity],
    ) -> Vec<ServerMessage> {
        let Ok(frame) = i32::try_from(frame) else {
            return Vec::new();
        };
        let consecutive = self.last_frame.is_some_and(|last| last.checked_add(1) == Some(frame));
        let view = consecutive.then_some(OwnerView {
            peer: OWNER,
            client_state: IN_GAME,
            controlled: UnitRef {
                unit_type: PLAYER,
                id: ServerUnitId(owner_id),
            },
            old_center,
            old_adjacent,
        });
        let mut removals = Vec::new();
        self.items
            .apply(frame, FrameEffect::UpdateClients, &[], view, |reply| {
                removals.push(reply.message)
            });
        self.items
            .apply(frame, FrameEffect::FreePendingRoomDeletes, &[], None, |_| {});
        removals
    }

    /// Sweep the owner's active rooms at frame end.
    pub(super) fn sweep(&mut self, frame: u64, active: impl IntoIterator<Item = RoomIdentity>) {
        let Ok(frame) = i32::try_from(frame) else {
            self.last_frame = None;
            return;
        };
        let loaded = [LoadedAct {
            id: ACT_SLOT,
            dirty: false,
            rooms: active
                .into_iter()
                .map(|id| ActiveRoom {
                    id,
                    initialized: true,
                    inactive_restore_processed: true,
                })
                .collect(),
        }];
        self.items
            .apply(frame, FrameEffect::SweepGroundItems, &loaded, None, |_| {});
        self.last_frame = Some(frame);
    }
}

fn item(item_id: u32) -> UnitRef {
    UnitRef {
        unit_type: ITEM,
        id: ServerUnitId(item_id),
    }
}
