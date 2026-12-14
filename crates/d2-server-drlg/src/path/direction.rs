//! Direction lookup, fixed-point vectors and distance measures for pathfinding.
use super::tables::{
    GA_DRLG_PATH_DIRECTION_TABLE, GA_PATH_WEIGHT_TABLE, G_PATH_DIRECTION_TABLE,
    PATH_DIRECTION_VECTORS,
};

pub type Point = [u16; 2];

/// Map the displacement to a slot in the 5x5 direction tables.
pub fn direction_index(from: [i32; 2], to: [i32; 2]) -> usize {
    let mut dx = to[0].wrapping_sub(from[0]);
    let mut dy = to[1].wrapping_sub(from[1]);
    let ax = dx.wrapping_abs();
    let ay = dy.wrapping_abs();
    let mut clamp_x = true;
    if ax >= ay.wrapping_mul(2) {
        dy = if dy < 0 { -1 } else { dy & 1 };
    } else if ay >= ax.wrapping_mul(2) {
        if dx < 0 {
            dx = -1;
            clamp_x = false;
        } else {
            dx &= 1;
        }
    }
    if clamp_x {
        dx = dx.clamp(-2, 2);
    }
    dy = dy.clamp(-2, 2);
    (dx * 5 + 12 + dy) as usize
}

fn packed(p: Point) -> [i32; 2] {
    [i32::from(p[0]), i32::from(p[1])]
}

/// Preferred eight-way step and two alternatives.
pub fn path_direction_triplet(from: Point, to: Point) -> [i32; 3] {
    let i = direction_index(packed(from), packed(to)) * 3;
    [
        G_PATH_DIRECTION_TABLE[i],
        G_PATH_DIRECTION_TABLE[i + 1],
        G_PATH_DIRECTION_TABLE[i + 2],
    ]
}

/// Preferred eight-way step toward the destination.
pub fn path_direction(from: Point, to: Point) -> i32 {
    G_PATH_DIRECTION_TABLE[direction_index(packed(from), packed(to)) * 3]
}

/// Candidate direction bytes, with `0xff` for a missing direction.
pub fn direction_triplet(from: Point, to: Point) -> [u32; 3] {
    let i = direction_index(packed(from), packed(to)) * 3;
    [
        u32::from(GA_DRLG_PATH_DIRECTION_TABLE[i]),
        u32::from(GA_DRLG_PATH_DIRECTION_TABLE[i + 1]),
        u32::from(GA_DRLG_PATH_DIRECTION_TABLE[i + 2]),
    ]
}

/// Q12 unit vector and 64-way heading between two 16.16 positions.
pub fn calc_direction_vector(from: [u32; 2], to: [u32; 2]) -> ([i32; 2], u32) {
    let [from_x, from_y] = from;
    let [mut to_x, to_y] = to;
    let swapped_x = from_x > to_x;
    let mut min_x = if swapped_x {
        let m = to_x;
        to_x = from_x;
        m
    } else {
        from_x
    };
    let (max_y, min_c) = if to_y >= from_y {
        (to_y, from_y)
    } else {
        (from_y, to_y)
    };
    let major_is_y = (to_x.wrapping_sub(min_x) as i32) <= (max_y.wrapping_sub(min_c) as i32);
    let mut major_max = max_y;
    let mut minor_min = min_c;
    if major_is_y {
        major_max = to_x;
        to_x = max_y;
        minor_min = min_x;
        min_x = min_c;
    }
    let major = to_x.wrapping_sub(min_x);
    let ratio = if major != 0 {
        (major_max.wrapping_sub(minor_min).wrapping_mul(0x7f) as i32) / (major as i32)
    } else {
        0
    };
    let v = PATH_DIRECTION_VECTORS[ratio as usize & 0x7f];
    let mut dir = v[2] as u32;
    let (mut x, mut y);
    if !major_is_y {
        y = v[0];
        x = v[1];
        dir = dir.wrapping_neg().wrapping_sub(1) & 0xf;
    } else {
        x = v[0];
        y = v[1];
    }
    if to_y < from_y {
        y = -y;
        dir = dir.wrapping_neg().wrapping_sub(1) & 0x1f;
    }
    if !swapped_x {
        dir = ((dir.wrapping_neg().wrapping_sub(1) & 0x3f) + 8) & 0x3f;
    } else {
        x = -x;
        dir = (dir + 8) & 0x3f;
    }
    ([x, y], dir)
}

pub fn center(p: Point) -> [u32; 2] {
    [(u32::from(p[0]) << 16) + 0x8000, (u32::from(p[1]) << 16) + 0x8000]
}

/// 64-way heading between subtile centers.
pub fn direction_from_coords(x: i32, y: i32, to_x: i32, to_y: i32) -> u32 {
    let fixed = |v: i32| (v as u32).wrapping_mul(0x10000).wrapping_add(0x8000);
    calc_direction_vector([fixed(x), fixed(y)], [fixed(to_x), fixed(to_y)]).1
}

/// 64-way heading between 16.16 positions.
pub fn direction_from_precise(from: [u32; 2], to: [u32; 2]) -> u32 {
    calc_direction_vector(from, to).1
}

/// Use the weight table for small offsets and the A* heuristic farther out.
pub fn weighted_distance(a: Point, b: Point) -> i32 {
    let dx = (i32::from(a[0]) - i32::from(b[0])).abs();
    let dy = (i32::from(a[1]) - i32::from(b[1])).abs();
    if dx < 8 && dy < 8 {
        let w = GA_PATH_WEIGHT_TABLE[(dx + dy * 8) as usize];
        return if w < 0 { 0 } else { w + 1 };
    }
    if dx > dy { dy + dx * 2 } else { dx + dy * 2 }
}

/// A* heuristic equal to the shorter axis plus twice the longer axis.
pub fn simple_distance(a: Point, b: Point) -> i32 {
    let dx = (i32::from(a[0]) - i32::from(b[0])).abs();
    let dy = (i32::from(a[1]) - i32::from(b[1])).abs();
    if dx >= dy { dy + dx * 2 } else { dx + dy * 2 }
}

/// Nearby units share the path weights but apply size adjustments.
const UNIT_DISTANCE_TABLE: [i32; 64] = GA_PATH_WEIGHT_TABLE;

/// Distance between two units adjusted for their widths.
pub fn unit_distance(a: Point, a_size: i32, b: Point, b_size: i32) -> i32 {
    let dx = (i32::from(b[0]) - i32::from(a[0])).abs();
    let mut dy = (i32::from(b[1]) - i32::from(a[1])).abs();
    if dx < 8 && dy < 8 && a_size < 4 && b_size < 4 {
        let mut d = UNIT_DISTANCE_TABLE[(dx + dy * 8) as usize];
        if d < 0 {
            return 0;
        }
        if a_size == 3 || b_size == 3 {
            d -= 1;
        }
        d = d.max(0);
        if a_size <= 1 || b_size <= 1 {
            return d + 1;
        }
        return d;
    }
    let half = (((a_size as u32) >> 1) + ((b_size as u32) >> 1)) as i32;
    let half = half.abs();
    let mut d = dx - half;
    dy -= half;
    d = d.max(0);
    dy = dy.max(0);
    if d > dy {
        return dy + d * 2;
    }
    d + dy * 2
}

/// Advance both seed words with `low * 0x6ac690c5 + high` and return the new low word.
pub fn seed_roll(seed: &mut [u32; 2]) -> u32 {
    let v = u64::from(seed[0]) * 0x6ac6_90c5 + u64::from(seed[1]);
    seed[0] = v as u32;
    seed[1] = (v >> 32) as u32;
    seed[0]
}
