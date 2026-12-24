//! Generate Act I outdoor grids from the placement's boundary ring. Simplify the vertices, mark
//! links and place the primary border. For levels 2 through 7, apply substitution 0, fill corners,
//! apply 1 and 2, place transitions and caves, then apply 3 before linking exits and placing level
//! presets.
//!
//! Vertices start with direction 0. Junction runs on levels 4 through 7 take direction 1 and set
//! wilderness flag 0x20, changing road and corner choices. The Cold Plains uses entrance 0x33 while
//! the Blood Moor places 0x34 far from town.
//!
//! A read past a row can reach the next row in the flat cell array. Reject accesses outside the
//! full array.

use std::io;

use super::{
    ADJACENT_ROAD, PrimaryBorder,
    placement::{LIST2_LEVELS, Orth, Placement, SecondList},
    secondary_border::{BorderTemplate, shuffled_origins},
    unsupported,
};
use crate::{
    ds1_header::{Ds1Grid, Ds1Plane, Ds1SubstitutionGroup},
    preset_resources::{
        LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER, DataSource, PRESET_DEF_OFFSET,
        PRESET_FILES_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET,
        act1_town::{
            CAMP, LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER, MOOR, PlacementList, Rect,
            cold_room::CommittedTownStart,
        },
        compiled_rows, invalid_data, read_table, word,
    },
    seed::Seed,
};

/// Burial Grounds takes the border entrance variant in file slot 4.
const BURIAL_GROUNDS_LEVEL: i32 = 0x11;

/// Outdoor preset lookup by road type and level type.
const OUTDOOR_TABLE: [u32; 53] = [
    0x1000, 0x2000, 0x4000, 0x8000, 0, 0, 4, 0x16c, 0x31f, 0x10, 5, 0x16d, 0x320, 0x11, 6, 0x16e,
    0x321, 0, 7, 0x16f, 0x322, 0x12, 8, 0x170, 0x323, 0x13, 9, 0x171, 0x324, 0x16, 0xa, 0x172,
    0x325, 0, 0xb, 0x173, 0x326, 0, 0xc, 0x174, 0x327, 0x17, 0xd, 0x175, 0x328, 0, 0xe, 0x176,
    0x329, 0, 0xf, 0x177, 0x32a,
];
/// Road direction indexed by `dy * 3 + dx + 4`.
const ROAD_DIRECTION: [i32; 9] = [-1, 1, -1, 0, -1, 2, -1, 3, -1];
/// Vis probe offsets by edge direction.
const LINK_PROBE: [[i32; 2]; 4] = [[-4, 4], [4, -4], [12, 4], [4, 12]];
/// Each corner scan selects the starting column and row, then the x and y increments.
const BLANK_SCANS: [(bool, bool, i32, i32); 4] =
    [(false, false, 1, 1), (true, false, -1, 1), (false, true, 1, -1), (true, true, -1, -1)];
/// Variants for columns 0x1a and 0x1b by border preset 4 through 15.
const VERTICAL_VARIANT: [[u32; 2]; 12] = [
    [2, 2], [0, 3], [1, 1], [3, 0], [0, 2], [0, 1], [1, 0], [2, 0], [2, 3], [1, 3], [3, 1], [3, 2],
];
const BASE_PRESET: i32 = 4;
/// Act II secondary border preset base.
const DESERT_BASE_PRESET: i32 = 0x16c;
/// Act II open-edge preset pairs indexed by `dx + 2 + dy * 2`.
const DESERT_EDGE_PAIR: [u32; 10] = [0x175, 0x174, 0x174, 0x177, 0, 0, 0x175, 0x176, 0x176, 0x177];
const PREVIOUS_BORDER_SENTINEL: i32 = 0x3e;
const OCCUPIED: u32 = 0x1b81;
const DEN_ENTRANCE: u32 = 0x34;
/// Cave entrance for Act I wilderness levels outside the Blood Moor.
const CAVE_ENTRANCE: u32 = 0x33;

/// LvlPrest `Files` and 8-tile extent by Def.
pub(crate) struct PresetTable {
    rows: Vec<Option<(u32, [i32; 2])>>,
}

impl PresetTable {
    pub(crate) fn read(archives: &mut DataSource) -> io::Result<Self> {
        let source = read_table(archives, LEVEL_PRESETS_MEMBER)?;
        let rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&source.bytes, LEVEL_PRESETS_MEMBER)?;
        let rows = rows
            .iter()
            .enumerate()
            .map(|(def, row)| {
                let field = |offset| i32::from_le_bytes(word(row, offset));
                (field(PRESET_DEF_OFFSET) == def as i32).then(|| {
                    (
                        field(PRESET_FILES_OFFSET).max(0) as u32,
                        [field(PRESET_SIZE_X_OFFSET) / 8, field(PRESET_SIZE_Y_OFFSET) / 8],
                    )
                })
            })
            .collect();
        Ok(Self { rows })
    }

    pub(crate) fn get(&self, def: u32) -> io::Result<(u32, [i32; 2])> {
        self.rows
            .get(def as usize)
            .copied()
            .flatten()
            .ok_or_else(|| unsupported("LvlPrest row is not indexed by its Def"))
    }
}

/// The town start the Rogue Encampment of the same placement loads with.
pub(super) fn town_start(list: &PlacementList, drlg_start_seed: u32) -> CommittedTownStart {
    CommittedTownStart {
        direction: list.sides[CAMP].dir,
        town_origin: list.rects[CAMP].origin,
        moor_origin: Some(list.rects[MOOR].origin),
        drlg_start_seed,
    }
}

impl PrimaryBorder {
    /// Generate the Blood Moor through the final border substitution and return the town start from
    /// the same placement.
    pub fn generate(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
    ) -> io::Result<(Self, CommittedTownStart)> {
        Self::generate_level(archives, map_seed, difficulty, 2)
    }

    /// Build Act I levels 2 through 7 or 0x11 through the final border substitution. Seed each
    /// level with the act start seed plus the level ID. Mazes and the Cow level use separate
    /// generators.
    pub fn generate_level(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        level: i32,
    ) -> io::Result<(Self, CommittedTownStart)> {
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
        let (list, start_seed) = PlacementList::from_act(rows, difficulty, map_seed)?;
        let placement = match level {
            2 => Placement::general(rows, &list, start_seed)?,
            3 => Placement::general_level(rows, &list, start_seed, 1)?,
            4 => Placement::general_level(rows, &list, start_seed, 0)?,
            // Burial Grounds is node 4 of the first list, linked to node 1.
            0x11 => Placement::general_level(rows, &list, start_seed, 4)?,
            5..=7 => {
                let second = SecondList::place(rows, difficulty, map_seed)?;
                let node = LIST2_LEVELS.iter().position(|&id| id as i32 == level).expect("list-2 level");
                Placement::second_level(rows, &list, &second, start_seed, node)?
            }
            _ => return Err(unsupported(format!("level {level} is not an Act I wilderness level"))),
        };
        let presets = PresetTable::read(archives)?;
        let mut border = Self::from_placement(placement);
        border.general = true;
        border.vertices = room_vertices(border.placement.moor, &border.placement.orths)?;
        border.directions = vec![0; border.vertices.len()];
        if !matches!(level, 2 | 3 | 0x11) {
            border.mark_border_junctions();
        }
        border.set_out_grid_link_flags();
        border.place_outdoor_borders(&presets)?;
        border.set_blank_border_cells()?;
        // Only levels 2 through 7 get secondary borders, town transitions and exit links. Burial
        // Grounds keeps the primary border.
        if !(2..=7).contains(&level) {
            return Ok((border, town_start(&list, start_seed)));
        }
        let templates = [BorderTemplate::Cliffs, BorderTemplate::Middle, BorderTemplate::Diag, BorderTemplate::Border];
        let mut loaded = Vec::with_capacity(4);
        for template in templates {
            loaded.push((template, template.load(archives)?));
        }
        let [cliffs, middle, diag, rim] = <[_; 4]>::try_from(loaded).map_err(|_| invalid_data("four LvlSub types"))?;
        border.secondary_border(cliffs, &presets)?;
        border.fill_border_corners(&presets)?;
        border.secondary_border(middle, &presets)?;
        border.secondary_border(diag, &presets)?;
        border.town_transitions_and_caves(&presets)?;
        border.secondary_border(rim, &presets)?;
        Ok((border, town_start(&list, start_seed)))
    }

    pub(super) fn from_placement(placement: Placement) -> Self {
        let dimensions = placement.moor.size.map(|v| (v / 8) as usize);
        let len = dimensions[0] * dimensions[1];
        Self {
            dimensions,
            vertices: Vec::new(),
            directions: Vec::new(),
            border_cliffs: None,
            wilderness_flags: placement.wilderness_flags,
            corner_fill: None,
            border_middle: None,
            border_diag: None,
            town_transitions: None,
            border_border: None,
            exit_links: None,
            level_presets: None,
            level_seed: Seed::from_words(placement.start_seed.wrapping_add(placement.level as u32), 666),
            placement,
            preset: vec![0; len],
            link: vec![0; len],
            outdoor: vec![0; len],
            misc: vec![0; len],
            cycles: Vec::new(),
            writes: Vec::new(),
            general: false,
        }
    }

    /// The desert levels and Forgotten Sands (0x86) use level type 0x10.
    pub(crate) fn desert(&self) -> bool {
        (0x29..=0x2e).contains(&self.placement.level) || self.placement.level == 0x86
    }

    /// Act III jungle and Kurast outdoor levels (Spider Forest .. Travincal), level types 0x15/0x16.
    pub(super) fn jungle(&self) -> bool {
        (0x4c..=0x53).contains(&self.placement.level)
    }

    /// Secondary border preset base (4 in Act I, 0x16c in Act II).
    fn border_base(&self) -> i32 {
        if self.desert() { DESERT_BASE_PRESET } else { BASE_PRESET }
    }

    pub(super) fn width(&self) -> i32 {
        self.dimensions[0] as i32
    }

    pub(super) fn height(&self) -> i32 {
        self.dimensions[1] as i32
    }

    /// Add x to the row offset before checking the contiguous array bounds.
    pub(super) fn flat(&self, x: i32, y: i32) -> io::Result<usize> {
        let index = i64::from(y) * i64::from(self.width()) + i64::from(x);
        if (0..self.outdoor.len() as i64).contains(&index) {
            Ok(index as usize)
        } else {
            Err(unsupported("Blood Moor grid access outside the cell array (unresolved)"))
        }
    }

    fn inside(&self, x: i32, y: i32) -> bool {
        (0..self.width()).contains(&x) && (0..self.height()).contains(&y)
    }

    /// A cell is empty when its outdoor occupancy bits are clear.
    fn cell_empty(&self, x: i32, y: i32) -> io::Result<bool> {
        Ok(self.outdoor[self.flat(x, y)?] & OCCUPIED == 0)
    }

    /// Stamp a preset. File -1 selects the next slot through the file tracker.
    pub(super) fn spawn_preset(&mut self, x: i32, y: i32, def: u32, file: i32, flag: bool, presets: &PresetTable) -> io::Result<()> {
        let (files, [cells_x, cells_y]) = presets.get(def)?;
        let slot = if file == -1 {
            if files == 0 {
                return Err(unsupported("LvlPrest file tracker with zero Files"));
            }
            let index = match self.cycles.iter().position(|node| node[0] == def) {
                Some(i) => i,
                None => {
                    let initial = self.level_seed.draw_below(files as i32);
                    self.cycles.insert(0, [def, files, initial]);
                    0
                }
            };
            let cycle = &mut self.cycles[index];
            cycle[2] = (cycle[2] + 1) % cycle[1];
            cycle[2]
        } else {
            file as u32
        };
        let solid = flag && ((4..=0xf).contains(&def) || (0x16c..=0x177).contains(&def));
        for gy in y..y + cells_y {
            for gx in x..x + cells_x {
                let cell = self.flat(gx, gy)?;
                self.outdoor[cell] = (self.outdoor[cell] & !0xf0000) | (slot << 16) | 0x200 | u32::from(solid);
                self.preset[cell] = 0;
            }
        }
        let cell = self.flat(x, y)?;
        self.preset[cell] = def;
        self.writes.push([x as u32, y as u32, def, slot]);
        Ok(())
    }

    /// Check the preset footprint and required flags before stamping.
    pub(super) fn test_preset(&self, x: i32, y: i32, def: u32, offset: i32, flags: u8, presets: &PresetTable) -> io::Result<bool> {
        let [mut w, mut h] = if def == 0 { [1, 1] } else { presets.get(def)?.1 };
        let (mut x0, mut y0) = (x, y);
        if offset != 0 {
            if flags & 1 != 0 {
                y0 -= offset;
                h += offset;
            }
            if flags & 2 != 0 {
                w += offset;
            }
            if flags & 4 != 0 {
                h += offset;
            }
            if flags & 8 != 0 {
                x0 -= offset;
                w += offset;
            }
        }
        for yy in y0..y0 + h {
            for xx in x0..x0 + w {
                if !self.inside(xx, yy) || self.outdoor[self.flat(xx, yy)?] & OCCUPIED != 0 {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Find the neighbor's Vis mask four tiles past the edge.
    fn out_link_vis_flag(&self, x: i32, y: i32) -> u32 {
        let (w, h) = (self.width() - 1, self.height() - 1);
        let direction = if x == 0 {
            usize::from(y == 0)
        } else if y == 0 {
            if x == w { 2 } else { 1 }
        } else if x == w {
            if y == h { 3 } else { 2 }
        } else if y == h {
            3
        } else {
            return 0;
        };
        let [ox, oy] = LINK_PROBE[direction];
        let moor = self.placement.moor;
        let probe = [moor.origin[0] + x * 8 + ox, moor.origin[1] + y * 8 + oy];
        let Some(orth) = self.placement.orths.iter().find(|orth| {
            usize::from(orth.direction) == direction
                && (0..2).all(|a| (orth.rect.origin[a]..orth.rect.origin[a] + orth.rect.size[a]).contains(&probe[a]))
        }) else {
            return 0;
        };
        self.placement.vis.iter().position(|&level| level == orth.level).map_or(0, |slot| 0x10 << slot)
    }

    /// Start at a closed up-to-right or left-to-up corner. Follow rightward and upward edges until
    /// a turn back marks a junction. Set direction 1 along the run and wilderness flag 0x20.
    fn mark_border_junctions(&mut self) {
        let count = self.vertices.len();
        let vertices = self.vertices.clone();
        let v = |i: usize| vertices[i % count].map(|c| c as i32);
        let mut current = 0;
        let mut previous = count - 1;
        let mut complete = false;
        loop {
            let [cx, cy, cf] = v(current);
            let [nx, ny, _] = v(current + 1);
            let [px, py, pf] = v(previous);
            let open = cf & 1 == 0 && pf & 1 == 0;
            let mut next = current;
            if open && ((cx < nx && py > cy) || (cy > ny && px > cx)) {
                let mut last = None;
                let mut n = current;
                loop {
                    if n == 0 {
                        complete = true;
                    }
                    let d1 = (n + 1) % count;
                    let [ax, ay, af] = v(n);
                    let [bx, by, bf] = v(d1);
                    if ay < by || ax > bx || af & 1 != 0 || bf & 1 != 0 {
                        break;
                    }
                    let [qx, qy, _] = v(d1 + 1);
                    if (ax < bx && by < qy && bf & 1 == 0) || (ay > by && bx < qx && bf & 1 == 0) {
                        last = Some(n);
                    }
                    n = d1;
                    if d1 == current {
                        break;
                    }
                }
                next = n;
                if let Some(last) = last {
                    let mut k = current;
                    loop {
                        self.directions[k] = 1;
                        if k == last {
                            break;
                        }
                        k = (k + 1) % count;
                    }
                    self.wilderness_flags |= 0x20;
                }
            }
            current = (next + 1) % count;
            if complete {
                return;
            }
            previous = next;
            if current == 0 {
                return;
            }
        }
    }

    /// Mark both endpoints of every opening. Direction 1 uses outdoor flag 3, other vertices use 1.
    pub(super) fn set_out_grid_link_flags(&mut self) {
        let count = self.vertices.len();
        for i in 0..count {
            let [x, y, flags] = self.vertices[i];
            if flags & 1 == 0 {
                continue;
            }
            let [nx, ny, _] = self.vertices[(i + 1) % count];
            let mask = self.out_link_vis_flag(x as i32, y as i32);
            let outdoor = if self.directions[i] != 0 { 3 } else { 1 };
            for gy in y.min(ny)..=y.max(ny) {
                for gx in x.min(nx)..=x.max(nx) {
                    let cell = self.index(gx, gy);
                    self.link[cell] |= mask;
                    self.outdoor[cell] |= outdoor;
                }
            }
        }
    }

    /// Place Act I and II primary borders. Act II uses road type 2 for straights and corners, and
    /// an open-edge preset pair in place of the 0x30400 stamp.
    pub(super) fn place_outdoor_borders(&mut self, presets: &PresetTable) -> io::Result<()> {
        let count = self.vertices.len();
        for i in 0..count {
            let cur = self.vertices[i].map(|v| v as i32);
            let next = self.vertices[(i + 1) % count].map(|v| v as i32);
            let after = self.vertices[(i + 2) % count].map(|v| v as i32);
            let (dx, dy) = ((next[0] - cur[0]).signum(), (next[1] - cur[1]).signum());
            let (ndx, ndy) = ((after[0] - next[0]).signum(), (after[1] - next[1]).signum());
            let length = if dx != 0 { (cur[0] - next[0]).abs() } else { (cur[1] - next[1]).abs() };
            let lookup = ROAD_DIRECTION[(dy * 3 + dx + 4) as usize];
            if lookup < 0 {
                return Err(unsupported("Blood Moor border edge is not cardinal"));
            }
            // Level type 2 inverts the vertex direction for the road type. Direction 1 sets outdoor
            // flag 3.
            let (direction, next_direction) = (self.directions[i], self.directions[(i + 1) % count]);
            let mut flag = if direction != 0 { 3 } else { 1 };
            let road = if self.desert() { 2 } else { usize::from(direction == 0) };
            let straight = OUTDOOR_TABLE[road + lookup as usize * 4 + 5];
            if cur[2] & 2 == 0 {
                let [mut x, mut y] = [cur[0], cur[1]];
                while [x, y] != [next[0], next[1]] {
                    x += dx;
                    y += dy;
                    self.spawn_preset(x, y, straight, -1, false, presets)?;
                    let cell = self.flat(x, y)?;
                    self.outdoor[cell] |= flag;
                }
                if cur[2] & 1 != 0 {
                    let mx = cur[0].min(next[0]) + length * dx.abs() / 2;
                    let my = cur[1].min(next[1]) + length * dy.abs() / 2;
                    if self.desert() {
                        let k = (dx + 2 + dy * 2) as usize;
                        self.spawn_preset(mx, my, DESERT_EDGE_PAIR[k * 2], -1, false, presets)?;
                        self.spawn_preset(mx + dx.abs(), my + dy.abs(), DESERT_EDGE_PAIR[k * 2 + 1], -1, false, presets)?;
                    } else {
                        let cell = self.flat(mx, my)?;
                        let slot = if self.placement.level == BURIAL_GROUNDS_LEVEL { 0x40400 } else { 0x30400 };
                        self.outdoor[cell] = (self.outdoor[cell] & !0xf0000) | slot;
                    }
                }
            }
            let joint = |dx: i32, dy: i32, flags: i32| -> usize {
                (4 + if flags & 2 != 0 { 3 * dx + dy } else { 4 * dx + 2 * dy }) as usize
            };
            let joint_direction = if direction != 0 { direction } else { next_direction };
            if joint_direction != 0 {
                flag |= 2;
            }
            let index = ADJACENT_ROAD[joint(ndx, ndy, next[2])][joint(dx, dy, cur[2])];
            if index != -1 {
                let road = if self.desert() { 2 } else { usize::from(joint_direction == 0) };
                let mut def = OUTDOOR_TABLE[road + index as usize * 4 + 1];
                if def == 0x13 {
                    def = match (direction, next_direction) {
                        (1, 1) => 0x13,
                        (1, _) => 0x14,
                        _ => 0x15,
                    };
                }
                if def != 0 {
                    self.spawn_preset(next[0], next[1], def, -1, false, presets)?;
                    let cell = self.flat(next[0], next[1])?;
                    self.outdoor[cell] |= flag;
                }
            }
        }
        Ok(())
    }

    /// Blank rows from each corner until reaching a solid cell.
    pub(super) fn set_blank_border_cells(&mut self) -> io::Result<()> {
        for (last_x, last_y, dx, dy) in BLANK_SCANS {
            let gx = if last_x { self.width() - 1 } else { 0 };
            let mut y = if last_y { self.height() - 1 } else { 0 };
            while self.outdoor[self.flat(gx, y)?] & 1 == 0 {
                let mut x = gx;
                while self.outdoor[self.flat(x, y)?] & 1 == 0 {
                    let cell = self.flat(x, y)?;
                    self.outdoor[cell] |= 0x100;
                    x += dx;
                }
                y += dy;
            }
        }
        Ok(())
    }

    /// Apply the single LvlSub row for the requested border type.
    pub(super) fn secondary_border(
        &mut self,
        (template, (grid, groups)): (BorderTemplate, (Ds1Grid<'static>, Vec<Ds1SubstitutionGroup>)),
        presets: &PresetTable,
    ) -> io::Result<()> {
        let count = groups.len();
        if count == 0 {
            return Ok(());
        }
        let bord_type = template.bord_type();
        let start = if bord_type == 0 { self.level_seed.draw_below(count as i32) as usize } else { 0 };
        for g in 0..count {
            let placed = self.place_border_group(template, &grid, groups[(start + g) % count], presets)?;
            if placed && bord_type == 0 {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Shuffle candidate origins at one-cell spacing.
    fn place_border_group(
        &mut self,
        template: BorderTemplate,
        grid: &Ds1Grid<'_>,
        group: Ds1SubstitutionGroup,
        presets: &PresetTable,
    ) -> io::Result<bool> {
        let lvlsub = template.index();
        let [w, h] = group.size.map(|v| v as i32);
        let narrow = lvlsub == 1 && self.wilderness_flags & 0xc != 0;
        let xs = self.width() - w + if narrow { -1 } else { 1 };
        let ys = self.height() - h + 1;
        let total = i64::from(xs) * i64::from(ys);
        if total <= 0 {
            return Ok(false);
        }
        if xs < 0 {
            return Err(unsupported("LvlSub group larger than the Blood Moor on both axes"));
        }
        // Only levels 2 through 7 select variants.
        let strict = lvlsub == 1 && (2..=7).contains(&self.placement.level) && xs < 6 && ys < 6;
        let origins = shuffled_origins(xs as usize, ys as usize, &mut self.level_seed);
        let bord_type = template.bord_type();
        for [bx, by] in origins {
            let [bx, by] = [bx as i32, by as i32];
            if strict && [bx, by] == [2, 2] {
                continue;
            }
            if self.validate_group(grid, group, bx, by, presets)? {
                let variant = self.level_seed.draw_below(group.variants as i32) as i32;
                self.apply_group(grid, group, bx, by, (w + 1) * (variant + 1), presets)?;
                if bord_type == 0 || bord_type == 1 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Validate the template against the existing outdoor grids.
    fn validate_group(&self, grid: &Ds1Grid<'_>, group: Ds1SubstitutionGroup, bx: i32, by: i32, presets: &PresetTable) -> io::Result<bool> {
        let [gx, gy] = group.origin;
        for dy in 0..group.size[1] {
            for dx in 0..group.size[0] {
                let floor = grid.cell(Ds1Plane::Floor(0), gx + dx, gy + dy).map_err(invalid_data)?;
                let wall = grid.cell(Ds1Plane::Wall(0), gx + dx, gy + dy).map_err(invalid_data)?;
                let (x, y) = (bx + dx as i32, by + dy as i32);
                let cell = self.flat(x, y)?;
                if wall & 1 != 0 {
                    let local = ((wall >> 8) & 0xff) as i32 - 1;
                    if local != PREVIOUS_BORDER_SENTINEL && (self.border_base() + local) as u32 != self.preset[cell] {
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

    /// Apply the validated template to the outdoor grids.
    fn apply_group(&mut self, grid: &Ds1Grid<'_>, group: Ds1SubstitutionGroup, bx: i32, by: i32, offset: i32, presets: &PresetTable) -> io::Result<()> {
        let [gx, gy] = group.origin;
        for row in 0..group.size[1] {
            for col in 0..group.size[0] {
                let sx = (gx as i32 + offset) as usize + col;
                let wall = grid.cell(Ds1Plane::Wall(0), sx, gy + row).map_err(invalid_data)?;
                let floor = grid.cell(Ds1Plane::Floor(0), sx, gy + row).map_err(invalid_data)?;
                let (x, y) = (bx + col as i32, by + row as i32);
                if wall & 1 != 0 {
                    let local = ((wall >> 8) & 0xff) as i32 - 1;
                    let def = self.border_base() + local;
                    if def != -5 && local != PREVIOUS_BORDER_SENTINEL {
                        self.spawn_preset(x, y, def as u32, 0, true, presets)?;
                    }
                } else {
                    let cell = self.flat(x, y)?;
                    self.preset[cell] = 0;
                    // Update adjacent presets or clear the cell.
                    self.outdoor[cell] = if floor & 2 != 0 { 0 } else { 0x100 };
                }
            }
        }
        Ok(())
    }

    /// Both columns x and x + 1 must be clear of outdoor flag 2.
    fn column_empty(&self, x: i32) -> io::Result<bool> {
        for y in 0..self.height() {
            if self.outdoor[self.flat(x, y)?] & 2 != 0 || self.outdoor[self.flat(x + 1, y)?] & 2 != 0 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Select the border variant for column 0 (0x1a) or 1 (0x1b).
    fn vertical_variant(&self, x: i32, y: i32, side: usize) -> io::Result<u32> {
        let cell = self.flat(x, y)?;
        let (flags, def) = (self.outdoor[cell], self.preset[cell]);
        Ok(match def {
            0 => if flags & 0x100 != 0 { 0 } else { 3 },
            7 if flags & 0xf0000 == 0x30000 => 3,
            4..=15 => VERTICAL_VARIANT[def as usize - 4][side],
            _ => return Err(unsupported("vertical border over a preset outside the variant table (unresolved)")),
        })
    }

    /// Stamp the vertical border columns.
    fn vertical_border(&mut self, column: i32, presets: &PresetTable) -> io::Result<()> {
        for y in 0..self.height() {
            let variant = self.vertical_variant(column, y, 0)?;
            self.spawn_preset(column, y, 0x1a, variant as i32, false, presets)?;
            let variant = self.vertical_variant(column + 1, y, 1)?;
            self.spawn_preset(column + 1, y, 0x1b, variant as i32, false, presets)?;
        }
        if self.wilderness_flags & 0x14 != 0 {
            self.river_crossing(column, presets)?;
        }
        Ok(())
    }

    /// Place a river crossing with its approaches.
    fn river_crossing(&mut self, column: i32, presets: &PresetTable) -> io::Result<()> {
        let road = self.wilderness_flags & 4 != 0;
        let rows = self.height() - 2;
        let start = self.level_seed.draw_below(rows) as i32;
        let river = |border: &Self, x: i32, y: i32| -> io::Result<bool> {
            Ok(border.outdoor[border.flat(x, y)?] & 0xf0000 == 0x30000)
        };
        for i in 0..rows.max(0) {
            let y = (i + start) % rows + 1;
            let mut candidate = column - 1;
            if !road {
                if !self.cell_empty(candidate, y)? {
                    continue;
                }
                candidate = column + 2;
            }
            if self.cell_empty(candidate, y)? && river(self, column, y)? && river(self, column + 1, y)? {
                self.spawn_preset(column, y, 0x1c, 1, false, presets)?;
                self.spawn_preset(column + 1, y, 0x1c, if road { 3 } else { 2 }, false, presets)?;
                return Ok(());
            }
        }
        Ok(())
    }

    /// Fill eligible border corners and place the cave entrance.
    fn fill_border_corners(&mut self, presets: &PresetTable) -> io::Result<()> {
        if self.wilderness_flags & 0xc != 0 {
            let column = self.width() - 2;
            if self.column_empty(column)? {
                self.vertical_border(column, presets)?;
            }
        }
        if self.wilderness_flags & 0x20 != 0 && self.wilderness_flags & 0x40 == 0 {
            // An odd draw swaps the roles of the scan indices. Keep flat addressing even when the
            // resulting coordinate crosses a row boundary.
            let (w, h) = (self.width(), self.height());
            let rows = self.level_seed.draw() & 1 != 0;
            let mut done = false;
            'scan: for outer in 0..h {
                for inner in 0..w {
                    let [x, y] = if rows { [outer, inner] } else { [inner, outer] };
                    if self.corner_fill_preset(x, y, presets)? {
                        done = true;
                        break 'scan;
                    }
                }
            }
            if !done {
                return Err(unsupported("border placement found no corner"));
            }
        }
        let flags = self.wilderness_flags;
        if flags & 0x1c != 0 && flags & 0x40 == 0 {
            let roll = self.level_seed.draw();
            let x = if roll & 1 != 0 { 3 } else { self.width() - ((!(flags >> 4) & 1) | 4) as i32 };
            let y = if (roll & 3) / 2 != 0 { 3 } else { self.height() - 4 };
            let def = if self.placement.level == 2 { DEN_ENTRANCE } else { CAVE_ENTRANCE };
            self.spawn_preset(x, y, def, -1, false, presets)?;
            self.wilderness_flags |= 0x40;
        }
        Ok(())
    }

    /// A corner with preset 0x10 takes 0x19, while 0x11 takes 0x18.
    fn corner_fill_preset(&mut self, x: i32, y: i32, presets: &PresetTable) -> io::Result<bool> {
        let def = match self.preset[self.flat(x, y)?] {
            0x10 => 0x19,
            0x11 => 0x18,
            _ => return Ok(false),
        };
        self.spawn_preset(x, y, def, -1, false, presets)?;
        self.wilderness_flags |= 0x40;
        Ok(true)
    }

    /// Place town transitions and cave entrances.
    fn town_transitions_and_caves(&mut self, presets: &PresetTable) -> io::Result<()> {
        let flags = self.wilderness_flags;
        if flags & 0x10 != 0 {
            let column = self.width() / 2 - 1;
            if self.column_empty(column)? {
                self.vertical_border(column, presets)?;
            }
        }
        let (w, h) = (self.width(), self.height());
        if flags & 0x80 != 0 {
            self.spawn_preset(0, 0, 3, 1, false, presets)?;
        }
        if flags & 0x100 != 0 {
            self.spawn_preset(w - 7, 0, 3, 2, false, presets)?;
        }
        if flags & 0x200 != 0 {
            self.spawn_preset(0, 1, 2, 1, false, presets)?;
        }
        if flags & 0x400 != 0 {
            self.spawn_preset(0, h - 6, 2, 1, false, presets)?;
        }
        if self.wilderness_flags & 0x40 != 0 {
            return Ok(());
        }
        let placed = if self.placement.level == 2 {
            self.spawn_preset_far_away(self.placement.town, DEN_ENTRANCE, -1, 1, 0xf, presets)?
        } else {
            self.spawn_outdoor_level_preset(CAVE_ENTRANCE, -1, 1, 0xf, presets)?
        };
        if !placed {
            return Err(unsupported("the wilderness cave entrance found no cell"));
        }
        self.wilderness_flags |= 0x40;
        Ok(())
    }

    /// Use the first valid cell in the shuffled interior.
    pub(super) fn spawn_outdoor_level_preset(&mut self, def: u32, file: i32, offset: i32, flags: u8, presets: &PresetTable) -> io::Result<bool> {
        let width = self.width() - 2;
        let total = (self.height() - 2) * width;
        if total <= 0 {
            return Ok(false);
        }
        let mut cells: Vec<[i32; 2]> = (0..total).map(|i| [i % width, i / width]).collect();
        for _ in 0..total {
            let a = self.level_seed.draw_below(total) as usize;
            let b = self.level_seed.draw_below(total) as usize;
            cells.swap(a, b);
        }
        for [cx, cy] in cells {
            if self.test_preset(cx + 1, cy + 1, def, offset, flags, presets)? {
                self.spawn_preset(cx + 1, cy + 1, def, file, false, presets)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Choose the valid cell with the greatest weighted distance from `from`.
    fn spawn_preset_far_away(&mut self, from: Rect, def: u32, file: i32, offset: i32, flags: u8, presets: &PresetTable) -> io::Result<bool> {
        let [wx, wy] = self.placement.moor.origin;
        let (rx, ry) = (self.width() - 2, self.height() - 2);
        let off_x = self.level_seed.draw_below(rx) as i32;
        let off_y = self.level_seed.draw_below(ry) as i32;
        let cx = from.size[0] / 2 + from.origin[0];
        let cy = from.size[1] / 2 + from.origin[1];
        let mut best = (0, None);
        for ly in 0..=ry {
            for lx in 0..=rx {
                let y = (ly + off_y) % ry + 1;
                let x = (off_x + lx) % rx + 1;
                if self.test_preset(x, y, def, offset, flags, presets)? {
                    let dx = (x * 8 - cx + 4 + wx).abs();
                    let dy = (y * 8 - cy + 4 + wy).abs();
                    let distance = if dx > dy { dy + dx * 2 } else { dx + dy * 2 };
                    if best.0 < distance / 2 {
                        best = (distance / 2, Some([x, y]));
                    }
                }
            }
        }
        match best.1 {
            Some([x, y]) => {
                self.spawn_preset(x, y, def, file, false, presets)?;
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

/// Build and simplify the boundary ring, returning grid coordinates and flags in head-first order.
pub(crate) fn room_vertices(level: Rect, orths: &[Orth]) -> io::Result<Vec<[u32; 3]>> {
    #[derive(Clone, Copy)]
    struct Vertex {
        x: i32,
        y: i32,
        flags: u32,
        next: usize,
    }
    let ([lx, ly], [lw, lh]) = (level.origin, level.size.map(|v| v - 1));
    let mut v = vec![
        Vertex { x: lx, y: ly + lh, flags: 0, next: 1 },
        Vertex { x: lx, y: ly, flags: 0, next: 2 },
        Vertex { x: lx + lw, y: ly, flags: 0, next: 3 },
        Vertex { x: lx + lw, y: ly + lh, flags: 0, next: 0 },
    ];
    // Keep the four original corners as fixed anchors while splitting edges.
    for orth in orths {
        let ([ox, oy], [ow, oh]) = (orth.rect.origin, orth.rect.size.map(|s| s - 1));
        // Edge vertex, anchor, edge start, coordinate bounds, sign and vertical flag.
        let (mut edge, anchor, edge_min, coord_min, coord_max, sign, vertical) = match orth.direction {
            0 => (0, v[1].y, v[0].y, oy + oh, oy, -1, true),
            1 => (1, v[2].x, v[1].x, ox, ox + ow, 1, false),
            2 => (2, v[3].y, v[2].y, oy, oy + oh, 1, true),
            3 => (3, v[0].x, v[3].x, ox + ow, ox, -1, false),
            _ => return Err(unsupported("invalid orth direction")),
        };
        let insert = |v: &mut Vec<Vertex>, after: usize, at: i32| -> usize {
            let (x, y) = if vertical { (v[after].x, at) } else { (at, v[after].y) };
            v.push(Vertex { x, y, flags: 0, next: v[after].next });
            let new = v.len() - 1;
            v[after].next = new;
            new
        };
        let edge_min = edge_min * sign;
        let edge_max = coord_min * sign;
        let mark = if edge_max <= edge_min {
            coord_max * sign >= edge_min
        } else if anchor * sign >= edge_max {
            edge = insert(&mut v, edge, coord_min);
            true
        } else {
            false
        };
        if mark {
            v[edge].flags |= 1 | if orth.preset { 2 } else { 0 };
            if coord_max * sign < anchor * sign {
                insert(&mut v, edge, coord_max);
            }
        }
    }
    for vertex in &mut v {
        vertex.x = (vertex.x - lx) / 8;
        vertex.y = (vertex.y - ly) / 8;
    }
    let mut head = 0;
    let mut p = head;
    loop {
        let n = v[p].next;
        if v[p].x == v[n].x && v[p].y == v[n].y {
            if n == head {
                head = p;
            }
            v[p].next = v[n].next;
            v[p].flags |= v[n].flags;
        }
        p = v[p].next;
        if p == head {
            break;
        }
    }
    let mut ring = Vec::new();
    let mut p = head;
    loop {
        if v[p].x < 0 || v[p].y < 0 {
            return Err(invalid_data("negative Blood Moor vertex"));
        }
        ring.push([v[p].x as u32, v[p].y as u32, v[p].flags]);
        p = v[p].next;
        if p == head || ring.len() > v.len() {
            break;
        }
    }
    Ok(ring)
}
