//! Dispatch special room themes. Slots 0 and 3 are disabled. Slot 1 suppresses ordinary placement,
//! slots 2 and 4 fill grids with objects or items, and slots 5 and 6 place stands or racks.

use std::io;

use super::populate_fns::{PopulateHost, spawn_collision, spawn_collision_simple};

/// Right and left armor stands (0x68, 0x69), then right and left weapon racks (0x6a, 0x6b).
const RACK_TYPES: [i32; 4] = [0x68, 0x69, 0x6a, 0x6b];
/// Two orientations per rack type.
const RACK_TYPE_COUNT: usize = 2;

/// Extend [`PopulateHost`] with item placement for grid themes.
pub trait ThemeHost: PopulateHost {
    /// Request a random ground item at a clear grid cell.
    fn spawn_grid_item(&mut self, at: [i32; 2]);
}

/// Return 1 when a successful theme replaces the normal eight object groups. Otherwise return 0 to
/// allow ordinary placement.
pub fn roll_and_dispatch_populate_fn<H: ThemeHost + ?Sized>(
    host: &mut H,
    populate_mask: u32,
) -> io::Result<i32> {
    let (level_rooms, pop_rooms) = {
        let rng = host.level_rng();
        (rng.level_rooms, rng.rooms)
    };
    // The theme counter stays zero, so the room threshold reduces to a nonnegative room count.
    if level_rooms < 0 {
        return Ok(0);
    }
    let roll = (host.control().draw() % 100) as i32;
    let mut density_pct = 0;
    if pop_rooms > level_rooms / 2 {
        density_pct = 5;
    }
    if pop_rooms > level_rooms - level_rooms / 4 {
        density_pct += 5;
    }
    if roll >= density_pct + 0x0c {
        return Ok(0);
    }
    let mut enabled = [0_i32; 7];
    let mut enabled_count = 0_usize;
    for bit in 0..7_u32 {
        if populate_mask & (1 << bit) != 0 {
            enabled[enabled_count] = (bit + 1) as i32;
            enabled_count += 1;
        }
    }
    let picked = host.control().draw_below(enabled_count as i32) as usize;
    let choice = enabled.get(picked).copied().unwrap_or(0);
    // Both the selected index and the theme ID must be below the enabled count before dispatch.
    if picked < enabled_count && choice < enabled_count as i32 {
        return match choice {
            1 => Ok(always_return_one()),
            2 => populate_grid_objects(host),
            4 => Ok(populate_grid_items(host)),
            5 => roll_armor_stand(host),
            6 => roll_weapon_rack(host),
            _ => Ok(0),
        };
    }
    Ok(0)
}

/// Theme 1 skips ordinary groups without placing anything.
pub fn always_return_one() -> i32 {
    1
}

/// Theme 2 scans every other subtile, drawing before checking class 7's footprint. Place class 7
/// with probability 3/4 or 0x0b otherwise, capped at 32 objects. Always return 1.
pub fn populate_grid_objects<H: PopulateHost + ?Sized>(host: &mut H) -> io::Result<i32> {
    let [x_start, y_start, x_size, y_size] = host.coords();
    let barrel = host.object(7)?;
    let x_end = x_size.wrapping_add(1).wrapping_add(x_start) as u32;
    let y_end = y_size.wrapping_add(1).wrapping_add(y_start) as u32;
    let mut spawned = 0_i32;
    let mut pos_x = x_start as u32;
    while pos_x < x_end {
        let mut pos_y = y_start as u32;
        while pos_y < y_end {
            let draw = host.control().draw();
            let at = [pos_x as i32, pos_y as i32];
            if spawn_collision_simple(host, at, barrel.size) {
                let class = if draw & 3 != 0 { 0x07 } else { 0x0b };
                host.create(class, at)?;
                spawned += 1;
                if spawned >= 0x20 {
                    return Ok(1);
                }
            }
            pos_y = pos_y.wrapping_add(2);
        }
        pos_x = pos_x.wrapping_add(2);
    }
    Ok(1)
}

/// Theme 4 scans every other interior subtile up to 12 per axis. Request items on clear 1x1 cells
/// up to 32 items. Always return 1.
pub fn populate_grid_items<H: ThemeHost + ?Sized>(host: &mut H) -> i32 {
    let [x_start, y_start, x_size, y_size] = host.coords();
    let x_end = x_start.wrapping_add(if x_size > 0x0c { 0x0c } else { x_size }) as u32;
    let y_end = y_start.wrapping_add(if y_size > 0x0c { 0x0c } else { y_size }) as u32;
    let mut spawned = 0_i32;
    let mut pos_x = x_start.wrapping_add(1) as u32;
    while pos_x < x_end {
        let mut pos_y = y_start.wrapping_add(1) as u32;
        while pos_y < y_end {
            let at = [pos_x as i32, pos_y as i32];
            if spawn_collision_simple(host, at, [1, 1]) {
                host.spawn_grid_item(at);
                spawned += 1;
                if spawned >= 0x20 {
                    return 1;
                }
            }
            pos_y = pos_y.wrapping_add(2);
        }
        pos_x = pos_x.wrapping_add(2);
    }
    1
}

/// Roll an orientation and place stands or racks along the corresponding room edge.
fn spawn_armor_stand_or_weapon_rack<H: PopulateHost + ?Sized>(
    host: &mut H,
    rack_type: usize,
) -> io::Result<()> {
    if rack_type >= RACK_TYPE_COUNT {
        return Ok(());
    }
    let vertical = (host.control().draw() & 1) as usize;
    let rack_index = rack_type * 2;
    let index = vertical + rack_index;
    let class = RACK_TYPES[index];
    let obj = host.object(class)?;
    let [x_start, y_start, x_size, y_size] = host.coords();
    let x_end = x_size.wrapping_sub(obj.size[0]).wrapping_add(x_start) as u32;
    let y_end = y_size.wrapping_sub(obj.size[1]).wrapping_add(y_start) as u32;
    if vertical == 0 {
        let step = (obj.size[0].wrapping_mul(2)) as u32;
        if step == 0 {
            return Ok(());
        }
        let y = y_start.wrapping_add(1);
        let mut x = x_start.wrapping_add(obj.size[0]) as u32;
        while x < x_end {
            let at = [x as i32, y];
            if spawn_collision(host, at, obj.size) {
                host.create(RACK_TYPES[rack_index], at)?;
            }
            x = x.wrapping_add(step);
        }
    } else {
        let step = (obj.size[1].wrapping_mul(2)) as u32;
        if step == 0 {
            return Ok(());
        }
        let x = x_start.wrapping_add(1);
        let mut y = y_start.wrapping_add(obj.size[1]) as u32;
        while y < y_end {
            let at = [x, y as i32];
            if spawn_collision(host, at, obj.size) {
                host.create(RACK_TYPES[index], at)?;
            }
            y = y.wrapping_add(step);
        }
    }
    Ok(())
}

/// Theme 5 selects an armor stand.
pub fn roll_armor_stand<H: PopulateHost + ?Sized>(host: &mut H) -> io::Result<i32> {
    spawn_armor_stand_or_weapon_rack(host, 0)?;
    Ok(1)
}

/// Theme 6 selects a weapon rack.
pub fn roll_weapon_rack<H: PopulateHost + ?Sized>(host: &mut H) -> io::Result<i32> {
    spawn_armor_stand_or_weapon_rack(host, 1)?;
    Ok(1)
}
