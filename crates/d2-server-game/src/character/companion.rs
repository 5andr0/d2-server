use std::{io, num::NonZeroU32};

use d2_save::save_header::SavedHireling;
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, monsters::UNIT_MONSTER};

use super::{
    CharacterSave, Peer, PeerIdentity, PreparedOwnerRoom, RoomEgress, assign_prepared_npc,
};

// Message ID for the owner's 0x27 level-stats update.
const HIRELING_BOOTSTRAP_MESSAGE: u16 = 0x0d7c;

pub(crate) struct PreparedCompanionSpec {
    pub(crate) owner: PeerIdentity,
    pub(crate) seed: u32,
    pub(crate) name_index: u16,
    pub(crate) saved_type: u16,
    pub(crate) class_id: u16,
    pub(crate) position: [i32; 2],
    pub(crate) string_id: u16,
}

pub(super) enum PreparedCompanionAdmission {
    Descriptor(PreparedCompanion),
    AwaitingSaved {
        seat: usize,
        position: [u16; 2],
        rows: Vec<HirelingRow>,
    },
    Saved {
        saved: SavedHireling,
        row: HirelingRow,
        companion: PreparedCompanion,
    },
    SuppressedSaved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HirelingRow {
    pub(super) line: usize,
    pub(super) version: u16,
    pub(super) id: u8,
    pub(super) class_id: u16,
    pub(super) level: i32,
}

impl PreparedCompanionAdmission {
    pub(super) fn from_saved_table(
        seat: usize,
        room: &PreparedOwnerRoom,
        position: [i32; 2],
        table: &str,
    ) -> io::Result<Self> {
        Ok(Self::AwaitingSaved {
            seat,
            position: clear_position(room, position)?,
            rows: parse_hireling_table(table)?,
        })
    }

    pub(super) fn admit_saved(&mut self, admitted_seat: usize, save: &CharacterSave) {
        let Self::AwaitingSaved {
            seat,
            position,
            rows,
        } = self
        else {
            return;
        };
        if *seat != admitted_seat {
            return;
        }
        // The pair retains the same immutable save for each connection generation.
        *self = save
            .saved_hireling()
            .filter(|saved| !saved.dead)
            .and_then(|saved| {
                let row = level_one_row(rows, save.is_expansion(), saved.hireling_id)?;
                Some(Self::Saved {
                    saved,
                    row,
                    companion: PreparedCompanion::new(
                        *seat,
                        *position,
                        row.class_id,
                        HIRELING_BOOTSTRAP_MESSAGE,
                    ),
                })
            })
            .unwrap_or(Self::SuppressedSaved);
    }

    pub(super) fn active_mut(&mut self) -> Option<&mut PreparedCompanion> {
        match self {
            Self::Descriptor(companion) => Some(companion),
            Self::Saved {
                saved,
                row,
                companion,
            } => {
                debug_assert_eq!(u16::from(row.id), saved.hireling_id);
                debug_assert_eq!(
                    row.class_id, companion.class_id,
                    "hireling table line {}",
                    row.line
                );
                Some(companion)
            }
            Self::AwaitingSaved { .. } | Self::SuppressedSaved => None,
        }
    }
}

fn parse_hireling_table(table: &str) -> io::Result<Vec<HirelingRow>> {
    const HEADER: &str = "version\tid\tclass\tlevel";
    let mut lines = table.lines();
    if lines.next() != Some(HEADER) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "prepared saved companion table requires the TSV header version, id, class, level",
        ));
    }
    let mut rows = Vec::new();
    let mut previous_id = None;
    let mut previous_levels = [0; 2];
    for (index, line) in lines.enumerate() {
        let line_number = index + 2;
        let invalid = |reason| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("prepared saved companion table line {line_number}: {reason}"),
            )
        };
        let fields: Vec<_> = line.split('\t').collect();
        let [version, id, class_id, level] = fields.as_slice() else {
            return Err(invalid("expected four tab-separated fields"));
        };
        let (Ok(version), Ok(id), Ok(class_id), Ok(level)) = (
            version.parse::<u16>(),
            id.parse::<u8>(),
            class_id.parse::<u16>(),
            level.parse::<i32>(),
        ) else {
            return Err(invalid("invalid version, id, class or level"));
        };
        let bucket = match version {
            0 => 0,
            100 => 1,
            _ => return Err(invalid("version must be 0 or 100")),
        };
        if previous_id != Some(id) {
            if previous_id.is_some_and(|previous| previous > id) {
                return Err(invalid("IDs must be in ascending order"));
            }
            previous_id = Some(id);
            previous_levels = [0; 2];
        }
        if level <= previous_levels[bucket] {
            return Err(invalid(
                "levels must be positive and strictly increasing per ID and version",
            ));
        }
        previous_levels[bucket] = level;
        rows.push(HirelingRow {
            line: line_number,
            version,
            id,
            class_id,
            level,
        });
    }
    Ok(rows)
}

fn level_one_row(rows: &[HirelingRow], expansion: bool, id: u16) -> Option<HirelingRow> {
    let id = u8::try_from(id).ok()?;
    let version = if expansion { 100 } else { 0 };
    let mut matching = rows
        .iter()
        .copied()
        .filter(|row| row.id == id && row.version == version);
    // Accept the first matching hireling row even above the requested level.
    let first = matching.next()?;
    Some(
        matching
            .take_while(|row| row.level <= 1)
            .last()
            .unwrap_or(first),
    )
}

pub(super) struct PreparedCompanion {
    seat: usize,
    position: [u16; 2],
    class_id: u16,
    string_id: u16,
    next_unit_id: Option<NonZeroU32>,
    live: Option<LiveCompanion>,
}

struct LiveCompanion {
    owner: Peer,
    unit_id: NonZeroU32,
}

impl PreparedCompanion {
    pub(super) fn resolve(
        spec: PreparedCompanionSpec,
        seat: usize,
        room: &PreparedOwnerRoom,
        saved: Option<SavedHireling>,
    ) -> io::Result<Option<Self>> {
        // Only a parsed, present identity can resolve the descriptor. Experience
        // and the death flag have no effect on the authored live record.
        if !saved.is_some_and(|saved| {
            (saved.seed, saved.name_index, saved.hireling_id)
                == (spec.seed, spec.name_index, spec.saved_type)
        }) {
            return Ok(None);
        }
        Ok(Some(Self::new(
            seat,
            clear_position(room, spec.position)?,
            spec.class_id,
            spec.string_id,
        )))
    }

    fn new(seat: usize, position: [u16; 2], class_id: u16, string_id: u16) -> Self {
        Self {
            seat,
            position,
            class_id,
            string_id,
            next_unit_id: Some(NonZeroU32::MIN),
            live: None,
        }
    }

    pub(super) fn seat(&self) -> usize {
        self.seat
    }

    pub(super) fn stage(
        &mut self,
        owner: Peer,
        egress: &mut RoomEgress,
        available: usize,
        mut occupied: impl FnMut(NonZeroU32) -> bool,
    ) {
        // Keep the reservation and both packets together. A saturated frame can
        // retry, and a live record prevents repeat publication for its generation.
        if available < 2 || self.live.is_some() {
            return;
        }
        let Some(unit_id) =
            std::iter::successors(self.next_unit_id, |&id| next_id(id)).find(|&id| !occupied(id))
        else {
            return;
        };
        let live = LiveCompanion { owner, unit_id };
        let assignment = assign_prepared_npc(live.unit_id, self.class_id, self.position);
        let info = ServerMessage::NpcInfo(s2c::NpcInfo {
            unit_type: UNIT_MONSTER,
            unit_id: live.unit_id.get(),
            count: 1,
            padding: 0,
            entries: vec![s2c::NpcMenuEntry {
                menu: 3,
                padding: 0,
                string_id: self.string_id,
            }],
        });
        egress.push(None, assignment);
        egress.push(None, info);
        self.next_unit_id = next_id(unit_id);
        self.live = Some(live);
    }

    pub(super) fn retire(&mut self, owner: Peer) {
        if self.live.as_ref().is_some_and(|live| live.owner == owner) {
            self.live = None;
        }
    }
}

fn clear_position(room: &PreparedOwnerRoom, position: [i32; 2]) -> io::Result<[u16; 2]> {
    room.prepared
        .clear_room_placement(position)
        .map(|placement| placement.position)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "prepared companion must be on a clear wire-representable point in the prepared rooms",
            )
        })
}

fn next_id(id: NonZeroU32) -> Option<NonZeroU32> {
    // IDs are never recycled within the host. Leave the all-ones sentinel unused.
    id.get()
        .checked_add(1)
        .filter(|&next| next != u32::MAX)
        .and_then(NonZeroU32::new)
}

#[cfg(test)]
mod tests {
    use crate::character::{PRIMARY_CHARACTER, RoomDelta, SECONDARY_CHARACTER};
    use crate::multi_peer::ConnectionId;

    use super::*;

    #[test]
    fn reservation_is_atomic_and_retires_only_the_exact_peer() {
        let mut companion = PreparedCompanion {
            seat: 0,
            position: [1, 2],
            class_id: 3,
            string_id: 4,
            next_unit_id: Some(NonZeroU32::MIN),
            live: None,
        };
        let original = Peer {
            identity: PRIMARY_CHARACTER,
            connection: ConnectionId(5),
        };
        let replacement = Peer {
            connection: ConnectionId(6),
            ..original
        };
        let sibling = Peer {
            identity: SECONDARY_CHARACTER,
            connection: ConnectionId(4),
        };
        let world_occupies = |id: NonZeroU32| [1, 2].contains(&id.get());

        let mut egress = RoomEgress::new(original, RoomDelta::default());
        companion.stage(original, &mut egress, 1, |_| {
            panic!("no budget for allocation")
        });
        let mut replies = Vec::new();
        egress.append_to(&mut replies);
        assert!(replies.is_empty());
        assert!(companion.live.is_none());
        assert_eq!(companion.next_unit_id, Some(NonZeroU32::MIN));

        let mut egress = RoomEgress::new(original, RoomDelta::default());
        companion.stage(original, &mut egress, 2, world_occupies);
        assert_eq!(companion.live.as_ref().unwrap().unit_id.get(), 3);
        companion.retire(sibling);
        companion.stage(original, &mut egress, 2, world_occupies);
        egress.append_to(&mut replies);
        assert_eq!(replies.len(), 2);
        assert!(replies.iter().all(|reply| reply.to == original.connection));

        companion.retire(original);
        let mut egress = RoomEgress::new(replacement, RoomDelta::default());
        companion.stage(replacement, &mut egress, 2, world_occupies);
        companion.retire(original);
        assert_eq!(companion.live.as_ref().unwrap().unit_id.get(), 4);
        companion.stage(replacement, &mut egress, 2, world_occupies);
        let mut replies = Vec::new();
        egress.append_to(&mut replies);
        assert_eq!(replies.len(), 2);
        assert!(
            replies
                .iter()
                .all(|reply| reply.to == replacement.connection)
        );
        assert!(matches!(&replies[0].message, ServerMessage::AssignNpc(npc) if npc.unit_id == 4));
        assert!(matches!(&replies[1].message, ServerMessage::NpcInfo(info) if info.unit_id == 4));
    }
}
