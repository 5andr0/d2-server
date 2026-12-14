use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, s2c}, world_objects::UNIT_OBJECT};

use super::{PreparedWaypointSpec, RoomPlacement, clear_walk_corridor};

#[derive(Clone, Copy)]
pub(super) struct PreparedWaypoint {
    unit_id: u32,
    class_id: u16,
    placement: RoomPlacement,
    reach_squared: u64,
    bit: u8,
    initial_history: [u16; 8],
}

impl PreparedWaypoint {
    pub(super) fn new(
        spec: PreparedWaypointSpec,
        placement: RoomPlacement,
        bit: u8,
        initial_history: [u16; 8],
    ) -> Self {
        let reach = u64::from(spec.reach.get());
        Self {
            unit_id: spec.unit_id.get(),
            class_id: spec.class_id,
            placement,
            reach_squared: reach * reach,
            bit,
            initial_history,
        }
    }

    pub(super) fn assignment(self) -> ServerMessage {
        let [x, y] = self.placement.position;
        ServerMessage::WorldObject(s2c::WorldObject {
            unit_type: UNIT_OBJECT,
            unit_id: self.unit_id,
            object: self.class_id,
            x,
            y,
            object_param: 2,
            interact_type: 0,
        })
    }

    pub(super) fn attach(self) -> OwnerWaypoint {
        OwnerWaypoint {
            prepared: self,
            history: self.initial_history,
            open: false,
        }
    }

    fn reachable(self, owner: RoomPlacement, is_clear: &impl Fn([u16; 2]) -> bool) -> bool {
        let target = self.placement.position;
        let dx = u64::from(owner.position[0].abs_diff(target[0]));
        let dy = u64::from(owner.position[1].abs_diff(target[1]));
        owner.room == self.placement.room
            && dx * dx + dy * dy <= self.reach_squared
            && (owner.position == target || clear_walk_corridor(owner.position, target, is_clear))
    }
}

pub(super) struct OwnerWaypoint {
    prepared: PreparedWaypoint,
    history: [u16; 8],
    open: bool,
}

impl OwnerWaypoint {
    pub(super) fn advance(
        &mut self,
        commands: &[ClientMessage],
        owner: RoomPlacement,
        cursor_empty: bool,
        is_clear: impl Fn([u16; 2]) -> bool,
        mut queue: impl FnMut(ServerMessage) -> bool,
    ) {
        // The owner turn supplies the committed placement even on quiet frames.
        if self.open && !self.prepared.reachable(owner, &is_clear) {
            self.open = false;
        }
        for command in commands {
            match command {
                ClientMessage::Waypoint(request)
                    if request.waypoint_id == self.prepared.unit_id && request.area as u16 == 0 =>
                {
                    self.open = false;
                }
                ClientMessage::Interact(request)
                    if request.unit_type == u32::from(UNIT_OBJECT)
                        && request.unit_id == self.prepared.unit_id
                        && !self.open
                        && cursor_empty
                        && self.prepared.reachable(owner, &is_clear) =>
                {
                    let mut history = self.history;
                    let bit = self.prepared.bit;
                    history[1] |= 1;
                    history[usize::from(bit / 16) + 1] |= 1 << (bit % 16);
                    if queue(ServerMessage::WaypointMenu(s2c::WaypointMenu {
                        unit_id: self.prepared.unit_id,
                        data: history.to_vec(),
                    })) {
                        self.history = history;
                        self.open = true;
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn changed_mask(&self) -> Option<u64> {
        (self.history != self.prepared.initial_history).then(|| {
            u64::from(self.history[1])
                | (u64::from(self.history[2]) << 16)
                | (u64::from(self.history[3] & 0xff) << 32)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use d2_gs::d2gs_messages::c2s;

    use super::*;
    use crate::character::RoomIdentity;

    #[test]
    fn quiet_reach_loss_releases_the_menu_without_changing_history() {
        let room = RoomIdentity {
            area: 1,
            tile: [19, 29],
        };
        let placement = |position| RoomPlacement { room, position };
        let anchor = placement([98, 145]);
        let limit = placement([98, 148]);
        let out_of_reach = placement([98, 149]);
        let off_corridor = placement([99, 147]);
        let initial = [0x0102, 0x0200, 0, 0x8100, 0x3456, 0, 0, 0x9876];
        let mut waypoint = PreparedWaypoint::new(
            PreparedWaypointSpec {
                position: anchor.position.map(i32::from),
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                reach: NonZeroU32::new(3).unwrap(),
            },
            anchor,
            5,
            initial,
        )
        .attach();
        let interact = [ClientMessage::Interact(c2s::Interact {
            unit_type: u32::from(UNIT_OBJECT),
            unit_id: 0x1122_3344,
        })];
        let turn = |waypoint: &mut OwnerWaypoint, owner, commands: &[ClientMessage]| {
            let mut replies = Vec::new();
            waypoint.advance(
                commands,
                owner,
                true,
                |_| true,
                |reply| {
                    replies.push(reply);
                    true
                },
            );
            replies
        };

        let menu = turn(&mut waypoint, anchor, &interact);
        assert_eq!(menu.len(), 1);
        assert_eq!(menu[0].opcode(), 0x63);
        assert_eq!(waypoint.changed_mask(), Some(0x0221));
        assert!(turn(&mut waypoint, limit, &[]).is_empty());
        assert!(turn(&mut waypoint, limit, &interact).is_empty());
        assert!(waypoint.open);

        for unavailable in [out_of_reach, off_corridor] {
            assert!(turn(&mut waypoint, unavailable, &[]).is_empty());
            assert!(!waypoint.open);
            assert!(turn(&mut waypoint, unavailable, &interact).is_empty());
            assert_eq!(waypoint.changed_mask(), Some(0x0221));
            assert_eq!(turn(&mut waypoint, anchor, &interact), menu);
            assert!(turn(&mut waypoint, anchor, &interact).is_empty());
        }
    }

    #[test]
    fn commits_only_a_queued_menu_and_releases_a_matching_close_with_padding() {
        let room = RoomIdentity {
            area: 1,
            tile: [19, 29],
        };
        let placement = RoomPlacement {
            room,
            position: [99, 145],
        };
        let initial = [0x0102, 0x0200, 0, 0x8100, 0x3456, 0, 0, 0x9876];
        let mut waypoint = PreparedWaypoint::new(
            PreparedWaypointSpec {
                position: [99, 145],
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                reach: NonZeroU32::MIN,
            },
            placement,
            5,
            initial,
        )
        .attach();
        let interact = ClientMessage::Interact(c2s::Interact {
            unit_type: u32::from(UNIT_OBJECT),
            unit_id: 0x1122_3344,
        });
        let close = |id| {
            ClientMessage::Waypoint(c2s::Waypoint {
                waypoint_id: id,
                area: 0xabcd_0000,
            })
        };
        waypoint.advance(
            std::slice::from_ref(&interact),
            placement,
            true,
            |_| true,
            |_| false,
        );
        assert!(waypoint.changed_mask().is_none());

        let mut seen = Vec::new();
        waypoint.advance(
            &[
                interact.clone(),
                close(0x1122_3345),
                interact.clone(),
                close(0x1122_3344),
                interact,
            ],
            placement,
            true,
            |_| true,
            |reply| {
                seen.push(reply.encode());
                true
            },
        );
        assert_eq!(waypoint.changed_mask(), Some(0x0221));
        let menu = [
            0x63, 0x44, 0x33, 0x22, 0x11, 0x02, 0x01, 0x21, 0x02, 0, 0, 0, 0x81, 0x56, 0x34, 0, 0,
            0, 0, 0x76, 0x98,
        ];
        assert_eq!(seen, [menu.to_vec(), menu.to_vec()]);
    }
}
