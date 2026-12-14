//! Dispatch path searches by type and handle directional walks and blocked targets.
use super::astar;
use super::collision::CollisionMap;
use super::direction::{direction_triplet, path_direction_triplet, weighted_distance, Point};
use super::dynamic::DynamicPath;
use super::tables::{GA_PATH_DIRECTION_STEP_DELTAS, GN_OBSTACLE_AVOIDANCE_XOFFSETS, G_PATH_DIRECTION_OFFSETS_X};
use super::wallfollow;
use super::{PathArg, UnitKind};

/// Dispatch a unit path search. Missile types 4, 10 and 14 yield no route here.
pub fn dispatch(
    arg: &mut PathArg,
    path: &mut DynamicPath,
    map: &CollisionMap,
    seed: Option<&mut [u32; 2]>,
) -> i32 {
    match arg.path_type {
        0 | 16 => astar::find_path_astar(arg, path, map, seed),
        1 => astar::find_path_astar_local_pool(arg, path, map),
        2 | 5 | 6 | 13 => find_path_toward(arg, path, map),
        3 => {
            path.point_index = 0;
            find_path_toward(arg, path, map)
        }
        7 => find_path_toward_with_astar_fallback(arg, path, map),
        8 => find_path_knockback(arg, path, map),
        9 => find_path_single_step(arg, path, map),
        11 => find_path_force_move(arg, path, map),
        12 => find_path_smoothed(arg, path, map),
        15 => wallfollow::find_path_toward_fallback(arg, path, map),
        _ => 0,
    }
}

fn add(p: Point, dx: i32, dy: i32) -> Point {
    [p[0].wrapping_add(dx as u16), p[1].wrapping_add(dy as u16)]
}

fn blocked(map: &CollisionMap, arg: &PathArg, p: Point) -> bool {
    map.block_player_type(arg.room, i32::from(p[0]), i32::from(p[1]), arg.pattern, arg.mask)
}

/// Each direction occupies two consecutive slots for X and Y.
fn dir_offset(dir: i32) -> (i32, i32) {
    let i = (dir as usize & 7) * 2;
    (G_PATH_DIRECTION_OFFSETS_X[i], G_PATH_DIRECTION_OFFSETS_X[i + 1])
}

/// Try directions in order. A missing third direction (0xff) ends the search
/// if the first two are blocked.
fn find_non_blocked_direction(map: &CollisionMap, arg: &PathArg, pos: Point, triplet: [i32; 3]) -> Option<i32> {
    for (i, &dir) in triplet.iter().enumerate() {
        if i == 2 && dir == 0xff {
            return None;
        }
        let (dx, dy) = dir_offset(dir);
        if !blocked(map, arg, add(pos, dx, dy)) {
            return Some(dir);
        }
    }
    None
}

/// Trace from `src` to `dst` with the path's room, pattern and movement mask.
/// On collision, set `dst` to the last free cell and return false.
pub fn raycast_bresenham_line(map: &CollisionMap, path: &DynamicPath, src: Point, dst: &mut Point) -> bool {
    let room = path.room;
    let pattern = path.collision_pattern;
    let mask = path.move_test_mask;
    let hit = |x: u16, y: u16| map.block_player_type(room, i32::from(x), i32::from(y), pattern, mask);
    let dx = i32::from(dst[0]) - i32::from(src[0]);
    let dy = i32::from(dst[1]) - i32::from(src[1]);
    let steps_x = dx.abs() + 1;
    let steps_y = dy.abs() + 1;
    let sx: u16 = if dx >= 0 { 1 } else { 0xffff };
    let sy: u16 = if dy >= 0 { 1 } else { 0xffff };
    let [mut cur_x, mut cur_y] = src;
    let [dst_x, dst_y] = *dst;
    if steps_x > steps_y {
        // dx == 0 cannot occur here.
        if cur_x == dst_x {
            return true;
        }
        let mut err = steps_y;
        loop {
            let prev = [cur_x, cur_y];
            cur_x = cur_x.wrapping_add(sx);
            if hit(cur_x, cur_y) {
                *dst = prev;
                return false;
            }
            err += steps_y;
            if err >= steps_x {
                cur_y = cur_y.wrapping_add(sy);
                err -= steps_x;
                if err > 0 && hit(cur_x, cur_y) {
                    *dst = prev;
                    return false;
                }
            }
            if cur_x == dst_x {
                return true;
            }
        }
    } else if steps_y <= steps_x {
        let mut prev_diag = src;
        loop {
            let prev = prev_diag;
            if cur_x == dst_x {
                return true;
            }
            let y = prev[1].wrapping_add(sy);
            cur_x = prev[0].wrapping_add(sx);
            prev_diag = [cur_x, y];
            if hit(cur_x, y) {
                *dst = prev;
                return false;
            }
        }
    } else {
        // dy == 0 cannot occur here.
        if cur_y == dst_y {
            return true;
        }
        let mut err = steps_x;
        loop {
            let prev = [cur_x, cur_y];
            cur_y = cur_y.wrapping_add(sy);
            if hit(cur_x, cur_y) {
                *dst = prev;
                return false;
            }
            err += steps_x;
            if err >= steps_y {
                cur_x = cur_x.wrapping_add(sx);
                err -= steps_y;
                if err > 0 && hit(cur_x, cur_y) {
                    *dst = prev;
                    return false;
                }
            }
            if cur_y == dst_y {
                return true;
            }
        }
    }
}

/// Clip the target to the reachable line. A stationary unit stays at its current subtile.
pub fn check_target_reachable(map: &CollisionMap, path: &mut DynamicPath, target: &mut Point) -> bool {
    if path.velocity == 0 {
        *target = path.subtile();
        return false;
    }
    path.advance_along_path_points(true, true);
    if path.velocity == 0 {
        *target = path.subtile();
        return false;
    }
    let src = path.subtile();
    raycast_bresenham_line(map, path, src, target)
}

fn push_point(path: &mut DynamicPath, count: &mut i32, p: Point) {
    path.set_point(*count, p);
    *count += 1;
}

/// Append smoothed waypoints and return the updated total.
pub fn smooth_path_points(arg: &PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    let max = arg.dist_max;
    let mut count = path.points;
    let mut src = arg.start;
    let dst = arg.target;
    let offset = path.dir_offset;
    let mut prev_dir: i32 = 0xff;
    let mut added = false;
    let mut iter = 0;
    if max > 0 {
        let mut cur;
        loop {
            cur = src;
            if src == dst {
                break;
            }
            added = false;
            let t = path_direction_triplet(src, dst);
            let triplet = [(t[0] + offset) & 7, (t[1] + offset) & 7, (t[2] + offset) & 7];
            let found = find_non_blocked_direction(map, arg, cur, triplet);
            match found {
                Some(dir) if (dir - 4) & 7 != prev_dir => {
                    let (dx, dy) = dir_offset(dir);
                    src = add(src, dx, dy);
                    if dir != prev_dir {
                        push_point(path, &mut count, cur);
                        added = true;
                    }
                    iter += 1;
                    prev_dir = dir;
                    if iter >= max {
                        break;
                    }
                }
                _ => {
                    if iter != 0 {
                        push_point(path, &mut count, cur);
                    }
                    path.points = count;
                    return count;
                }
            }
        }
        // Include the endpoint if the walk took a step without recording its final cell.
        cur = src;
        if !added && iter != 0 {
            push_point(path, &mut count, cur);
        }
    }
    path.points = count;
    count
}

/// Walk toward the target for types 2, 3, 5, 6 and 13.
pub fn find_path_toward(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    path.point_index = 0;
    path.points = 0;
    if path.dir_offset != 0 {
        return smooth_path_points(arg, path, map);
    }
    let mut pt_dst = arg.target;
    path.set_point(0, pt_dst);
    let reachable = check_target_reachable(map, path, &mut pt_dst);
    let pt_cur = pt_dst;
    if reachable {
        let mut count = path.points;
        push_point(path, &mut count, pt_dst);
        path.points = count;
        return count;
    }
    if weighted_distance(pt_dst, arg.target) <= i32::from(arg.ida) {
        let mut count = path.points;
        push_point(path, &mut count, pt_cur);
        path.points = count;
        return count;
    }
    let mut src = arg.start;
    // Both coordinates refer to the same endpoint here. Check whether the walk left the start.
    if src[0] != pt_cur[0] || src[1] != pt_dst[1] {
        let mut count = path.points;
        push_point(path, &mut count, pt_cur);
        path.points = count;
        src = pt_cur;
    }
    let max = arg.dist_max;
    let mut count = path.points;
    let dst = arg.target;
    let mut added = false;
    let mut iter = 0;
    if max > 0 {
        let mut prev_dir: i32 = 0xff;
        let mut cur;
        loop {
            cur = src;
            if src == dst {
                break;
            }
            added = false;
            let triplet = path_direction_triplet(src, dst);
            match find_non_blocked_direction(map, arg, cur, triplet) {
                Some(dir) if (dir - 4) & 7 != prev_dir => {
                    let (dx, dy) = dir_offset(dir);
                    src = add(src, dx, dy);
                    if dir != prev_dir {
                        if cur != arg.start {
                            push_point(path, &mut count, cur);
                        }
                        added = true;
                    }
                    iter += 1;
                    prev_dir = dir;
                    if iter >= max {
                        break;
                    }
                }
                _ => {
                    if iter != 0 {
                        push_point(path, &mut count, cur);
                    }
                    path.points = count;
                    return count;
                }
            }
        }
        cur = src;
        if !added && iter != 0 {
            push_point(path, &mut count, cur);
        }
    }
    path.points = count;
    count
}

/// Smooth type 12 paths with a second pass, reversing the offset if it adds no points.
pub fn find_path_smoothed(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    path.point_index = 0;
    path.dir_offset = -4;
    let first = smooth_path_points(arg, path, map);
    if first == 0 {
        return 0;
    }
    path.points = first;
    path.dir_offset = -2;
    let second = smooth_path_points(arg, path, map);
    let mut delta = second - first;
    if delta == 0 {
        path.dir_offset = 2;
        delta = smooth_path_points(arg, path, map) - first;
    }
    path.dir_offset = -4;
    delta + first
}

/// Type 7 tries a direct walk first and can fall back to local A* for nearby targets.
pub fn find_path_toward_with_astar_fallback(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    path.point_index = 0;
    path.points = 0;
    let toward = find_path_toward(arg, path, map);
    if toward != 0 {
        let last = path.path_points[(toward - 1).clamp(0, 77) as usize];
        if weighted_distance(last, arg.target) <= i32::from(arg.ida) && last != arg.start {
            return toward;
        }
    }
    let dx = (i32::from(arg.start[0]) - i32::from(arg.target[0])).abs();
    let dy = (i32::from(arg.start[1]) - i32::from(arg.target[1])).abs();
    let mut result = toward;
    if dy * dy + dx * dx <= 0x144 {
        result = astar::find_path_astar_local_pool(arg, path, map);
        if result == 0 {
            result = toward;
            if toward != 0 {
                result = find_path_toward(arg, path, map);
            }
        }
    }
    result
}

/// Type 9 requires a reachable endpoint beyond the start.
pub fn find_path_single_step(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    path.point_index = 0;
    let mut target = arg.target;
    path.set_point(0, target);
    check_target_reachable(map, path, &mut target);
    if target == arg.start {
        return 0;
    }
    path.set_point(0, target);
    path.points = 1;
    1
}

/// Type 11 keeps one endpoint even if movement is blocked at the start.
pub fn find_path_force_move(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    path.point_index = 0;
    let mut target = arg.target;
    path.set_point(0, target);
    check_target_reachable(map, path, &mut target);
    path.set_point(0, target);
    1
}

/// Type 8 pushes away from the target unit and stops at the first obstruction.
pub fn find_path_knockback(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    let dist = i32::from(path.dist >> 1) + 1;
    let mut knock = if let (Some(_), Some(unit)) = (path.target_unit, arg.target_unit_pos) {
        let mut dx = i32::from(arg.start[0]) - i32::from(unit[0]);
        let mut dy = i32::from(arg.start[1]) - i32::from(unit[1]);
        let dominant = if dx.abs() > dy.abs() { dx } else { dy }.abs();
        if dominant != 0 {
            dx = dist.wrapping_mul(dx) / dominant;
            dy = dist.wrapping_mul(dy) / dominant;
        }
        add(arg.start, i32::from(dx as i16), i32::from(dy as i16))
    } else {
        arg.target
    };
    path.set_point(0, knock);
    raycast_bresenham_line(map, path, arg.start, &mut knock);
    path.set_sp1(knock[0], knock[1]);
    if knock == arg.start {
        return 0;
    }
    path.set_point(0, knock);
    path.points = 1;
    1
}

/// The 9x9 grid uses signed indices from -40 to 40 around its center.
/// Opposite offsets have opposite steps, so only the nonnegative half is stored.
fn step_delta(i: i32) -> i32 {
    if i >= 0 {
        GA_PATH_DIRECTION_STEP_DELTAS.get(i as usize).copied().unwrap_or(0)
    } else {
        -GA_PATH_DIRECTION_STEP_DELTAS.get((-i) as usize).copied().unwrap_or(0)
    }
}

/// Extend a short route toward a five-cell span, stopping before a blocked cell.
pub fn extend_path_endpoint(arg: &mut PathArg, map: &CollisionMap) {
    let mut x = arg.target[0];
    let mut y = arg.target[1];
    let dx = i32::from(x) - i32::from(arg.start[0]);
    let dy = i32::from(y) - i32::from(arg.start[1]);
    let mut ax = dx.abs();
    let ay = dy.abs();
    if !(ax < 5 && ay < 5 && (ax != 0 || ay != 0)) {
        return;
    }
    let step_x = step_delta(dx + dy * 9);
    let step_y = step_delta(dy + dx * 9);
    if ax <= ay {
        ax = ay;
    }
    while ax < 5 {
        y = y.wrapping_add(step_y as u16);
        x = x.wrapping_add(step_x as u16);
        if map.block_player_type(arg.room, i32::from(x), i32::from(y), arg.pattern, arg.mask) {
            return;
        }
        arg.target = [x, y];
        ax += 1;
    }
}

fn obstacle_offset(dir: u32) -> (i32, i32) {
    let i = (dir as usize & 7) * 2;
    (GN_OBSTACLE_AVOIDANCE_XOFFSETS[i], GN_OBSTACLE_AVOIDANCE_XOFFSETS[i + 1])
}

/// Move a blocked target back toward the start until a free cell is found.
pub fn find_alternate_around_obstacle(arg: &mut PathArg, path: &DynamicPath, map: &CollisionMap) -> bool {
    let start = arg.start;
    let dirs = direction_triplet(arg.target, start);
    let mut d0 = dirs[0];
    let mut cur = arg.target;
    let mut sec = cur;
    let mut ter = cur;
    let alt;
    loop {
        if cur == start {
            return false;
        }
        let (ox, oy) = obstacle_offset(d0);
        cur = add(cur, ox, oy);
        if !blocked(map, arg, cur) {
            arg.target = cur;
            alt = cur;
            break;
        }
        let (ox, oy) = obstacle_offset(dirs[1]);
        sec = add(sec, ox, oy);
        if !blocked(map, arg, sec) {
            arg.target = sec;
            alt = sec;
            break;
        }
        if dirs[2] != 0xff {
            let (ox, oy) = obstacle_offset(dirs[2]);
            ter = add(ter, ox, oy);
            if !blocked(map, arg, ter) {
                arg.target = ter;
                alt = ter;
                break;
            }
        }
        d0 = direction_triplet(cur, start)[0];
    }
    if alt == start {
        return false;
    }
    if path.owner == UnitKind::Player {
        extend_path_endpoint(arg, map);
    }
    true
}
