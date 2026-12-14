//! Resolves open borders in a caller-supplied logical room graph.

use std::io;

use super::invalid_data;

const FIRST_VIS_FLAG: u32 = 0x10;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RoomId {
    pub level: i32,
    pub room: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LogicalRoom {
    pub id: RoomId,
    /// World tiles in X/Y order.
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub flags: u32,
}

#[derive(Debug, Eq, PartialEq)]
pub struct LogicalLevel {
    pub id: i32,
    /// Effective Vis array after applying act-specific overrides.
    pub vis: [i32; 8],
    /// Logical rooms in level traversal order.
    pub rooms: Vec<LogicalRoom>,
}

pub trait DestinationLoader {
    /// Returns generated or cached logical geometry. None means it is unavailable.
    /// The caller owns generation, cache lifetime, and any associated level state.
    fn load_or_generate(&mut self, level_id: i32) -> io::Result<Option<&LogicalLevel>>;
}

#[derive(Debug, Eq, PartialEq)]
pub enum UnsupportedVis {
    /// A Vis slot with a warp whose destination level the loader does not have.
    ActualWarp { warp: i32 },
    UnavailableGeometry,
}

#[derive(Debug, Eq, PartialEq)]
pub enum VisSlotResult {
    Inactive,
    ResolvedEmpty {
        destination: i32,
    },
    ResolvedMatches {
        destination: i32,
        reciprocal_slot: usize,
        /// Rooms in destination traversal order, prior to near-list reordering.
        appended: Vec<RoomId>,
    },
    Unsupported {
        destination: i32,
        reason: UnsupportedVis,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub struct OpenBorderVis {
    /// Logical near order after all supported additions. Consult slots for unresolved links.
    pub near_rooms: Vec<RoomId>,
    pub slots: [VisSlotResult; 8],
}

/// Starts with the already ordered same-level list and visits flagged source slots in index order.
/// The caller supplies the effective Vis and Warp arrays and decides when Vis traversal applies.
/// A slot with a warp links the destination's warp room; one without links the destination rooms
/// within the open-border range. Loader errors propagate.
pub fn resolve_open_border_vis(
    source: &LogicalRoom,
    same_level_near: &[LogicalRoom],
    vis: &[i32; 8],
    warp: &[i32; 8],
    loader: &mut impl DestinationLoader,
) -> io::Result<OpenBorderVis> {
    let source_level = source.id.level;
    validate_room(source, source_level)?;
    for room in same_level_near {
        validate_room(room, source_level)?;
    }

    let mut near_rooms = same_level_near.to_vec();
    let mut slots = std::array::from_fn(|_| VisSlotResult::Inactive);
    // Matron's Den (0x85) skips visibility links.
    if source_level == 0x85 {
        return Ok(OpenBorderVis {
            near_rooms: near_rooms.into_iter().map(|room| room.id).collect(),
            slots,
        });
    }
    for (slot, result) in slots.iter_mut().enumerate() {
        if source.flags & (FIRST_VIS_FLAG << slot) == 0 {
            continue;
        }

        let destination = vis[slot];
        let warp = warp[slot];
        *result = if let Some(level) = loader.load_or_generate(destination)? {
            if level.id != destination {
                return Err(invalid_data("Vis loader returned the wrong logical level"));
            }
            for room in &level.rooms {
                validate_room(room, destination)?;
            }
            if warp != -1 {
                let occurrence = vis[..slot].iter().filter(|&&level| level == destination).count();
                append_warp_room(source, level, occurrence, &mut near_rooms)
            } else {
                append_open_border_rooms(source, level, &mut near_rooms)
            }
        } else if warp != -1 {
            VisSlotResult::Unsupported {
                destination,
                reason: UnsupportedVis::ActualWarp { warp },
            }
        } else {
            VisSlotResult::Unsupported {
                destination,
                reason: UnsupportedVis::UnavailableGeometry,
            }
        };
    }

    Ok(OpenBorderVis {
        near_rooms: near_rooms.into_iter().map(|room| room.id).collect(),
        slots,
    })
}

fn validate_room(room: &LogicalRoom, level: i32) -> io::Result<()> {
    if room.id.level != level || room.size.iter().any(|&axis| axis <= 0) {
        return Err(invalid_data(
            "Vis room has a mismatched level or nonpositive extent",
        ));
    }
    Ok(())
}

fn append_open_border_rooms(
    source: &LogicalRoom,
    level: &LogicalLevel,
    near_rooms: &mut Vec<LogicalRoom>,
) -> VisSlotResult {
    for (reciprocal_slot, &reciprocal_level) in level.vis.iter().enumerate() {
        if reciprocal_level != source.id.level {
            continue;
        }

        let reciprocal_flag = FIRST_VIS_FLAG << reciprocal_slot;
        let mut appended = Vec::new();
        for room in &level.rooms {
            if room.flags & reciprocal_flag != 0 && within_open_border_range(source, room) {
                appended.push(room.id);
                near_rooms.push(*room);
                reorder_near_rooms(near_rooms);
            }
        }
        if !appended.is_empty() {
            return VisSlotResult::ResolvedMatches {
                destination: level.id,
                reciprocal_slot,
                appended,
            };
        }
    }

    VisSlotResult::ResolvedEmpty {
        destination: level.id,
    }
}

/// Pair the nth visibility link to a level with the nth link back. If that
/// slot has no room, fall back to the first matching slot with a room.
/// Add the first room carrying the selected flag in level order, without
/// a distance check.
fn append_warp_room(
    source: &LogicalRoom,
    level: &LogicalLevel,
    occurrence: usize,
    near_rooms: &mut Vec<LogicalRoom>,
) -> VisSlotResult {
    let first_flagged = |slot: usize| {
        level.rooms.iter().find(|room| room.flags & (FIRST_VIS_FLAG << slot) != 0)
    };
    let mut link = |slot: usize, room: &LogicalRoom| {
        near_rooms.push(*room);
        reorder_near_rooms(near_rooms);
        VisSlotResult::ResolvedMatches {
            destination: level.id,
            reciprocal_slot: slot,
            appended: vec![room.id],
        }
    };
    let reciprocal: Vec<usize> = (0..level.vis.len()).filter(|&slot| level.vis[slot] == source.id.level).collect();
    if let Some(&slot) = reciprocal.get(occurrence) {
        if let Some(room) = first_flagged(slot) {
            return link(slot, room);
        }
    }
    for slot in reciprocal {
        if let Some(room) = first_flagged(slot) {
            return link(slot, room);
        }
    }
    VisSlotResult::ResolvedEmpty {
        destination: level.id,
    }
}

fn within_open_border_range(source: &LogicalRoom, destination: &LogicalRoom) -> bool {
    (0..2).all(|axis| {
        let source_origin = source.origin[axis];
        let destination_origin = destination.origin[axis];
        // Use a signed comparison after the 32-bit subtractions.
        let gap = if source_origin < destination_origin {
            destination_origin
                .wrapping_sub(source.size[axis])
                .wrapping_sub(source_origin)
        } else {
            source_origin
                .wrapping_sub(destination.size[axis])
                .wrapping_sub(destination_origin)
        };
        gap < 6
    })
}

fn reorder_near_rooms(rooms: &mut [LogicalRoom]) {
    // The pairwise X-or-Y test can favor both directions. Preserve every full pass.
    for _ in 1..rooms.len() {
        for index in 1..rooms.len() {
            let current = rooms[index - 1];
            let next = rooms[index];
            if (0..2)
                .any(|axis| current.origin[axis] >= next.origin[axis].wrapping_add(next.size[axis]))
            {
                rooms.swap(index - 1, index);
            }
        }
    }
}
