//! Type 15 traces a Bresenham line and tries detours on both sides of each obstacle.
use super::collision::CollisionMap;
use super::direction::Point;
use super::dynamic::DynamicPath;
use super::tables::{
    GA_PATH_DIRECTION_LOOKUP_TABLE, GA_PATH_DUAL_SCAN_DIR_TABLE_X_A, GA_PATH_DUAL_SCAN_DIR_TABLE_X_B,
    GA_PATH_DUAL_SCAN_DIR_TABLE_Y_A, GA_PATH_DUAL_SCAN_DIR_TABLE_Y_B, GN_PATH_DIRECTION_TRIPLET_XOFFSETS,
};
use super::PathArg;

/// Leave room to splice up to 201 scanner waypoints into a path of up to 78 points.
const POINTS: usize = 288;
const SCANNER_WAYPOINTS: usize = 201;

fn blocked(map: &CollisionMap, arg: &PathArg, p: Point) -> bool {
    map.block_player_type(arg.room, i32::from(p[0]), i32::from(p[1]), arg.pattern, arg.mask)
}

/// Collect cells after `src` through `dst` and return the count and initial direction.
/// A major axis longer than `max_steps - 1` yields no cells.
pub fn build_bresenham_point_list(src: Point, dst: Point, max_steps: i32, points: &mut [Point]) -> (i32, u32) {
    let limit = max_steps - 1;
    let mut dx = i32::from(dst[0]) - i32::from(src[0]);
    let mut dy = i32::from(dst[1]) - i32::from(src[1]);
    let step_x: i32 = if dx < 0 {
        dx = -dx;
        -1
    } else {
        1
    };
    let step_y: i32 = if dy < 0 {
        dy = -dy;
        -1
    } else {
        1
    };
    let mut count = 0usize;
    let mut put = |points: &mut [Point], x: i32, y: i32| {
        if let Some(slot) = points.get_mut(count) {
            *slot = [x as u16, y as u16];
        }
        count += 1;
    };
    let (mut x, mut y) = (i32::from(src[0]), i32::from(src[1]));
    let init_dir;
    if dx == 0 {
        if dy <= 0 {
            return (0, 0);
        }
        init_dir = if step_y > 0 { 2 } else { 0 };
        if dy > limit {
            return (0, init_dir);
        }
        for _ in 0..dy {
            y += step_y;
            put(points, x, y);
        }
    } else if dy == 0 {
        init_dir = if step_x <= 0 { 3 } else { 1 };
        if dx > limit {
            return (0, init_dir);
        }
        for _ in 0..dx {
            x += step_x;
            put(points, x, y);
        }
    } else if dx >= dy {
        init_dir = if step_x <= 0 { 3 } else { 1 };
        if dx > limit {
            return (0, init_dir);
        }
        let mut err = 0;
        for _ in 0..dx {
            x += step_x;
            err += dy;
            if err >= dx {
                err -= dx;
                y += step_y;
            }
            put(points, x, y);
        }
    } else {
        init_dir = if step_y > 0 { 2 } else { 0 };
        if dy > limit {
            return (0, init_dir);
        }
        let mut err = 0;
        for _ in 0..dy {
            y += step_y;
            err += dx;
            if err >= dy {
                err -= dy;
                x += step_x;
            }
            put(points, x, y);
        }
    }
    (count as i32, init_dir)
}

/// State for following one side of an obstacle.
struct Scanner {
    dir: i32,
    waypoints: Vec<Point>,
    pos: Point,
    cur: Point,
    table_x: &'static [i32; 16],
    table_y: &'static [i32; 16],
    flags: i32,
    done: u32,
}

impl Scanner {
    fn new(dir: i32, pos: Point, table_x: &'static [i32; 16], table_y: &'static [i32; 16]) -> Self {
        Self {
            dir,
            waypoints: Vec::with_capacity(SCANNER_WAYPOINTS),
            pos,
            cur: [0; 2],
            table_x,
            table_y,
            flags: 0,
            done: 0,
        }
    }

    fn count(&self) -> i32 {
        self.waypoints.len() as i32
    }

    /// With no waypoints, use the completion flag as X and zero as Y.
    fn last(&self) -> Point {
        self.waypoints.last().copied().unwrap_or([self.done as u16, 0])
    }

    fn push(&mut self, p: Point) {
        if self.waypoints.len() < SCANNER_WAYPOINTS {
            self.waypoints.push(p);
        }
    }

    /// Try the current heading and up to three fallback turns.
    fn try_step(&mut self, map: &CollisionMap, arg: &PathArg) -> bool {
        for attempt in 0..4 {
            if attempt > 0 {
                self.dir = self.table_y[(self.dir as usize) & 15];
            }
            let i = ((self.dir as usize) & 15) * 2;
            self.cur = [
                self.pos[0].wrapping_add(GN_PATH_DIRECTION_TRIPLET_XOFFSETS[i] as u16),
                self.pos[1].wrapping_add(GN_PATH_DIRECTION_TRIPLET_XOFFSETS[i + 1] as u16),
            ];
            if !blocked(map, arg, self.cur) {
                return true;
            }
        }
        false
    }
}

/// Splice the scanner's detour into the line and update the cursor and length.
fn insert_waypoints(at: i32, points: &mut [Point], cur_index: &mut i32, count: &mut i32, scanner: &Scanner) {
    let n = *cur_index - at - 1 + scanner.count();
    let end = n + at;
    let tail = (*count - at - 1).max(0) as usize;
    let from = (at + 1).max(0) as usize;
    let to = (end + 1).max(0) as usize;
    if from + tail <= points.len() && to + tail <= points.len() {
        points.copy_within(from..from + tail, to);
    }
    for (k, p) in scanner.waypoints.iter().enumerate() {
        if let Some(slot) = points.get_mut(*cur_index as usize + k) {
            *slot = *p;
        }
    }
    *count += n;
    *cur_index = end + 1;
}

fn clear_at(points: &mut [Point], index: i32) {
    if let Some(slot) = usize::try_from(index).ok().and_then(|i| points.get_mut(i)) {
        slot[0] = 0;
    }
}

/// Follow both sides of the obstacle at `cur_index`. Splice in the first detour
/// to rejoin the line, otherwise keep the one ending closer to the target.
#[allow(clippy::too_many_arguments)]
fn find_path_dual_scan(
    arg: &PathArg,
    map: &CollisionMap,
    points: &mut [Point],
    start: Point,
    cur_index: &mut i32,
    count: &mut i32,
    max_steps: i32,
    init_dir: u32,
) -> i32 {
    let blocked_pt = points.get(*cur_index as usize).copied().unwrap_or([0; 2]);
    let li = 4 + (i32::from(blocked_pt[1]) - i32::from(start[1])) * 3 + i32::from(blocked_pt[0]) - i32::from(start[0]);
    let blocked_dir = usize::try_from(li)
        .ok()
        .and_then(|i| GA_PATH_DIRECTION_LOOKUP_TABLE.get(i))
        .copied()
        .unwrap_or(-1);
    let mut scanners = [
        Scanner::new(blocked_dir + 1, start, &GA_PATH_DUAL_SCAN_DIR_TABLE_X_A, &GA_PATH_DUAL_SCAN_DIR_TABLE_Y_A),
        Scanner::new(blocked_dir + 7, start, &GA_PATH_DUAL_SCAN_DIR_TABLE_X_B, &GA_PATH_DUAL_SCAN_DIR_TABLE_Y_B),
    ];
    let start_x = i32::from(start[0]);
    let mut current = 0usize;
    let mut other = 1usize;
    let next;
    loop {
        if scanners[current].done == 0 {
            if scanners[current].try_step(map, arg) {
                let s = &scanners[current];
                if s.count() > 0 {
                    let ahead = match init_dir {
                        0 => Some(i32::from(start[1]) - i32::from(s.cur[1])),
                        1 => Some(i32::from(s.cur[0]) - start_x),
                        2 => Some(i32::from(s.cur[1]) - i32::from(start[1])),
                        3 => Some(start_x - i32::from(s.cur[0])),
                        _ => None,
                    };
                    if let Some(ahead) = ahead.filter(|&a| a > 0) {
                        let at = ahead - 1 + *cur_index;
                        if at < *count && points.get(at as usize) == Some(&s.cur) {
                            let cur_pos = s.cur;
                            scanners[current].push(cur_pos);
                            insert_waypoints(at, points, cur_index, count, &scanners[current]);
                            return scanners[current].count();
                        }
                    }
                }
                // Check whether the scanners met before recording the step.
                if scanners[other].count() > 1 {
                    let meet = scanners[current].flags;
                    if meet != 0 {
                        let back = scanners[other]
                            .waypoints
                            .get((meet - 2).max(0) as usize)
                            .copied();
                        if back == Some(scanners[current].cur) {
                            clear_at(points, *cur_index);
                            *count = *cur_index;
                            return 0;
                        }
                        scanners[current].flags = 0;
                    }
                    if scanners[current].cur == scanners[other].pos {
                        scanners[current].flags = scanners[other].count();
                    }
                }
                let s = &mut scanners[current];
                let cur_pos = s.cur;
                s.push(cur_pos);
                s.pos = cur_pos;
                s.dir = s.table_x[(s.dir as usize) & 15];
                if s.count() >= max_steps - *count - 1 {
                    s.done = 1;
                }
            } else {
                scanners[current].done = 1;
            }
        }
        let mut upcoming = current;
        if scanners[current].flags == 0 {
            upcoming = other;
            other = current;
        }
        if scanners[0].done != 0 || scanners[1].done != 0 {
            next = upcoming;
            break;
        }
        current = upcoming;
    }
    if max_steps > 0x50 {
        clear_at(points, *cur_index);
        *count = *cur_index;
        return 0;
    }
    let target = arg.target;
    let dist = |p: Point| {
        let dx = i32::from(p[0]) - i32::from(target[0]);
        let dy = i32::from(p[1]) - i32::from(target[1]);
        dy * dy + dx * dx
    };
    let dist_a = dist(scanners[0].last());
    let dist_b = dist(scanners[1].last());
    let dist_start = dist(arg.start);
    let copy_at = *cur_index;
    let source;
    if dist_b <= dist_a {
        if dist_start < dist_b {
            return 0;
        }
        source = 1;
    } else {
        if dist_start < dist_a {
            return 0;
        }
        // Mirror A's waypoints so B's count gives the selected detour length.
        let a = scanners[0].waypoints.clone();
        scanners[1].waypoints.truncate(0);
        scanners[1].waypoints.extend(a.iter().copied());
        source = 0;
    }
    let n = scanners[1].count();
    for (k, p) in scanners[source].waypoints.iter().take(n.max(0) as usize).enumerate() {
        if let Some(slot) = points.get_mut(copy_at as usize + k) {
            *slot = *p;
        }
    }
    *cur_index += n;
    *count = *cur_index;
    clear_at(points, *cur_index);
    scanners[next].count()
}

/// Collapse consecutive steps in the same direction into longer segments.
fn simplify_collinear_waypoints(dst: &mut [Point], src: &[Point], start: Point, count: i32) -> i32 {
    let count = count.min(src.len() as i32);
    if count < 2 {
        if count == 1 {
            dst[0] = src[0];
            return 1;
        }
        return 0;
    }
    let mut out = 0usize;
    let mut run = 0;
    let mut prev_dx = i32::from(src[0][0]) - i32::from(start[0]);
    let mut prev_dy = i32::from(src[0][1]) - i32::from(start[1]);
    let mut put = |dst: &mut [Point], p: Point| {
        if let Some(slot) = dst.get_mut(out) {
            *slot = p;
        }
        out += 1;
    };
    let last = (count - 1) as usize;
    for i in 0..last {
        let dx = i32::from(src[i + 1][0]) - i32::from(src[i][0]);
        let dy = i32::from(src[i + 1][1]) - i32::from(src[i][1]);
        if dx == prev_dx && dy == prev_dy {
            run += 1;
            prev_dx = dx;
        } else if run <= 0 && prev_dx != dx && prev_dy != dy {
            run = 1;
            prev_dx = -2;
        } else {
            put(dst, src[i]);
            run = 0;
            prev_dx = dx;
        }
        prev_dy = dy;
    }
    put(dst, src[last]);
    out.min(dst.len()) as i32
}

/// Build a type 15 route around obstacles and simplify straight runs.
pub fn find_path_toward_fallback(arg: &mut PathArg, path: &mut DynamicPath, map: &CollisionMap) -> i32 {
    let mut max_steps = i32::from(path.dist_max);
    if path.target_unit.is_some() && path.dist_max < 0x28 {
        max_steps = 0x28;
    }
    let start = arg.start;
    let mut points = vec![[0u16; 2]; POINTS];
    let (built, init_dir) = build_bresenham_point_list(start, arg.target, max_steps, &mut points);
    let mut count = built;
    if built <= 2 {
        return 0;
    }
    let mut end = built;
    let mut idx = 0;
    let mut best = 0;
    let mut cur = start;
    loop {
        let p = points[idx as usize];
        let mut prev = idx;
        if blocked(map, arg, p) {
            let r = find_path_dual_scan(arg, map, &mut points, cur, &mut best, &mut count, max_steps - idx, init_dir);
            prev = best;
            end = count;
            if r == 0 {
                return simplify_collinear_waypoints(&mut path.path_points, &points, start, best);
            }
        }
        idx = prev + 1;
        cur = points.get(prev as usize).copied().unwrap_or([0; 2]);
        best = idx;
        if idx >= end {
            break;
        }
    }
    if end == 0 {
        return 0;
    }
    simplify_collinear_waypoints(&mut path.path_points, &points, start, end)
}
