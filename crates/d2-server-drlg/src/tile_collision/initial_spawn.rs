//! Collision selection for the initial player placement in a realized town.

use super::SUBTILES_PER_TILE;

const PLAYER_SPAWN_MASK: u16 = 0x1C09;
const COLLISION_INVALID: u16 = 0x0027;
const SEARCH_DISTANCE: i32 = 50;
const SPAWN_TILE_OFFSET: i32 = 3;
const PLAYER_CROSS: [[i32; 2]; 5] = [[0, 0], [-1, 0], [1, 0], [0, -1], [0, 1]];

/// A realized room's half-open world-subtile rectangle and ordered near rooms.
///
/// Cells are row-major (X increases within a row). A room without a grid can
/// still be resolved for a coordinate, but its cells cannot clear collision.
pub(crate) struct SpawnRoom<'a, Id> {
    id: Id,
    origin: [i32; 2],
    end: [i32; 2],
    size: [i32; 2],
    cells: Option<&'a [u16]>,
    near: &'a [Id],
}

impl<'a, Id> SpawnRoom<'a, Id> {
    pub(crate) fn new(
        id: Id,
        subtile_origin: [i32; 2],
        subtile_size: [i32; 2],
        cells: Option<&'a [u16]>,
        near: &'a [Id],
    ) -> Option<Self> {
        let [width, height] = subtile_size;
        if width <= 0 || height <= 0 {
            return None;
        }
        let end = offset_point(subtile_origin, subtile_size)?;
        let cell_count = width.checked_mul(height)? as usize;
        if cells.is_some_and(|cells| cells.len() != cell_count) {
            return None;
        }
        Some(Self {
            id,
            origin: subtile_origin,
            end,
            size: subtile_size,
            cells,
            near,
        })
    }

    fn contains(&self, point: [i32; 2]) -> bool {
        (self.origin[0]..self.end[0]).contains(&point[0])
            && (self.origin[1]..self.end[1]).contains(&point[1])
    }

    /// The caller has already resolved this coordinate against the room bounds.
    fn cell_at(&self, [x, y]: [i32; 2]) -> Option<u16> {
        let x = (x - self.origin[0]) as usize;
        let y = (y - self.origin[1]) as usize;
        self.cells?.get(y * self.size[0] as usize + x).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnPlacement<Id> {
    pub room: Id,
    pub subtile: [i32; 2],
}

pub(crate) struct InitialSpawnCollision<'a, Id> {
    rooms: &'a [SpawnRoom<'a, Id>],
}

impl<'a, Id: Copy + Eq> InitialSpawnCollision<'a, Id> {
    /// Keep the room builder's neighbor order and omit empty slots.
    /// Each identity must resolve unambiguously.
    pub(crate) fn new(rooms: &'a [SpawnRoom<'a, Id>]) -> Option<Self> {
        let collision = Self { rooms };
        for (index, room) in rooms.iter().enumerate() {
            if rooms[..index].iter().any(|other| other.id == room.id)
                || room.near.iter().any(|&id| collision.room(id).is_none())
            {
                return None;
            }
        }
        Some(collision)
    }

    /// The marker selector supplies the original room and its world tile.
    pub(crate) fn select(&self, start: Id, spawn_tile: [i32; 2]) -> Option<SpawnPlacement<Id>> {
        let to_subtile = |tile: i32| {
            tile.checked_mul(SUBTILES_PER_TILE as i32)?
                .checked_add(SPAWN_TILE_OFFSET)
        };
        let desired = [to_subtile(spawn_tile[0])?, to_subtile(spawn_tile[1])?];
        self.select_at_subtile(start, desired)
    }

    /// Missing or exhausted placement returns no room and leaves caller state intact.
    pub(crate) fn select_at_subtile(
        &self,
        start: Id,
        desired: [i32; 2],
    ) -> Option<SpawnPlacement<Id>> {
        let start = self.room(start)?;
        // A missing desired room leaves the search without an anchor.
        let cursor = self.room_at(start, desired)?;
        let subtile = if self.cross_mask(cursor, desired) == 0 {
            desired
        } else {
            self.find_free_subtile(cursor, desired)?
        };

        // Resolve the winning cell again from the original marker room.
        let room = self.room_at(start, subtile)?.id;
        Some(SpawnPlacement { room, subtile })
    }

    fn room(&self, id: Id) -> Option<&'a SpawnRoom<'a, Id>> {
        self.rooms.iter().find(|room| room.id == id)
    }

    fn room_at(
        &self,
        anchor: &'a SpawnRoom<'a, Id>,
        point: [i32; 2],
    ) -> Option<&'a SpawnRoom<'a, Id>> {
        if anchor.contains(point) {
            return Some(anchor);
        }
        anchor
            .near
            .iter()
            .filter_map(|&id| self.room(id))
            .find(|room| room.contains(point))
    }

    fn cross_mask(&self, room: &'a SpawnRoom<'a, Id>, point: [i32; 2]) -> u16 {
        // A missing grid or a room only one cell wide or high returns the full mask.
        // A missing cell across a room edge contributes the unmasked invalid value.
        if room.cells.is_none() || room.size.contains(&1) {
            return PLAYER_SPAWN_MASK;
        }
        PLAYER_CROSS.into_iter().fold(0, |mask, offset| {
            let cell = offset_point(point, offset)
                .and_then(|point| self.room_at(room, point)?.cell_at(point));
            mask | cell.map_or(COLLISION_INVALID, |cell| cell & PLAYER_SPAWN_MASK)
        })
    }

    fn find_free_subtile(
        &self,
        mut cursor: &'a SpawnRoom<'a, Id>,
        desired: [i32; 2],
    ) -> Option<[i32; 2]> {
        // Visit both X edges for each Y, then both Y edges for each interior X.
        // The distance limit is exclusive.
        for radius in 1..SEARCH_DISTANCE {
            let sides = (-radius..=radius).flat_map(|y| [[-radius, y], [radius, y]]);
            let ends = (1 - radius..radius).flat_map(|x| [[x, -radius], [x, radius]]);
            let mut best = None;
            let mut best_distance = i32::MAX;
            for offset in sides.chain(ends) {
                // A coordinate outside the signed grid domain cannot own a cell.
                let Some(point) = offset_point(desired, offset) else {
                    continue;
                };
                let Some(room) = self.room_at(cursor, point) else {
                    continue;
                };
                cursor = room;

                if self.cross_mask(room, point) == 0 {
                    let distance = offset[0].abs() + offset[1].abs();
                    if distance < best_distance {
                        best = Some(point);
                        best_distance = distance;
                    }
                }
            }

            if let Some(point) = best {
                // A blocked candidate can still move the cursor. Resolve the winner from
                // the final cursor, even when it has moved out of reach.
                return self.room_at(cursor, point).map(|_| point);
            }
        }
        None
    }
}

fn offset_point([x, y]: [i32; 2], [dx, dy]: [i32; 2]) -> Option<[i32; 2]> {
    Some([x.checked_add(dx)?, y.checked_add(dy)?])
}
