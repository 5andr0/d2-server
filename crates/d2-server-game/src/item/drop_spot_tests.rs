//! Check drop placement on synthetic maps. Start at the offset cell when available and require both
//! a free cell (0x3E01) and a clear field walk (0x801).
//!
//! Each ring visits the left and right columns before the remaining top and bottom cells. Only a
//! strictly shorter distance replaces the best candidate. Thus the left midpoint wins ties at
//! distance 1 on the first ring and distance 2 on the second. With no free cell, ordinary drops
//! keep the start and gold piles stop.

use super::*;
use crate::path::RoomGrid;
use crate::world::free_coords::ExpField;

const ROOM: usize = 1;
const WALL: u16 = 0x1;
const MISSILE_BARRIER: u16 = 0x4;
const PLAYER: u16 = 0x80;
const MONSTER: u16 = 0x100;
const OBJECT: u16 = 0x400;
const DOOR: u16 = 0x800;

/// Room 1 open from (0, 0) to (99, 99).
fn area() -> CollisionMap {
    open_area(ROOM, (0, 0), 100)
}

fn set(map: &mut CollisionMap, cells: &[(i32, i32)], flag: u16) {
    for &(x, y) in cells {
        map.add_vector(Some(ROOM), x, y, 1, 1, flag);
    }
}

fn spot(map: &CollisionMap, unit: (i32, i32)) -> Option<(RoomId, (i32, i32))> {
    find_best_spot_to_spawn_item(map, None, Some(ROOM), unit)
}

/// Each cell of the 0x100 by 0x100 field points one step toward the center. The center uses 8.
fn toward_origin_field() -> ExpField {
    const SIZE: i32 = 0x100;
    let mut bytes = Vec::with_capacity(10 + (SIZE * SIZE) as usize);
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes.extend_from_slice(&(SIZE as u32).to_le_bytes());
    bytes.extend_from_slice(&(SIZE as u32).to_le_bytes());
    for row in 0..SIZE {
        for col in 0..SIZE {
            let (dx, dy) = (col - SIZE / 2, row - SIZE / 2);
            let step = match (-dx.signum(), -dy.signum()) {
                (0, -1) => 0,
                (1, -1) => 1,
                (1, 0) => 2,
                (1, 1) => 3,
                (0, 1) => 4,
                (-1, 1) => 5,
                (-1, 0) => 6,
                (-1, -1) => 7,
                _ => 8,
            };
            bytes.push(step);
        }
    }
    ExpField::parse(&bytes).expect("crafted field")
}

#[test]
fn the_free_shifted_start_is_the_spot() {
    assert_eq!(spot(&area(), (50, 50)), Some((ROOM, (52, 53))));
}

#[test]
fn a_shifted_start_outside_every_room_falls_back_to_the_unit_cell() {
    // Room 1 covers x, y in 0..=51: (52, 53) has no room, the unit cell (50, 50) is free.
    let map = open_area(ROOM, (0, 0), 52);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (50, 50))));
}

#[test]
fn the_first_ring_keeps_the_first_strictly_nearest_cell() {
    let mut map = area();
    // Start (52, 53) taken by an item: the column pass's first distance-1 cell (51, 53).
    block_item(&mut map, Some(ROOM), (52, 53));
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (51, 53))));
    // (51, 53) taken: the column pass's second distance-1 cell (53, 53).
    set(&mut map, &[(51, 53)], OBJECT);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (53, 53))));
    // Both column cells taken: the row pass's (52, 52) beats (52, 54).
    set(&mut map, &[(53, 53)], WALL);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (52, 52))));
    // Every distance-1 cell taken: the first distance-2 cell of the column pass (51, 52).
    set(&mut map, &[(52, 52), (52, 54)], DOOR);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (51, 52))));
}

#[test]
fn the_second_ring_starts_after_a_full_first_ring() {
    let mut map = area();
    let ring1 = [(51, 52), (53, 52), (51, 53), (53, 53), (51, 54), (53, 54), (52, 52), (52, 54)];
    set(&mut map, &[(52, 53)], WALL);
    set(&mut map, &ring1, ITEM_COLLISION);
    // Ring 2's first distance-2 cell: (sx - 2, sy).
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (50, 53))));
    // Taken: its mirror (sx + 2, sy) comes next in the same column-pass row.
    set(&mut map, &[(50, 53)], WALL);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (54, 53))));
    // Both taken: the row pass's (sx, sy - 2).
    set(&mut map, &[(54, 53)], WALL);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (52, 51))));
}

#[test]
fn only_the_spawn_item_mask_blocks_a_cell() {
    let mut map = area();
    // 0x3E01 holds walls, items, objects, doors, 0x1000 and 0x2000, not players, monsters or
    // missile barriers: those cells still take the item.
    set(&mut map, &[(52, 53)], MONSTER | PLAYER | MISSILE_BARRIER);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (52, 53))));
    for flag in [WALL, ITEM_COLLISION, OBJECT, DOOR, 0x1000, 0x2000] {
        let mut map = area();
        set(&mut map, &[(52, 53)], flag);
        assert_eq!(spot(&map, (50, 50)), Some((ROOM, (51, 53))), "flag {flag:#x}");
    }
}

#[test]
fn without_a_free_cell_the_drop_keeps_its_start_and_gold_piles_stop() {
    // A walled room preserves the ordinary drop's start but stops gold placement.
    let mut map = open_area(ROOM, (40, 40), 20);
    for x in 40..60 {
        for y in 40..60 {
            map.add_vector(Some(ROOM), x, y, 1, 1, WALL);
        }
    }
    assert_eq!(find_best_spot_to_spawn_item(&map, None, Some(ROOM), (50, 50)), Some((ROOM, (52, 53))));
    assert_eq!(gold_pile_spot(&map, None, Some(ROOM), (50, 50)), None);
    // A unit outside every room: no start room, no ring room, nothing.
    assert_eq!(find_best_spot_to_spawn_item(&map, None, None, (500, 500)), None);
}

#[test]
fn the_search_crosses_into_adjacent_rooms() {
    // Room 0: x 0..=51; room 1: x 52..=99; each lists the other as near.
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(0, 0, 52, 100, false));
    map.add_room(RoomGrid::new(52, 0, 48, 100, false));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    // The unit stands in room 0; (52, 53) lies in room 1.
    assert_eq!(find_best_spot_to_spawn_item(&map, None, Some(0), (50, 50)), Some((1, (52, 53))));
    // Taken: the ring's (51, 53) lies back in room 0, found through room 1's near list.
    block_item(&mut map, Some(1), (52, 53));
    assert_eq!(map.cell_mask_or_blocked(Some(1), 52, 53, 0xFFFF), ITEM_COLLISION);
    assert_eq!(find_best_spot_to_spawn_item(&map, None, Some(0), (50, 50)), Some((0, (51, 53))));
    // Without room 1 in room 0's near list the shifted start has no room: the unit cell.
    map.adjacent = vec![vec![0], vec![1]];
    assert_eq!(find_best_spot_to_spawn_item(&map, None, Some(0), (50, 50)), Some((0, (50, 50))));
}

#[test]
fn the_field_walk_to_the_unit_rejects_a_cell_behind_a_wall() {
    let field = toward_origin_field();
    let mut map = area();
    block_item(&mut map, Some(ROOM), (52, 53));
    // The walk from (51, 53) to (50, 50): (51, 53), (50, 52), (50, 51), then the target.
    // A wall at (50, 52) (0x1 in 0x801) rejects (51, 53). (51, 52) walks (51, 52), (50, 51):
    // clear, distance 2. (53, 52) is clear but not nearer. (53, 53) walks (53, 53), (52, 52),
    // (51, 51): clear, distance 1, the result.
    set(&mut map, &[(50, 52)], WALL);
    assert_eq!(find_best_spot_to_spawn_item(&map, Some(&field), Some(ROOM), (50, 50)), Some((ROOM, (53, 53))));
    // Without the field the wall is off the candidate cells: (51, 53).
    assert_eq!(find_best_spot_to_spawn_item(&map, None, Some(ROOM), (50, 50)), Some((ROOM, (51, 53))));
    // Items (0x200) are not in the walk's 0x801 mask: an item at (50, 52) does not reject it.
    let mut map = area();
    block_item(&mut map, Some(ROOM), (52, 53));
    block_item(&mut map, Some(ROOM), (50, 52));
    assert_eq!(find_best_spot_to_spawn_item(&map, Some(&field), Some(ROOM), (50, 50)), Some((ROOM, (51, 53))));
}

#[test]
fn try_drop_treasure_tests_the_victim_cell_against_walls_and_doors() {
    let mut map = area();
    set(&mut map, &[(10, 10)], ITEM_COLLISION);
    set(&mut map, &[(11, 10)], MONSTER);
    set(&mut map, &[(12, 10)], WALL);
    set(&mut map, &[(13, 10)], DOOR);
    assert!(!treasure_cell_blocked(&map, Some(ROOM), (10, 10)), "items are not in 0x801");
    assert!(!treasure_cell_blocked(&map, Some(ROOM), (11, 10)));
    assert!(treasure_cell_blocked(&map, Some(ROOM), (12, 10)));
    assert!(treasure_cell_blocked(&map, Some(ROOM), (13, 10)));
    // A missing room returns the invalid mask.
    assert!(treasure_cell_blocked(&map, Some(ROOM), (500, 500)));
}

#[test]
fn a_released_item_cell_takes_the_next_drop() {
    let mut map = area();
    set(&mut map, &[(52, 53)], MONSTER);
    block_item(&mut map, Some(ROOM), (52, 53));
    assert_eq!(map.cell_mask_or_blocked(Some(ROOM), 52, 53, 0xFFFF), MONSTER | ITEM_COLLISION);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (51, 53))));
    // Removing an item clears only the item bit.
    unblock_item(&mut map, Some(ROOM), (52, 53));
    assert_eq!(map.cell_mask_or_blocked(Some(ROOM), 52, 53, 0xFFFF), MONSTER);
    assert_eq!(spot(&map, (50, 50)), Some((ROOM, (52, 53))));
}

#[test]
fn a_room_id_the_map_does_not_hold_resolves_through_the_cell() {
    let mut map = area();
    // Room 7 is not a map room: the search, the stamp and its release use room 1 at the cell.
    assert_eq!(find_best_spot_to_spawn_item(&map, None, map_room(&map, Some(7), (50, 50)), (50, 50)), Some((ROOM, (52, 53))));
    block_item(&mut map, Some(7), (52, 53));
    assert_eq!(map.cell_mask_or_blocked(Some(ROOM), 52, 53, 0xFFFF), ITEM_COLLISION);
    unblock_item(&mut map, Some(7), (52, 53));
    assert_eq!(map.cell_mask_or_blocked(Some(ROOM), 52, 53, 0xFFFF), 0);
    // A map room holding the cell is kept; a map room that does not hold it (room 0 is empty)
    // resolves through the cell.
    assert_eq!(map_room(&map, Some(ROOM), (50, 50)), Some(ROOM));
    assert_eq!(map_room(&map, Some(0), (50, 50)), Some(ROOM));
}
