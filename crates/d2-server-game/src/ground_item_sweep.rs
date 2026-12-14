//! Retire ground items during accepted frames. Room keys identify realized instances for the
//! lifetime of a world generation. Dropping the world releases any undelivered records.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
};

use d2_gs::{d2gs_messages::{ServerMessage, s2c}, monsters::{ServerUnitId, UnitRef}};

use crate::{
    accepted_frame::FrameEffect,
    multi_peer::{Peer, PeerReply},
    room_population::LoadedAct,
    room_visibility::{Neighborhood, Observer, RoomView, VisibilityEffect, update_live_visibility},
};

const ITEM: u8 = 4;

/// One resident in room-list order. Only type 4 uses the signed action stamp.
#[derive(Debug, Eq, PartialEq)]
pub struct StampedUnit<A = ()> {
    pub unit: UnitRef,
    pub stamp: i32,
    pub data: A,
}

/// An owned inactive item record. Its payload can outlive its realized room.
#[derive(Debug, Eq, PartialEq)]
pub struct StoredItem<I = ()> {
    pub stamp: i32,
    pub data: I,
}

/// Supply the previous realized center and its neighbors once each in adjacency order. A
/// missing controlled player or old room has no view.
pub struct OwnerView<'a, R> {
    pub peer: Peer,
    pub client_state: u8,
    pub controlled: UnitRef,
    pub old_center: R,
    pub old_adjacent: &'a [R],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SweepSetupError {
    DuplicateRoom,
    DuplicateUnit,
}

#[derive(Debug)]
struct RoomRecords<A> {
    units: Vec<StampedUnit<A>>,
    deletes: Vec<UnitRef>,
}

#[derive(Debug)]
pub struct OwnerGroundItems<R, A = (), I = ()> {
    owner: Peer,
    rooms: HashMap<R, RoomRecords<A>>,
    inactive: [Vec<Vec<StoredItem<I>>>; 5],
    pending_from: Option<i32>,
    observed: bool,
}

impl<R: Copy + Eq + Hash, A, I> OwnerGroundItems<R, A, I> {
    /// The caller transfers the live room residents and inactive lists in
    /// head-first order. Active traversal gets its room order from LoadedAct.
    pub fn new(
        owner: Peer,
        rooms: Vec<(R, Vec<StampedUnit<A>>)>,
        inactive: [Vec<Vec<StoredItem<I>>>; 5],
    ) -> Result<Self, SweepSetupError> {
        let mut records = HashMap::with_capacity(rooms.len());
        let mut identities = HashSet::new();
        for (room, units) in rooms {
            if units.iter().any(|entry| !identities.insert(entry.unit)) {
                return Err(SweepSetupError::DuplicateUnit);
            }
            let contents = RoomRecords {
                units,
                deletes: Vec::new(),
            };
            if records.insert(room, contents).is_some() {
                return Err(SweepSetupError::DuplicateRoom);
            }
        }
        Ok(Self {
            owner,
            rooms: records,
            inactive,
            pending_from: None,
            observed: false,
        })
    }

    pub fn residents(&self, room: R) -> &[StampedUnit<A>] {
        self.rooms.get(&room).map_or(&[], |room| &room.units)
    }

    /// The zero-based act slot must be in `0..5`.
    pub fn inactive(&self, act: usize) -> &[Vec<StoredItem<I>>] {
        &self.inactive[act]
    }

    /// Link a dropped unit at the head of its room list, as the room unit
    /// list insertion does. The room joins the generation on first use.
    pub fn drop_ground_item(&mut self, room: R, unit: StampedUnit<A>) -> Result<(), SweepSetupError> {
        if self
            .rooms
            .values()
            .any(|records| records.units.iter().any(|entry| entry.unit == unit.unit))
        {
            return Err(SweepSetupError::DuplicateUnit);
        }
        let records = self.rooms.entry(room).or_insert_with(|| RoomRecords {
            units: Vec::new(),
            deletes: Vec::new(),
        });
        records.units.insert(0, unit);
        Ok(())
    }

    /// Transfer the live record as part of an already authorized pickup.
    /// Pickup validation, inventory effects and pickup output belong to ingress.
    pub fn take_ground_item(&mut self, room: R, id: ServerUnitId) -> Option<StampedUnit<A>> {
        let units = &mut self.rooms.get_mut(&room)?.units;
        let item = UnitRef {
            unit_type: ITEM,
            id,
        };
        let index = units.iter().position(|entry| entry.unit == item)?;
        Some(units.remove(index))
    }

    /// Forward effects in driver order with each loaded act's slot and realized rooms. Emit the
    /// original owner's previous-room removals before normal client updates.
    pub fn apply(
        &mut self,
        frame: i32,
        effect: FrameEffect,
        loaded: &[LoadedAct<usize, R>],
        view: Option<OwnerView<'_, R>>,
        emit: impl FnMut(PeerReply),
    ) {
        match effect {
            FrameEffect::SweepGroundItems if frame % 1500 == 0 && self.pending_from.is_none() => {
                self.sweep(frame, loaded);
            }
            FrameEffect::UpdateClients
                if !self.observed && self.pending_from.is_some_and(|label| label != frame) =>
            {
                self.observed = true;
                if let Some(view) = view {
                    self.emit_deletes(view, emit);
                }
            }
            FrameEffect::FreePendingRoomDeletes
                if self.pending_from.is_some_and(|label| label != frame) =>
            {
                for room in self.rooms.values_mut() {
                    room.deletes.clear();
                }
                self.pending_from = None;
                self.observed = false;
            }
            _ => {}
        }
    }

    fn sweep(&mut self, frame: i32, loaded: &[LoadedAct<usize, R>]) {
        let mut has_deletes = false;
        for (slot, inactive) in self.inactive.iter_mut().enumerate() {
            if let Some(act) = loaded.iter().find(|act| act.id == slot) {
                for active in &act.rooms {
                    let Some(room) = self.rooms.get_mut(&active.id) else {
                        continue;
                    };
                    room.units.retain(|entry| {
                        if entry.unit.unit_type == ITEM && entry.stamp != 0 && entry.stamp <= frame
                        {
                            // Copy type/GUID before retain unlinks and drops the resident.
                            room.deletes.push(entry.unit);
                            return false;
                        }
                        true
                    });
                    // Prepend each deletion while scanning head first.
                    room.deletes.reverse();
                    has_deletes |= !room.deletes.is_empty();
                }
            }
            for items in inactive {
                items.retain(|item| item.stamp == 0 || item.stamp >= frame);
            }
        }
        if has_deletes {
            self.pending_from = Some(frame);
        }
    }

    fn emit_deletes(&self, view: OwnerView<'_, R>, mut emit: impl FnMut(PeerReply)) {
        if view.peer != self.owner || !(3..=5).contains(&view.client_state) {
            return;
        }
        let adjacent: Vec<_> = view
            .old_adjacent
            .iter()
            .map(|&room| RoomView {
                room,
                deletes: self
                    .rooms
                    .get(&room)
                    .map_or(&[][..], |records| records.deletes.as_slice()),
                dirty: &[],
                residents: &[],
            })
            .collect();
        let old = Neighborhood {
            center: view.old_center,
            adjacent: &adjacent,
        };
        let observer = Observer {
            peer: view.peer,
            controlled: view.controlled,
            controlled_id: view.controlled,
            act_has_first_level: false,
        };
        update_live_visibility(observer, old, old, |peer, effect| {
            if let VisibilityEffect::PreviousDelete(_, unit) = effect {
                emit(PeerReply {
                    to: peer.connection,
                    message: ServerMessage::RemoveUnit(s2c::RemoveUnit {
                        unit_type: unit.unit_type,
                        unit_id: unit.id.0,
                    }),
                });
            }
        });
    }
}
