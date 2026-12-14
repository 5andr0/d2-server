//! Line-of-sight collision between points or units. Unit checks shorten the
//! segment to account for the space each unit occupies.

use super::collision::{CollisionMap, RoomId};

/// Walk the room grids from `start` to `end`. On a matching cell or departure
/// from loaded rooms, write the stop cell to `end` and return true.
/// Reaching the destination unobstructed returns false.
pub fn test_line(map: &CollisionMap, room: Option<RoomId>, start: (i32, i32), end: &mut (i32, i32), mask: u32) -> bool {
    let (mut x1, y1) = start;
    let (x2, y2) = *end;
    // Keep the signs until the walk direction is known.
    let mut ddy = y2 - y1;
    let mut ddx = x2 - x1;
    let mut dir_x = 1;
    let mut dir_y = 1;
    let mut cur_y = y1;
    let blocked = |room: RoomId, x: i32, y: i32| -> bool {
        let g = &map.rooms[room];
        if !g.contains(x, y) {
            // Stop before indexing outside this grid.
            return true;
        }
        mask & u32::from(g.cells[((y - g.y0) * g.width + (x - g.x0)) as usize]) != 0
    };
    'report: {
        let Some(first) = room.filter(|r| *r < map.rooms.len()) else { break 'report };
        if ddx < 0 {
            ddx = -ddx;
            dir_x = -1;
        }
        if ddy < 0 {
            ddy = -ddy;
            dir_y = -1;
        }
        let bounds = |r: RoomId| {
            let g = &map.rooms[r];
            (g.x0, g.y0, g.x0 + g.width, g.y0 + g.height)
        };
        let mut current = first;
        let (mut xs, mut ys, mut xe, mut ye) = bounds(current);
        if x1 < xs || x1 >= xe || y1 < ys || y1 >= ye {
            let Some(r) = map.find_better_nearby_room(Some(first), x1, y1) else { break 'report };
            current = r;
            (xs, ys, xe, ye) = bounds(current);
            if x1 < xs || x1 >= xe || y1 < ys || y1 >= ye {
                break 'report;
            }
        }
        if ddx == 0 {
            if ddy == 0 {
                if !blocked(current, x1, y1) {
                    return false;
                }
                break 'report;
            }
            ddy += 1;
            loop {
                let mut rest = 0;
                if dir_y > 0 {
                    if y2 >= ye {
                        rest = ddy - (ye - cur_y);
                        ddy = ye - cur_y;
                    }
                } else if y2 < ys {
                    let span = cur_y + (1 - ys);
                    rest = ddy - span;
                    ddy = span;
                }
                for _ in 0..ddy {
                    if blocked(current, x1, cur_y) {
                        break 'report;
                    }
                    cur_y += dir_y;
                }
                if rest == 0 {
                    return false;
                }
                let Some(r) = map.find_better_nearby_room(Some(current), x1, cur_y) else { break 'report };
                current = r;
                (xs, ys, _, ye) = bounds(current);
                let xe_now = bounds(current).2;
                if x1 < xs || x1 >= xe_now || cur_y < ys || cur_y >= ye {
                    break 'report;
                }
                ddy = rest;
            }
        }
        if ddy == 0 {
            ddx += 1;
            loop {
                let mut rest = 0;
                if dir_x > 0 {
                    if x2 >= xe {
                        let span = xe - x1;
                        rest = ddx - span;
                        ddx = span;
                    }
                } else if x2 < xs {
                    let span = x1 - xs + 1;
                    rest = ddx - span;
                    ddx = span;
                }
                for _ in 0..ddx {
                    if blocked(current, x1, y1) {
                        break 'report;
                    }
                    x1 += dir_x;
                }
                if rest == 0 {
                    return false;
                }
                let Some(r) = map.find_better_nearby_room(Some(current), x1, y1) else { break 'report };
                current = r;
                (xs, ys, xe, ye) = bounds(current);
                if x1 < xs || x1 >= xe || y1 < ys || y1 >= ye {
                    break 'report;
                }
                ddx = rest;
            }
        }
        if ddx >= ddy {
            // X-major.
            let mut err = 0;
            loop {
                let x_bound = if dir_x < 0 { xs - 1 } else { xe };
                let y_bound = if dir_y < 0 { ys - 1 } else { ye };
                if cur_y >= ye {
                    break 'report;
                }
                loop {
                    if blocked(current, x1, cur_y) {
                        break 'report;
                    }
                    err += ddy;
                    x1 += dir_x;
                    if err >= ddx {
                        err -= ddx;
                        cur_y += dir_y;
                    }
                    if x1 == x_bound || cur_y == y_bound {
                        break;
                    }
                    if x1 == x2 + dir_x {
                        return false;
                    }
                }
                if x1 == x2 + dir_x {
                    return false;
                }
                let Some(r) = map.find_better_nearby_room(Some(current), x1, cur_y) else { break 'report };
                current = r;
                (xs, ys, xe, ye) = bounds(current);
                if x1 < xs || x1 >= xe || cur_y < ys || cur_y >= ye {
                    break 'report;
                }
            }
        }
        // Y-major. Moving right retains the previous X bound until the room changes.
        let mut err = 0;
        let mut x_bound = xe;
        loop {
            if dir_x < 0 {
                x_bound = xs - 1;
            }
            let y_bound = if dir_y < 0 { ys - 1 } else { ye };
            if cur_y >= ye {
                break 'report;
            }
            loop {
                if blocked(current, x1, cur_y) {
                    break 'report;
                }
                cur_y += dir_y;
                err += ddx;
                if err >= ddy {
                    err -= ddy;
                    x1 += dir_x;
                }
                if x1 == x_bound || cur_y == y_bound {
                    break;
                }
                if cur_y == y2 + dir_y {
                    return false;
                }
            }
            if cur_y == y2 + dir_y {
                return false;
            }
            let Some(r) = map.find_better_nearby_room(Some(current), x1, cur_y) else { break 'report };
            current = r;
            (xs, ys, xe, ye) = bounds(current);
            x_bound = xe;
            if x1 < xs || x1 >= xe || cur_y < ys || cur_y >= ye {
                break 'report;
            }
        }
    }
    *end = (x1, cur_y);
    true
}

/// Cap each size at two. Units closer than their combined sizes have no intervening
/// line to test. Otherwise shorten each end by its size along the major axis,
/// or along both axes on an exact diagonal.
#[allow(clippy::too_many_arguments)]
pub fn unit_line_collision(
    map: &CollisionMap,
    room: Option<RoomId>,
    (mut x1, mut y1): (i32, i32),
    size1: i32,
    (mut x2, y2): (i32, i32),
    size2: i32,
    mask: u32,
) -> bool {
    let a = size1.min(2);
    let b = size2.min(2);
    let mut ty = y2;
    let dx = (x2 - x1).abs();
    let dy = (ty - y1).abs();
    if dy + dx < a + b {
        return false;
    }
    'line: {
        if a == 0 && b == 0 {
            break 'line;
        }
        if dy <= dx {
            let (o1, o2) = if x2 > x1 { (a, -b) } else { (-a, b) };
            x1 += o1;
            x2 += o2;
            if dy < dx {
                break 'line;
            }
        }
        if ty > y1 {
            y1 += a;
            ty -= b;
        } else {
            y1 -= a;
            ty += b;
        }
    }
    let mut end = (x2, ty);
    test_line(map, room, (x1, y1), &mut end, mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::collision::RoomGrid;

    fn map_with(walls: &[(i32, i32)]) -> CollisionMap {
        let mut map = CollisionMap::default();
        let mut grid = RoomGrid::new(100, 100, 20, 20, false);
        for &(x, y) in walls {
            grid.cells[((y - 100) * 20 + (x - 100)) as usize] = 1;
        }
        map.add_room(grid);
        map.add_room(RoomGrid::new(120, 100, 20, 20, false));
        map
    }

    // The X-major loop tests before stepping, so it includes both endpoints.
    #[test]
    fn diagonal_and_shallow_lines() {
        // Cells: (100,100) (101,100) (102,101) (103,101) (104,102) (105,102) (106,103) ...
        let map = map_with(&[(105, 103)]);
        let mut end = (110, 105);
        assert!(!test_line(&map, Some(0), (100, 100), &mut end, 1), "(105,103) is off the line");
        let map = map_with(&[(106, 103)]);
        let mut end = (110, 105);
        assert!(test_line(&map, Some(0), (100, 100), &mut end, 1));
        assert_eq!(end, (106, 103));
        let mut end = (110, 100);
        assert!(!test_line(&map, Some(0), (100, 100), &mut end, 1));
        assert_eq!(end, (110, 100), "a clear line keeps the destination");
    }

    #[test]
    fn horizontal_line_crosses_into_the_next_room() {
        let map = map_with(&[]);
        let mut end = (125, 110);
        assert!(!test_line(&map, Some(0), (110, 110), &mut end, 1));
        // Leaving every room reports the first cell outside.
        let mut end = (145, 110);
        assert!(test_line(&map, Some(0), (130, 110), &mut end, 1));
        assert_eq!(end, (140, 110));
    }

    #[test]
    fn vertical_line_and_single_cell() {
        let map = map_with(&[(103, 108)]);
        let mut end = (103, 115);
        assert!(test_line(&map, Some(0), (103, 101), &mut end, 1));
        assert_eq!(end, (103, 108));
        let mut end = (103, 108);
        assert!(test_line(&map, Some(0), (103, 108), &mut end, 1));
        let mut end = (104, 108);
        assert!(!test_line(&map, Some(0), (104, 108), &mut end, 1));
    }

    #[test]
    fn units_shorten_the_line_by_their_sizes() {
        // A wall next to the first unit is skipped by the size offset.
        let map = map_with(&[(101, 110)]);
        assert!(!unit_line_collision(&map, Some(0), (100, 110), 2, (110, 110), 2, 1));
        // Close units never collide.
        assert!(!unit_line_collision(&map, Some(0), (100, 110), 2, (102, 111), 2, 1));
        // A wall between them stops the line.
        let map = map_with(&[(105, 110)]);
        assert!(unit_line_collision(&map, Some(0), (100, 110), 2, (110, 110), 2, 1));
    }
}
