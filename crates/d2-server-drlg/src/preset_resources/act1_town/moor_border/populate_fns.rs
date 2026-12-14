//! Place object clusters, waypoint shrines, crates and trapped souls for functions 1, 2, 4, 5, 8
//! and 9. [`PopulateHost`] supplies the room, collision grid, object rows and random streams. Level
//! counters limit density and enforce spacing across rooms.

use std::io;

use crate::seed::Seed;

/// Direction steps for cluster walks.
const DIRECTION_X: [i32; 8] = [-1, 0, 1, -1, 1, -1, 0, 1];
const DIRECTION_Y: [i32; 8] = [-1, -1, -1, 0, 0, 1, 1, 1];
/// Five weighted object class choices.
const SPAWN_CHANCE: [i32; 5] = [4, 9, 0x34, 0x5e, 0x5f];

/// Object table columns used during placement.
#[derive(Clone, Copy, Debug, Default)]
pub struct PopulateObject {
    /// `SizeX`, `SizeY` (0xd0, 0xd4).
    pub size: [i32; 2],
    /// `XSpace`, `YSpace` (0x162, 0x163).
    pub space: [i32; 2],
    /// `Orientation` (0x13c) as an unsigned byte.
    pub orientation: u8,
    /// `Parm[1]` (0x17c).
    pub parm1: i32,
    /// `Selectable[8]` (0xc4).
    pub selectable: [u8; 8],
}

/// Per-level object counts and reserved positions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LevelObjectRng {
    /// Total rooms in the level.
    pub level_rooms: i32,
    /// Rooms populated so far.
    pub rooms: i32,
    /// Counted spawns in the level.
    pub spawns: i32,
    /// Up to ten positions for the first spacing check.
    pub points1: Vec<[i32; 2]>,
    /// Up to four positions for the second spacing check.
    pub points2: Vec<[i32; 2]>,
}

impl LevelObjectRng {
    /// Allow an extra placement if the populated fraction exceeds 0x60 in units of 1/128 and no
    /// spawn has counted yet.
    pub(crate) fn density_threshold(&self) -> bool {
        self.level_rooms > 0 && (self.rooms << 7) / self.level_rooms > 0x60 && self.spawns == 0
    }

    /// Full at ten points or above one eighth of the room count.
    fn points1_full(&self) -> bool {
        self.points1.len() == 10 || self.points1.len() as i32 > self.level_rooms / 8
    }

    /// Full at four points or above one eighth of the room count.
    fn points2_full(&self) -> bool {
        self.points2.len() == 4 || self.points2.len() as i32 > self.level_rooms / 8
    }
}

/// Which set of reserved positions to check.
#[derive(Clone, Copy)]
enum PointsCallback {
    /// Check the first set within 50 subtiles on both axes.
    Points1,
    /// Check the second set within 100 subtiles on both axes.
    Points2,
}

/// One room of the population as the populate functions see it.
pub trait PopulateHost {
    /// Shared object-control stream.
    fn control(&mut self) -> &mut super::room_population::ControlStream;
    /// Room-local placement seed.
    fn room_seed(&mut self) -> &mut Seed;
    /// Room origin and size in subtiles as `[x, y, width, height]`.
    fn coords(&self) -> [i32; 4];
    /// Collision bits matching the mask within the placement box.
    fn check_vector(&mut self, at: [i32; 2], size: [i32; 2], mask: u16) -> u16;
    /// Placement fields for one object class.
    fn object(&self, class: i32) -> io::Result<PopulateObject>;
    /// Create an object at the given position and return its unit index.
    fn create(&mut self, class: i32, at: [i32; 2]) -> io::Result<usize>;
    fn mode(&self, unit: usize) -> usize;
    fn position(&self, unit: usize) -> [i32; 2];
    /// Update whether the unit can be targeted.
    fn set_targetable(&mut self, unit: usize, targetable: bool);
    /// Current shrine ID.
    fn shrine(&self, unit: usize) -> i32;
    /// Assign the shrine ID and its table record.
    fn set_shrine(&mut self, unit: usize, shrine: i32);
    /// Change the unit's object class.
    fn set_class(&mut self, unit: usize, class: i32);
    /// Draw a shrine type from the shared control stream.
    fn select_random_shrine_type(&mut self, level: u32, category: u8) -> io::Result<i32>;
    /// Counters for the level containing the room.
    fn level_rng(&mut self) -> &mut LevelObjectRng;
}

fn unsupported(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, what.to_string())
}

/// `(int)((ysize * xsize >> 7) * density) >> 8`.
fn spawn_target([_, _, xz, yz]: [i32; 4], density: u8) -> i32 {
    ((yz * xz >> 7) * i32::from(density)) >> 8
}

/// Functions 4, 5, 8 and 9 reject densities above 0x80.
fn check_density(density: u8) -> io::Result<()> {
    if density > 0x80 {
        return Err(unsupported("object populate density above 0x80"));
    }
    Ok(())
}

/// Require room for the size plus two, keeping the 16-bit cell inside a one-cell border with that
/// margin. Check 0xc01 over the size plus seven and 0x3f11 over the footprint.
pub(crate) fn spawn_collision<H: PopulateHost + ?Sized>(host: &mut H, at: [i32; 2], size: [i32; 2]) -> bool {
    let [xs, ys, xz, yz] = host.coords();
    if xz < size[0] + 2 || yz < size[1] + 2 {
        return false;
    }
    let (x, y) = (at[0] & 0xffff, at[1] & 0xffff);
    if x <= xs + 1 || y <= ys + 1 || x >= xs - size[0] - 2 + xz || y >= ys - size[1] - 2 + yz {
        return false;
    }
    host.check_vector(at, [size[0] + 7, size[1] + 7], 0xc01) == 0 && host.check_vector(at, size, 0x3f11) == 0
}

/// Require a room of at least 2x2. The 16-bit cell must lie past the start plus two and before the
/// far edge minus the object size. Check 0x3f11 over the size plus two.
pub(crate) fn spawn_collision_simple<H: PopulateHost + ?Sized>(host: &mut H, at: [i32; 2], size: [i32; 2]) -> bool {
    let [xs, ys, xz, yz] = host.coords();
    if xz < 2 || yz < 2 {
        return false;
    }
    let (x, y) = (at[0] & 0xffff, at[1] & 0xffff);
    if x <= xs + 2 || y <= ys + 2 || x >= xs - size[0] + xz || y >= ys - size[1] + yz {
        return false;
    }
    host.check_vector(at, [size[0] + 2, size[1] + 2], 0x3f11) == 0
}

/// All three placement helpers require nonzero words and 16-bit cells inside a one-cell border.
fn inside([xs, ys, xz, yz]: [i32; 4], [x, y]: [i32; 2]) -> bool {
    x != 0
        && y != 0
        && (x & 0xffff) >= xs + 1
        && (y & 0xffff) >= ys + 1
        && (x & 0xffff) < xs - 1 + xz
        && (y & 0xffff) < ys - 1 + yz
}

fn clear_of(points: &[[i32; 2]], [x, y]: [i32; 2], distance: i32) -> bool {
    points.iter().all(|p| (p[0] - x).abs() >= distance && (p[1] - y).abs() >= distance)
}

fn callback<H: PopulateHost + ?Sized>(host: &mut H, which: PointsCallback, at: [i32; 2]) -> bool {
    let rng = host.level_rng();
    match which {
        PointsCallback::Points1 => clear_of(&rng.points1, at, 0x32),
        PointsCallback::Points2 => clear_of(&rng.points2, at, 100),
    }
}

/// Try up to five control-stream positions with the given margin. Check 0x3f11 over the margin plus
/// six.
pub(crate) fn place_at_random<H: PopulateHost + ?Sized>(host: &mut H, class: i32, margin: [i32; 2]) -> io::Result<Option<usize>> {
    let coords @ [xs, ys, xz, yz] = host.coords();
    if xz < 2 || yz < 2 {
        return Ok(None);
    }
    for _ in 0..5 {
        let x = host.control().draw_below(xz - margin[0] - 1) as i32 + xs;
        let y = host.control().draw_below(yz - margin[1] - 1) as i32 + ys;
        if inside(coords, [x, y]) && host.check_vector([x, y], [margin[0] + 6, margin[1] + 6], 0x3f11) == 0 {
            return host.create(class, [x, y]).map(Some);
        }
    }
    Ok(None)
}

/// Try up to five room-seed positions. Create the object if the box enlarged by six clears 0x3f11
/// and the callback accepts it.
fn place_with_callback<H: PopulateHost + ?Sized>(
    host: &mut H,
    class: i32,
    size: [i32; 2],
    which: PointsCallback,
) -> io::Result<Option<usize>> {
    let coords @ [xs, ys, xz, yz] = host.coords();
    if xz < 2 || yz < 2 || xz <= size[0] || yz <= size[1] {
        return Ok(None);
    }
    for _ in 0..5 {
        let x = host.room_seed().draw_below(xz - size[0] - 1) as i32 + xs;
        let y = host.room_seed().draw_below(yz - size[1] - 1) as i32 + ys;
        if inside(coords, [x, y])
            && host.check_vector([x, y], [size[0] + 6, size[1] + 6], 0x3f11) == 0
            && callback(host, which, [x, y])
        {
            return host.create(class, [x, y]).map(Some);
        }
    }
    Ok(None)
}

/// Try up to five room-seed positions. Bias 1 places x in the middle half and y near the start.
/// Bias 2 swaps axes. Other values use the size margin on both axes. Check the enlarged box and the
/// spacing callback before creation.
fn place_biased<H: PopulateHost + ?Sized>(
    host: &mut H,
    class: i32,
    size: [i32; 2],
    bias: u8,
    which: PointsCallback,
) -> io::Result<Option<usize>> {
    let coords @ [xs, ys, xz, yz] = host.coords();
    if !(xz >= size[0] + 2 && yz >= size[1] + 2) {
        return Ok(None);
    }
    for _ in 0..5 {
        let seed = host.room_seed();
        let (x, y) = match bias {
            1 => {
                let x = (xz / 4) + seed.draw_below(xz / 2) as i32 + xs;
                (x, seed.roll_range(1, 2) + ys)
            }
            2 => {
                let x = seed.roll_range(1, 2) + xs;
                (x, yz / 4 + seed.draw_below(yz / 2) as i32 + ys)
            }
            _ => {
                let x = seed.draw_below(xz - size[0] - 1) as i32 + xs;
                (x, seed.draw_below(yz - size[1] - 1) as i32 + ys)
            }
        };
        if inside(coords, [x, y])
            && host.check_vector([x, y], [size[0] + 6, size[1] + 6], 0x3f11) == 0
            && callback(host, which, [x, y])
        {
            return host.create(class, [x, y]).map(Some);
        }
    }
    Ok(None)
}

/// Roll the chance on the control stream. Only classes 3, 0x4f, 1, 4, 0x59, 0xd0 and 0xd1 select a
/// cluster table. Start each cluster with the requested class's footprint, then walk in steps of
/// twice the base plus twice the spread. A draw bounded by half the chain length controls
/// continuation. Return the last chained object.
pub(crate) fn populate_fn1<H: PopulateHost + ?Sized>(host: &mut H, density: u8, class: i32, chance: u32) -> io::Result<Option<usize>> {
    let row = host.object(class)?;
    let coords @ [xs, ys, xz, yz] = host.coords();
    if host.control().draw() % 100 > chance {
        return Ok(None);
    }
    let mut retries = 0xc;
    // Classes 4, 0xd0 and 0xd1 keep base 1. Clustered tables use base 5 and a spread modulo 5.
    let (table, base, spread, simple): (&[i32], i32, i32, bool) = match class {
        3 => {
            retries = 0x12;
            (&[3, 0x1c], 5, 5, false)
        }
        0x4f | 1 => (&[0x4f, 0x35, 1], 5, 5, false),
        4 => (&SPAWN_CHANCE, 1, 0, true),
        0x59 => (&[0x59, 0x11c], 5, 5, false),
        0xd0 | 0xd1 => (&[0xd0, 0xd1], 1, 0, true),
        _ => return Ok(None),
    };
    let count = table.len() as i32;
    let mut target = spawn_target(coords, density);
    let mut last = None;
    if target <= 0 {
        return Ok(None);
    }
    while target > 0 {
        if retries <= 0 {
            return Ok(last);
        }
        let pick = table[host.control().draw_below(count) as usize];
        let mut x = host.control().draw_below(xz - row.size[0] - 1) as i32 + xs;
        let mut y = host.control().draw_below(yz - row.size[1] - 1) as i32 + ys;
        if !spawn_collision(host, [x, y], row.size) {
            retries -= 1;
            continue;
        }
        host.create(pick, [x, y])?;
        let mut chain = 1;
        let mut placed = true;
        last = None;
        loop {
            let stop = chain >> 1;
            if stop > 0 && host.control().draw_below(stop) != 0 {
                break;
            }
            if !placed {
                break;
            }
            placed = false;
            let limit = target.max(4) * 3;
            let mut walk = 0;
            while walk < limit {
                let direction = (host.control().draw() & 7) as usize;
                let dx = host.control().draw_below(spread) as i32;
                x += (dx + base) * DIRECTION_X[direction] * 2;
                let dy = host.control().draw_below(spread) as i32;
                y += (dy + base) * DIRECTION_Y[direction] * 2;
                placed = if simple { spawn_collision_simple(host, [x, y], row.size) } else { spawn_collision(host, [x, y], row.size) };
                walk += 1;
                if placed {
                    break;
                }
            }
            if !placed {
                continue;
            }
            let pick = table[host.control().draw_below(count) as usize];
            last = Some(host.create(pick, [x, y])?);
            chain += 1;
        }
        target -= 1;
        retries -= 1;
    }
    Ok(last)
}

/// Always draw once from the room seed. The density threshold grants 30 tries, otherwise a
/// successful chance roll grants three. Use orientation bias and reserve each placement in the
/// first point set. Threshold placements without shrine ID 2 remap the class from Parm1 (fallback
/// 0x54 at 0x23d), draw a shrine type and take ID 2. Count threshold placements and shrines with ID
/// 2 toward level spawns.
pub(crate) fn populate_fn2<H: PopulateHost + ?Sized>(host: &mut H, _density: u8, class: i32, chance: u32) -> io::Result<Option<usize>> {
    let row = host.object(class)?;
    let draw = host.room_seed().draw();
    let threshold = host.level_rng().density_threshold();
    let mut retries = 3;
    if threshold {
        retries = 0x1e;
    } else if draw % 100 > chance {
        return Ok(None);
    }
    if host.level_rng().points1_full() {
        return Ok(None);
    }
    for _ in 0..retries {
        let Some(unit) = place_biased(host, class, row.size, row.orientation, PointsCallback::Points1)? else {
            continue;
        };
        let mode = host.mode(unit);
        host.set_targetable(unit, row.selectable.get(mode).is_some_and(|&s| s != 0));
        let count = if host.shrine(unit) != 2 {
            if threshold {
                // Read the remap parameter from the created object's own class.
                let parm = row.parm1;
                host.set_class(unit, if parm != 0 && parm < 0x23d { parm } else { 0x54 });
                host.select_random_shrine_type(1, 2)?;
                host.set_shrine(unit, 2);
                true
            } else {
                false
            }
        } else {
            true
        };
        if count {
            host.level_rng().spawns += 1;
        }
        let at = host.position(unit);
        let rng = host.level_rng();
        if rng.points1.len() < 10 {
            rng.points1.push(at);
        }
        return Ok(Some(unit));
    }
    Ok(None)
}

/// Roll the chance on the control stream. Try twice the area target for clusters of classes 7 and
/// 0xb using class 7's size and spacing. Pick the class modulo three before the seed cell, then use
/// the low two bits for each step of a 15-step walk. Stop at eight objects.
pub(crate) fn populate_fn4<H: PopulateHost + ?Sized>(host: &mut H, density: u8, _class: i32, chance: u32) -> io::Result<Option<usize>> {
    let row = host.object(7)?;
    check_density(density)?;
    let mut total = 0;
    if host.control().draw() % 100 > chance {
        return Ok(None);
    }
    let coords @ [xs, ys, xz, yz] = host.coords();
    let mut target = spawn_target(coords, density);
    let mut attempts = target * 2;
    let mut last = None;
    while target > 0 && attempts > 0 {
        let first = host.control().draw();
        let mut x = host.control().draw_below(xz) as i32 + xs;
        let mut y = host.control().draw_below(yz) as i32 + ys;
        if !spawn_collision_simple(host, [x, y], row.size) {
            attempts -= 1;
            continue;
        }
        last = Some(host.create(if first % 3 != 0 { 7 } else { 0xb }, [x, y])?);
        total += 1;
        if total >= 8 {
            return Ok(last);
        }
        last = None;
        let mut chain = 1;
        let mut placed = true;
        loop {
            let stop = chain >> 1;
            if stop > 0 && host.control().draw_below(stop) != 0 {
                break;
            }
            if !placed {
                break;
            }
            placed = false;
            let mut walk = 0;
            while walk <= 0xe {
                let direction = (host.control().draw() & 7) as usize;
                x += row.space[0] * DIRECTION_X[direction];
                y += row.space[1] * DIRECTION_Y[direction];
                placed = spawn_collision_simple(host, [x, y], row.size);
                walk += 1;
                if placed {
                    break;
                }
            }
            if !placed {
                continue;
            }
            let roll = host.control().draw();
            last = Some(host.create(if roll & 3 != 0 { 7 } else { 0xb }, [x, y])?);
            chain += 1;
            total += 1;
            if total >= 8 {
                return Ok(last);
            }
        }
        target -= 1;
        attempts -= 1;
    }
    Ok(last)
}

/// Roll the chance on the control stream. Use class 0x2e or draw a class before the cell and again
/// after it clears collision. Allow four steps per remaining target, with at least four steps. Stop
/// at eight chained objects.
pub(crate) fn populate_fn5<H: PopulateHost + ?Sized>(host: &mut H, density: u8, class: i32, chance: u32) -> io::Result<Option<usize>> {
    let row = host.object(class)?;
    check_density(density)?;
    if host.control().draw() % 100 > chance {
        return Ok(None);
    }
    let mut spawned = 0;
    let coords @ [xs, ys, xz, yz] = host.coords();
    let mut target = spawn_target(coords, density);
    let mut retries = target * 2;
    let mut last = None;
    if target <= 0 {
        return Ok(None);
    }
    let mut walk_limit = target * 4;
    loop {
        if retries <= 0 {
            return Ok(last);
        }
        let mut pick = class;
        if class != 0x2e {
            pick = SPAWN_CHANCE[host.control().draw_below(5) as usize];
        }
        let mut x = host.control().draw_below(xz) as i32 + xs;
        let mut y = host.control().draw_below(yz) as i32 + ys;
        if spawn_collision_simple(host, [x, y], row.size) {
            if pick != 0x2e {
                pick = SPAWN_CHANCE[host.control().draw_below(5) as usize];
            }
            host.create(pick, [x, y])?;
            let mut chain = 1;
            let mut placed = true;
            last = None;
            loop {
                let stop = chain >> 1;
                if stop > 0 && host.control().draw_below(stop) != 0 {
                    break;
                }
                if !placed {
                    break;
                }
                placed = false;
                let limit = walk_limit.max(4);
                let mut walk = 0;
                while walk < limit {
                    let direction = (host.control().draw() & 7) as usize;
                    x += row.space[0] * DIRECTION_X[direction];
                    y += row.space[1] * DIRECTION_Y[direction];
                    placed = spawn_collision_simple(host, [x, y], row.size);
                    walk += 1;
                    if placed {
                        break;
                    }
                }
                if !placed {
                    continue;
                }
                last = Some(host.create(pick, [x, y])?);
                spawned += 1;
                if spawned >= 8 {
                    return Ok(last);
                }
                chain += 1;
            }
            target -= 1;
            walk_limit -= 4;
        }
        retries -= 1;
        if target <= 0 {
            return Ok(last);
        }
    }
}

/// Stop if the second point set is full. Roll the room chance, then try placements with twice the
/// size plus one and 100-subtile spacing. Reserve the resulting point.
pub(crate) fn populate_fn8<H: PopulateHost + ?Sized>(host: &mut H, density: u8, class: i32, chance: u32) -> io::Result<Option<usize>> {
    if host.level_rng().points2_full() {
        return Ok(None);
    }
    check_density(density)?;
    let row = host.object(class)?;
    if host.room_seed().draw() % 100 > chance {
        return Ok(None);
    }
    let size = [row.size[0] * 2 + 1, row.size[1] * 2 + 1];
    let unit = place_with_callback(host, class, size, PointsCallback::Points2)?;
    if let Some(unit) = unit {
        let mode = host.mode(unit);
        host.set_targetable(unit, row.selectable.get(mode).is_some_and(|&s| s != 0));
        let at = host.position(unit);
        let rng = host.level_rng();
        if rng.points2.len() < 4 {
            rng.points2.push(at);
        }
    }
    Ok(unit)
}

/// Roll the room chance, then try up to the area target of random placements. Return on the first
/// success.
pub(crate) fn populate_fn9<H: PopulateHost + ?Sized>(host: &mut H, density: u8, class: i32, chance: u32) -> io::Result<Option<usize>> {
    check_density(density)?;
    let row = host.object(class)?;
    let coords = host.coords();
    if host.room_seed().draw() % 100 > chance {
        return Ok(None);
    }
    for _ in 0..spawn_target(coords, density).max(0) {
        if let Some(unit) = place_at_random(host, class, row.size)? {
            let mode = host.mode(unit);
            host.set_targetable(unit, row.selectable.get(mode).is_some_and(|&s| s != 0));
            return Ok(Some(unit));
        }
    }
    Ok(None)
}
