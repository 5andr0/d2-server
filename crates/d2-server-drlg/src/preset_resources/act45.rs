//! Outdoor, town and preset generation for Acts IV and V, the River of Flame
//! maze and the Secret Cow Level (0x27).

use std::io;

use crate::{
    ds1_header::{Ds1Grid, Ds1Plane, Ds1SubstitutionGroup},
    preset_resources::{
        DeclarationSource, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER, DataSource,
        MemberDeclaration, PRESET_DEF_OFFSET, PRESET_FILE_OFFSET,
        PRESET_MASK_OFFSET, PRESET_OUTDOORS_OFFSET, PRESET_POPS_OFFSET, PRESET_POPULATE_OFFSET,
        PRESET_SCAN_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER, Rect,
            moor_border::{
                ADJACENT_ROAD, PrimaryBorder,
                placement::{Orth, Placement, direction_between, insert_before},
                room_tiles::MoorTileStage,
                rooms::{MoorRooms, PresetScanInputs, preset_spawn_type},
                secondary_border::{BorderTemplate, shuffled_origins},
                wild::{PresetTable, room_vertices},
            },
            rooms::units,
        },
        compiled_rows, invalid_data,
        outdoor_grid::{OutdoorRoom, OutdoorRoomKind, OutdoorRoomPlan},
        read_collision_source, read_table, word,
    },
    seed::Seed,
};

pub mod act4;
pub mod act5;
pub mod cow;
pub mod quest_obj_init;
pub mod rof;
pub mod ubers;

#[cfg(test)]
mod vectors;
#[cfg(test)]
mod tests;

pub const COW_LEVEL: i32 = 0x27;
pub const PANDEMONIUM_FORTRESS: i32 = 0x67;
pub const OUTER_STEPPES: i32 = 0x68;
pub const PLAINS_OF_DESPAIR: i32 = 0x69;
pub const CITY_OF_THE_DAMNED: i32 = 0x6a;
pub const RIVER_OF_FLAME: i32 = 0x6b;
pub const CHAOS_SANCTUARY: i32 = 0x6c;
pub const HARROGATH: i32 = 0x6d;
pub const BLOODY_FOOTHILLS: i32 = 0x6e;
pub const FRIGID_HIGHLANDS: i32 = 0x6f;
pub const ARREAT_PLATEAU: i32 = 0x70;
pub const FROZEN_TUNDRA: i32 = 0x75;
pub const ARREAT_SUMMIT: i32 = 0x78;
pub const NIHILATHAKS_TEMPLE: i32 = 0x79;
pub const MATRONS_DEN: i32 = 0x85;
pub const FORGOTTEN_SANDS: i32 = 0x86;
pub const FURNACE_OF_PAIN: i32 = 0x87;
pub const UBER_TRISTRAM: i32 = 0x88;
pub const COLOSSAL_SUMMIT: i32 = 137;

/// Straight and corner border presets indexed by direction and terrain.
pub(super) const OUTDOOR_TABLE: [u32; 53] = [
    0x1000, 0x2000, 0x4000, 0x8000, 0, 0, 4, 0x16c, 0x31f, 0x10, 5, 0x16d, 0x320, 0x11, 6, 0x16e,
    0x321, 0, 7, 0x16f, 0x322, 0x12, 8, 0x170, 0x323, 0x13, 9, 0x171, 0x324, 0x16, 0xa, 0x172,
    0x325, 0, 0xb, 0x173, 0x326, 0, 0xc, 0x174, 0x327, 0x17, 0xd, 0x175, 0x328, 0, 0xe, 0x176,
    0x329, 0, 0xf, 0x177, 0x32a,
];
/// Road direction indexed by `dy * 3 + dx + 4`.
pub(super) const ROAD_DIRECTION: [i32; 9] = [-1, 1, -1, 0, -1, 2, -1, 3, -1];
/// Offsets for probing visible links in each edge direction.
const LINK_PROBE: [[i32; 2]; 4] = [[-4, 4], [4, -4], [12, 4], [4, 12]];
/// Corner scans for filling blank border cells.
const BLANK_SCANS: [(bool, bool, i32, i32); 4] = [
    (false, false, 1, 1),
    (true, false, -1, 1),
    (false, true, 1, -1),
    (true, true, -1, -1),
];
pub(super) const PREVIOUS_BORDER_SENTINEL: i32 = 0x3e;
pub(super) const OCCUPIED: u32 = 0x1b81;
const FILE_SLOT_SIZE: usize = 60;
const CHUNK: usize = 8;

pub(super) fn unsupported(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, msg.into())
}

pub(super) fn read_level_defs(
    archives: &mut DataSource,
) -> io::Result<Vec<[u8; LEVEL_DEF_RECORD_SIZE]>> {
    let defs = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&defs.bytes, LEVEL_DEFS_MEMBER)?;
    Ok(rows.to_vec())
}

pub(super) fn level_def_i32(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    level: i32,
    offset: usize,
) -> io::Result<i32> {
    let row = rows
        .get(level as usize)
        .ok_or_else(|| unsupported(format!("leveldefs.bin has no row {level}")))?;
    Ok(i32::from_le_bytes(word(row, offset)))
}

pub(super) fn level_def_rect(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    level: i32,
    difficulty: u8,
) -> io::Result<Rect> {
    let d = 4 * usize::from(difficulty);
    Ok(Rect {
        origin: [
            level_def_i32(rows, level, 0x24)?,
            level_def_i32(rows, level, 0x28)?,
        ],
        size: [
            level_def_i32(rows, level, 0x0c + d)?,
            level_def_i32(rows, level, 0x18 + d)?,
        ],
    })
}

pub(super) fn level_def_vis_warp(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    level: i32,
) -> io::Result<([i32; 8], [i32; 8])> {
    let row = rows
        .get(level as usize)
        .ok_or_else(|| unsupported(format!("leveldefs.bin has no row {level}")))?;
    let field = |offset| i32::from_le_bytes(word(row, offset));
    Ok((
        std::array::from_fn(|i| field(0x48 + i * 4)),
        std::array::from_fn(|i| field(0x68 + i * 4)),
    ))
}

/// Apply warp targets to the visibility and warp slots in order.
pub(super) fn apply_warp_targets(
    level: i32,
    vis: &mut [i32; 8],
    warp: &mut [i32; 8],
    targets: &[i32],
) -> io::Result<()> {
    for &target in targets {
        if let Some(slot) = vis.iter().position(|&v| v == target) {
            warp[slot] = -1;
            continue;
        }
        let slot = vis
            .iter()
            .zip(warp.iter())
            .position(|(&v, &w)| v == 0 && w == -1)
            .ok_or_else(|| unsupported(format!("level {level} has no free Vis slot")))?;
        vis[slot] = target;
    }
    Ok(())
}

/// Build sorted open-border links from visible destinations with warp -1.
pub(super) fn build_orths(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    rect: Rect,
    vis: &[i32; 8],
    warp: &[i32; 8],
    lookup_rect: impl Fn(i32) -> Option<Rect>,
) -> io::Result<Vec<Orth>> {
    let mut orths: Vec<Orth> = Vec::new();
    for (&other, &warp_id) in vis.iter().zip(warp) {
        if other == 0 || warp_id != -1 {
            continue;
        }
        let Some(other_rect) = lookup_rect(other) else {
            continue;
        };
        let direction = direction_between(rect, other_rect)
            .ok_or_else(|| unsupported(format!("open neighbor {other} does not share an edge")))?;
        let preset = level_def_i32(rows, other, 0x30)? == 2;
        let orth = Orth {
            level: other,
            rect: other_rect,
            direction,
            preset,
        };
        let at = match orths.len() {
            0 => 0,
            1 => usize::from(!insert_before(&orth, &orths[0])),
            n => (1..n).find(|&i| insert_before(&orth, &orths[i])).unwrap_or(n),
        };
        orths.insert(at, orth);
    }
    Ok(orths)
}

/// Signed remainder with the quotient truncated toward zero.
#[inline]
pub(super) fn c_rem(a: i32, b: i32) -> i32 {
    a % b
}

/// Shared outdoor grid builder producing a [`PrimaryBorder`].
pub(super) struct OutdoorBuilder {
    pub(super) placement: Placement,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) vertices: Vec<[u32; 3]>,
    pub(super) directions: Vec<u8>,
    pub(super) level_seed: Seed,
    pub(super) wilderness_flags: u32,
    pub(super) preset: Vec<u32>,
    pub(super) link: Vec<u32>,
    pub(super) outdoor: Vec<u32>,
    pub(super) misc: Vec<u32>,
    pub(super) cycles: Vec<[u32; 3]>,
    pub(super) writes: Vec<[u32; 4]>,
}

impl OutdoorBuilder {
    pub(super) fn new(placement: Placement) -> io::Result<Self> {
        let width = placement.moor.size[0] / 8;
        let height = placement.moor.size[1] / 8;
        let len = (width * height) as usize;
        let vertices = room_vertices(placement.moor, &placement.orths)?;
        let directions = vec![0; vertices.len()];
        let level_seed = Seed::from_words(
            placement.start_seed.wrapping_add(placement.level as u32),
            666,
        );
        let wilderness_flags = placement.wilderness_flags;
        Ok(Self {
            placement,
            width,
            height,
            vertices,
            directions,
            level_seed,
            wilderness_flags,
            preset: vec![0; len],
            link: vec![0; len],
            outdoor: vec![0; len],
            misc: vec![0; len],
            cycles: Vec::new(),
            writes: Vec::new(),
        })
    }

    pub(super) fn flat(&self, x: i32, y: i32) -> io::Result<usize> {
        if !(0..self.height).contains(&y) {
            return Err(unsupported(format!("grid row {y} outside 0..{}", self.height)));
        }
        let i = y * self.width + x;
        if !(0..self.width * self.height).contains(&i) {
            return Err(unsupported(format!("grid cell ({x},{y}) outside grid")));
        }
        Ok(i as usize)
    }

    pub(super) fn inside(&self, x: i32, y: i32) -> bool {
        (0..self.width).contains(&x) && (0..self.height).contains(&y)
    }

    pub(super) fn get_preset(&self, x: i32, y: i32) -> io::Result<u32> {
        Ok(self.preset[self.flat(x, y)?])
    }

    pub(super) fn get_outdoor(&self, x: i32, y: i32) -> io::Result<u32> {
        Ok(self.outdoor[self.flat(x, y)?])
    }

    pub(super) fn or_outdoor(&mut self, x: i32, y: i32, bits: u32) -> io::Result<()> {
        let idx = self.flat(x, y)?;
        self.outdoor[idx] |= bits;
        Ok(())
    }

    /// Stamp the preset footprint and anchor. File -1 advances the cycle for this Def.
    pub(super) fn spawn_preset_ex(
        &mut self,
        x: i32,
        y: i32,
        def: u32,
        file: i32,
        flag: bool,
        presets: &PresetTable,
    ) -> io::Result<()> {
        let (files, [sx, sy]) = presets.get(def)?;
        let slot = if file == -1 {
            let idx = match self.cycles.iter().position(|node| node[0] == def) {
                Some(i) => i,
                None => {
                    let initial = self.level_seed.draw_below(files as i32);
                    self.cycles.insert(0, [def, files, initial]);
                    0
                }
            };
            let cycle = &mut self.cycles[idx];
            cycle[2] = (cycle[2] + 1) % cycle[1];
            cycle[2]
        } else {
            file as u32
        };
        let mark_solid = flag && ((4..=0xf).contains(&def) || (0x16c..=0x177).contains(&def));
        for gy in y..y + sy {
            for gx in x..x + sx {
                let idx = self.flat(gx, gy)?;
                self.outdoor[idx] = (self.outdoor[idx] & !0xf0000) | (slot << 16) | 0x200;
                if mark_solid {
                    self.outdoor[idx] |= 1;
                }
                self.preset[idx] = 0;
            }
        }
        let anchor = self.flat(x, y)?;
        self.preset[anchor] = def;
        self.writes.push([x as u32, y as u32, def, slot]);
        Ok(())
    }

    /// Check bounds and occupancy for the preset and its requested clearance.
    pub(super) fn test_preset(
        &self,
        x: i32,
        y: i32,
        def: u32,
        off: i32,
        flags: u8,
        presets: &PresetTable,
    ) -> io::Result<bool> {
        let [mut sx, mut sy] = if def == 0 { [1, 1] } else { presets.get(def)?.1 };
        let (mut x0, mut y0) = (x, y);
        if off != 0 {
            if flags & 1 != 0 {
                y0 -= off;
                sy += off;
            }
            if flags & 2 != 0 {
                sx += off;
            }
            if flags & 4 != 0 {
                sy += off;
            }
            if flags & 8 != 0 {
                x0 -= off;
                sx += off;
            }
        }
        for yy in y0..y0 + sy {
            for xx in x0..x0 + sx {
                if !self.inside(xx, yy) {
                    return Ok(false);
                }
                if self.outdoor[self.flat(xx, yy)?] & OCCUPIED != 0 {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Stamp the first valid interior origin in shuffled order.
    pub(super) fn spawn_outdoor_level_preset(
        &mut self,
        def: u32,
        file: i32,
        off: i32,
        flags: u8,
        presets: &PresetTable,
    ) -> io::Result<bool> {
        let (w, h) = (self.width - 2, self.height - 2);
        if w <= 0 || h <= 0 {
            return Ok(false);
        }
        let origins = shuffled_origins(w as usize, h as usize, &mut self.level_seed);
        for [cx, cy] in origins {
            let (gx, gy) = (cx as i32 + 1, cy as i32 + 1);
            if self.test_preset(gx, gy, def, off, flags, presets)? {
                self.spawn_preset_ex(gx, gy, def, file, false, presets)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Mark linked edges with their visibility and outdoor flags.
    pub(super) fn set_out_grid_link_flags(&mut self) -> io::Result<()> {
        let count = self.vertices.len();
        for i in 0..count {
            let [x, y, flags] = self.vertices[i];
            if flags & 1 == 0 {
                continue;
            }
            let [nx, ny, _] = self.vertices[(i + 1) % count];
            let vis_flag = self.out_link_vis(x as i32, y as i32);
            let out_flag = if self.directions[i] != 0 { 3 } else { 1 };
            self.set_edge_flags(x as i32, y as i32, nx as i32, ny as i32, vis_flag, out_flag)?;
        }
        Ok(())
    }

    fn out_link_vis(&self, x: i32, y: i32) -> u32 {
        let edge = if x == 0 {
            usize::from(y == 0)
        } else if y == 0 {
            if x == self.width - 1 { 2 } else { 1 }
        } else if x == self.width - 1 {
            if y == self.height - 1 { 3 } else { 2 }
        } else if y == self.height - 1 {
            3
        } else {
            return 0;
        };
        let px = LINK_PROBE[edge][0] + x * 8 + self.placement.moor.origin[0];
        let py = LINK_PROBE[edge][1] + y * 8 + self.placement.moor.origin[1];
        for orth in &self.placement.orths {
            let ([ox, oy], [ow, oh]) = (orth.rect.origin, orth.rect.size);
            if usize::from(orth.direction) == edge
                && (ox..ox + ow).contains(&px)
                && (oy..oy + oh).contains(&py)
            {
                if let Some(k) = self.placement.vis.iter().position(|&v| v == orth.level) {
                    return 1 << (k + 4);
                }
                return 0;
            }
        }
        0
    }

    fn set_edge_flags(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        link_flag: u32,
        out_flag: u32,
    ) -> io::Result<()> {
        let mut mark = |x: i32, y: i32| -> io::Result<()> {
            let idx = self.flat(x, y)?;
            self.link[idx] |= link_flag;
            self.outdoor[idx] |= out_flag;
            Ok(())
        };
        if x0 == x1 {
            if y0 == y1 {
                return mark(x0, y0);
            }
            for y in y0.min(y1) + 1..y0.max(y1) {
                mark(x0, y)?;
            }
        } else {
            for x in x0.min(x1) + 1..x0.max(x1) {
                mark(x, y0)?;
            }
        }
        mark(x0, y0)?;
        mark(x1, y1)?;
        Ok(())
    }

    /// Place borders for level types 2 (Act I and Cow Level) and 0x1b (Act IV).
    pub(super) fn place_act14_borders(
        &mut self,
        level_type: i32,
        presets: &PresetTable,
    ) -> io::Result<()> {
        let count = self.vertices.len();
        for i in 0..count {
            let cur = self.vertices[i].map(|v| v as i32);
            let next = self.vertices[(i + 1) % count].map(|v| v as i32);
            let after = self.vertices[(i + 2) % count].map(|v| v as i32);
            let dx = (next[0] - cur[0]).signum();
            let dy = (next[1] - cur[1]).signum();
            let ndx = (after[0] - next[0]).signum();
            let ndy = (after[1] - next[1]).signum();
            let length = if dx != 0 {
                (cur[0] - next[0]).abs()
            } else {
                (cur[1] - next[1]).abs()
            };
            let dir = self.directions[i];
            let next_dir = self.directions[(i + 1) % count];
            let mut flag = if dir != 0 { 3 } else { 1 };
            let road = if level_type == 2 {
                usize::from(dir == 0)
            } else {
                3
            };
            let road_dir = ROAD_DIRECTION[(dy * 3 + dx + 4) as usize] as usize;
            let straight = OUTDOOR_TABLE[road + road_dir * 4 + 5];
            if cur[2] & 2 == 0 {
                let (mut x, mut y) = (cur[0], cur[1]);
                while [x, y] != [next[0], next[1]] {
                    x += dx;
                    y += dy;
                    self.spawn_preset_ex(x, y, straight, -1, false, presets)?;
                    self.or_outdoor(x, y, flag)?;
                }
                if cur[2] & 1 != 0 {
                    let mx = cur[0].min(next[0]) + length * dx.abs() / 2;
                    let my = cur[1].min(next[1]) + length * dy.abs() / 2;
                    let idx = self.flat(mx, my)?;
                    self.outdoor[idx] = (self.outdoor[idx] & !0xf0000) | 0x30400;
                }
            }
            let joint_dir = if dir != 0 { dir } else { next_dir };
            if joint_dir != 0 {
                flag |= 2;
            }
            let joint = |x: i32, y: i32, f: i32| -> usize {
                (4 + if f & 2 != 0 { 3 * x + y } else { 4 * x + 2 * y }) as usize
            };
            let idx = ADJACENT_ROAD[joint(ndx, ndy, next[2])][joint(dx, dy, cur[2])];
            if idx != -1 {
                let road_b = if level_type == 2 {
                    usize::from(joint_dir == 0)
                } else {
                    3
                };
                let mut corner = OUTDOOR_TABLE[road_b + idx as usize * 4 + 1];
                if corner == 0x13 {
                    corner = match (dir, next_dir) {
                        (1, 1) => 0x13,
                        (1, _) => 0x14,
                        _ => 0x15,
                    };
                }
                if corner != 0 {
                    self.spawn_preset_ex(next[0], next[1], corner, -1, false, presets)?;
                    self.or_outdoor(next[0], next[1], flag)?;
                }
            }
        }
        self.set_blank_border_cells()
    }

    pub(super) fn set_blank_border_cells(&mut self) -> io::Result<()> {
        for (last_x, last_y, dx, dy) in BLANK_SCANS {
            let gx = if last_x { self.width - 1 } else { 0 };
            let mut y = if last_y { self.height - 1 } else { 0 };
            while self.outdoor[self.flat(gx, y)?] & 1 == 0 {
                let mut x = gx;
                while self.outdoor[self.flat(x, y)?] & 1 == 0 {
                    let idx = self.flat(x, y)?;
                    self.outdoor[idx] |= 0x100;
                    x += dx;
                }
                y += dy;
            }
        }
        Ok(())
    }

    /// Apply secondary borders on a unit grid with preset base 4 or 799.
    pub(super) fn add_secondary_border(
        &mut self,
        archives: &mut DataSource,
        template: BorderTemplate,
        preset_base: i32,
        presets: &PresetTable,
    ) -> io::Result<()> {
        let (grid, groups) = template.load(archives)?;
        let count = groups.len();
        if count == 0 {
            return Ok(());
        }
        let bord_type = template.bord_type();
        let start = if bord_type == 0 {
            self.level_seed.draw_below(count as i32) as usize
        } else {
            0
        };
        for g in 0..count {
            let placed = self.place_standard_border_group(
                template,
                preset_base,
                &grid,
                groups[(start + g) % count],
                presets,
            )?;
            if placed && bord_type == 0 {
                return Ok(());
            }
        }
        Ok(())
    }

    fn place_standard_border_group(
        &mut self,
        template: BorderTemplate,
        preset_base: i32,
        grid: &Ds1Grid<'_>,
        group: Ds1SubstitutionGroup,
        presets: &PresetTable,
    ) -> io::Result<bool> {
        let lvlsub = template.index();
        let [w, h] = group.size.map(|v| v as i32);
        let narrow = lvlsub == 1 && self.wilderness_flags & 0xc != 0;
        let xs = self.width - w + if narrow { -1 } else { 1 };
        let ys = self.height - h + 1;
        let total = i64::from(xs) * i64::from(ys);
        if total <= 0 {
            return Ok(false);
        }
        let strict = lvlsub == 1 && (2..=7).contains(&self.placement.level) && xs < 6 && ys < 6;
        let origins = shuffled_origins(xs as usize, ys as usize, &mut self.level_seed);
        let bord_type = template.bord_type();
        for [bx, by] in origins {
            let (bx, by) = (bx as i32, by as i32);
            if strict && [bx, by] == [2, 2] {
                continue;
            }
            if self.validate_standard_group(preset_base, grid, group, bx, by, presets)? {
                let variant = self.level_seed.draw_below(group.variants as i32) as i32;
                self.apply_standard_group(
                    preset_base,
                    grid,
                    group,
                    bx,
                    by,
                    (w + 1) * (variant + 1),
                    presets,
                )?;
                if bord_type == 0 || bord_type == 1 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn validate_standard_group(
        &self,
        preset_base: i32,
        grid: &Ds1Grid<'_>,
        group: Ds1SubstitutionGroup,
        bx: i32,
        by: i32,
        presets: &PresetTable,
    ) -> io::Result<bool> {
        let [gx, gy] = group.origin;
        for dy in 0..group.size[1] {
            for dx in 0..group.size[0] {
                let floor = grid
                    .cell(Ds1Plane::Floor(0), gx + dx, gy + dy)
                    .map_err(invalid_data)?;
                let wall = grid
                    .cell(Ds1Plane::Wall(0), gx + dx, gy + dy)
                    .map_err(invalid_data)?;
                let (x, y) = (bx + dx as i32, by + dy as i32);
                let cell = self.flat(x, y)?;
                if wall & 1 != 0 {
                    let local = ((wall >> 8) & 0xff) as i32 - 1;
                    if local != PREVIOUS_BORDER_SENTINEL
                        && (preset_base + local) as u32 != self.preset[cell]
                    {
                        return Ok(false);
                    }
                    if self.outdoor[cell] & 0x400 != 0 {
                        return Ok(false);
                    }
                } else if floor & 2 != 0 && !self.test_preset(x, y, 0, 0, 0, presets)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_standard_group(
        &mut self,
        preset_base: i32,
        grid: &Ds1Grid<'_>,
        group: Ds1SubstitutionGroup,
        bx: i32,
        by: i32,
        offset: i32,
        presets: &PresetTable,
    ) -> io::Result<()> {
        let [gx, gy] = group.origin;
        for row in 0..group.size[1] {
            for col in 0..group.size[0] {
                let sx = (gx as i32 + offset) as usize + col;
                let wall = grid
                    .cell(Ds1Plane::Wall(0), sx, gy + row)
                    .map_err(invalid_data)?;
                let floor = grid
                    .cell(Ds1Plane::Floor(0), sx, gy + row)
                    .map_err(invalid_data)?;
                let (x, y) = (bx + col as i32, by + row as i32);
                if wall & 1 != 0 {
                    let local = ((wall >> 8) & 0xff) as i32 - 1;
                    let def = preset_base + local;
                    if def != -5 && local != PREVIOUS_BORDER_SENTINEL {
                        self.spawn_preset_ex(x, y, def as u32, 0, true, presets)?;
                    }
                } else {
                    let cell = self.flat(x, y)?;
                    self.preset[cell] = 0;
                    self.outdoor[cell] = if floor & 2 != 0 { 0 } else { 0x100 };
                }
            }
        }
        Ok(())
    }

    pub(super) fn into_primary_border(self) -> PrimaryBorder {
        PrimaryBorder::from_act45(
            self.placement,
            self.vertices,
            self.directions,
            self.level_seed,
            self.wilderness_flags,
            self.preset,
            self.link,
            self.outdoor,
            self.misc,
            self.cycles,
            self.writes,
        )
    }
}

/// A map block split into 8x8 rooms with clipped edges for the River of Flame
/// (`0x6b`), Arreat Summit (`0x78`) or Nihlathak's Temple (`0x79`).
#[derive(Clone, Copy, Debug)]
pub(super) struct PresetBlock {
    pub(super) origin: [i32; 2],
    pub(super) size: [i32; 2],
    pub(super) def: i32,
    pub(super) preliminary_slot: u8,
    pub(super) committed_slot: u8,
    /// File selection draws to take from the incoming level seed before subdividing this block.
    pub(super) selection_draws: u8,
    pub(super) source_cell: [usize; 2],
}

/// Build the border, logical rooms and tile stage for a level made of preset blocks.
pub(super) fn build_preset_blocks_stage(
    archives: &mut DataSource,
    placement: Placement,
    mut level_seed: Seed,
    blocks: &[PresetBlock],
) -> io::Result<(PrimaryBorder, MoorRooms, MoorTileStage)> {
    let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    let preset_rows =
        compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?;
    let mut rooms: Vec<OutdoorRoom> = Vec::new();
    let mut preset_draws: Vec<([usize; 2], Vec<u32>)> = Vec::new();
    let mut scans: Vec<PresetScanInputs> = Vec::new();
    let mut spawn_points = Vec::new();
    let mut alloc_index = 0usize;

    for block in blocks {
        for _ in 0..block.selection_draws {
            level_seed.draw();
        }
        let raw = preset_rows
            .get(block.def as usize)
            .ok_or_else(|| unsupported(format!("missing LvlPrest row {}", block.def)))?;
        let val = |off| i32::from_le_bytes(word(raw, off));
        if val(PRESET_DEF_OFFSET) != block.def {
            return Err(unsupported(format!("LvlPrest def mismatch for {}", block.def)));
        }
        let dt1_mask = val(PRESET_MASK_OFFSET) as u32;
        let outdoors = val(PRESET_OUTDOORS_OFFSET) != 0;
        let populate = val(PRESET_POPULATE_OFFSET) != 0;
        let scan = val(PRESET_SCAN_OFFSET) != 0;
        let pops = val(PRESET_POPS_OFFSET);
        let [px, py] = [val(PRESET_SIZE_X_OFFSET), val(PRESET_SIZE_Y_OFFSET)];
        let map_size = if px > 0 && py > 0 { [px, py] } else { block.size };

        let mut scan_flags = vec![
            0u32;
            (map_size[0] as usize / CHUNK + 1) * (map_size[1] as usize / CHUNK + 1)
        ];
        let grid_cols = map_size[0] as usize / CHUNK + 1;
        if scan || pops != 0 {
            let slot = usize::from(block.committed_slot);
            let start = PRESET_FILE_OFFSET + slot * FILE_SLOT_SIZE;
            let declaration = MemberDeclaration::from_slot(
                &raw[start..start + FILE_SLOT_SIZE],
                DeclarationSource::TableSlot {
                    table: LEVEL_PRESETS_MEMBER,
                    archive: presets.archive.clone(),
                    ordinal: block.def,
                    slot,
                },
                true,
            )?;
            let (_member, grid) = read_collision_source(archives, declaration)?;
            let decoded = units::read(archives, &grid)?;
            let draws_count = decoded.iter().filter(|u| u.draws_level_seed()).count();
            let mut draws = Vec::with_capacity(draws_count);
            for _ in 0..draws_count {
                draws.push(level_seed.draw());
            }
            if !draws.is_empty() {
                preset_draws.push((block.source_cell, draws));
            }
            let [width, height] = map_size.map(|a| a as usize);
            let grid_size = [width / CHUNK + 1, height / CHUNK + 1];
            let mut local_points = Vec::new();
            if scan {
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
                            if style <= 7 && (sub == 0 || sub == 4 || packed >> 31 != 0) {
                                scan_flags[(y / CHUNK) * grid_size[0] + x / CHUNK] |= 0x10 << style;
                            }
                            if let Some(kind) = preset_spawn_type(style, sub) {
                                local_points.push([x as i32, y as i32, kind]);
                                spawn_points.push([block.origin[0] + x as i32, block.origin[1] + y as i32, kind]);
                            }
                        }
                    }
                }
                units::mark_object_cells(archives, &decoded, grid_size, &mut scan_flags)?;
            }
            let mut waypoint_chunks = Vec::new();
            let mut chunk_vis_flags = Vec::new();
            for (index, &value) in scan_flags.iter().enumerate() {
                let chunk = [index % grid_size[0], index / grid_size[0]];
                if value & 0x30000 != 0 {
                    waypoint_chunks.push(chunk);
                }
                if value & 0x0ff0 != 0 {
                    chunk_vis_flags.push((chunk, value & 0x0ff0));
                }
            }
            scans.push(PresetScanInputs {
                cell: block.source_cell,
                def: block.def,
                slot,
                level_draws: draws_count,
                waypoint_chunks,
                chunk_vis_flags,
                spawn_points: local_points,
            });
        }

        let mut base_flags = 0u32;
        if outdoors {
            base_flags |= 0x80000;
        }
        if !populate {
            base_flags |= 0x800000;
        }

        // Mark the northernmost 0x358 bridge rooms with the open-border visibility
        // flag so they link to the Chaos Sanctuary.
        let rof_cs_vis = (placement.level == RIVER_OF_FLAME && block.def == 0x358)
            .then(|| {
                placement
                    .vis
                    .iter()
                    .zip(placement.warp)
                    .position(|(&v, w)| v == CHAOS_SANCTUARY && w == -1)
                    .map(|slot| 0x10u32 << slot)
            })
            .flatten()
            .unwrap_or(0);

        // Split into eight-tile chunks and crop the final row and column.
        let mut y = block.origin[1];
        let y_end = block.origin[1] + map_size[1];
        let x_end = block.origin[0] + map_size[0];
        let mut chunk_y = 0usize;
        while y < y_end {
            let h = (y_end - y).min(8);
            let mut x = block.origin[0];
            let mut chunk_x = 0usize;
            while x < x_end {
                let w = (x_end - x).min(8);
                let cell_flags = scan_flags[chunk_y * grid_cols + chunk_x]
                    | if y == placement.moor.origin[1] { rof_cs_vis } else { 0 };
                let room_seed_low = level_seed.draw();
                let mut room_seed = Seed::from_words(room_seed_low, 666);
                let initial_seed = room_seed.draw();
                rooms.insert(
                    0,
                    OutdoorRoom {
                        level_id: placement.level,
                        allocation_index: alloc_index,
                        origin: [x, y],
                        size: [w, h],
                        flags: base_flags | cell_flags,
                        dt1_mask,
                        initial_seed,
                        seed: room_seed,
                        source_cell: block.source_cell,
                        kind: OutdoorRoomKind::Preset {
                            def: block.def,
                            preliminary_slot: block.preliminary_slot,
                            committed_slot: block.committed_slot,
                            chunk: [chunk_x, chunk_y],
                        },
                    },
                );
                alloc_index += 1;
                x += 8;
                chunk_x += 1;
            }
            y += 8;
            chunk_y += 1;
        }
    }

    let moor_rooms = MoorRooms {
        open_vis_flags: 0,
        outdoor_dt1_mask: 0,
        substitutions: Vec::new(),
        scans,
        plan: OutdoorRoomPlan {
            rooms,
            post_room_seed: level_seed.clone(),
            preset_draws,
        },
        spawn_points,
    };
    let dim_x = ((placement.moor.size[0] + 7) / 8) as usize;
    let dim_y = ((placement.moor.size[1] + 7) / 8) as usize;
    let border = PrimaryBorder::from_act45(
        placement,
        Vec::new(),
        Vec::new(),
        level_seed,
        0,
        vec![0; dim_x * dim_y],
        vec![0; dim_x * dim_y],
        vec![0; dim_x * dim_y],
        vec![0; dim_x * dim_y],
        Vec::new(),
        Vec::new(),
    );
    let stage = border.room_tile_stage(&moor_rooms, archives)?;
    Ok((border, moor_rooms, stage))
}

/// Look up a Harrogath or siege tile's preset unit.
/// Return `(unit_type, unit_id, mode, [offset_x, offset_y])`.
pub(crate) fn find_act5_preset_type_entry(
    level: i32,
    raw_flags: u32,
    is_type9: bool,
) -> Option<(i32, i32, i32, [i32; 2])> {
    // (orientation/main, type/sub, sub_index(is_type9), unit_id, unit_type, offset_x, offset_y)
    const ACT5_TYPES: [(u32, u32, bool, i32, i32, [i32; 2]); 11] = [
        // index 0x17 (Harrogath 0x6d only)
        (0x03, 0x03, false, 0x1c1, 2, [-2, 4]),
        // index 0x18..=0x21 (0x6d includes 0x18; 0x6f/0x70/0x75 use 0x18..=0x21)
        (0x02, 0x01, false, 0x1b3, 1, [1, 2]),
        (0x02, 0x01, true, 0x1b3, 1, [2, 1]),
        (0x02, 0x06, false, 0x1b3, 1, [1, 1]),
        (0x02, 0x02, false, 0x1b1, 1, [0, 1]),
        (0x02, 0x03, true, 0x1b0, 1, [1, 0]),
        (0x1a, 0x00, false, 0x1b2, 1, [0, 1]),
        (0x02, 0x04, true, 0x20c, 1, [0, 0]),
        (0x02, 0x04, false, 0x20d, 1, [0, 0]),
        (0x1d, 0x00, true, 0x3c, 2, [2, 0]),
        (0x1d, 0x00, false, 0x3c, 2, [0, 2]),
    ];
    let range = match level {
        HARROGATH => 0..=1,
        FRIGID_HIGHLANDS | ARREAT_PLATEAU | FROZEN_TUNDRA => 1..=10,
        _ => return None,
    };
    let main = (raw_flags >> 20) & 0x3f;
    let sub = (raw_flags >> 8) & 0xff;
    for &(entry_main, entry_sub, entry_t9, unit_id, unit_type, offset) in &ACT5_TYPES[range] {
        if main == entry_main && sub == entry_sub && is_type9 == entry_t9 {
            // Monsters start in neutral mode (1). Objects use mode 0.
            let mode = i32::from(unit_type == 1);
            return Some((unit_type, unit_id, mode, offset));
        }
    }
    None
}
