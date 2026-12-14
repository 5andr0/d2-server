//! Place Act III levels from Kurast Docks northward. Each of the three 64x192 jungle levels has a
//! 2x6 grid of river and special presets. Sort the jungles by descending world Y, then center the
//! remaining levels above Flayer Jungle. Shared edges determine reciprocal links and open Vis slots
//! supply outdoor connections.

use std::io;

use super::{
    PrimaryBorder,
    level_presets::LevelPresetResult,
    placement::{Orth, Placement, direction_between, insert_before},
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
        compiled_rows, read_table, word,
    },
    seed::Seed,
};

pub(crate) const KURAST_DOCKTOWN: i32 = 0x4b;
/// All nine Act III outdoor/town levels (`0x4b..=0x53`).
pub(crate) const ACT3_LEVELS: [i32; 9] = [0x4b, 0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x52, 0x53];

/// Preset IDs for cells with only special links, indexed by the high nibble.
const JUNGLE_SPECIAL_ONLY: [u32; 17] = [
    0x100, 0x23f, 0x240, 0x241, 0x242, 0x243, 0x244, 0, 0x245, 0x246, 0x247, 0, 0x248, 0, 0, 0, 0,
];
/// Preset IDs indexed by four times the river mask plus the special link direction.
const JUNGLE_RIVER_SPECIAL: [u32; 68] = [
    0, 0, 0, 0, 0, 0x221, 0x222, 0x223, 0x224, 0, 0x225, 0x226, 0, 0, 0x227, 0x228, 0x229, 0x22a,
    0, 0x22b, 0, 0x22c, 0, 0x22d, 0x22e, 0, 0, 0x22f, 0, 0, 0, 0x230, 0x231, 0x232, 0x233, 0, 0,
    0x234, 0x235, 0, 0x236, 0, 0x237, 0, 0, 0, 0x238, 0, 0x239, 0x23a, 0, 0, 0, 0x23b, 0, 0, 0x23c,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
/// File permutations for up to three special presets.
const SPECIAL_PERMS: [[i32; 3]; 6] = [
    [0, 1, 2],
    [1, 0, 2],
    [0, 2, 1],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];
/// Special preset offsets for Spider Forest, Great Marsh and Flayer Jungle.
const JUNGLE_LEVEL_OFFSET: [u32; 3] = [0x0, 0xa, 0x14];

#[derive(Clone, Debug)]
struct SubLevelRecord {
    rect: Rect,
    direction: i32,
    links: Vec<i32>,
    grid_x: usize,
    grid_y: usize,
    cell_map: Vec<u32>,
    special_count: u32,
}

/// Committed Act III rectangles, jungle layouts and connections.
#[derive(Clone, Debug)]
pub struct Act3Placement {
    pub(super) rects: [Rect; 9],
    /// Macro-cell (`2x6`) LvlPrest arrays for Spider Forest (`0x4c`), Great Marsh (`0x4d`) and
    /// Flayer Jungle (`0x4e`).
    pub(super) cell_maps: [Vec<u32>; 3],
    pub(super) special_counts: [u32; 3],
    pub(super) vis: [[i32; 8]; 9],
    pub(super) warp: [[i32; 8]; 9],
    /// Low word of the first act draw.
    pub(crate) start_seed: u32,
    /// The low bit of the second act draw controls jungle interlinks.
    pub(crate) jungle_interlink: bool,
}

/// Rectangles that only touch are separate.
fn separated(a: Rect, b: Rect) -> bool {
    let nx = if a.origin[0] < b.origin[0] {
        b.origin[0] - a.size[0] - a.origin[0]
    } else {
        a.origin[0] - b.size[0] - b.origin[0]
    };
    let ny = if a.origin[1] < b.origin[1] {
        b.origin[1] - a.size[1] - a.origin[1]
    } else {
        a.origin[1] - b.size[1] - b.origin[1]
    };
    !(nx < 0 && ny < 0)
}

/// Require a shared edge of at least one tile. A corner alone does not count.
fn adjacent_edge(a: Rect, b: Rect) -> bool {
    let dx = if a.origin[0] <= b.origin[0] {
        b.origin[0] - a.size[0] - a.origin[0]
    } else {
        a.origin[0] - b.size[0] - b.origin[0]
    };
    let dy = if a.origin[1] <= b.origin[1] {
        b.origin[1] - a.size[1] - a.origin[1]
    } else {
        a.origin[1] - b.size[1] - b.origin[1]
    };
    (dx == 0 && dy <= -1) || (dy == 0 && dx <= -1)
}

/// Place a jungle level directly north or offset along either side of the base.
fn calc_sub_level(height: i32, width: i32, base: Rect, direction: i32) -> Rect {
    let (ox, oy) = match direction {
        0 => (0, -height),
        1 => (-width, height / -3),
        2 => (width, height / -3),
        3 => (-width, (height * -2) / 3),
        4 => (width, (height * -2) / 3),
        _ => (0, 0),
    };
    Rect { origin: [base.origin[0] + ox, base.origin[1] + oy], size: [width, height] }
}

impl Act3Placement {
    pub fn place(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], difficulty: u8, map_seed: u32) -> io::Result<Self> {
        let d = 4 * usize::from(difficulty);
        let field = |id: i32, offset: usize| -> io::Result<i32> {
            let row = rows.get(id as usize).ok_or_else(|| unsupported(format!("levels.bin has no row {id}")))?;
            Ok(i32::from_le_bytes(word(row, offset)))
        };

        let mut seed = Seed::from_words(map_seed, 666);
        let start_seed = seed.draw();
        // Reserve the first draw for the start seed and the second for jungle interlinks.
        let jungle_interlink = (seed.draw() & 1) != 0;

        let town_rect = Rect {
            origin: [field(KURAST_DOCKTOWN, 0x24)?, field(KURAST_DOCKTOWN, 0x28)?],
            size: [field(KURAST_DOCKTOWN, 0x0c + d)?, field(KURAST_DOCKTOWN, 0x18 + d)?],
        };

        // Place the three jungle rectangles north of the docks.
        let sf_w = field(0x4c, 0x0c + d)?;
        let sf_h = field(0x4c, 0x18 + d)?;
        let cells_w = (sf_w / 32) as usize;
        let cells_h = (sf_h / 32) as usize;

        let mut min_x = town_rect.origin[0];
        let mut max_x = min_x + sf_w;
        let max_y = town_rect.origin[1];
        let mut min_y = max_y - sf_h;

        let mut records: Vec<SubLevelRecord> = vec![SubLevelRecord {
            rect: Rect { origin: [town_rect.origin[0], town_rect.origin[1] - sf_h], size: [sf_w, sf_h] },
            direction: 0,
            links: Vec::new(),
            grid_x: 0,
            grid_y: 0,
            cell_map: Vec::new(),
            special_count: 0,
        }];

        while records.len() < 3 {
            let parent_idx = seed.draw_below(records.len() as i32) as usize;
            let direction = (seed.draw() % 5) as i32;
            let cand = calc_sub_level(sf_h, sf_w, records[parent_idx].rect, direction);
            if records.iter().any(|rec| !separated(rec.rect, cand)) {
                continue;
            }
            records[parent_idx].links.push(direction);
            if records[parent_idx].links.len() > 3 {
                return Err(unsupported("Act III jungle link count overflow"));
            }
            min_x = min_x.min(cand.origin[0]);
            min_y = min_y.min(cand.origin[1]);
            max_x = max_x.max(cand.origin[0] + cand.size[0]);
            records.push(SubLevelRecord {
                rect: cand,
                direction,
                links: Vec::new(),
                grid_x: 0,
                grid_y: 0,
                cell_map: Vec::new(),
                special_count: 0,
            });
        }

        if (max_x - min_x) % 32 != 0 || (max_y - min_y) % 32 != 0 {
            return Err(unsupported("Act III jungle bounds not aligned to 32 tiles"));
        }
        let grid_h = ((max_y - min_y) / 32 + 2) as usize;
        let grid_w = ((max_x - min_x) / 32 + 2) as usize;
        let n_cells = grid_w * grid_h;

        let mut sub_map = vec![0i32; n_cells];
        let mut dist_work = vec![0i32; n_cells];
        let mut dist_map = vec![0i32; n_cells];
        let mut flags_map = vec![0u32; n_cells];

        // Rebuild the jungle grids until the layout succeeds.
        loop {
            sub_map.fill(0);
            dist_work.fill(0);
            dist_map.fill(0);
            flags_map.fill(0);

            for (s_idx, rec) in records.iter_mut().enumerate() {
                let gx = ((rec.rect.origin[0] - min_x) / 32 + 1) as usize;
                let gy0 = ((rec.rect.origin[1] - min_y) / 32) as usize;
                let gy = gy0 + 1;
                rec.grid_x = gx;
                rec.grid_y = gy;
                let mut conn = if s_idx == 0 {
                    seed.draw() & 1
                } else {
                    u32::from(rec.direction % 2 == 1)
                };
                let bottom_row = gy0 + cells_h;
                let mut flip_state = conn;

                let mut special_cnt: i32;
                loop {
                    for ry in 0..cells_h {
                        let base = (gy + ry) * grid_w + gx;
                        for rx in 0..cells_w {
                            sub_map[base + rx] = (s_idx + 1) as i32;
                            dist_work[base + rx] = 0;
                            dist_map[base + rx] = 0;
                            flags_map[base + rx] = 0;
                            conn = flip_state;
                        }
                    }
                    let mut exit_col = (gx as isize + conn as isize) as usize;
                    if s_idx != 0 {
                        dist_map[grid_w * bottom_row + exit_col] = 1;
                        let other_off: isize = if conn == 0 { 1 } else { -1 };
                        let other = (exit_col as isize + other_off) as usize;
                        dist_map[grid_w * bottom_row + other] = 2;
                    }
                    for &d in &rec.links {
                        match d {
                            0 => dist_map[gy * grid_w + gx] = 1,
                            1 => dist_map[(gy0 + 4) * grid_w + gx] = 1,
                            2 => dist_map[(gy0 + 4) * grid_w + gx + 1] = 1,
                            3 => dist_map[(gy0 + 2) * grid_w + gx] = 1,
                            4 => dist_map[(gy0 + 2) * grid_w + gx + 1] = 1,
                            _ => {}
                        }
                    }

                    let mut run_len = 0i32;
                    special_cnt = i32::from(s_idx != 0);
                    let mut step_val = ((s_idx + 1) * 100) as i32;
                    let mut row_iter = bottom_row;
                    while row_iter >= gy {
                        let cell_idx = row_iter * grid_w;
                        dist_work[cell_idx + exit_col] = step_val;
                        step_val += 1;
                        let do_step_up = if run_len == 0 || row_iter == gy {
                            true
                        } else {
                            let roll = seed.draw();
                            conn = flip_state;
                            if roll % 3 != 0 {
                                true
                            } else {
                                run_len = 0;
                                if flip_state != 0 {
                                    exit_col -= 1;
                                    conn = 0;
                                    flip_state = 0;
                                } else {
                                    exit_col += 1;
                                    conn = 1;
                                    flip_state = 1;
                                }
                                false
                            }
                        };
                        if do_step_up {
                            run_len += 1;
                            if run_len >= 2 && row_iter > 1 {
                                let other_off: isize = if conn == 0 { 1 } else { -1 };
                                let idx2 = (cell_idx as isize + exit_col as isize + other_off) as usize;
                                if dist_map[idx2] == 0 {
                                    special_cnt += 1;
                                    dist_map[idx2] = 2;
                                }
                            }
                            row_iter -= 1;
                        }
                    }
                    if special_cnt >= 2 {
                        break;
                    }
                }

                // Trim the candidate exits before routing rivers.
                while special_cnt > 3 {
                    let pick = seed.draw_below(special_cnt) as i32;
                    let mut found = false;
                    let mut seen = 0i32;
                    for ry in 0..cells_h {
                        if found {
                            break;
                        }
                        let row_base = (gy + ry) * grid_w + gx;
                        for rx in 0..cells_w {
                            if found {
                                break;
                            }
                            if dist_map[row_base + rx] == 2 {
                                if seen == pick {
                                    dist_map[row_base + rx] = 0;
                                    found = true;
                                    special_cnt -= 1;
                                }
                                seen += 1;
                            }
                        }
                    }
                }
            }

            // Encode river links in the low nibble (west 1, east 2, south 4, north 8).
            for r in 0..grid_h {
                for c in 0..grid_w {
                    let idx = r * grid_w + c;
                    let cur_sub = sub_map[idx];
                    let mut bits = 0u32;
                    if dist_map[idx] == 1 {
                        let mut best = i32::MAX;
                        let n_idx = (r - 1) * grid_w + c;
                        let s_idx = (r + 1) * grid_w + c;
                        let e_idx = idx + 1;
                        let w_idx = idx - 1;
                        let v = dist_work[n_idx];
                        if v != 0 && v < best && sub_map[n_idx] == cur_sub {
                            bits = 8;
                            best = v;
                        }
                        let v = dist_work[s_idx];
                        if v != 0 && v < best && sub_map[s_idx] == cur_sub {
                            bits = 4;
                            best = v;
                        }
                        let v = dist_work[e_idx];
                        if v != 0 && v < best && sub_map[e_idx] == cur_sub {
                            bits = 2;
                            best = v;
                        }
                        let v = dist_work[w_idx];
                        if v != 0 && v < best && sub_map[w_idx] == cur_sub {
                            bits = 1;
                        }
                        if bits & 8 != 0 {
                            flags_map[n_idx] |= 4;
                        }
                        if bits & 4 != 0 {
                            flags_map[s_idx] |= 8;
                        }
                        if bits & 2 != 0 {
                            flags_map[e_idx] |= 1;
                        }
                        if bits & 1 != 0 {
                            flags_map[w_idx] |= 2;
                        }
                        if dist_map[n_idx] == 1 && sub_map[n_idx] != cur_sub {
                            bits |= 8;
                        }
                        if dist_map[s_idx] == 1 && sub_map[s_idx] != cur_sub {
                            bits |= 4;
                        }
                        if dist_map[e_idx] == 1 && sub_map[e_idx] != cur_sub {
                            bits |= 2;
                        }
                        if dist_map[w_idx] == 1 && sub_map[w_idx] != cur_sub {
                            bits |= 1;
                        }
                    }
                    let wval = dist_work[idx];
                    if wval != 0 {
                        if (wval - dist_work[(r - 1) * grid_w + c]).abs() == 1 {
                            bits |= 8;
                        }
                        if (wval - dist_work[(r + 1) * grid_w + c]).abs() == 1 {
                            bits |= 4;
                        }
                        if (wval - dist_work[idx + 1]).abs() == 1 {
                            bits |= 2;
                        }
                        if (wval - dist_work[idx - 1]).abs() == 1 {
                            bits |= 1;
                        }
                    }
                    flags_map[idx] |= bits;
                }
            }

            // Encode special links in the high nibble (west 0x10, east 0x20, south 0x40, north
            // 0x80).
            let mut restart = false;
            for r in 0..grid_h {
                if restart {
                    break;
                }
                for c in 0..grid_w {
                    let idx = r * grid_w + c;
                    let mut cf = flags_map[idx];
                    let cur_sub = sub_map[idx];
                    let start_dir = (seed.draw() & 3) as usize;
                    let was_empty = cf == 0;
                    if dist_map[idx] == 2 {
                        let n_idx = (r - 1) * grid_w + c;
                        let s_idx = (r + 1) * grid_w + c;
                        let e_idx = idx + 1;
                        let w_idx = idx - 1;
                        let nbs = [(n_idx, 0x80u32), (s_idx, 0x40), (e_idx, 0x20), (w_idx, 0x10)];
                        for k in 0..4 {
                            let (nb, bit) = nbs[(start_dir + k) & 3];
                            if sub_map[nb] == cur_sub && flags_map[nb] != 0 && (flags_map[nb] as i32) < 0xf {
                                cf |= bit;
                                break;
                            }
                        }
                        if cf == 0 {
                            restart = true;
                            break;
                        }
                        if was_empty {
                            let mut linked_other = false;
                            for k in 0..4 {
                                let (nb, bit) = nbs[(start_dir + k) & 3];
                                if sub_map[nb] != cur_sub && dist_map[nb] == 2 {
                                    cf |= bit;
                                    linked_other = true;
                                    break;
                                }
                            }
                            let want_extra = (seed.draw() & 1) != 0 && !linked_other;
                            let extra_dir = (seed.draw() & 3) as usize;
                            if want_extra {
                                for k in 0..4 {
                                    let (nb, bit) = nbs[(extra_dir + k) & 3];
                                    if flags_map[nb] != 0 && (flags_map[nb] as i32) < 0xf && (cf & bit) == 0 {
                                        cf |= bit;
                                        break;
                                    }
                                }
                            }
                        }
                        if cf & 0x80 != 0 {
                            flags_map[n_idx] |= 0x40;
                        }
                        if cf & 0x40 != 0 {
                            flags_map[s_idx] |= 0x80;
                        }
                        if cf & 0x20 != 0 {
                            flags_map[e_idx] |= 0x10;
                        }
                        if cf & 0x10 != 0 {
                            flags_map[w_idx] |= 0x20;
                        }
                        dist_map[idx] = 0;
                    }
                    flags_map[idx] |= cf;
                }
            }
            if !restart {
                break;
            }
        }

        // Convert each connectivity mask to a LvlPrest ID.
        for cell in &mut flags_map {
            let cf = *cell;
            let low = cf & 0xf;
            let mapped = if low != 0 {
                if cf >= 0x10 {
                    let mut u = low as usize;
                    if cf & 0x10 != 0 {
                        u = JUNGLE_RIVER_SPECIAL[u * 4] as usize;
                    }
                    if cf & 0x20 != 0 {
                        u = JUNGLE_RIVER_SPECIAL[u * 4 + 1] as usize;
                    }
                    if cf & 0x40 != 0 {
                        u = JUNGLE_RIVER_SPECIAL[u * 4 + 2] as usize;
                    }
                    if cf & 0x80 != 0 {
                        u = JUNGLE_RIVER_SPECIAL[u * 4 + 3] as usize;
                    }
                    if u == 0 {
                        return Err(unsupported(format!("invalid Act III river+special mask {cf:#x}")));
                    }
                    u as u32
                } else {
                    low + 0x211
                }
            } else if cf >= 0x10 {
                let u = JUNGLE_SPECIAL_ONLY[(cf >> 4) as usize];
                if u == 0 {
                    return Err(unsupported(format!("invalid Act III special mask {cf:#x}")));
                }
                u
            } else {
                0
            };
            *cell = mapped;
        }

        for rec in &mut records {
            let mut cm = Vec::with_capacity(cells_w * cells_h);
            let mut sp = 0u32;
            for ry in 0..cells_h {
                for rx in 0..cells_w {
                    let val = flags_map[(rec.grid_y + ry) * grid_w + rec.grid_x + rx];
                    cm.push(val);
                    if val > 0x23e {
                        sp += 1;
                    }
                }
            }
            rec.cell_map = cm;
            rec.special_count = sp;
        }

        // Sort by descending world Y while preserving the order of ties.
        loop {
            let mut swapped = false;
            for i in 0..2 {
                if records[i + 1].rect.origin[1] > records[i].rect.origin[1] {
                    records.swap(i, i + 1);
                    swapped = true;
                }
            }
            if !swapped {
                break;
            }
        }

        let mut rects = [Rect::default(); 9];
        rects[0] = town_rect;
        for (i, rec) in records.iter().enumerate() {
            rects[1 + i] = rec.rect;
        }
        let special_counts = [records[0].special_count, records[1].special_count, records[2].special_count];
        let [c0, c1, c2]: [Vec<u32>; 3] = records
            .into_iter()
            .map(|r| r.cell_map)
            .collect::<Vec<_>>()
            .try_into()
            .expect("three jungle sub-levels");
        let cell_maps = [c0, c1, c2];

        // Center the remaining levels above Flayer Jungle.
        let flayer = rects[3];
        let half_px = flayer.size[0] / 2;
        let mut y_off = 0i32;
        for (i, &lid) in ACT3_LEVELS[4..].iter().enumerate() {
            let sw = field(lid, 0x0c + d)?;
            let sh = field(lid, 0x18 + d)?;
            y_off -= sh;
            rects[4 + i] = Rect {
                origin: [half_px - sw / 2 + flayer.origin[0], flayer.origin[1] + y_off],
                size: [sw, sh],
            };
        }

        // Link levels that share an edge.
        let mut vis_all = [[0i32; 8]; 9];
        let mut warp_all = [[-1i32; 8]; 9];
        for (oi, &outer) in ACT3_LEVELS.iter().enumerate() {
            let mut vis: [i32; 8] = std::array::from_fn(|k| i32::from_le_bytes(word(&rows[outer as usize], 0x48 + k * 4)));
            let mut warp: [i32; 8] = std::array::from_fn(|k| i32::from_le_bytes(word(&rows[outer as usize], 0x68 + k * 4)));
            for (ii, &inner) in ACT3_LEVELS.iter().enumerate() {
                if oi != ii && adjacent_edge(rects[oi], rects[ii]) {
                    if let Some(slot) = vis.iter().position(|&v| v == inner) {
                        warp[slot] = -1;
                    } else {
                        let slot = vis
                            .iter()
                            .zip(&warp)
                            .position(|(&v, &w)| v == 0 && w == -1)
                            .ok_or_else(|| unsupported(format!("level {outer} has no free Vis slot")))?;
                        vis[slot] = inner;
                    }
                }
            }
            vis_all[oi] = vis;
            warp_all[oi] = warp;
        }

        Ok(Self { rects, cell_maps, special_counts, vis: vis_all, warp: warp_all, start_seed, jungle_interlink })
    }

    fn slot(level: i32) -> Option<usize> {
        ACT3_LEVELS.iter().position(|&id| id == level)
    }

    pub(super) fn rect(&self, level: i32) -> Option<Rect> {
        Self::slot(level).map(|i| self.rects[i])
    }

    /// The committed world rectangle `(origin, size)` of an Act III level.
    pub(crate) fn level_rect(&self, level: i32) -> Option<([i32; 2], [i32; 2])> {
        self.rect(level).map(|rect| (rect.origin, rect.size))
    }

    /// Build Kurast Docks from slot 0 of `DockTown3.ds1`, including rooms and the mode-zero start
    /// marker.
    pub fn plan_kurast_docks(&self, archives: &mut DataSource) -> io::Result<TownPlan> {
        let rect = self.rects[0];
        cold_room::plan_town(archives, TownLevel::KURAST_DOCKTOWN, rect.origin, rect.size, 0, self.start_seed)
    }
}

impl Placement {
    /// Sort open Vis connections (`warp == -1`). These levels have no wilderness flags.
    pub(super) fn act3(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], act: &Act3Placement, level: i32) -> io::Result<Self> {
        let slot = Act3Placement::slot(level).ok_or_else(|| unsupported(format!("level {level} is not an Act III level")))?;
        let rect = act.rects[slot];
        let vis = act.vis[slot];
        let warp = act.warp[slot];
        let field = |id: i32, offset| i32::from_le_bytes(word(&rows[id as usize], offset));
        let mut orths: Vec<Orth> = Vec::new();
        for (&other, &warp_id) in vis.iter().zip(&warp) {
            if other == 0 || warp_id != -1 {
                continue;
            }
            let other_rect = act
                .rect(other)
                .ok_or_else(|| unsupported(format!("open neighbor {other} is outside Act III")))?;
            let direction = direction_between(rect, other_rect)
                .ok_or_else(|| unsupported("open jungle neighbor does not share an edge"))?;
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
    /// Generate an outdoor level (`0x4c..=0x53`) using the committed Act III placement.
    pub fn generate_jungle_level(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        level: i32,
    ) -> io::Result<(Self, Act3Placement)> {
        if !(0x4c..=0x53).contains(&level) {
            return Err(unsupported(format!("level {level} is not an Act III outdoor level")));
        }
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
        let act = Act3Placement::place(rows, difficulty, map_seed)?;
        let placement = Placement::act3(rows, &act, level)?;
        let presets = PresetTable::read(archives)?;
        let mut border = Self::from_placement(placement);
        border.general = true;
        border.vertices = room_vertices(border.placement.moor, &border.placement.orths)?;
        border.directions = vec![0; border.vertices.len()];
        border.set_out_grid_link_flags();
        let writes_before = border.writes.len();
        match level {
            0x4c..=0x4e => {
                let d = 4 * usize::from(difficulty);
                let sf = &rows[0x4c];
                let w_cells = (i32::from_le_bytes(word(sf, 0x0c + d)) / 32) as usize;
                let h_cells = (i32::from_le_bytes(word(sf, 0x18 + d)) / 32) as usize;
                let idx = (level - 0x4c) as usize;
                border.build_jungle(&act.cell_maps[idx], act.special_counts[idx], w_cells, h_cells, &presets)?;
            }
            0x4f..=0x52 => border.build_kurast(act.jungle_interlink, &presets)?,
            0x53 => border.build_travincal(&presets)?,
            _ => unreachable!(),
        }
        let stamps = border.writes[writes_before..].to_vec();
        border.level_presets = Some(LevelPresetResult { shrines: Vec::new(), decoration_roll: 0, waypoint: None, stamps });
        Ok((border, act))
    }

    /// Stamp jungle cells in row order using one permutation for all special files.
    fn build_jungle(
        &mut self,
        cell_map: &[u32],
        special_count: u32,
        w_cells: usize,
        h_cells: usize,
        presets: &PresetTable,
    ) -> io::Result<()> {
        let level = self.placement.level;
        let perm_idx = self.level_seed.draw_below(if special_count == 3 { 6 } else { 2 }) as usize;
        let mut arr_idx = 0usize;
        let mut sp_placed = 0usize;
        for yc in 0..h_cells {
            if level == 0x4c && yc == h_cells - 1 {
                let file = i32::from(cell_map[h_cells * w_cells - 1] == 0);
                self.spawn_preset(0, (yc * 4) as i32, 0x23d, file, false, presets)?;
                arr_idx += 2;
            } else if level == 0x4e && yc == 0 {
                let file = i32::from(cell_map[1] == 0);
                self.spawn_preset(0, 0, 0x23e, file, false, presets)?;
                arr_idx += 2;
            } else {
                for xc in 0..w_cells {
                    let mut def = cell_map[arr_idx];
                    arr_idx += 1;
                    let mut file = -1;
                    if def > 0x23e {
                        if sp_placed >= 3 {
                            return Err(unsupported("jungle special preset count >= 3"));
                        }
                        def += JUNGLE_LEVEL_OFFSET[(level - 0x4c) as usize];
                        file = SPECIAL_PERMS[perm_idx][sp_placed];
                        sp_placed += 1;
                    }
                    if def != 0 {
                        self.spawn_preset((xc * 4) as i32, (yc * 4) as i32, def, file, false, presets)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Shuffle cells, then draw one preset per cell until the placement limit is reached or cells
    /// run out.
    fn spawn_random_preset(&mut self, def1: u32, def2: u32, limit: i32, presets: &PresetTable) -> io::Result<()> {
        let span = (def2 - def1 + 1) as i32;
        let gw = self.width();
        let total = gw * self.height();
        if total <= 0 {
            return Ok(());
        }
        let mut cells: Vec<[i32; 2]> = (0..total).map(|i| [i % gw, i / gw]).collect();
        for _ in 0..total {
            let a = self.level_seed.draw_below(total) as usize;
            let b = self.level_seed.draw_below(total) as usize;
            cells.swap(a, b);
        }
        let mut placed = 0;
        for [x, y] in cells {
            let def = def1 + self.level_seed.draw_below(span);
            if self.test_preset(x, y, def, 0, 0xf, presets)? {
                self.spawn_preset(x, y, def, -1, false, presets)?;
                placed += 1;
                if limit > 0 && placed >= limit {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Build Kurast's borders and fill the interior with presets.
    fn build_kurast(&mut self, interlink: bool, presets: &PresetTable) -> io::Result<()> {
        let nx = self.width() - 1;
        let ny = self.height() - 1;
        match self.placement.level {
            0x4f => {
                let east_x = nx / 2;
                let portal_x = if interlink { 1 } else { nx - 1 };
                for x in 1..nx {
                    self.spawn_preset(x, 0, if x == portal_x { 0x265 } else { 0x25d }, -1, false, presets)?;
                }
                let mut x = 1;
                while x < nx {
                    self.spawn_preset(x, ny, if x == east_x { 0x266 } else { 0x25e }, -1, false, presets)?;
                    x += 1 + i32::from(x == east_x);
                }
                for y in 1..ny {
                    self.spawn_preset(nx, y, 0x25f, -1, false, presets)?;
                    self.spawn_preset(0, y, 0x260, -1, false, presets)?;
                }
                self.spawn_preset(0, 0, 0x262, -1, false, presets)?;
                self.spawn_preset(nx, 0, 0x261, -1, false, presets)?;
                self.spawn_preset(0, ny, 0x264, -1, false, presets)?;
                self.spawn_preset(nx, ny, 0x263, -1, false, presets)?;
            }
            0x50 => {
                let p1 = if interlink { 1 } else { nx - 1 };
                let p2 = if interlink { nx - 1 } else { 1 };
                for x in 1..nx {
                    self.spawn_preset(x, 0, if x == p2 { 0x273 } else { 0x26b }, -1, false, presets)?;
                    self.spawn_preset(x, ny, if x == p1 { 0x274 } else { 0x26c }, -1, false, presets)?;
                }
                for y in 1..ny {
                    self.spawn_preset(nx, y, 0x26d, -1, false, presets)?;
                    self.spawn_preset(0, y, 0x26e, -1, false, presets)?;
                }
                self.spawn_preset(0, 0, 0x270, -1, false, presets)?;
                self.spawn_preset(nx, 0, 0x26f, -1, false, presets)?;
                self.spawn_preset(0, ny, 0x272, -1, false, presets)?;
                self.spawn_preset(nx, ny, 0x271, -1, false, presets)?;
            }
            0x51 => {
                let portal_x = if interlink { nx - 1 } else { 1 };
                let ent_x = nx / 2;
                let mut x = 1;
                while x < nx {
                    self.spawn_preset(x, 0, if x == ent_x { 0x284 } else { 0x27c }, -1, false, presets)?;
                    x += 1 + i32::from(x == ent_x);
                }
                for x in 1..nx {
                    self.spawn_preset(x, ny, if x == portal_x { 0x285 } else { 0x27d }, -1, false, presets)?;
                }
                for y in 1..ny {
                    self.spawn_preset(nx, y, 0x27e, -1, false, presets)?;
                    self.spawn_preset(0, y, 0x27f, -1, false, presets)?;
                }
                self.spawn_preset(0, 0, 0x281, -1, false, presets)?;
                self.spawn_preset(nx, 0, 0x280, -1, false, presets)?;
                self.spawn_preset(0, ny, 0x283, -1, false, presets)?;
                self.spawn_preset(nx, ny, 0x282, -1, false, presets)?;
            }
            _ => {}
        }

        let wc = self.width() - 4;
        let hc = self.height() - 4;
        match self.placement.level {
            0x4f => {
                self.spawn_outdoor_level_preset(0x277, 0, 0, 0xf, presets)?;
                self.spawn_random_preset(0x26a, 0x26a, 4, presets)?;
                self.spawn_random_preset(0x268, 0x269, 0, presets)?;
                self.spawn_random_preset(0x267, 0x267, 0, presets)?;
            }
            0x50 => {
                self.spawn_preset(3, 3, 0x275, 0, false, presets)?;
                self.spawn_preset(wc, 3, 0x275, 1, false, presets)?;
                self.spawn_outdoor_level_preset(0x276, 0, 0, 0xf, presets)?;
                self.spawn_outdoor_level_preset(0x276, 1, 0, 0xf, presets)?;
                self.spawn_outdoor_level_preset(0x277, 0, 0, 0xf, presets)?;
                self.spawn_random_preset(0x27b, 0x27b, 4, presets)?;
                self.spawn_random_preset(0x279, 0x27a, 0, presets)?;
                self.spawn_random_preset(0x278, 0x278, 0, presets)?;
            }
            0x51 => {
                self.spawn_preset(3, hc, 0x286, 0, false, presets)?;
                self.spawn_preset(wc, hc, 0x286, 1, false, presets)?;
                self.spawn_outdoor_level_preset(0x287, 0, 0, 0xf, presets)?;
                self.spawn_outdoor_level_preset(0x287, 1, 0, 0xf, presets)?;
                self.spawn_outdoor_level_preset(0x277, 0, 0, 0xf, presets)?;
                self.spawn_random_preset(0x28b, 0x28b, 4, presets)?;
                self.spawn_random_preset(0x289, 0x28a, 0, presets)?;
                self.spawn_random_preset(0x288, 0x288, 0, presets)?;
            }
            0x52 => {
                self.spawn_preset(0, 0, 0x28c, 0, false, presets)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Place the Travincal presets.
    fn build_travincal(&mut self, presets: &PresetTable) -> io::Result<()> {
        for (x, y, def) in [
            (0, 0, 0x28d),
            (2, 0, 0x28e),
            (6, 0, 0x28f),
            (0, 4, 0x290),
            (2, 4, 0x291),
            (6, 4, 0x292),
        ] {
            self.spawn_preset(x, y, def, -1, false, presets)?;
        }
        Ok(())
    }
}
