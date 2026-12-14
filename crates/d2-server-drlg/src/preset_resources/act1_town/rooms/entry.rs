//! Mode-zero start markers and the same-level part of the near-room list.

use crate::{
    seed::Seed,
    tile_collision::{
        SUBTILES_PER_TILE,
        initial_spawn::{InitialSpawnCollision, SpawnPlacement, SpawnRoom},
    },
};

use super::{RoomPlan, TownRooms, invalid_data, io};

// Spawn marker groups. Mode 0 includes every marker in its group.
const SPAWN_GROUPS: [u8; 14] = [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 3, 4, 5];
const MAX_NEAR_ROOMS: usize = 30;
const VIS_FLAGS: u32 = 0xff0;

#[derive(Debug, Eq, PartialEq)]
pub struct StartMarker {
    pub(crate) marker_index: usize,
    pub tile: [i32; 2],
    pub(crate) spawn_type: i32,
    pub room_index: usize,
}

/// Collision grid borrowed in town plan order.
pub(crate) struct RoomCollisionSlab<'a> {
    pub(crate) room_index: usize,
    /// World subtile origin and dimensions. Cells are row-major.
    pub(crate) origin: [i32; 2],
    pub(crate) extent: [usize; 2],
    pub(crate) cells: &'a [u16],
    /// Pending cross-level Vis contributions, in the planner's slot order.
    pub(crate) cross_level_vis_mask: u8,
}

/// Same-level neighbors before adding and reordering cross-level links.
#[derive(Debug, Eq, PartialEq)]
pub struct SameLevelNearRooms {
    /// Indices into the level's prepended room list, including the anchor itself.
    pub room_indices: Vec<usize>,
    /// Bit i denotes a pending cross-level operation for Vis slot i.
    pub(crate) cross_level_vis_mask: u8,
}

impl SameLevelNearRooms {
    /// Gate consumers that require the complete neighbor list.
    pub(crate) fn require_complete(self) -> io::Result<Vec<usize>> {
        if self.cross_level_vis_mask != 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "Act I near rooms require cross-level Vis links for mask {:#04x}",
                    self.cross_level_vis_mask
                ),
            ));
        }
        Ok(self.room_indices)
    }
}

impl TownRooms {
    /// Initialize the caller's live level stream from post_room_seed at level creation.
    /// Subsequent lookups consume that stream in place.
    pub(crate) fn select_mode_zero_start(&self, level_seed: &mut Seed) -> io::Result<StartMarker> {
        if !self.town.level_definition.position {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Act I Position=0 spawn requires the waypoint and warp fallback path",
            ));
        }
        if self.spawn_points.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Act I Position spawn requires a registered DS1 start marker",
            ));
        }

        let mut matches = Vec::new();
        for (index, point) in self.spawn_points.iter().enumerate() {
            let group = SPAWN_GROUPS.get(point.spawn_type as usize).ok_or_else(|| {
                invalid_data(format!(
                    "Act I start marker {index} has unsupported spawn type {}",
                    point.spawn_type
                ))
            })?;
            if *group == SPAWN_GROUPS[0] {
                matches.push(index);
            }
        }

        let marker_index = if matches.is_empty() {
            // The second pass stops at the first entry with selected index zero.
            0
        } else {
            matches[level_seed.draw_below(matches.len() as i32) as usize]
        };
        let point = &self.spawn_points[marker_index];
        // Commit the level draw before looking up the containing room.
        let room_index = self
            .rooms
            .iter()
            .position(|room| contains_tile(room, point.tile))
            .ok_or_else(|| {
                invalid_data(format!(
                    "Act I start marker {marker_index} at {:?} is outside the planned rooms",
                    point.tile
                ))
            })?;

        Ok(StartMarker {
            marker_index,
            tile: point.tile,
            spawn_type: point.spawn_type,
            room_index,
        })
    }

    /// Resolve a selected marker against a complete same-level snapshot. The caller retains the
    /// seed committed by `select_mode_zero_start`. Return an index into the prepended room list.
    pub(crate) fn place_start_marker(
        &self,
        marker: &StartMarker,
        slabs: &[RoomCollisionSlab<'_>],
    ) -> io::Result<SpawnPlacement<usize>> {
        let marker_matches = self
            .spawn_points
            .get(marker.marker_index)
            .is_some_and(|point| {
                point.tile == marker.tile && point.spawn_type == marker.spawn_type
            });
        let marker_room = self
            .rooms
            .iter()
            .position(|room| contains_tile(room, marker.tile));
        if !marker_matches || marker_room != Some(marker.room_index) {
            return Err(invalid_data(
                "Act I start marker does not match the room plan",
            ));
        }

        if slabs.len() != self.rooms.len() {
            return Err(invalid_data(format!(
                "Act I placement requires {} room collision slabs, got {}",
                self.rooms.len(),
                slabs.len()
            )));
        }

        // Derive ordered room links from the plan. A zero slab mask alone cannot rule out pending
        // Vis links.
        let mut neighborhoods = Vec::with_capacity(slabs.len());
        for (index, slab) in slabs.iter().enumerate() {
            if slab.room_index != index {
                return Err(invalid_data(format!(
                    "Act I collision slab for room {} is in RoomEx slot {index}",
                    slab.room_index
                )));
            }
            let near = self.same_level_near_rooms(index)?;
            if slab.cross_level_vis_mask != near.cross_level_vis_mask {
                return Err(invalid_data(format!(
                    "Act I room {index} collision Vis mask {:#04x} does not match planned {:#04x}",
                    slab.cross_level_vis_mask, near.cross_level_vis_mask
                )));
            }
            neighborhoods.push(near.require_complete()?);
        }

        let mut rooms = Vec::with_capacity(slabs.len());
        for (index, ((plan, slab), near)) in
            self.rooms.iter().zip(slabs).zip(&neighborhoods).enumerate()
        {
            let to_subtile = |tile: i32| {
                tile.checked_mul(SUBTILES_PER_TILE as i32).ok_or_else(|| {
                    invalid_data(format!("Act I room {index} subtile bounds overflow"))
                })
            };
            let origin = [to_subtile(plan.origin[0])?, to_subtile(plan.origin[1])?];
            let size = [to_subtile(plan.size[0])?, to_subtile(plan.size[1])?];
            if slab.origin != origin
                || slab.extent.map(|extent| i32::try_from(extent).ok()) != size.map(Some)
            {
                return Err(invalid_data(format!(
                    "Act I room {index} collision rectangle does not match the room plan"
                )));
            }
            let room =
                SpawnRoom::new(index, origin, size, Some(slab.cells), near).ok_or_else(|| {
                    invalid_data(format!("Act I room {index} collision slab is invalid"))
                })?;
            rooms.push(room);
        }

        let collision = InitialSpawnCollision::new(&rooms)
            .ok_or_else(|| invalid_data("Act I collision room identities are invalid"))?;
        collision
            .select(marker.room_index, marker.tile)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Act I marker has no valid player placement",
                )
            })
    }

    pub fn same_level_near_rooms(
        &self,
        room_index: usize,
    ) -> io::Result<SameLevelNearRooms> {
        let room = self.rooms.get(room_index).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("Act I room index {room_index} is outside the room plan"),
            )
        })?;
        let mut room_indices: Vec<_> = self
            .rooms
            .iter()
            .enumerate()
            .filter(|(_, other)| (0..2).all(|axis| room_gap(room, other, axis) < 6))
            .map(|(index, _)| index)
            .collect();
        if room_indices.len() > MAX_NEAR_ROOMS {
            return Err(invalid_data("Act I room exceeds DefineRoomsNear capacity"));
        }

        // Make full adjacent-swap passes in list order. Comparing either axis does not define a
        // total order, so traversal order matters.
        for _ in 1..room_indices.len() {
            for index in 0..room_indices.len() - 1 {
                let current = &self.rooms[room_indices[index]];
                let next = &self.rooms[room_indices[index + 1]];
                if (0..2).any(|axis| current.origin[axis] >= room_end(next, axis)) {
                    room_indices.swap(index, index + 1);
                }
            }
        }

        Ok(SameLevelNearRooms {
            room_indices,
            cross_level_vis_mask: ((room.flags & VIS_FLAGS) >> 4) as u8,
        })
    }
}

fn contains_tile(room: &RoomPlan, tile: [i32; 2]) -> bool {
    (0..2).all(|axis| room.origin[axis] <= tile[axis] && tile[axis] < room_end(room, axis))
}

fn room_end(room: &RoomPlan, axis: usize) -> i32 {
    room.origin[axis].wrapping_add(room.size[axis])
}

fn room_gap(room: &RoomPlan, other: &RoomPlan, axis: usize) -> i32 {
    let a = room.origin[axis];
    let b = other.origin[axis];
    if a < b {
        b.wrapping_sub(room.size[axis]).wrapping_sub(a)
    } else {
        a.wrapping_sub(other.size[axis]).wrapping_sub(b)
    }
}
