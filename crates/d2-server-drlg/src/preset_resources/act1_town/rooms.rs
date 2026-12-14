//! Prepare Rogue Encampment rooms for later activation.

use crate::data_source::DataSource;

use crate::{ds1_header::Ds1Plane, seed::Seed};

use super::{Rect, TownMap, invalid_data, io, moor_border::room_tiles::{WarpRow, load_warp_rows}};

pub(crate) mod entry;
pub mod tiles;
pub(crate) mod units;

const ROOM_SIZE: usize = 8;
const MAX_SPAWN_POINTS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresetUnitKind {
    Monster,
    Object,
}

#[derive(Debug, Eq, PartialEq)]
pub struct PresetUnit {
    pub kind: PresetUnitKind,
    pub class_id: i32,
    pub mode: i32,
    /// Preset position in world subtiles.
    pub position: [i32; 2],
    pub flags: u32,
    /// Source record retained for binding the member's path data during realization.
    pub(crate) source_index: usize,
    /// NPC path as (action, x, y) in world subtiles.
    pub map_ai: Option<Vec<(i32, i32, i32)>>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct SpawnPoint {
    pub tile: [i32; 2],
    pub spawn_type: i32,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct PopRegion {
    pub(crate) group: u32,
    pub(crate) sub_index: u32,
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
}

#[derive(Debug, Eq, PartialEq)]
pub struct RoomPlan {
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub flags: u32,
    pub(crate) dt1_mask: u32,
    pub(crate) preset_def: i32,
    /// The saved seed initializes the two-word room stream.
    pub(crate) initial_seed: u32,
    pub(crate) seed: Seed,
}

#[derive(Debug)]
pub struct TownRooms {
    pub(crate) town: TownMap,
    pub vis: [i32; 8],
    pub warp: [i32; 8],
    /// Warp rows used to create exits and lit tiles.
    pub(crate) warp_rows: Vec<WarpRow>,
    pub spawn_points: Vec<SpawnPoint>,
    pub(crate) pop_regions: Vec<PopRegion>,
    /// `None` defers copying preset units until room activation.
    pub preset_units: Option<Vec<PresetUnit>>,
    /// Prepending rooms reverses Y/X allocation order.
    pub rooms: Vec<RoomPlan>,
    pub(crate) post_scan_seed: Seed,
    pub post_room_seed: Seed,
}

impl TownMap {
    /// Allocates the ordinary server's multi-room preset plan without activating it.
    pub(crate) fn build_rooms(self, archives: &mut DataSource) -> io::Result<TownRooms> {
        Rect {
            origin: self.origin,
            size: self.map_size,
        }
        .validate_extent(1)?;

        let size = self.map_size.map(|size| size as usize);
        let grid_size = size.map(|size| size / ROOM_SIZE + 1);
        let [cols, rows] = grid_size;
        // Room planning has space for 1,024 cells and 256 row links.
        let cell_count = cols
            .checked_mul(rows)
            .filter(|&count| count <= 1024 && rows <= 256)
            .ok_or_else(|| invalid_data("Act I preset room grid exceeds BuildArea capacity"))?;
        let (vis, warp) = town_warps(&self)?;
        let preset = &self.preset_definition;
        let mut flags = if preset.outdoors { 0x80000 } else { 0 };
        for (index, (&target, &warp_id)) in vis.iter().zip(&warp).enumerate() {
            if target != 0 && warp_id == -1 {
                flags |= 0x10 << index;
            }
        }
        let mut room_flags = vec![flags; cell_count];
        let mut level_seed = self.post_map_seed.clone();
        let area = scan_area(
            &self,
            archives,
            size,
            grid_size,
            &mut room_flags,
            &mut level_seed,
        )?;
        let post_scan_seed = level_seed.clone();
        // Only warp slots need LvlWarp rows. Report a missing row when the tile pass reaches that
        // warp.
        let warp_rows = if warp.iter().any(|&id| id != -1) {
            match load_warp_rows(archives) {
                Ok(rows) => rows,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(error),
            }
        } else {
            Vec::new()
        };

        let [width, height] = size;
        let mut rooms = Vec::with_capacity(width.div_ceil(ROOM_SIZE) * height.div_ceil(ROOM_SIZE));
        for y in (0..height).step_by(ROOM_SIZE) {
            for x in (0..width).step_by(ROOM_SIZE) {
                let mut seed = Seed::from_words(level_seed.draw(), 666);
                let initial_seed = seed.draw();
                let mut flags = room_flags[(y / ROOM_SIZE) * cols + x / ROOM_SIZE];
                if !preset.populate {
                    flags |= 0x800000;
                }
                rooms.push(RoomPlan {
                    origin: [self.origin[0] + x as i32, self.origin[1] + y as i32],
                    size: [
                        (width - x).min(ROOM_SIZE) as i32,
                        (height - y).min(ROOM_SIZE) as i32,
                    ],
                    flags,
                    dt1_mask: preset.dt1_mask,
                    preset_def: preset.room_def,
                    initial_seed,
                    seed,
                });
            }
        }
        rooms.reverse();

        Ok(TownRooms {
            town: self,
            vis,
            warp,
            warp_rows,
            spawn_points: area.spawn_points,
            pop_regions: area.pop_regions,
            preset_units: area.preset_units,
            rooms,
            post_scan_seed,
            post_room_seed: level_seed,
        })
    }
}

/// Accepting the first placement list links the town to its next level, the Blood Moor or Rocky
/// Waste.
fn town_warps(town: &TownMap) -> io::Result<([i32; 8], [i32; 8])> {
    let mut vis = town.level_definition.vis;
    let mut warp = town.level_definition.warp;
    let link = town.town_level.link;
    let slot = vis
        .iter()
        .position(|&target| target == link)
        .or_else(|| {
            vis.iter()
                .zip(&warp)
                .position(|(&target, &warp_id)| target == 0 && warp_id == -1)
        })
        .ok_or_else(|| invalid_data(format!("town has no Vis/Warp slot for level {link}")))?;
    vis[slot] = link;
    warp[slot] = -1;
    Ok((vis, warp))
}

#[derive(Default)]
struct AreaScan {
    spawn_points: Vec<SpawnPoint>,
    pop_regions: Vec<PopRegion>,
    preset_units: Option<Vec<PresetUnit>>,
}

fn scan_area(
    town: &TownMap,
    archives: &mut DataSource,
    [width, height]: [usize; 2],
    grid_size: [usize; 2],
    room_flags: &mut [u32],
    seed: &mut Seed,
) -> io::Result<AreaScan> {
    let preset = &town.preset_definition;
    let mut area = AreaScan::default();
    if !preset.scan && preset.pops == 0 {
        return Ok(area);
    }
    let grid = &town.grid;
    if grid.bounds() != [0..width + 1, 0..height + 1] {
        return Err(invalid_data(
            "Act I scan needs the complete padded DS1 extent",
        ));
    }
    if height + 1 > 256 || preset.pops < 0 {
        return Err(invalid_data("Act I preset dimensions exceed scan capacity"));
    }

    let units = units::read(archives, grid)?;
    let mut accepted: Vec<_> = units
        .iter()
        .rev()
        .filter_map(|record| record.copy_to_map(town.origin, seed))
        .collect();
    accepted.reverse();
    area.preset_units = Some(accepted);

    let [cols, _] = grid_size;
    let mut pops = Vec::<PopMarker>::new();
    for wall in 0..grid.wall_layers() {
        for y in 0..height {
            for x in 0..width {
                if !matches!(grid.orientation(wall, x, y).map_err(invalid_data)?, 10 | 11) {
                    continue;
                }
                let packed = grid
                    .cell(Ds1Plane::Wall(wall), x, y)
                    .map_err(invalid_data)?;
                let style = (packed >> 20) & 0x3f;
                let sub = (packed >> 8) & 0xff;
                if preset.scan && style <= 7 && (sub == 0 || sub == 4 || packed >> 31 != 0) {
                    room_flags[(y / ROOM_SIZE) * cols + x / ROOM_SIZE] |= 0x10 << style;
                }
                if preset.pops > 0 && (8..=29).contains(&style) {
                    register_pop(&mut pops, preset.pops as usize, style, sub, [x, y])?;
                }
                if preset.scan {
                    register_spawn(&mut area.spawn_points, town.origin, style, sub, [x, y])?;
                }
            }
        }
    }
    area.pop_regions = pops
        .into_iter()
        .map(|marker| marker.region(town.origin))
        .collect();

    if preset.scan {
        units::mark_object_cells(archives, &units, grid_size, room_flags)?;
    }
    Ok(area)
}

fn register_spawn(
    points: &mut Vec<SpawnPoint>,
    origin: [i32; 2],
    style: u32,
    sub: u32,
    [x, y]: [usize; 2],
) -> io::Result<()> {
    let spawn_type = match style {
        30 => sub as i32,
        31 => sub as i32 + 5,
        32 => 10,
        33 => 11,
        _ => return Ok(()),
    };
    if points.len() == MAX_SPAWN_POINTS {
        return Err(invalid_data(
            "Act I DS1 exceeds the native spawn-point capacity",
        ));
    }
    points.push(SpawnPoint {
        tile: [origin[0] + x as i32, origin[1] + y as i32],
        spawn_type,
    });
    Ok(())
}

struct PopMarker {
    style: u32,
    sub_index: u32,
    start: [usize; 2],
    end: [usize; 2],
}

impl PopMarker {
    fn region(self, origin: [i32; 2]) -> PopRegion {
        let min: [usize; 2] = std::array::from_fn(|axis| self.start[axis].min(self.end[axis]));
        let max: [usize; 2] = std::array::from_fn(|axis| self.start[axis].max(self.end[axis]));
        PopRegion {
            group: self.style / 4 - 1,
            sub_index: self.sub_index,
            origin: std::array::from_fn(|axis| origin[axis] + min[axis] as i32),
            size: std::array::from_fn(|axis| (max[axis] - min[axis] + 1) as i32),
        }
    }
}

fn register_pop(
    markers: &mut Vec<PopMarker>,
    capacity: usize,
    style: u32,
    sub_index: u32,
    point: [usize; 2],
) -> io::Result<()> {
    if let Some(marker) = markers.iter_mut().find(|marker| marker.style == style) {
        marker.end = point;
    } else {
        if markers.len() == capacity {
            return Err(invalid_data("Act I DS1 exceeds the LvlPrest Pops count"));
        }
        markers.push(PopMarker {
            style,
            sub_index,
            start: point,
            end: [0; 2],
        });
    }
    Ok(())
}
