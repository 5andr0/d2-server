//! Bind the saved Health Shrine to this paired game's prepared room, accepted
//! clock, and per-connection room publication. The two owners share one object.

use std::io;

use crate::{room_object::health_shrine::PreparedHealthShrine, seed::Seed};
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, world_objects::UNIT_OBJECT};

use super::{
    PairedCharacterAdmission, PairedEncounter, Peer, RoomIdentity,
    room_egress::{RoomEdge, RoomEgress},
    room_in_view,
};

#[derive(Clone, Copy)]
struct Publication {
    peer: Peer,
    pending_update: bool,
}

pub(super) struct RestoredShrine {
    pub(super) room: RoomIdentity,
    pub(super) object: PreparedHealthShrine,
    known: [Option<Publication>; 2],
}

impl RestoredShrine {
    pub(super) fn observe(
        &mut self,
        seat: usize,
        peer: Peer,
        visible: bool,
        capacity: usize,
        egress: &mut RoomEgress,
    ) {
        let Some(state) = self.object.live() else {
            return;
        };
        let mut published = self.known[seat].take().filter(|known| known.peer == peer);
        if published.is_none()
            && self.object.newly_linked()
            && egress.previously_visible(self.room, visible)
            && capacity > usize::from(!visible)
        {
            // A freshly linked object can be initialized in the old room even
            // when the same client's committed movement will now hide it.
            egress.push_previous_room_update(self.object.assignment().unwrap());
            published = Some(Publication {
                peer,
                pending_update: false,
            });
        }
        if let Some(mut known) = published {
            // Reserve the removal on a departing edge. A remaining viewer can
            // keep its dirty obligation until its FIFO has space.
            if known.pending_update && capacity > usize::from(!visible) {
                egress.push_previous_room_update(self.object.state_message().unwrap());
                known.pending_update = false;
            }
            if visible {
                self.known[seat] = Some(known);
            } else {
                egress.push(
                    Some(RoomEdge::Exit(self.room)),
                    ServerMessage::RemoveUnit(s2c::RemoveUnit {
                        unit_type: UNIT_OBJECT,
                        unit_id: state.guid,
                    }),
                );
            }
        } else if visible && capacity != 0 {
            egress.push(
                Some(RoomEdge::Enter(self.room)),
                self.object.assignment().unwrap(),
            );
            self.known[seat] = Some(Publication {
                peer,
                pending_update: false,
            });
        }
    }

    pub(super) fn retire(&mut self, peer: Peer) {
        for slot in &mut self.known {
            if slot.is_some_and(|known| known.peer == peer) {
                *slot = None;
            }
        }
    }
}

impl PairedCharacterAdmission {
    pub(crate) fn configure_restored_shrine(
        &mut self,
        position: [u16; 2],
        previous_object_guid: u32,
        saved_frame: i32,
        deadline: i32,
    ) -> io::Result<()> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let rooms = self
            .owner_rooms
            .as_ref()
            .ok_or_else(|| invalid("restored shrine requires prepared rooms"))?;
        if self.shared_encounter.is_some()
            || self.room_latch.is_some()
            || self.ground_item.is_some()
            || self
                .slots
                .iter()
                .any(|slot| slot.player.is_some() || !slot.save.is_expansion())
            || rooms.iter().any(|room| {
                room.occupant.is_some()
                    || !room.complete_neighborhood
                    || room.prepared.level_id != 1
                    || room.prepared.act.is_none()
                    || room.generated_floor.is_some()
                    || room.waypoint.is_some()
                    || room.level_link.is_some()
            })
        {
            return Err(invalid(
                "restored shrine requires an unoccupied plain expansion Act I prepared neighborhood",
            ));
        }
        let prepared = &rooms[0].prepared;
        let point = position.map(i64::from);
        let room = prepared
            .topology
            .room_at(point)
            .filter(|_| {
                prepared.is_clear_subtile(position, None) && rooms.iter().all(|r| r.entry != point)
            })
            .ok_or_else(|| {
                invalid("restored shrine requires a clear mapped position away from owner entries")
            })?;
        let seed = Seed::from_words(prepared.act.unwrap().object_seed, 666);
        let object = PreparedHealthShrine::from_archive(
            room.area,
            room.tile.map(|v| i32::from(v) * 5),
            position,
            previous_object_guid,
            seed,
            saved_frame,
            deadline,
        )
        .ok_or_else(|| {
            invalid("restored shrine requires a positive saved frame and a zero or later deadline")
        })?;
        if let Some(limit) = &mut self.room_visibility_limit {
            let remaining = limit
                .checked_sub(2)
                .ok_or_else(|| invalid("insufficient restored shrine reply capacity"))?;
            let act_record = usize::from(
                self.act_timer
                    .as_ref()
                    .is_some_and(super::ActTimerTransition::will_change),
            );
            prepared
                .topology
                .validate_visibility_delta_limit(remaining.saturating_sub(act_record))?;
            *limit = remaining;
        }
        self.shared_encounter = Some(PairedEncounter::RestoredShrine(RestoredShrine {
            room,
            object,
            known: [None; 2],
        }));
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn restored_shrine_state(&self) -> Option<&PreparedHealthShrine> {
        match &self.shared_encounter {
            Some(PairedEncounter::RestoredShrine(shrine)) => Some(&shrine.object),
            _ => None,
        }
    }

    pub(super) fn advance_restored_shrine(&mut self, frame: u32) -> io::Result<()> {
        let Some(PairedEncounter::RestoredShrine(shrine)) = &mut self.shared_encounter else {
            return Ok(());
        };
        let rooms = self.owner_rooms.as_ref().expect("prepared shrine rooms");
        let realized = rooms.iter().zip(&self.slots).any(|(room, slot)| {
            slot.player
                .as_ref()
                .is_some_and(|player| room.owner_ready(player))
                && room.active_room.is_some_and(|center| {
                    room_in_view(&room.prepared.topology, center, shrine.room)
                })
        });
        if shrine
            .object
            .begin_frame(frame as i32, realized)
            .map_err(|error| io::Error::other(format!("restored shrine frame: {error:?}")))?
        {
            for known in shrine.known.iter_mut().flatten() {
                known.pending_update = true;
            }
        }
        Ok(())
    }
}
