use d2_gs::{d2gs_messages::{ServerMessage, s2c}, monsters::{ServerUnitId, UnitRef}, skill_casts::CastPacket, world_objects::UNIT_OBJECT};

use super::{
    LEVEL, TILE, ViewerState,
    object::{DO_UPDATE, SEED_SET, TARGETABLE},
};
use crate::{
    multi_peer::Peer,
    room_object::ObjectState,
    room_visibility::{Neighborhood, Observer, RoomView, VisibilityEffect, update_live_visibility},
};

pub(super) struct Viewer {
    pub peer: Peer,
    pub player_guid: u32,
    pub previous_adjacent: bool,
    pub desired: ViewerState,
    pub known: Option<u32>,
    pub outgoing: Vec<ServerMessage>,
}

impl Viewer {
    pub fn new(peer: Peer, player_guid: u32) -> Self {
        Self {
            peer,
            player_guid,
            previous_adjacent: false,
            desired: ViewerState::default(),
            known: None,
            outgoing: Vec::new(),
        }
    }

    pub fn update(&mut self, live: Option<&ObjectState>, act_has_first_level: bool) {
        let controlled = UnitRef {
            unit_type: 0,
            id: ServerUnitId(self.player_guid),
        };
        let resident = live.map(|s| UnitRef {
            unit_type: UNIT_OBJECT,
            id: ServerUnitId(s.guid),
        });
        let dirty = resident.filter(|_| act_has_first_level);
        let shrine_room = [RoomView {
            room: true,
            deletes: &[],
            dirty: dirty.as_slice(),
            residents: resident.as_slice(),
        }];
        // Project both real neighborhoods onto this room. The outside center
        // contributes no room or unit packets to this producer.
        let neighborhood = |inside| Neighborhood {
            center: inside,
            adjacent: if inside { &shrine_room[..] } else { &[] },
        };
        let [x, y] = TILE;
        update_live_visibility(
            Observer {
                peer: self.peer,
                controlled,
                controlled_id: controlled,
                act_has_first_level,
            },
            neighborhood(self.previous_adjacent),
            neighborhood(self.desired.adjacent),
            |_, effect| match effect {
                VisibilityEffect::DispatchDirty(_, _) => {
                    let s = live.expect("dirty live shrine");
                    if s.flags & SEED_SET != 0 {
                        self.assign(s);
                    }
                    if s.flags & DO_UPDATE != 0 && self.known == Some(s.guid) {
                        self.outgoing.push(state_message(s));
                    }
                }
                VisibilityEffect::Reveal(_) => self
                    .outgoing
                    .push(ServerMessage::RoomAdd(s2c::RoomAdd { x, y, area: LEVEL })),
                VisibilityEffect::InitResident(_, _) => self.assign(live.expect("linked shrine")),
                VisibilityEffect::RemoveResident(_, unit) if self.known == Some(unit.id.0) => {
                    self.outgoing
                        .push(ServerMessage::RemoveUnit(s2c::RemoveUnit {
                            unit_type: UNIT_OBJECT,
                            unit_id: unit.id.0,
                        }));
                    self.known = None;
                }
                VisibilityEffect::Hide(_) => {
                    self.outgoing
                        .push(ServerMessage::RoomRemove(s2c::RoomRemove {
                            x,
                            y,
                            area: LEVEL,
                        }))
                }
                VisibilityEffect::SetClientRoom(inside) => self.previous_adjacent = inside,
                _ => {}
            },
        );
    }

    fn assign(&mut self, s: &ObjectState) {
        self.outgoing.push(assignment(s));
        self.known = Some(s.guid);
    }
}

pub(super) fn assignment(s: &ObjectState) -> ServerMessage {
    ServerMessage::WorldObject(s2c::WorldObject {
        unit_type: UNIT_OBJECT,
        unit_id: s.guid,
        object: s.class_id as u16,
        x: s.position[0] as u16,
        y: s.position[1] as u16,
        object_param: s.mode as u8,
        interact_type: s.shrine_id,
    })
}

pub(super) fn state_message(s: &ObjectState) -> ServerMessage {
    ServerMessage::Cast(CastPacket::ObjectState {
        unit_type: UNIT_OBJECT,
        unit_id: s.guid,
        message: 3,
        targetable: s.flags & TARGETABLE != 0,
        anim_mode: s.mode as u32,
    })
}
