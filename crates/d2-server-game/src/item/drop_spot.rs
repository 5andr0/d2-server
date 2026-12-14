//! Search from `(x + 2, y + 3)` when a room contains it, otherwise from the unit's cell. Ordinary
//! drops keep the starting cell if the search fails. Gold piles stop instead and reuse the last
//! room on each successful placement.
//!
//! Each ground item blocks a single cell with mask 0x200 until pickup or despawn.

use crate::path::{CollisionMap, RoomId};
use crate::world::free_coords::{ExpField, FieldPath, get_free_coordinates};

/// Block walls, items, objects, doors, units and pets.
pub(crate) const SPAWN_ITEM_COLLISION: u16 = 0x3E01;
/// Field path mask, also checked at the victim's cell.
pub(crate) const COLLISION_ITEMS: u16 = 0x801;
/// Collision bit for a ground item.
pub(crate) const ITEM_COLLISION: u16 = 0x200;
/// Maximum search distance.
const MAX_DISTANCE: i32 = 0x32;

/// Return the chosen room and cell. Skip the drop if no room contains the result.
pub(crate) fn find_best_spot_to_spawn_item(map: &CollisionMap, field: Option<&ExpField>, room: Option<RoomId>, point: (i32, i32)) -> Option<(RoomId, (i32, i32))> {
    spot_search(map, field, room, point, true)
}

/// Start in the previous pile's room or the unit's for the first pile. Stop if no cell is free.
pub(crate) fn gold_pile_spot(map: &CollisionMap, field: Option<&ExpField>, room: Option<RoomId>, unit_pos: (i32, i32)) -> Option<(RoomId, (i32, i32))> {
    spot_search(map, field, room, unit_pos, false)
}

fn spot_search(map: &CollisionMap, field: Option<&ExpField>, room: Option<RoomId>, point: (i32, i32), allow: bool) -> Option<(RoomId, (i32, i32))> {
    let shifted = (point.0 + 2, point.1 + 3);
    let start = if map.find_better_nearby_room(room, shifted.0, shifted.1).is_some() { shifted } else { point };
    let mut out = [start.0, start.1];
    // The search's own room argument stays the unit's room; the field path leads to its cell.
    let path = field.map(|field| FieldPath { field, origin: [point.0, point.1], mask: COLLISION_ITEMS });
    let found = get_free_coordinates(map, room, &mut out, path, 1, SPAWN_ITEM_COLLISION, allow, MAX_DISTANCE, 1)?;
    Some((found, (out[0], out[1])))
}

/// Prefer the unit's room if it contains the cell. Resolve synthetic or mismatched room IDs by
/// position.
pub(crate) fn map_room(map: &CollisionMap, room: Option<RoomId>, pos: (i32, i32)) -> Option<RoomId> {
    room.filter(|&r| map.rooms.get(r).is_some_and(|g| g.contains(pos.0, pos.1))).or_else(|| map.room_at(pos.0, pos.1))
}

/// Mark the item's cell as occupied.
pub(crate) fn block_item(map: &mut CollisionMap, room: Option<RoomId>, pos: (i32, i32)) {
    let room = map_room(map, room, pos);
    map.add_vector(room, pos.0, pos.1, 1, 1, ITEM_COLLISION);
}

/// Clear only the item bit in the occupied cell.
pub(crate) fn unblock_item(map: &mut CollisionMap, room: Option<RoomId>, pos: (i32, i32)) {
    let room = map_room(map, room, pos);
    map.remove_vector(room, pos.0, pos.1, 1, 1, ITEM_COLLISION);
}

/// Treat a missing room or grid as blocked when testing the victim's cell.
pub(crate) fn treasure_cell_blocked(map: &CollisionMap, room: Option<RoomId>, pos: (i32, i32)) -> bool {
    map.cell_mask_or_blocked(room, pos.0, pos.1, COLLISION_ITEMS) != 0
}

/// An open test area: global room `room` is a wall-free `size` x `size` grid at `origin`; the
/// rooms below it hold no cells. Ground item tests place and search inside it.
#[cfg(test)]
pub(crate) fn open_area(room: usize, origin: (i32, i32), size: i32) -> CollisionMap {
    let mut map = CollisionMap::default();
    for i in 0..=room {
        let (w, h) = if i == room { (size, size) } else { (0, 0) };
        map.add_room(crate::path::RoomGrid::new(origin.0, origin.1, w, h, false));
    }
    map.adjacent = (0..=room).map(|i| vec![i]).collect();
    map
}

#[cfg(test)]
#[path = "drop_spot_tests.rs"]
mod tests;
