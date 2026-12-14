use std::{io, num::NonZeroU8, ops::Range};

use super::{PreparedRoom, RoomIdentity, ServerMessage, s2c};

pub(crate) struct PreparedLevelLinkSpec {
    pub(crate) level_id: NonZeroU8,
    pub(crate) slot: usize,
    pub(crate) crop: [Range<usize>; 2],
    pub(crate) tile_origin: [i32; 2],
    pub(crate) blocking_mask: u8,
    pub(crate) town_point: [u16; 2],
    pub(crate) level_point: [u16; 2],
}

pub(super) struct PreparedLevelLink {
    pub(super) level: PreparedRoom,
    town_point: [u16; 2],
    level_point: [u16; 2],
    town_area: u8,
}

impl PreparedLevelLink {
    pub(super) fn new(
        town: &PreparedRoom,
        level: PreparedRoom,
        town_point: [u16; 2],
        level_point: [u16; 2],
    ) -> io::Result<Self> {
        let invalid = |message| io::Error::new(io::ErrorKind::InvalidInput, message);
        if town.topology.overlaps(&level.topology) {
            return Err(invalid("prepared level link regions overlap"));
        }
        let [dx, dy] = std::array::from_fn(|axis| town_point[axis].abs_diff(level_point[axis]));
        if !matches!((dx, dy), (0, 1) | (1, 0)) {
            return Err(invalid(
                "prepared level link endpoints must be cardinal neighbors",
            ));
        }
        let town_endpoint = town
            .clear_room_placement(town_point.map(i32::from))
            .ok_or_else(|| {
                invalid("prepared level link town endpoint is outside its region or blocked")
            })?;
        if level
            .clear_room_placement(level_point.map(i32::from))
            .is_none()
        {
            return Err(invalid(
                "prepared level link second endpoint is outside its region or blocked",
            ));
        }
        Ok(Self {
            level,
            town_point,
            level_point,
            town_area: town_endpoint.room.area,
        })
    }

    pub(super) fn connects(&self, from: [u16; 2], to: [u16; 2]) -> bool {
        (from == self.town_point && to == self.level_point)
            || (from == self.level_point && to == self.town_point)
    }

    pub(super) fn entry_packet(
        &self,
        destination: RoomIdentity,
        saved_intro2: [u8; 8],
    ) -> Option<ServerMessage> {
        if destination.area != self.town_area {
            return None;
        }
        // Scan Act I IDs in this order on level entry. Each class has a bit in the current
        // difficulty's secondary introduction bank.
        const ACT_ONE_NPCS: [(u16, u8); 6] = [
            (0x94, 2),
            (0x9a, 5),
            (0x96, 3),
            (0x93, 1),
            (0x9b, 4),
            (0x109, 6),
        ];
        let flags: Vec<_> = ACT_ONE_NPCS
            .into_iter()
            .filter_map(|(id, bit)| (saved_intro2[0] & (1 << bit) != 0).then_some(id))
            .collect();
        (!flags.is_empty()).then_some(ServerMessage::ActNpcFlags(s2c::ActNpcFlags {
            act: 0,
            flags,
        }))
    }
}
