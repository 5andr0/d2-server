use std::{io, num::NonZeroU32};

use crate::unit_timers::{TimerFamily, UnitTimer, mixed::UnitTimerQueue};
use d2_gs::{skill_casts::CastPacket, world_objects::UNIT_OBJECT};

use super::{
    ClientMessage, DataSource, PairedCharacterAdmission, PairedEncounter, Peer, PeerInput,
    PreparedRoom, RoomIdentity, ServerMessage, character_slot_index,
    room_egress::{RoomEdge, RoomEgress},
    s2c,
    shared_frame::SharedFrame,
};
use crate::preset_resources::table_records;

const CLASS: u16 = 449;
const OBJECT_MASK: u16 = 0x0400;
const OBJECTS: &str = r"data\global\excel\objects.bin";

struct DoorRow {
    frames: u32,
    targetable: bool,
    has_opened_mode: bool,
    opened_has_collision: bool,
}

impl DoorRow {
    fn read(archives: &mut DataSource) -> io::Result<Self> {
        let member = archives
            .read_gameplay(OBJECTS)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, OBJECTS))?;
        let (_, rows) = table_records(&member.bytes, OBJECTS, 0x1c0)?;
        let row = rows
            .as_chunks::<0x1c0>()
            .0
            .get(usize::from(CLASS))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "missing objects.bin row 449")
            })?;
        let dword = |offset: usize| u32::from_le_bytes(row[offset..offset + 4].try_into().unwrap());
        if row[0x1b3] != 61
            || [dword(0xd0), dword(0xd4)] != [1, 7]
            || row[0x120] == 0
            || row[0x13f] == 0
            || row[0x140] == 0
            || [0x13a, 0x13b, 0x13d, 0x167, 0x1b1, 0x1b6]
                .iter()
                .any(|&i| row[i] != 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported timed door row 449",
            ));
        }
        Ok(Self {
            // Loading shifts the disk word left eight bits. The logical shift back discards its
            // high byte.
            frames: dword(0xdc).wrapping_shl(8) >> 8,
            targetable: row[0xc4] != 0,
            has_opened_mode: row[0x141] != 0,
            opened_has_collision: row[0x122] != 0,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Mode {
    Neutral,
    Operating,
    Opened,
}

#[derive(Clone, Copy)]
struct Publication {
    peer: Peer,
    dirty: bool,
}

pub(super) struct TimedDoor {
    room: RoomIdentity,
    center: [u16; 2],
    id: NonZeroU32,
    row: DoorRow,
    mode: Mode,
    blocks: bool,
    last_tick: u32,
    timers: UnitTimerQueue<NonZeroU32, ()>,
    clock: SharedFrame,
    known: [Option<Publication>; 2],
}

impl TimedDoor {
    pub(super) fn room(&self) -> RoomIdentity {
        self.room
    }

    #[cfg(test)]
    pub(super) fn restore_collision_for_test(&mut self) {
        self.blocks = true;
    }

    /// Dynamic contribution only. The underlying DT1 collision bytes remain shared.
    pub(super) fn collision_mask_at(&self, [x, y]: [u16; 2]) -> u16 {
        if self.blocks && x == self.center[0] && y.abs_diff(self.center[1]) <= 3 {
            OBJECT_MASK
        } else {
            0
        }
    }

    fn direct_contact(&self, prepared: &PreparedRoom, [x, y]: [u16; 2]) -> bool {
        let [cx, cy] = self.center;
        if u32::from(x.abs_diff(cx)) + u32::from(y.abs_diff(cy).saturating_sub(3)) > 1 {
            return false;
        }
        // Qualify only clear, direct approaches. This short bounding rectangle
        // covers the trace between owner and center. The door contributes 0400,
        // outside the interaction trace's 0804. The prepared tile masks are bytes.
        (x.min(cx)..=x.max(cx)).all(|px| {
            (y.min(cy)..=y.max(cy)).all(|py| {
                prepared
                    .collision
                    .mask_at_world_subtile([px.into(), py.into()])
                    .is_some_and(|mask| u16::from(mask) & 0x0804 == 0)
            })
        })
    }

    fn operate(&mut self, frame: u32, tick: u32) -> io::Result<()> {
        if tick < self.last_tick.wrapping_add(500) {
            return Ok(());
        }
        match self.mode {
            Mode::Neutral => {
                let requested = frame.wrapping_add(1).wrapping_add(self.row.frames);
                self.timers
                    .schedule(
                        frame as i32,
                        requested as i32,
                        UnitTimer {
                            family: TimerFamily::Object,
                            unit: self.id,
                            kind: 1,
                            arg1: 0,
                            arg2: 0,
                            callback: None,
                        },
                    )
                    .map_err(|error| io::Error::other(format!("timed door schedule: {error:?}")))?;
                self.blocks = false;
                self.mode = Mode::Operating;
            }
            Mode::Opened => {
                self.blocks = true;
                self.mode = Mode::Neutral;
            }
            Mode::Operating => return Ok(()),
        }
        self.last_tick = tick;
        for publication in self.known.iter_mut().flatten() {
            publication.dirty = true;
        }
        Ok(())
    }

    fn dispatch(&mut self, frame: u32) -> io::Result<()> {
        self.timers
            .dispatch(frame as i32, |_, timer| {
                if timer.unit == self.id && self.mode == Mode::Operating && self.row.has_opened_mode
                {
                    // Slot 1 writes mode directly. Only an independently dirty
                    // publication can produce a state update after this callback.
                    self.mode = Mode::Opened;
                    if !self.row.opened_has_collision {
                        self.blocks = false;
                    }
                }
            })
            .map_err(|error| io::Error::other(format!("timed door dispatch: {error:?}")))
    }

    pub(super) fn retire(&mut self, peer: Peer) {
        for slot in &mut self.known {
            if slot.is_some_and(|known| known.peer == peer) {
                *slot = None;
            }
        }
    }

    pub(super) fn observe(
        &mut self,
        seat: usize,
        peer: Peer,
        visible: bool,
        capacity: usize,
        egress: &mut RoomEgress,
    ) {
        let known = self.known[seat].take().filter(|known| known.peer == peer);
        let id = self.id.get();
        if let Some(mut known) = known {
            // Send dirty updates for old rooms before changing subscriptions. Keep one pending
            // state update when a continuing viewer's queue is full.
            if known.dirty && capacity > usize::from(!visible) {
                egress.push_previous_room_update(ServerMessage::Cast(CastPacket::ObjectState {
                    unit_type: UNIT_OBJECT,
                    unit_id: id,
                    message: 3,
                    targetable: self.row.targetable,
                    anim_mode: self.mode as u32,
                }));
                known.dirty = false;
            }
            if visible {
                self.known[seat] = Some(known);
            } else {
                // Mandatory edge record; configuration reserves room for withdrawal.
                egress.push(
                    Some(RoomEdge::Exit(self.room)),
                    ServerMessage::RemoveUnit(s2c::RemoveUnit {
                        unit_type: UNIT_OBJECT,
                        unit_id: id,
                    }),
                );
            }
        } else if visible && capacity != 0 {
            egress.push(
                Some(RoomEdge::Enter(self.room)),
                ServerMessage::WorldObject(s2c::WorldObject {
                    unit_type: UNIT_OBJECT,
                    unit_id: id,
                    object: CLASS,
                    x: self.center[0],
                    y: self.center[1],
                    object_param: self.mode as u8,
                    interact_type: 0,
                }),
            );
            self.known[seat] = Some(Publication { peer, dirty: false });
        }
    }
}

impl PairedCharacterAdmission {
    pub(crate) fn configure_timed_door(
        &mut self,
        archives: &mut DataSource,
        position: [u16; 2],
        unit_id: NonZeroU32,
    ) -> io::Result<()> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        let rooms = self
            .owner_rooms
            .as_ref()
            .ok_or_else(|| invalid("timed door requires prepared rooms"))?;
        if self.room_latch.is_some()
            || self.shared_encounter.is_some()
            || rooms.iter().any(|r| {
                r.occupant.is_some()
                    || !r.complete_neighborhood
                    || r.prepared.act.is_none()
                    || r.generated_floor.is_some()
                    || r.level_link.is_some()
                    || r.waypoint.is_some()
            })
        {
            return Err(invalid(
                "timed door requires an unoccupied plain prepared neighborhood with an act",
            ));
        }
        let prepared = &rooms[0].prepared;
        let [x, y] = position;
        let placement =
            || invalid("timed door needs seven mapped subtiles in one room clear of owner entries");
        let room = prepared
            .topology
            .room_at(position.map(i64::from))
            .ok_or_else(placement)?;
        for py in
            y.checked_sub(3).ok_or_else(placement)?..=y.checked_add(3).ok_or_else(placement)?
        {
            let point = [i64::from(x), i64::from(py)];
            if prepared.topology.room_at(point) != Some(room)
                || prepared.collision.mask_at_world_subtile(point).is_none()
                || rooms.iter().any(|owner| owner.entry == point)
            {
                return Err(placement());
            }
        }
        let row = DoorRow::read(archives)?;
        if let Some(limit) = &mut self.room_visibility_limit {
            let remaining = limit
                .checked_sub(2)
                .ok_or_else(|| invalid("insufficient door reply capacity"))?;
            let timer_record = usize::from(
                self.act_timer
                    .as_ref()
                    .is_some_and(super::ActTimerTransition::will_change),
            );
            prepared
                .topology
                .validate_visibility_delta_limit(remaining.saturating_sub(timer_record))?;
            *limit = remaining;
        }
        self.shared_encounter = Some(PairedEncounter::TimedDoor(TimedDoor {
            room,
            center: position,
            id: unit_id,
            row,
            mode: Mode::Neutral,
            blocks: true,
            last_tick: 0,
            timers: UnitTimerQueue::default(),
            clock: SharedFrame::default(),
            known: [None; 2],
        }));
        Ok(())
    }

    pub(super) fn advance_timed_door(
        &mut self,
        frame: u32,
        inputs: &[PeerInput],
        clock: Option<&dyn Fn() -> u64>,
    ) -> io::Result<()> {
        let (Some(PairedEncounter::TimedDoor(door)), Some(rooms)) =
            (&mut self.shared_encounter, &mut self.owner_rooms)
        else {
            return Ok(());
        };
        if door.clock.observe(frame)?.is_none() {
            return Ok(());
        }
        for input in inputs {
            let ClientMessage::Interact(request) = &input.message else {
                continue;
            };
            if !input.load_complete_written
                || request.unit_type != u32::from(UNIT_OBJECT)
                || request.unit_id != door.id.get()
            {
                continue;
            }
            let Ok(seat) = character_slot_index(input.peer.identity) else {
                continue;
            };
            let room = &mut rooms[seat];
            let Some(player) = &self.slots[seat].player else {
                continue;
            };
            let Some(owner) = room.placed_owner() else {
                continue;
            };
            if player.peer != Some(input.peer)
                || !owner.belongs_to(player)
                || !door.known[seat].is_some_and(|known| known.peer == input.peer)
                || owner.placement.room != door.room
                || !owner
                    .inventory
                    .as_ref()
                    .is_some_and(|inventory| !inventory.has_cursor())
                || !door.direct_contact(&room.prepared, owner.placement.position)
            {
                continue;
            }
            let tick = clock.ok_or_else(|| {
                io::Error::other("timed door interaction needs the sampled host clock")
            })?();
            room.occupant
                .as_mut()
                .expect("checked placed owner")
                .set_walk_destination(None, None);
            door.operate(frame, tick as u32)?;
        }
        door.dispatch(frame)
    }
}
