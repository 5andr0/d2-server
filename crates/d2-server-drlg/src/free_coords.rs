//! Find free subtiles by scanning rings around a point. An optional direction field
//! also checks the route from each candidate toward a fixed origin.

#![cfg_attr(not(test), allow(dead_code))]

use std::io;

use crate::path::{CollisionMap, RoomId};

/// Archive member containing the expansion direction field.
pub const EXPFIELD_MEMBER: &str = r"DATA\GLOBAL\expfield.d2";

/// Direction bytes 0 through 7 select a step. Value 8 marks the target.
const STEP_DX: [i32; 9] = [0, 1, 1, 1, 0, -1, -1, -1, 0];
const STEP_DY: [i32; 9] = [-1, -1, 0, 1, 1, 1, 0, -1, 0];
/// Packed header size in bytes for a u16 tag followed by u32 height and width.
const HEADER: usize = 10;
/// Field rows have a fixed stride of 0x100 bytes.
const STRIDE: i32 = 0x100;

/// Direction bytes and half extents for centering the field on an origin.
#[derive(Clone, Debug)]
pub struct ExpField {
    data: Vec<u8>,
    half_width: i32,
    half_height: i32,
}

impl ExpField {
    /// Read the dimensions and copy the declared field bytes.
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        let header = bytes.get(..HEADER).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "expfield.d2 header"))?;
        let height = u32::from_le_bytes(header[2..6].try_into().unwrap());
        let width = u32::from_le_bytes(header[6..10].try_into().unwrap());
        let size = (width as usize).checked_mul(height as usize).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "expfield.d2 size"))?;
        let data = bytes.get(HEADER..HEADER + size).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "expfield.d2 truncated"))?.to_vec();
        Ok(Self { data, half_width: (width as i32) >> 1, half_height: (height as i32) >> 1 })
    }

    /// The table byte the step reads; an index outside the table reads as the target (8).
    fn value(&self, origin: [i32; 2], x: i32, y: i32) -> usize {
        let index = self.half_width + ((y - origin[1] + self.half_height) * STRIDE - origin[0]) + x;
        usize::try_from(index).ok().and_then(|index| self.data.get(index)).map_or(8, |&v| usize::from(v).min(8))
    }

    /// Take one step and return whether the new cell is short of the target.
    fn step(&self, origin: [i32; 2], x: &mut i32, y: &mut i32) -> bool {
        let value = self.value(origin, *x, *y);
        *x += STEP_DX[value];
        *y += STEP_DY[value];
        self.value(origin, *x, *y) != 8
    }

    /// Check the starting cell and each intermediate cell on the walk toward `origin`.
    pub(crate) fn trace_blocked<C: FreeCells>(&self, map: &mut C, origin: [i32; 2], room: Option<C::Room>, mut x: i32, mut y: i32, mask: u16) -> bool {
        if room.is_none() {
            return false;
        }
        if map.cell_mask_or_blocked(room, x, y, mask) != 0 {
            return true;
        }
        while self.step(origin, &mut x, &mut y) {
            if map.cell_mask_or_blocked(room, x, y, mask) != 0 {
                return true;
            }
        }
        false
    }
}

/// Room lookup and collision checks needed for the search.
pub(crate) trait FreeCells {
    type Room: Copy;
    fn free_better_room(&mut self, room: Option<Self::Room>, x: i32, y: i32) -> Option<Self::Room>;
    fn block_all_width(&mut self, room: Option<Self::Room>, x: i32, y: i32, size: i32, mask: u16) -> u16;
    fn cell_mask_or_blocked(&mut self, room: Option<Self::Room>, x: i32, y: i32, mask: u16) -> u16;
}

/// The area's [`CollisionMap`] as [`FreeCells`].
pub(crate) struct MapCells<'m>(pub(crate) &'m CollisionMap);

impl FreeCells for MapCells<'_> {
    type Room = RoomId;
    fn free_better_room(&mut self, room: Option<RoomId>, x: i32, y: i32) -> Option<RoomId> {
        self.0.find_better_nearby_room(room, x, y)
    }
    fn block_all_width(&mut self, room: Option<RoomId>, x: i32, y: i32, size: i32, mask: u16) -> u16 {
        self.0.block_all_width(room, x, y, size, mask)
    }
    fn cell_mask_or_blocked(&mut self, room: Option<RoomId>, x: i32, y: i32, mask: u16) -> u16 {
        self.0.cell_mask_or_blocked(room, x, y, mask)
    }
}

/// The optional field path of a search: the table and the point the walk leads to.
#[derive(Clone, Copy)]
pub struct FieldPath<'f> {
    pub field: &'f ExpField,
    pub origin: [i32; 2],
    pub mask: u16,
}

/// Keep a free start or write the closest candidate from the first free ring to `point`.
/// Equal scores favor the first cell visited. With `allow_neighbours`, an exhausted
/// search still tries to resolve the unchanged point from the last room visited.
#[allow(clippy::too_many_arguments)]
pub fn get_free_coordinates(
    map: &CollisionMap,
    room: Option<RoomId>,
    point: &mut [i32; 2],
    field: Option<FieldPath<'_>>,
    size: i32,
    mask: u16,
    allow_neighbours: bool,
    max_distance: i32,
    inc: i32,
) -> Option<RoomId> {
    get_free_coordinates_in(&mut MapCells(map), room, point, field, size, mask, allow_neighbours, max_distance, inc)
}

/// [`get_free_coordinates`] over any [`FreeCells`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn get_free_coordinates_in<C: FreeCells>(
    map: &mut C,
    room: Option<C::Room>,
    point: &mut [i32; 2],
    field: Option<FieldPath<'_>>,
    size: i32,
    mask: u16,
    allow_neighbours: bool,
    max_distance: i32,
    inc: i32,
) -> Option<C::Room> {
    let [start_x, start_y] = *point;
    let clear = |map: &mut C, room: Option<C::Room>, x: i32, y: i32| match field {
        Some(path) => !path.field.trace_blocked(map, path.origin, room, x, y, path.mask),
        None => true,
    };
    let mut room = map.free_better_room(room, point[0], point[1]);
    if room.is_some() && map.block_all_width(room, point[0], point[1], size, mask) == 0 && clear(map, room, point[0], point[1]) {
        return room;
    }
    let mut best = -1;
    if max_distance > 1 {
        let (mut y_top, mut y_low) = (start_y + 1, start_y - 1);
        let (mut step_neg, mut step_pos) = (-2, 2);
        let mut radius = 1;
        let (mut x_left, mut x_right) = (start_x, start_x);
        loop {
            best = -1;
            // The left and right columns of the ring.
            if y_low <= y_top {
                let mut delta_y = -start_x - 1 + x_left;
                let mut delta_y_mirror = radius;
                let mut y = y_low;
                loop {
                    let mut x = x_left - 1;
                    if x <= x_right + 1 {
                        let mut delta_x = x - start_x;
                        let mut delta_x_mirror = start_x - x;
                        loop {
                            if let Some(found) = map.free_better_room(room, x, y) {
                                let check = map.block_all_width(Some(found), x, y, size, mask);
                                room = Some(found);
                                if check == 0 && clear(map, room, x, y) {
                                    let dx = if delta_x < 0 { delta_x_mirror } else { delta_x };
                                    let dy = if delta_y < 0 { delta_y_mirror } else { delta_y };
                                    if best == -1 || dy + dx < best {
                                        *point = [x, y];
                                        best = dy + dx;
                                    }
                                }
                            }
                            delta_x += step_pos;
                            delta_x_mirror += step_neg;
                            x += step_pos;
                            if x > x_right + 1 {
                                break;
                            }
                        }
                    }
                    delta_y += inc;
                    delta_y_mirror -= inc;
                    y += inc;
                    if y > y_top {
                        break;
                    }
                }
            }
            // The top and bottom rows of the ring.
            if x_left <= x_right {
                let mut delta_x = -start_x + x_left;
                let mut delta_x_mirror = radius - 1;
                let mut x = x_left;
                loop {
                    if y_low <= y_top {
                        let mut delta_y = y_low - start_y;
                        let mut delta_y_mirror = start_y - y_low;
                        let mut y = y_low;
                        loop {
                            if let Some(found) = map.free_better_room(room, x, y) {
                                let check = map.block_all_width(Some(found), x, y, size, mask);
                                room = Some(found);
                                if check == 0 && clear(map, room, x, y) {
                                    let dx = if delta_x < 0 { delta_x_mirror } else { delta_x };
                                    let dy = if delta_y < 0 { delta_y_mirror } else { delta_y };
                                    if best == -1 || dy + dx < best {
                                        *point = [x, y];
                                        best = dy + dx;
                                    }
                                }
                            }
                            delta_y_mirror += step_neg;
                            delta_y += step_pos;
                            y += step_pos;
                            if y > y_top {
                                break;
                            }
                        }
                    }
                    delta_x += inc;
                    delta_x_mirror -= inc;
                    x += inc;
                    if x > x_right {
                        break;
                    }
                }
            }
            if best != -1 {
                break;
            }
            radius += inc;
            y_top += inc;
            x_left -= inc;
            y_low -= inc;
            step_pos += inc * 2;
            step_neg -= inc * 2;
            x_right += inc;
            if 1 - start_x + x_right >= max_distance {
                break;
            }
        }
    }
    if best != -1 || allow_neighbours {
        return map.free_better_room(room, point[0], point[1]);
    }
    None
}

/// Search in unit steps with optional room lookup on exhaustion.
pub fn with_neighbour_rooms(map: &CollisionMap, room: Option<RoomId>, point: &mut [i32; 2], size: i32, mask: u16, allow: bool) -> Option<RoomId> {
    get_free_coordinates(map, room, point, None, size, mask, allow, 0x32, 1)
}

/// Scan rings at the given increment and return `None` on exhaustion.
pub fn with_increment(map: &CollisionMap, room: Option<RoomId>, point: &mut [i32; 2], size: i32, mask: u16, inc: i32) -> Option<RoomId> {
    get_free_coordinates(map, room, point, None, size, mask, false, 0x32, inc)
}

/// Require a clear field path in addition to a free footprint.
#[allow(clippy::too_many_arguments)]
pub fn with_field(
    map: &CollisionMap,
    room: Option<RoomId>,
    point: &mut [i32; 2],
    field: &ExpField,
    origin: [i32; 2],
    size: i32,
    mask: u16,
    field_mask: u16,
    allow: bool,
) -> Option<RoomId> {
    get_free_coordinates(map, room, point, Some(FieldPath { field, origin, mask: field_mask }), size, mask, allow, 0x32, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::RoomGrid;

    fn open_room(x0: i32, y0: i32, w: i32, h: i32) -> CollisionMap {
        let mut map = CollisionMap::default();
        map.add_room(RoomGrid::new(x0, y0, w, h, false));
        map.adjacent = vec![vec![0]];
        map
    }

    /// A free start cell is kept.
    #[test]
    fn a_free_start_cell_is_kept() {
        let map = open_room(0, 0, 20, 20);
        let mut point = [10, 10];
        assert_eq!(with_neighbour_rooms(&map, Some(0), &mut point, 3, 0x1c09, false), Some(0));
        assert_eq!(point, [10, 10]);
    }

    /// A blocked start: the ring around it. The column pass (x = sx-1 and sx+1 for y = sy-1..sy+1)
    /// runs first; its y term starts at `-sx - 1 + xLeft` = -1 (mirror 1) and steps by one, so the
    /// rows give 1, 0, 1. (sx-1, sy-1) takes 1 + 1, then (sx-1, sy) takes 1 + 0. The row pass's
    /// (sx, sy-1) also gives 1 and does not replace it (strictly smaller only).
    #[test]
    fn a_blocked_start_takes_the_nearest_ring_cell_in_scan_order() {
        let mut map = open_room(0, 0, 20, 20);
        *map.cell_at_mut(10, 10).unwrap() = 1;
        let mut point = [10, 10];
        let room = get_free_coordinates(&map, Some(0), &mut point, None, 1, 1, false, 0x32, 1);
        assert_eq!(room, Some(0));
        assert_eq!(point, [9, 10]);
    }

    /// No free cell within the maximum distance: `None` unless neighbour rooms are allowed.
    #[test]
    fn no_free_cell_without_allow_is_none() {
        let mut map = open_room(0, 0, 4, 4);
        for y in 0..4 {
            for x in 0..4 {
                *map.cell_at_mut(x, y).unwrap() = 1;
            }
        }
        let mut point = [1, 1];
        assert_eq!(get_free_coordinates(&map, Some(0), &mut point, None, 1, 1, false, 4, 1), None);
        let mut point = [1, 1];
        assert_eq!(get_free_coordinates(&map, Some(0), &mut point, None, 1, 1, true, 4, 1), Some(0));
    }

    /// The field step walks towards the origin along the table's direction bytes and stops on 8.
    #[test]
    fn the_field_trace_stops_on_a_blocked_step() {
        // A 0x100 x 3 table: the middle row points west (value 6: dx -1) except the centre (8).
        let (w, h) = (0x100u32, 3u32);
        let mut bytes = vec![0u8; HEADER + (w * h) as usize];
        bytes[2..6].copy_from_slice(&h.to_le_bytes());
        bytes[6..10].copy_from_slice(&w.to_le_bytes());
        for x in 0..w as usize {
            bytes[HEADER + 0x100 + x] = if x == 0x80 { 8 } else { 6 };
        }
        let field = ExpField::parse(&bytes).unwrap();
        let mut map = open_room(0, 0, 40, 40);
        // From (14, 10) towards the origin (10, 10): steps to 13, 12, 11, 10 (the target).
        assert!(!field.trace_blocked(&mut MapCells(&map), [10, 10], Some(0), 14, 10, 1));
        *map.cell_at_mut(12, 10).unwrap() = 1;
        assert!(field.trace_blocked(&mut MapCells(&map), [10, 10], Some(0), 14, 10, 1));
    }
}
