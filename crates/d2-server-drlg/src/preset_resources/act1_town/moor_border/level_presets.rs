//! Place Act I waypoints, shrines and level presets after linking exits. Levels 3 through 6 get
//! waypoints and levels 2 through 7 take five shrine attempts. Levels 4, 7 and 0x11 skip the two
//! closing rock circles.

use super::{PrimaryBorder, unsupported, wild::PresetTable};
use crate::preset_resources::{
    LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER, DataSource, PRESET_DEF_OFFSET,
    PRESET_FILES_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET, compiled_rows, read_table,
    word,
};
use std::io;

const SHRINE_COUNT: i32 = 5;
const OCCUPIED: u32 = 0x1b81;
const SHRINE_FLAG: u32 = 0x1000;
const PATH_FLAG: u32 = 0x80;
// Four shrine styles written into the link grid.
const SHRINE_LINK: [u32; 4] = [0x1000, 0x2000, 0x4000, 0x8000];
const POND: u32 = 0x2e;
const COTTAGES: u32 = 0x2f;
const CIRCLES: [u32; 2] = [0x1d, 0x1e];
/// Cold Plains uses decoration 0x30, its double 0x31 and then 0x2c.
const PLAINS_DECORATION: u32 = 0x30;
const DOUBLE_DECORATION: u32 = 0x31;
const PLAINS_PRESET: u32 = 0x2c;
/// Level 4 (Stony Field).
const STONY_RANDOM: [u32; 2] = [0xa0, 0x2d];
const STONY_PRESET: u32 = 0xa2;
const STONY_DECORATION: u32 = 0x2a;
const STONY_TAIL: u32 = 0x1f;
/// Level 5 (Dark Wood): three level presets, then decorations 0x30 (double) and 0x2b.
const WOOD_PRESETS: [u32; 3] = [0xa1, 0x29, 0x28];
const WOOD_DECORATION: u32 = 0x2b;
/// Level 6 (Black Marsh): three level presets, then decorations 0x2f (double) and 0x2a.
const MARSH_PRESETS: [u32; 3] = [0xa3, 0x26, 0x27];
/// Level 7 (Tamoe Highland): decorations 0x30 (double) and 0x2b, then 0x1f, without the circles.
const TAMOE_DECORATION: u32 = 0x2b;
/// Burial Grounds has a single stamp of 0x6c at (1, 1).
const BURIAL_PRESET: u32 = 0x6c;
const BURIAL_CELL: [i32; 2] = [1, 1];
/// The level presets with their installed LvlPrest Files and tile extent.
const LEVEL_PRESETS: [(u32, u32, [u32; 2]); 21] = [
    (POND, 1, [8, 8]),
    (COTTAGES, 6, [8, 8]),
    (CIRCLES[0], 3, [8, 8]),
    (CIRCLES[1], 3, [8, 8]),
    (PLAINS_DECORATION, 6, [8, 8]),
    (DOUBLE_DECORATION, 1, [8, 8]),
    (PLAINS_PRESET, 1, [8, 8]),
    (STONY_RANDOM[0], 1, [8, 8]),
    (STONY_RANDOM[1], 1, [8, 8]),
    (STONY_PRESET, 1, [8, 8]),
    (STONY_DECORATION, 4, [8, 8]),
    (STONY_TAIL, 2, [8, 8]),
    (WOOD_PRESETS[0], 1, [8, 8]),
    (WOOD_PRESETS[1], 1, [16, 16]),
    (WOOD_PRESETS[2], 1, [16, 16]),
    (WOOD_DECORATION, 4, [8, 8]),
    (MARSH_PRESETS[0], 1, [8, 8]),
    (MARSH_PRESETS[1], 1, [8, 8]),
    (MARSH_PRESETS[2], 1, [16, 16]),
    (TAMOE_DECORATION, 4, [8, 8]),
    (BURIAL_PRESET, 1, [24, 32]),
];
/// Road flag to search for and flags to write when placing the waypoint.
const ROAD_CELL: u32 = 0x400;
const WAYPOINT_OUTDOOR: u32 = 0x800;
const WAYPOINT_ON_ROAD: u32 = 0x20000;
const WAYPOINT_RANDOM: u32 = 0x10000;
// Neighbor offsets for random outdoor placement, X then Y.
const NEAR_PATH: [[i32; 2]; 8] = [
    [-1, 0],
    [0, -1],
    [0, 1],
    [1, 0],
    [-1, -1],
    [1, 1],
    [1, -1],
    [-1, 1],
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LevelPresetResult {
    /// (grid X, grid Y, link style flag) in placement order.
    pub(crate) shrines: Vec<[u32; 3]>,
    /// First decoration roll for level 2 cottages or level 3 and 4 decorations.
    pub(crate) decoration_roll: u32,
    /// Waypoint cell (grid X, grid Y, link flag) for levels 3 through 6.
    pub(crate) waypoint: Option<[u32; 3]>,
    /// Stamps in placement order as (X, Y, Def, slot).
    pub(crate) stamps: Vec<[u32; 4]>,
}

impl PrimaryBorder {
    pub(crate) fn level_preset_result(&self) -> Option<&LevelPresetResult> {
        self.level_presets.as_ref()
    }

    pub fn spawn_level_presets(
        &mut self,
        archives: &mut DataSource,
    ) -> io::Result<&LevelPresetResult> {
        if self.level_presets.is_none() {
            if self.exit_links.is_none() {
                return Err(unsupported("level presets require the exit links"));
            }
            check_level_presets(archives)?;
            let presets = PresetTable::read(archives)?;
            let mut pass = Pass {
                border: self,
                presets,
                stamps: Vec::new(),
            };
            let level = pass.border.placement.level;
            let waypoint = if (3..=6).contains(&level) { pass.waypoint() } else { None };
            let shrines = if (2..=7).contains(&level) { pass.shrines(SHRINE_COUNT) } else { Vec::new() };
            let decoration_roll = match level {
                2 => {
                    pass.random_outdoor_ds1(POND)?;
                    pass.decorations(COTTAGES, false)?
                }
                3 => {
                    let roll = pass.decorations(PLAINS_DECORATION, true)?;
                    pass.outdoor_preset(PLAINS_PRESET, 0, 0xf)?;
                    roll
                }
                4 => {
                    for def in STONY_RANDOM {
                        pass.random_outdoor_ds1(def)?;
                    }
                    pass.outdoor_preset(STONY_PRESET, 0, 0xf)?;
                    let roll = pass.decorations(COTTAGES, true)?;
                    pass.decorations(STONY_DECORATION, false)?;
                    pass.outdoor_preset(STONY_TAIL, 0, 0xf)?;
                    roll
                }
                5 | 6 => {
                    let (defs, double, single) = if level == 5 {
                        (WOOD_PRESETS, PLAINS_DECORATION, WOOD_DECORATION)
                    } else {
                        (MARSH_PRESETS, COTTAGES, STONY_DECORATION)
                    };
                    for def in defs {
                        pass.outdoor_preset(def, 0, 0xf)?;
                    }
                    let roll = pass.decorations(double, true)?;
                    pass.decorations(single, false)?;
                    roll
                }
                7 => {
                    let roll = pass.decorations(PLAINS_DECORATION, true)?;
                    pass.decorations(TAMOE_DECORATION, false)?;
                    pass.outdoor_preset(STONY_TAIL, 0, 0xf)?;
                    roll
                }
                0x11 => {
                    pass.stamp(BURIAL_CELL[0], BURIAL_CELL[1], BURIAL_PRESET)?;
                    0
                }
                _ => return Err(unsupported(format!("level presets of level {level}"))),
            };
            // Continue after failed placements. Levels 4, 7 and 0x11 finish before the rock
            // circles.
            if !matches!(level, 4 | 7 | 0x11) {
                for def in CIRCLES {
                    pass.outdoor_preset(def, 0, 0xf)?;
                }
            }
            let stamps = pass.stamps;
            self.level_presets = Some(LevelPresetResult {
                shrines,
                decoration_roll,
                waypoint,
                stamps,
            });
        }
        Ok(self.level_presets.as_ref().expect("level presets committed"))
    }
}

struct Pass<'a> {
    border: &'a mut PrimaryBorder,
    presets: PresetTable,
    stamps: Vec<[u32; 4]>,
}

impl Pass<'_> {
    fn size(&self) -> [i32; 2] {
        self.border.dimensions.map(|v| v as i32)
    }

    fn outdoor_at(&self, x: i32, y: i32) -> u32 {
        self.border.outdoor[self.border.index(x as u32, y as u32)]
    }

    /// The interior cell list shuffled by pairs of guarded level draws.
    fn shuffled_cells(&mut self) -> Vec<[i32; 2]> {
        let [w, h] = self.size();
        let width = w - 2;
        let total = (h - 2) * width;
        if total <= 0 {
            return Vec::new();
        }
        let mut cells: Vec<_> = (0..total).map(|i| [i % width, i / width]).collect();
        for _ in 0..total {
            let a = self.border.level_seed.draw_below(total) as usize;
            let b = self.border.level_seed.draw_below(total) as usize;
            cells.swap(a, b);
        }
        cells
    }

    /// Return the first decoration roll even when placing a double.
    fn decorations(&mut self, def: u32, double: bool) -> io::Result<u32> {
        let roll = self.border.level_seed.draw();
        self.random_outdoor_ds1(def)?;
        if roll & 3 != 0 {
            if double && self.border.level_seed.draw() & 1 != 0 {
                self.random_outdoor_ds1(DOUBLE_DECORATION)?;
            }
        } else {
            self.random_outdoor_ds1(def)?;
        }
        Ok(roll)
    }

    /// On level 3, take the first road cell to the Blood Moor in row order (Vis link bit and
    /// outdoor 0x400) and move it off the rim. Otherwise use the first free cell of the shuffled
    /// interior.
    fn waypoint(&mut self) -> Option<[u32; 3]> {
        let [w, h] = self.size();
        let roads = if self.border.placement.level == 3 { h } else { 0 };
        let slot = self.border.placement.vis.iter().position(|&level| level == 2).unwrap_or(8);
        let mask = 1u32.checked_shl(slot as u32 + 4).unwrap_or(0);
        for gy in 0..roads {
            for gx in 0..w {
                let cell = self.border.index(gx as u32, gy as u32);
                if self.border.link[cell] & mask != 0 && self.border.outdoor[cell] & ROAD_CELL != 0 {
                    let mut x = gx.max(1);
                    let mut y = gy.max(1);
                    if x == w - 1 {
                        x -= 1;
                    }
                    if y == h - 1 {
                        y -= 1;
                    }
                    return Some(self.mark_waypoint(x, y, WAYPOINT_ON_ROAD));
                }
            }
        }
        for [cx, cy] in self.shuffled_cells() {
            let [x, y] = [cx + 1, cy + 1];
            if self.outdoor_at(x, y) & OCCUPIED == 0 {
                return Some(self.mark_waypoint(x, y, WAYPOINT_RANDOM));
            }
        }
        None
    }

    fn mark_waypoint(&mut self, x: i32, y: i32, link: u32) -> [u32; 3] {
        let cell = self.border.index(x as u32, y as u32);
        self.border.link[cell] |= link;
        self.border.outdoor[cell] |= WAYPOINT_OUTDOOR;
        [x as u32, y as u32, link]
    }

    fn shrines(&mut self, mut count: i32) -> Vec<[u32; 3]> {
        // Advance the level seed before reading the style.
        let mut style = (self.border.level_seed.draw() & 3) as usize;
        let mut placed = Vec::new();
        for [cx, cy] in self.shuffled_cells() {
            if count <= 0 {
                break;
            }
            let [x, y] = [cx + 1, cy + 1];
            let cell = self.border.index(x as u32, y as u32);
            if self.border.outdoor[cell] & OCCUPIED == 0 {
                self.border.link[cell] |= SHRINE_LINK[style];
                self.border.outdoor[cell] |= SHRINE_FLAG;
                placed.push([x as u32, y as u32, SHRINE_LINK[style]]);
                style = (style + 1) % 4;
                count -= 1;
            }
        }
        placed
    }

    /// Check the entire preset footprint.
    fn fits(&self, x: i32, y: i32, def: u32, offset: i32, flags: u8) -> io::Result<bool> {
        self.border.test_preset(x, y, def, offset, flags, &self.presets)
    }

    /// Stamp the preset using the file tracker to choose a slot.
    fn stamp(&mut self, x: i32, y: i32, def: u32) -> io::Result<()> {
        self.border.spawn_preset(x, y, def, -1, false, &self.presets)?;
        let stamp = *self.border.writes.last().expect("SpawnOutdoorLevelPresetEx records its write");
        self.stamps.push(stamp);
        Ok(())
    }

    fn outdoor_preset(&mut self, def: u32, offset: i32, flags: u8) -> io::Result<bool> {
        for [cx, cy] in self.shuffled_cells() {
            if self.fits(cx + 1, cy + 1, def, offset, flags)? {
                self.stamp(cx + 1, cy + 1, def)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn random_outdoor_ds1(&mut self, def: u32) -> io::Result<bool> {
        for [cx, cy] in self.shuffled_cells() {
            let [gx, gy] = [cx + 1, cy + 1];
            if self.outdoor_at(gx, gy) & PATH_FLAG == 0 {
                continue;
            }
            for [dx, dy] in NEAR_PATH {
                if self.fits(gx + dx, gy + dy, def, 0, 0xf)? {
                    self.stamp(gx + dx, gy + dy, def)?;
                    return Ok(true);
                }
            }
        }
        self.outdoor_preset(def, 0, 0xf)
    }
}

/// The installed LvlPrest rows of the level presets, checked against the Patch winner.
fn check_level_presets(archives: &mut DataSource) -> io::Result<()> {
    let source = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    if !archives.is_shipped(&source.archive, "Patch_D2.mpq") {
        return Err(unsupported("unqualified Blood Moor LvlPrest winner"));
    }
    let rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&source.bytes, LEVEL_PRESETS_MEMBER)?;
    for (def, files, extent) in LEVEL_PRESETS {
        let row = rows
            .get(def as usize)
            .ok_or_else(|| unsupported("missing Act I level preset row"))?;
        let field = |offset| u32::from_le_bytes(word(row, offset));
        if field(PRESET_DEF_OFFSET) != def
            || [field(PRESET_SIZE_X_OFFSET), field(PRESET_SIZE_Y_OFFSET)] != extent
            || field(PRESET_FILES_OFFSET) != files
        {
            return Err(unsupported("unqualified Act I level preset row"));
        }
    }
    Ok(())
}
