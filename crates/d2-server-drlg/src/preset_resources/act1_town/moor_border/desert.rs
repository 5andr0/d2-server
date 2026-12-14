//! Place the Act II desert levels in two independent lists. The first runs from Lut Gholein to the
//! Valley of Snakes. The second fixes the Canyon of the Magi in place. The Rocky Waste direction
//! selects the town file. Outdoor generation sets link flags and borders before placing
//! level-specific cliffs, exits, waypoints, shrines and presets.

use std::io;

use super::{
    PrimaryBorder,
    level_presets::LevelPresetResult,
    placement::{Orth, Placement, direction_between, insert_before},
    secondary_border::BorderTemplate,
    unsupported,
    wild::{PresetTable, room_vertices},
};
use crate::{
    preset_resources::{
        DataSource,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER, Rect, TownLevel,
            rooms::tiles::cold_room::{self, TownPlan},
        },
        compiled_rows, invalid_data, read_table, word,
    },
    seed::{Seed, streams::ActDrlgSeeds},
};

pub(crate) const LUT_GHOLEIN: i32 = 0x28;
/// Act II nodes in placement order across both lists.
pub(crate) const ACT2_LEVELS: [i32; 7] = [0x28, 0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e];
const LIST1_PREV: [Option<usize>; 6] = [None, Some(0), Some(1), Some(2), Some(3), Some(4)];

#[derive(Clone, Copy)]
enum Place {
    Fixed,
    Adjacent2,
    Entry,
    Adjacent8,
}
const LIST1_FN: [Place; 6] = [Place::Fixed, Place::Adjacent2, Place::Entry, Place::Entry, Place::Entry, Place::Adjacent8];

/// Eight cliff layouts with five (Def, file, x, y) stamps each.
const CLIFFS: [[(u32, i32, i32, i32); 5]; 8] = [
    [(0x178, 1, 0, 4), (0x17a, -1, 2, 4), (0x179, -1, 4, 4), (0x179, -1, 6, 4), (0x178, 2, 8, 4)],
    [(0x178, 1, 0, 4), (0x179, -1, 2, 4), (0x17a, -1, 4, 4), (0x179, -1, 6, 4), (0x178, 2, 8, 4)],
    [(0x178, 1, 0, 4), (0x179, -1, 2, 4), (0x179, -1, 4, 4), (0x17a, -1, 6, 4), (0x178, 2, 8, 4)],
    [(0x178, 2, 8, 4), (0x179, -1, 6, 4), (0x17e, -1, 4, 4), (0x17d, -1, 4, 6), (0x17b, 2, 4, 8)],
    [(0x178, 2, 8, 4), (0x17a, -1, 6, 4), (0x17e, -1, 4, 4), (0x17c, -1, 4, 6), (0x17b, 2, 4, 8)],
    [(0x17b, 1, 4, 0), (0x17d, -1, 4, 2), (0x17c, -1, 4, 4), (0x17c, -1, 4, 6), (0x17b, 2, 4, 8)],
    [(0x17b, 1, 4, 0), (0x17c, -1, 4, 2), (0x17d, -1, 4, 4), (0x17c, -1, 4, 6), (0x17b, 2, 4, 8)],
    [(0x17b, 1, 4, 0), (0x17c, -1, 4, 2), (0x17c, -1, 4, 4), (0x17d, -1, 4, 6), (0x17b, 2, 4, 8)],
];
/// Canyon tomb entrances as (Def, file, x, y).
const TOMB_ENTRIES: [(u32, i32, i32, i32); 9] = [
    (0x180, 0, 8, 0), (0x17f, 2, 6, 0), (0x17f, 1, 4, 0), (0x17f, 0, 2, 0), (0x183, 0, 0, 0),
    (0x181, 0, 0, 2), (0x181, 1, 0, 4), (0x181, 2, 0, 6), (0x182, 0, 0, 8),
];
const OCCUPIED: u32 = 0x1b81;
const SHRINE_LINK: [u32; 4] = [0x1000, 0x2000, 0x4000, 0x8000];
const SHRINE_FLAG: u32 = 0x1000;
const WAYPOINT_RANDOM: u32 = 0x10000;
const WAYPOINT_OUTDOOR: u32 = 0x800;

/// World rectangles by [`ACT2_LEVELS`] node and the first list's directions.
#[derive(Clone, Debug)]
pub struct Act2Placement {
    pub(super) rects: [Rect; 7],
    pub(crate) current: [i32; 6],
    /// Low word of the first act draw.
    pub(crate) start_seed: u32,
}

impl Act2Placement {
    pub fn place(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], difficulty: u8, map_seed: u32) -> io::Result<Self> {
        let d = 4 * usize::from(difficulty);
        let field = |id: i32, offset| -> io::Result<i32> {
            let row = rows.get(id as usize).ok_or_else(|| unsupported(format!("levels.bin has no row {id}")))?;
            Ok(i32::from_le_bytes(word(row, offset)))
        };
        let mut rects = [Rect::default(); 7];
        for (rect, &id) in rects.iter_mut().zip(&ACT2_LEVELS) {
            rect.size = [field(id, 0x0c + d)?, field(id, 0x18 + d)?];
        }
        // Choose the start seed before rolling the staff and boss tombs. Both placement lists start
        // from the resulting act seed.
        let act = ActDrlgSeeds::allocate(1, map_seed);
        let start_seed = act.start_seed;
        // Each list advances its own copy of the act stream.
        let mut seed = act.seed;
        let mut list1: [Rect; 6] = std::array::from_fn(|i| rects[i]);
        let current = parse_list1(&mut list1, &mut seed, |id| Ok([field(id, 0x24)?, field(id, 0x28)?]))?;
        rects[..6].copy_from_slice(&list1);
        // The canyon is fixed and consumes no draw.
        rects[6].origin = [field(0x2e, 0x24)?, field(0x2e, 0x28)?];
        Ok(Self { rects, current, start_seed })
    }

    pub(super) fn rect(&self, level: i32) -> Option<Rect> {
        ACT2_LEVELS.iter().position(|&id| id == level).map(|i| self.rects[i])
    }

    /// The committed world rectangle (origin, size) of an Act II level.
    pub(crate) fn level_rect(&self, level: i32) -> Option<([i32; 2], [i32; 2])> {
        self.rect(level).map(|rect| (rect.origin, rect.size))
    }

    /// The Rocky Waste direction (1 or 2) selects the Lut Gholein file.
    pub(crate) fn town_file(&self) -> i32 {
        self.current[1]
    }

    /// Build Lut Gholein's rooms and mode-zero start marker from the selected file.
    pub fn plan_lut_gholein(&self, archives: &mut DataSource) -> io::Result<TownPlan> {
        let rect = self.rects[0];
        let file = usize::try_from(self.town_file()).map_err(|_| invalid_data("negative Lut Gholein file slot"))?;
        cold_room::plan_town(archives, TownLevel::LUT_GHOLEIN, rect.origin, rect.size, file, self.start_seed)
    }
}

/// Place the first list. Exhausting a node's choices resets it and backs up one node. A validation
/// failure retries the current node.
fn parse_list1(
    rects: &mut [Rect; 6],
    seed: &mut Seed,
    fixed: impl Fn(i32) -> io::Result<[i32; 2]>,
) -> io::Result<[i32; 6]> {
    let mut initial = [-1i32; 6];
    let mut current = [-1i32; 6];
    let mut node = 0usize;
    for _ in 0..1_000_000 {
        if node == 6 {
            return Ok(current);
        }
        let placed = match (LIST1_FN[node], LIST1_PREV[node]) {
            (Place::Fixed, _) => {
                rects[node].origin = fixed(ACT2_LEVELS[node])?;
                true
            }
            (kind, Some(prev)) => {
                let ([px, py], [pw, ph]) = (rects[prev].origin, rects[prev].size);
                let [w, h] = rects[node].size;
                let (count, mask) = if matches!(kind, Place::Adjacent2) { (2, 1) } else { (8, 7) };
                let next = if initial[node] == -1 {
                    let first = if count == 2 { (seed.draw() & mask) as i32 + 1 } else { (seed.draw() & mask) as i32 };
                    initial[node] = first;
                    Some(first)
                } else {
                    let next = if count == 2 {
                        if current[node] != 1 { 1 } else { 2 }
                    } else {
                        (current[node] + 1) % 8
                    };
                    (next != initial[node]).then_some(next)
                };
                match next {
                    None => false,
                    Some(d) => {
                        current[node] = d;
                        rects[node].origin = match kind {
                            Place::Adjacent2 => if d == 1 { [px - w, py] } else { [px, py - h] },
                            Place::Adjacent8 => match d {
                                0 | 1 => [px, py + ph],
                                2 | 3 => [px - w, py],
                                4 | 5 => [px, py - h],
                                _ => [px + pw, py],
                            },
                            // Offset the next level along one of the previous rectangle's four
                            // sides.
                            _ => match d {
                                0 => [px - 8 - w / 2, py + ph],
                                1 => [px + w / 2 + 8, py + ph],
                                2 => [px - w, py - h / 2 - 8],
                                3 => [px - w, py + h / 2 + 8],
                                4 => [px - 8 - w / 2, py - h],
                                5 => [px + w / 2 + 8, py - h],
                                6 => [px + pw, py - h / 2 - 8],
                                _ => [px + pw, py + h / 2 + 8],
                            },
                        };
                        true
                    }
                }
            }
            (_, None) => unreachable!("only the fixed node has no previous node"),
        };
        if !placed {
            initial[node] = -1;
            current[node] = -1;
            node = node.checked_sub(1).ok_or_else(|| unsupported("the Act II placement backtracks past Lut Gholein"))?;
        } else if (0..node).all(|i| Some(i) == LIST1_PREV[node] || !rects[node].overlaps(rects[i])) {
            // Only the preceding linked node is exempt from the overlap check.
            node += 1;
        }
    }
    Err(unsupported("the Act II placement does not settle"))
}

/// Apply reciprocal Vis/Warp updates in node order, linking each node to its predecessor.
pub(crate) fn act2_vis(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], level: i32) -> io::Result<([i32; 8], [i32; 8])> {
    let row = rows.get(level as usize).ok_or_else(|| unsupported(format!("levels.bin has no row {level}")))?;
    let field = |offset| i32::from_le_bytes(word(row, offset));
    let mut vis: [i32; 8] = std::array::from_fn(|i| field(0x48 + i * 4));
    let mut warp: [i32; 8] = std::array::from_fn(|i| field(0x68 + i * 4));
    let mut targets = Vec::new();
    if let Some(node) = ACT2_LEVELS[..6].iter().position(|&id| id == level) {
        for (i, prev) in LIST1_PREV.iter().enumerate() {
            match *prev {
                Some(prev) if i == node => targets.push(ACT2_LEVELS[prev]),
                Some(prev) if prev == node => targets.push(ACT2_LEVELS[i]),
                _ => {}
            }
        }
    }
    for target in targets {
        if let Some(slot) = vis.iter().position(|&v| v == target) {
            warp[slot] = -1;
            continue;
        }
        let slot = vis
            .iter()
            .zip(&warp)
            .position(|(&v, &w)| v == 0 && w == -1)
            .ok_or_else(|| unsupported(format!("level {level} has no free Vis slot")))?;
        vis[slot] = target;
    }
    Ok((vis, warp))
}

impl Placement {
    /// Build sorted connections from Vis slots without a warp. Desert levels have no wilderness
    /// flags.
    pub(super) fn act2(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], act: &Act2Placement, level: i32) -> io::Result<Self> {
        let rect = act.rect(level).ok_or_else(|| unsupported(format!("level {level} is not an Act II level")))?;
        let (vis, warp) = act2_vis(rows, level)?;
        let field = |id: i32, offset| i32::from_le_bytes(word(&rows[id as usize], offset));
        let mut orths: Vec<Orth> = Vec::new();
        for (&other, &warp_id) in vis.iter().zip(&warp) {
            if other == 0 || warp_id != -1 {
                continue;
            }
            let other_rect = act
                .rect(other)
                .ok_or_else(|| unsupported(format!("open neighbor {other} is outside the Act II lists")))?;
            let direction = direction_between(rect, other_rect)
                .ok_or_else(|| unsupported("open desert neighbor does not share an edge"))?;
            let orth = Orth { level: other, rect: other_rect, direction, preset: field(other, 0x30) == 2 };
            let at = match orths.len() {
                0 => 0,
                1 => usize::from(!insert_before(&orth, &orths[0])),
                n => (1..n).find(|&i| insert_before(&orth, &orths[i])).unwrap_or(n),
            };
            orths.insert(at, orth);
        }
        Ok(Self {
            level,
            moor: rect,
            town: act.rects[0],
            orths,
            vis,
            warp,
            start_seed: act.start_seed,
            wilderness_flags: 0,
        })
    }
}

impl PrimaryBorder {
    /// Generate a desert level (0x29 through 0x2e) using the committed act placement.
    pub fn generate_desert_level(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        level: i32,
    ) -> io::Result<(Self, Act2Placement)> {
        if !(0x29..=0x2e).contains(&level) {
            return Err(unsupported(format!("level {level} is not an Act II outdoor level")));
        }
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
        let act = Act2Placement::place(rows, difficulty, map_seed)?;
        let placement = Placement::act2(rows, &act, level)?;
        let presets = PresetTable::read(archives)?;
        let mut border = Self::from_placement(placement);
        border.general = true;
        border.vertices = room_vertices(border.placement.moor, &border.placement.orths)?;
        border.directions = vec![0; border.vertices.len()];
        border.set_out_grid_link_flags();
        border.place_outdoor_borders(&presets)?;
        border.set_blank_border_cells()?;
        let mut waypoint = None;
        let mut shrines = Vec::new();
        let writes_before_tail = border.writes.len();
        match level {
            0x29 => {
                border.canyon_exit(&presets)?;
                border.secondary_213(archives, &presets)?;
                border.add_exits(&presets)?;
                shrines = border.desert_shrines(5);
                border.preset_variants(&[395, 0x19b, 0x191, 0x192, 399, 0x18e, 0x193], false, &presets)?;
            }
            0x2a => {
                border.place_cliffs(&presets)?;
                border.secondary_213(archives, &presets)?;
                border.add_exits(&presets)?;
                waypoint = border.desert_waypoint();
                shrines = border.desert_shrines(5);
                border.preset_variants(&[0x18b, 0x19b, 400, 0x18e], false, &presets)?;
                border.preset_variants(&[404, 0x195, 0x196, 0x197], true, &presets)?;
            }
            0x2b => {
                border.place_cliffs(&presets)?;
                border.secondary_213(archives, &presets)?;
                border.add_exits(&presets)?;
                border.preset_variants(&[396, 0x18d], false, &presets)?;
                waypoint = border.desert_waypoint();
                shrines = border.desert_shrines(5);
                border.preset_variants(&[411, 399, 398, 403], false, &presets)?;
                border.preset_variants(&[395], true, &presets)?;
                border.preset_variants(&[395], true, &presets)?;
            }
            0x2c => {
                border.place_cliffs(&presets)?;
                border.secondary_213(archives, &presets)?;
                border.add_exits(&presets)?;
                border.preset_variants(&[413, 0x198, 0x199, 0x19a], false, &presets)?;
                waypoint = border.desert_waypoint();
                shrines = border.desert_shrines(5);
                border.preset_variants(&[395, 400, 0x18e, 0x194, 0x195], false, &presets)?;
                border.preset_variants(&[0x19b], true, &presets)?;
                border.preset_variants(&[0x19b], true, &presets)?;
            }
            0x2d => border.add_exits(&presets)?,
            _ => {
                border.tomb_entries(&presets)?;
                border.secondary_213(archives, &presets)?;
                shrines = border.desert_shrines(5);
                border.preset_variants(&[401, 0x192, 0x196, 0x197, 0x193], false, &presets)?;
                border.preset_variants(&[0x188, 0x189], true, &presets)?;
            }
        }
        let stamps = border.writes[writes_before_tail..].to_vec();
        border.level_presets = Some(LevelPresetResult { shrines, decoration_roll: 0, waypoint, stamps });
        Ok((border, act))
    }

    /// Forgotten Sands (0x86) uses a fixed Act V rectangle and Act II outdoor generation.
    pub(crate) fn generate_forgotten_sands(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
    ) -> io::Result<Self> {
        const FORGOTTEN_SANDS: i32 = 0x86;
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
        let row = rows
            .get(FORGOTTEN_SANDS as usize)
            .ok_or_else(|| unsupported("leveldefs.bin has no row 0x86 (Forgotten Sands)"))?;
        let field = |offset| i32::from_le_bytes(word(row, offset));
        let d = 4 * usize::from(difficulty);
        let rect = Rect {
            origin: [field(0x24), field(0x28)],
            size: [field(0x0c + d), field(0x18 + d)],
        };
        let vis: [i32; 8] = std::array::from_fn(|i| field(0x48 + i * 4));
        let warp: [i32; 8] = std::array::from_fn(|i| field(0x68 + i * 4));
        let mut act = Seed::from_words(map_seed, 666);
        let start_seed = act.draw();
        let placement = Placement {
            level: FORGOTTEN_SANDS,
            moor: rect,
            town: Rect::default(),
            orths: Vec::new(),
            vis,
            warp,
            start_seed,
            wilderness_flags: 0,
        };
        let presets = PresetTable::read(archives)?;
        let mut border = Self::from_placement(placement);
        border.general = true;
        border.vertices = room_vertices(border.placement.moor, &border.placement.orths)?;
        border.directions = vec![0; border.vertices.len()];
        border.set_out_grid_link_flags();
        border.place_outdoor_borders(&presets)?;
        border.set_blank_border_cells()?;
        let writes_before_tail = border.writes.len();
        // Place the center before the secondary borders, canyon fills and five shrines.
        border.spawn_preset(4, 4, 0x18a, -1, false, &presets)?;
        border.secondary_213(archives, &presets)?;
        border.preset_variants(&[401, 0x192, 0x196, 0x197, 0x193], false, &presets)?;
        border.preset_variants(&[0x188, 0x189], true, &presets)?;
        let shrines = border.desert_shrines(5);
        let stamps = border.writes[writes_before_tail..].to_vec();
        border.level_presets = Some(LevelPresetResult { shrines, decoration_roll: 0, waypoint: None, stamps });
        Ok(border)
    }

    /// Place the canyon exit in the corner facing Lut Gholein.
    fn canyon_exit(&mut self, presets: &PresetTable) -> io::Result<()> {
        let Some(orth) = self.placement.orths.iter().find(|orth| orth.level == LUT_GHOLEIN) else {
            return Ok(());
        };
        // Northwest.
        if orth.direction == 3 {
            let h = self.height();
            self.spawn_preset(0, h - 1, 0x16b, -1, false, presets)
        } else {
            let w = self.width();
            self.spawn_preset(w - 1, 0, 0x16a, -1, false, presets)
        }
    }

    /// Apply LvlSub types 2, 1 and 3 in order with preset base 0x16c.
    fn secondary_213(&mut self, archives: &mut DataSource, presets: &PresetTable) -> io::Result<()> {
        for template in [BorderTemplate::Diag, BorderTemplate::Middle, BorderTemplate::Border] {
            let loaded = template.load(archives)?;
            self.secondary_border((template, loaded), presets)?;
        }
        Ok(())
    }

    /// Place the exit line preset or fail if no cell is available.
    fn add_exits(&mut self, presets: &PresetTable) -> io::Result<()> {
        let line = match self.placement.level {
            0x29 | 0x2a => 0x184,
            0x2b => 0x186,
            0x2c => 0x19c,
            0x2d => 0x185,
            _ => return Err(invalid_data("AddExits has no line for the level")),
        };
        if self.spawn_outdoor_level_preset(line, -1, 0, 0xf, presets)? {
            Ok(())
        } else {
            Err(unsupported("no cell for an exit"))
        }
    }

    /// The low three bits of one level draw select the cliff layout.
    fn place_cliffs(&mut self, presets: &PresetTable) -> io::Result<()> {
        let row = (self.level_seed.draw() & 7) as usize;
        for (def, file, x, y) in CLIFFS[row] {
            self.spawn_preset(x, y, def, file, false, presets)?;
        }
        Ok(())
    }

    /// Place tomb entrances before the canyon center at (4, 4).
    fn tomb_entries(&mut self, presets: &PresetTable) -> io::Result<()> {
        for (def, file, x, y) in TOMB_ENTRIES {
            self.spawn_preset(x, y, def, file, false, presets)?;
        }
        self.spawn_preset(4, 4, 0x18a, -1, false, presets)
    }

    /// Visit each Def once from a random start. With `iterate`, try each LvlPrest file.
    fn preset_variants(&mut self, defs: &[u32], iterate: bool, presets: &PresetTable) -> io::Result<()> {
        let n = defs.len();
        let mut k = self.level_seed.draw_below(n as i32) as usize;
        for _ in 0..n {
            let def = defs[k];
            if iterate {
                let (files, _) = presets.get(def)?;
                for file in 0..files as i32 {
                    self.spawn_outdoor_level_preset(def, file, 0, 0xf, presets)?;
                }
            } else {
                self.spawn_outdoor_level_preset(def, -1, 0, 0xf, presets)?;
            }
            k = (k + 1) % n;
        }
        Ok(())
    }

    /// The interior cell list shuffled by pairs of limited level draws.
    fn desert_cells(&mut self) -> Vec<[i32; 2]> {
        let width = self.width() - 2;
        let total = (self.height() - 2) * width;
        if total <= 0 {
            return Vec::new();
        }
        let mut cells: Vec<_> = (0..total).map(|i| [i % width, i / width]).collect();
        for _ in 0..total {
            let a = self.level_seed.draw_below(total) as usize;
            let b = self.level_seed.draw_below(total) as usize;
            cells.swap(a, b);
        }
        cells
    }

    /// Place the waypoint in the first free cell of the shuffled interior.
    fn desert_waypoint(&mut self) -> Option<[u32; 3]> {
        for [cx, cy] in self.desert_cells() {
            let cell = self.index((cx + 1) as u32, (cy + 1) as u32);
            if self.outdoor[cell] & OCCUPIED == 0 {
                self.link[cell] |= WAYPOINT_RANDOM;
                self.outdoor[cell] |= WAYPOINT_OUTDOOR;
                return Some([(cx + 1) as u32, (cy + 1) as u32, WAYPOINT_RANDOM]);
            }
        }
        None
    }

    /// Place shrines in the desert interior.
    fn desert_shrines(&mut self, mut count: i32) -> Vec<[u32; 3]> {
        let mut style = (self.level_seed.draw() & 3) as usize;
        let mut placed = Vec::new();
        for [cx, cy] in self.desert_cells() {
            if count <= 0 {
                break;
            }
            let cell = self.index((cx + 1) as u32, (cy + 1) as u32);
            if self.outdoor[cell] & OCCUPIED == 0 {
                self.link[cell] |= SHRINE_LINK[style];
                self.outdoor[cell] |= SHRINE_FLAG;
                placed.push([(cx + 1) as u32, (cy + 1) as u32, SHRINE_LINK[style]]);
                style = (style + 1) % 4;
                count -= 1;
            }
        }
        placed
    }
}
