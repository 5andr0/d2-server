//! Act V placement, the Harrogath town preset (`0x6d`) and outdoor generation for
//! Bloody Foothills (`0x6e`), Frigid Highlands (`0x6f`), Arreat Plateau (`0x70`)
//! and Frozen Tundra (`0x75`). Arreat Summit (`0x78`) and Nihlathak's Temple
//! (`0x79`) each use a single preset.

use std::io;

use super::{
    ARREAT_PLATEAU, ARREAT_SUMMIT, BLOODY_FOOTHILLS, FRIGID_HIGHLANDS, FROZEN_TUNDRA, HARROGATH,
    NIHILATHAKS_TEMPLE, OutdoorBuilder, PREVIOUS_BORDER_SENTINEL, PresetBlock, ROAD_DIRECTION,
    apply_warp_targets, build_orths, build_preset_blocks_stage, c_rem, level_def_i32,
    level_def_rect, level_def_vis_warp, read_level_defs, unsupported,
};
use crate::{
    ds1_header::{Ds1Grid, Ds1Plane, Ds1SubstitutionGroup},
    preset_resources::{
        DeclarationSource, DataSource, MemberDeclaration,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, Rect, TownLevel,
            moor_border::{
                ADJACENT_ROAD, PrimaryBorder, placement::Placement, room_tiles::MoorTileStage,
                rooms::MoorRooms, secondary_border::shuffled_origins, wild::PresetTable,
            },
            rooms::tiles::cold_room::{self, TownPlan},
        },
        compiled_rows, invalid_data, read_collision_source, read_table, word,
    },
    seed::Seed,
};

const LEVEL_SUB_MEMBER: &str = r"data\global\excel\lvlsub.bin";
const LEVEL_SUB_RECORD_SIZE: usize = 0x15c;

/// Placement offsets indexed by `cur_dir + prev_dir * 2`.
const ACT5_ORIENT_OFFSETS: [[i32; 2]; 4] = [
    [0x0, -0xa0],
    [-0x60, -0x40],
    [-0x40, -0x60],
    [-0xa0, 0x0],
];

/// Twelve road preset pairs. The second entry of each pair is for the Frozen Tundra.
const ROAD_PRESET_ACT5: [u32; 24] = [
    0x371, 0x3bd, 0x372, 0x3be, 0x373, 0x3bf, 0x374, 0x3c0,
    0x375, 0x3c1, 0x376, 0x3c2, 0x377, 0x3c3, 0x378, 0x3c4,
    0x379, 0x3c5, 0x37a, 0x3c6, 0x37b, 0x3c7, 0x37c, 0x3c8,
];

/// Outer wall offsets by wall type.
const ACT5_OUTER_WALL_OFFSETS: [[i32; 2]; 12] = [
    [-1, 0], [0, -1], [1, 0], [0, 1],
    [0, -1], [1, 0], [0, 1], [-1, 0],
    [-1, 0], [0, -1], [1, 0], [0, 1],
];

/// Special placements store level, file, far-side flag, vertical Def and horizontal Def.
const ACT5_SPECIAL_PRESETS: [(i32, i32, bool, u32, u32); 3] = [
    (ARREAT_PLATEAU, 0, false, 0x391, 0x392),
    (FROZEN_TUNDRA, 0, true, 0x3d7, 0x3d8),
    (FROZEN_TUNDRA, 0, false, 0x3d9, 0x3da),
];

/// Border rules store type, index range and bases for ordinary levels and Frozen Tundra.
const ACT5_BORDER_PRESET_TABLE: [(u32, i32, i32, i32, i32); 10] = [
    (0x31, 0x01, 0x10, 0x393, 0x3db),
    (0x31, 0x1f, 0x2e, 0x393, 0x3db),
    (0x30, 0x01, 0x01, 0x373, 0x3bf),
    (0x30, 0x02, 0x03, 0x371, 0x3bd),
    (0x30, 0x04, 0x04, 0x374, 0x3c0),
    (0x30, 0x05, 0x05, 0x37f, 0x3cb),
    (0x30, 0x06, 0x07, 0x37d, 0x3c9),
    (0x30, 0x08, 0x08, 0x380, 0x3cc),
    (0x30, 0x1e, 0x1e, 0x000, 0x000),
    (0x30, 0x1f, 0x1f, -5, -5),
];

/// Scenery rules store level, tall and wide Defs, file, count and required flag.
const ACT5_SCENERY_TABLE: [(i32, u32, u32, i32, usize, bool); 15] = [
    (FRIGID_HIGHLANDS, 0x3bb, 0x3bc, 0, 1, true),
    (ARREAT_PLATEAU, 0x3bb, 0x3bc, 0, 1, true),
    (FROZEN_TUNDRA, 0x3bb, 0x3bc, 1, 1, true),
    (ARREAT_PLATEAU, 0x3b9, 0x3b9, -1, 1, true),
    (FROZEN_TUNDRA, 0x3ba, 0x3ba, -1, 1, true),
    (FRIGID_HIGHLANDS, 0x3b0, 0x3b3, -1, 1, false),
    (FRIGID_HIGHLANDS, 0x3ae, 0x3b1, -1, 4, false),
    (FRIGID_HIGHLANDS, 0x3af, 0x3b2, -1, 4, false),
    (ARREAT_PLATEAU, 0x3ad, 0x3ad, -1, 1, false),
    (ARREAT_PLATEAU, 0x3ab, 0x3ab, -1, 1, false),
    (ARREAT_PLATEAU, 0x3ac, 0x3ac, -1, 5, false),
    (FROZEN_TUNDRA, 0x3b4, 0x3b4, -1, 4, false),
    (FROZEN_TUNDRA, 0x3b5, 0x3b5, -1, 4, false),
    (FROZEN_TUNDRA, 0x3b6, 0x3b6, -1, 4, false),
    (FROZEN_TUNDRA, 0x3b7, 0x3b7, -1, 3, false),
];

pub(crate) const ACT5_LIST1_LEVELS: [i32; 4] = [
    HARROGATH,
    BLOODY_FOOTHILLS,
    FRIGID_HIGHLANDS,
    ARREAT_PLATEAU,
];

/// Committed Act V placement: list 1 (`0x6d..=0x70`) and list 2 (`0x75`).
#[derive(Clone, Debug)]
pub struct Act5Placement {
    pub(crate) list1_rects: [Rect; 4],
    pub(crate) tundra_rect: Rect,
    pub(crate) orient_6f: i32,
    pub(crate) orient_70: i32,
    pub(crate) orient_75: i32,
    pub(crate) start_seed: u32,
}

impl Act5Placement {
    pub fn place(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        difficulty: u8,
        map_seed: u32,
    ) -> io::Result<Self> {
        let mut act = Seed::from_words(map_seed, 666);
        let start_seed = act.draw();

        // The first placement list needs no overlap validation.
        let mut seed1 = act.clone();
        let r_6d = level_def_rect(rows, HARROGATH, difficulty)?;
        let r_6e = level_def_rect(rows, BLOODY_FOOTHILLS, difficulty)?;

        // Place Frigid Highlands at the fixed offset for its orientation.
        let orient_6f = (seed1.draw() & 1) as i32;
        let size_6f = if orient_6f == 0 { [0x40, 0xa0] } else { [0xa0, 0x40] };
        let r_6f = Rect {
            origin: [
                r_6e.origin[0] - size_6f[0],
                r_6e.size[1] - size_6f[1] - 0x10 + r_6e.origin[1],
            ],
            size: size_6f,
        };

        // Use both orientations to position Arreat Plateau.
        let orient_70 = (seed1.draw() & 1) as i32;
        let size_70 = if orient_70 == 0 { [0x40, 0xa0] } else { [0xa0, 0x40] };
        let off = ACT5_ORIENT_OFFSETS[(orient_70 + orient_6f * 2) as usize];
        let r_70 = Rect {
            origin: [r_6f.origin[0] + off[0], r_6f.origin[1] + off[1]],
            size: size_70,
        };

        // Continue the same seed stream for the absolute position of Frozen Tundra.
        let mut seed2 = act;
        let orient_75 = (seed2.draw() & 1) as i32;
        let size_75 = if orient_75 == 0 { [0x40, 0xa0] } else { [0xa0, 0x40] };
        let tundra_rect = Rect {
            origin: [
                level_def_i32(rows, FROZEN_TUNDRA, 0x24)?,
                level_def_i32(rows, FROZEN_TUNDRA, 0x28)?,
            ],
            size: size_75,
        };

        Ok(Self {
            list1_rects: [r_6d, r_6e, r_6f, r_70],
            tundra_rect,
            orient_6f,
            orient_70,
            orient_75,
            start_seed,
        })
    }

    pub(crate) fn rect(&self, level: i32) -> Option<Rect> {
        if level == FROZEN_TUNDRA {
            return Some(self.tundra_rect);
        }
        ACT5_LIST1_LEVELS
            .iter()
            .position(|&id| id == level)
            .map(|i| self.list1_rects[i])
    }

    /// Resolve the Harrogath (`0x6d`) town map.
    pub fn plan_harrogath(&self, archives: &mut DataSource) -> io::Result<TownPlan> {
        let rect = self.list1_rects[0];
        cold_room::plan_town(
            archives,
            TownLevel::HARROGATH,
            rect.origin,
            rect.size,
            0,
            self.start_seed,
        )
    }
}

/// Build open borders after linking Frigid Highlands to Arreat Plateau,
/// before adding the links from Bloody Foothills and Harrogath.
pub(crate) fn act5_vis_for_orths(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    level: i32,
) -> io::Result<([i32; 8], [i32; 8])> {
    let (mut vis, mut warp) = level_def_vis_warp(rows, level)?;
    match level {
        FRIGID_HIGHLANDS => apply_warp_targets(level, &mut vis, &mut warp, &[ARREAT_PLATEAU])?,
        ARREAT_PLATEAU => apply_warp_targets(level, &mut vis, &mut warp, &[FRIGID_HIGHLANDS])?,
        _ => {}
    }
    Ok((vis, warp))
}

/// Final visibility and warp slots after all Act V links are in place.
pub(crate) fn act5_vis_final(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    level: i32,
) -> io::Result<([i32; 8], [i32; 8])> {
    let (mut vis, mut warp) = level_def_vis_warp(rows, level)?;
    match level {
        HARROGATH => apply_warp_targets(level, &mut vis, &mut warp, &[BLOODY_FOOTHILLS])?,
        BLOODY_FOOTHILLS => apply_warp_targets(
            level,
            &mut vis,
            &mut warp,
            &[FRIGID_HIGHLANDS, HARROGATH],
        )?,
        FRIGID_HIGHLANDS => apply_warp_targets(
            level,
            &mut vis,
            &mut warp,
            &[ARREAT_PLATEAU, BLOODY_FOOTHILLS],
        )?,
        ARREAT_PLATEAU => apply_warp_targets(level, &mut vis, &mut warp, &[FRIGID_HIGHLANDS])?,
        _ => {}
    }
    Ok((vis, warp))
}

fn act5_road_preset(dx: i32, dy: i32, road_type: usize) -> u32 {
    let d = ROAD_DIRECTION[(dx + dy * 3 + 4) as usize] as usize;
    ROAD_PRESET_ACT5[road_type - 4 + d * 2]
}

fn act5_adj_road_preset(dx: i32, dy: i32, ndx: i32, ndy: i32, road_type: usize) -> u32 {
    let widen = |v: i32| if v < 0 { v - 2 } else if v > 0 { v + 2 } else { v };
    let a = widen(dx);
    let b = widen(ndx);
    let row = (4 + b + ndy) as usize;
    let col = (4 + a + dy) as usize;
    let idx = ADJACENT_ROAD[row][col];
    if idx == -1 {
        return 0;
    }
    ROAD_PRESET_ACT5[(road_type as isize - 6 + idx as isize * 2) as usize]
}

/// Resolve a secondary border preset from its substitution type and index.
fn act5_secondary_border_preset(level: i32, border_type: u32, preset_index: i32) -> io::Result<i32> {
    if border_type != 0x30 && border_type != 0x31 {
        return Err(unsupported(format!(
            "Act V secondary border unexpected type {border_type:#x}"
        )));
    }
    let is_75 = level == FROZEN_TUNDRA;
    for &(bt, lo, hi, base_other, base_75) in &ACT5_BORDER_PRESET_TABLE {
        if bt == border_type && (lo..=hi).contains(&preset_index) {
            let base = if is_75 { base_75 } else { base_other };
            return Ok(base - lo + preset_index);
        }
    }
    Err(unsupported(format!(
        "Act V secondary border unmapped ({border_type:#x}, {preset_index})"
    )))
}

struct Act5BorderRule {
    grid_size: i32,
    bord_type: i32,
    grid: Ds1Grid<'static>,
    groups: Vec<Ds1SubstitutionGroup>,
}

fn load_act5_barricade_rules(archives: &mut DataSource) -> io::Result<Vec<Act5BorderRule>> {
    let source = read_table(archives, LEVEL_SUB_MEMBER)?;
    let rows = compiled_rows::<LEVEL_SUB_RECORD_SIZE>(&source.bytes, LEVEL_SUB_MEMBER)?;
    let mut out = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        let sub_type = i32::from_le_bytes(word(row, 0));
        if sub_type != 12 {
            continue;
        }
        let bord_type = i32::from_le_bytes(word(row, 0x44));
        let grid_size = i32::from_le_bytes(word(row, 0x4c));
        let decl = MemberDeclaration::from_slot(
            &row[4..64],
            DeclarationSource::TableSlot {
                table: LEVEL_SUB_MEMBER,
                archive: source.archive.clone(),
                ordinal: idx as i32,
                slot: 0,
            },
            true,
        )?;
        let (_member, grid) = read_collision_source(archives, decl)?;
        let groups = grid.v17_substitution_groups().map_err(invalid_data)?;
        out.push(Act5BorderRule {
            grid_size,
            bord_type,
            grid,
            groups,
        });
    }
    Ok(out)
}

/// Generate an Act V outdoor level (`0x6e`, `0x6f`, `0x70` or `0x75`).
pub fn generate_act5_outdoor(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
    level: i32,
) -> io::Result<(PrimaryBorder, Act5Placement)> {
    if !matches!(
        level,
        BLOODY_FOOTHILLS | FRIGID_HIGHLANDS | ARREAT_PLATEAU | FROZEN_TUNDRA
    ) {
        return Err(unsupported(format!(
            "level {level} is not an Act V outdoor level"
        )));
    }
    let rows = read_level_defs(archives)?;
    let act = Act5Placement::place(&rows, difficulty, map_seed)?;
    let presets = PresetTable::read(archives)?;
    let rect = act
        .rect(level)
        .ok_or_else(|| unsupported(format!("missing Act V rect for {level}")))?;
    let (vis_orth, warp_orth) = act5_vis_for_orths(&rows, level)?;
    let orths = if matches!(level, FRIGID_HIGHLANDS | ARREAT_PLATEAU) {
        build_orths(&rows, rect, &vis_orth, &warp_orth, |other| act.rect(other))?
    } else {
        Vec::new()
    };
    let (vis_final, warp_final) = act5_vis_final(&rows, level)?;
    let placement = Placement {
        level,
        moor: rect,
        town: act.list1_rects[0],
        orths,
        vis: vis_orth,
        warp: warp_orth,
        start_seed: act.start_seed,
        wilderness_flags: 0,
    };
    let mut builder = OutdoorBuilder::new(placement)?;

    if level == BLOODY_FOOTHILLS {
        // Lay the fifteen wall segments from right to left.
        let seg_w = presets.get(0x361)?.1[0];
        let mut nx = builder.width - seg_w;
        for seg in 0..15u32 {
            if nx < 0 {
                return Err(unsupported("Bloody Foothills wall preset x < 0"));
            }
            builder.spawn_preset_ex(nx, 0, 0x361 + seg, 0, false, &presets)?;
            nx -= seg_w;
        }
    } else {
        // 1. Mark linked edges.
        builder.set_out_grid_link_flags()?;

        // 2. Follow the vertices to place roads.
        let base: usize = if level == FROZEN_TUNDRA { 5 } else { 4 };
        let vcount = builder.vertices.len();
        for i in 0..vcount {
            let cur = builder.vertices[i].map(|v| v as i32);
            let next = builder.vertices[(i + 1) % vcount].map(|v| v as i32);
            let after = builder.vertices[(i + 2) % vcount].map(|v| v as i32);
            let dx = (next[0] - cur[0]).signum();
            let dy = (next[1] - cur[1]).signum();
            let ndx = (after[0] - next[0]).signum();
            let ndy = (after[1] - next[1]).signum();
            let (ax, ay) = (dx.abs(), dy.abs());
            let (nx_al, ny_al) = (next[0] & !1, next[1] & !1);
            let (mut cx, mut cy) = (cur[0] & !1, cur[1] & !1);
            let rpid = act5_road_preset(dx, dy, base);
            if cur[2] & 2 == 0 {
                while cx != nx_al || cy != ny_al {
                    cy += dy * 2;
                    cx += dx * 2;
                    builder.spawn_preset_ex(cx, cy, rpid, -1, false, &presets)?;
                    builder.or_outdoor(cx, cy, 1)?;
                }
            }
            if cur[2] & 1 != 0 {
                let mx = cur[0].max(next[0]);
                let fx = (mx + ax * -4) & !1;
                let my = cur[1].max(next[1]);
                let fy = (my + ay * -4) & !1;
                builder.or_outdoor(fx, fy, 0x400)?;
                builder.or_outdoor(fx + ax * 2, fy + ay * 2, 0x400)?;
            }
            let adj = act5_adj_road_preset(dx * 2, dy * 2, ndx * 2, ndy * 2, base);
            if adj != 0 {
                builder.spawn_preset_ex(nx_al, ny_al, adj, -1, false, &presets)?;
                builder.or_outdoor(nx_al, ny_al, 1)?;
            }
        }
        if level == FRIGID_HIGHLANDS {
            let w = builder.width;
            let h = builder.height;
            builder.or_outdoor(w - 2, h - 4, 0x400)?;
            builder.or_outdoor(w - 2, h - 3, 0x400)?;
        }

        // 3. Place outer walls.
        let is_75 = level == FROZEN_TUNDRA;
        let (max_x, max_y) = (builder.width - 2, builder.height - 2);
        let (mut cx, mut cy) = (max_x, 0);
        while cx != 0 || cy != max_y {
            let cur_p = builder.get_preset(cx, cy)?;
            let off = (cur_p as i32 - if is_75 { 0x3bd } else { 0x371 }) as usize;
            let wall_def = (off as u32) + if is_75 { 0x3c9 } else { 0x37d };
            builder.spawn_preset_ex(cx, cy, wall_def, -1, false, &presets)?;
            cx += ACT5_OUTER_WALL_OFFSETS[off][0] * 2;
            cy += ACT5_OUTER_WALL_OFFSETS[off][1] * 2;
        }
        builder.spawn_preset_ex(max_x, 0, if is_75 { 0x3d6 } else { 0x38a }, -1, false, &presets)?;
        builder.spawn_preset_ex(0, max_y, if is_75 { 0x3d5 } else { 0x389 }, -1, false, &presets)?;

        // 4. Fill the borders.
        let arg = if level == BLOODY_FOOTHILLS { 1 } else { -1 };
        for x in 0..builder.width {
            if builder.get_outdoor(x, 0)? & 0x400 != 0 {
                builder.spawn_preset_ex(x, 0, 0x38d, arg, false, &presets)?;
                break;
            }
        }
        for x in 0..builder.width {
            if builder.get_outdoor(x, builder.height - 2)? & 0x400 != 0 {
                builder.spawn_preset_ex(x, builder.height - 2, 0x38c, arg, false, &presets)?;
                break;
            }
        }
        for y in 0..builder.height {
            if builder.get_outdoor(0, y)? & 0x400 != 0 {
                builder.spawn_preset_ex(0, y, 0x38e, arg, false, &presets)?;
                break;
            }
        }
        for y in 0..builder.height {
            if builder.get_outdoor(builder.width - 2, y)? & 0x400 != 0 {
                builder.spawn_preset_ex(builder.width - 2, y, 0x38b, arg, false, &presets)?;
                break;
            }
        }

        // 5. Align special presets with the longer axis.
        let wider = rect.size[0] > rect.size[1];
        for &(lid, parg, far_side, p_vert, p_horz) in &ACT5_SPECIAL_PRESETS {
            if level == lid {
                let (pid, px, py) = if wider {
                    (p_horz, if far_side { builder.width - 2 } else { 0 }, 2)
                } else {
                    (p_vert, 2, if far_side { builder.height - 2 } else { 0 })
                };
                builder.spawn_preset_ex(px, py, pid, parg, false, &presets)?;
            }
        }

        // 6. Add siege presets in Frigid Highlands only.
        if level == FRIGID_HIGHLANDS {
            let [p370_w, p370_h] = presets.get(0x370)?.1;
            let (sx, sy) = (builder.width - p370_w, builder.height - p370_h);
            builder.spawn_preset_ex(sx, sy, 0x370, -1, false, &presets)?;
            builder.spawn_preset_ex(sx, sy - 2, 0x380, -1, false, &presets)?;
        }

        // 7. Apply secondary borders on a two-cell grid using substitution type 12.
        let rules = load_act5_barricade_rules(archives)?;
        for rule in &rules {
            let n = rule.groups.len();
            if n == 0 {
                continue;
            }
            let start_g = if rule.bord_type == 0 {
                builder.level_seed.draw_below(n as i32) as usize
            } else {
                0
            };
            for g in 0..n {
                let group = rule.groups[(start_g + g) % n];
                let placed = place_act5_border_group(&mut builder, rule, group, &presets)?;
                if placed && rule.bord_type == 0 {
                    break;
                }
            }
        }

        // 8. Try random preset replacements in Frigid Highlands only.
        if level == FRIGID_HIGHLANDS {
            let mut placed = 0usize;
            for _ in 0..0x5a {
                if placed >= 3 {
                    break;
                }
                let gx = (builder.level_seed.draw_below(builder.width / 2) as i32) * 2;
                let gy = (builder.level_seed.draw_below(builder.height / 2) as i32) * 2;
                let pid = builder.get_preset(gx, gy)?;
                if (0x393..=0x39a).contains(&pid) {
                    builder.spawn_preset_ex(gx, gy, pid + 0x10, -1, false, &presets)?;
                    placed += 1;
                }
            }
            let sx = builder.level_seed.draw_below(builder.width / 2) as i32;
            let sy = builder.level_seed.draw_below(builder.height / 2) as i32;
            for ay in 0..builder.height {
                if placed >= 3 {
                    break;
                }
                for ax in 0..builder.width {
                    if placed >= 3 {
                        break;
                    }
                    let gx = (ax + sx * 2) % builder.width;
                    let gy = (ay + sy * 2) % builder.height;
                    let pid = builder.get_preset(gx, gy)?;
                    if (0x393..=0x39a).contains(&pid) {
                        builder.spawn_preset_ex(gx, gy, pid + 0x10, -1, false, &presets)?;
                        placed += 1;
                    }
                }
            }
            if placed < 3 {
                return Err(unsupported("Act V Frigid Highlands random presets < 3"));
            }
        }

        // 9. Place scenery last.
        let taller = rect.size[0] < rect.size[1];
        for &(lid, p_tall, p_wide, file_arg, count, required) in &ACT5_SCENERY_TABLE {
            if level == lid {
                let pid = if taller { p_tall } else { p_wide };
                let mut ok = false;
                for _ in 0..count {
                    ok = builder.spawn_outdoor_level_preset(pid, file_arg, 0, 0xf, &presets)?;
                }
                if required && !ok {
                    return Err(unsupported(format!(
                        "required Act V scenery preset {pid:#x} failed on level {level:#x}"
                    )));
                }
            }
        }
    }

    // Commit the final visibility and warp slots after all connections.
    builder.placement.vis = vis_final;
    builder.placement.warp = warp_final;
    Ok((builder.into_primary_border(), act))
}

fn place_act5_border_group(
    builder: &mut OutdoorBuilder,
    rule: &Act5BorderRule,
    group: Ds1SubstitutionGroup,
    presets: &PresetTable,
) -> io::Result<bool> {
    let gs = rule.grid_size;
    let [gw, gh] = group.size.map(|v| v as i32);
    let cols = builder.width - gw * gs + 1;
    let rows = builder.height - gh * gs + 1;
    let total = i64::from(cols) * i64::from(rows);
    if total <= 0 {
        return Ok(false);
    }
    let origins = shuffled_origins(cols as usize, rows as usize, &mut builder.level_seed);
    let has_floor = rule.grid.floor_layers() > 0;
    let has_wall = rule.grid.wall_layers() > 0;
    let level = builder.placement.level;
    for [px, py] in origins {
        let (bx, by) = (px as i32, py as i32);
        let base_x = bx - c_rem(bx, gs);
        let base_y = by - c_rem(by, gs);
        let mut valid = true;
        'check: for dy in 0..group.size[1] {
            for dx in 0..group.size[0] {
                let wall = if has_wall {
                    rule.grid
                        .cell(Ds1Plane::Wall(0), group.origin[0] + dx, group.origin[1] + dy)
                        .map_err(invalid_data)?
                } else {
                    0
                };
                let gx = gs * dx as i32 + base_x;
                let gy = gs * dy as i32 + base_y;
                let expected = builder.get_preset(gx, gy)? as i32;
                let resolved = act5_secondary_border_preset(
                    level,
                    (wall >> 20) & 0x3f,
                    ((wall >> 8) & 0xff) as i32,
                )?;
                if resolved == -5 {
                    continue;
                }
                if resolved != expected || (builder.get_outdoor(gx, gy)? & 0x400 != 0) {
                    valid = false;
                    break 'check;
                }
            }
        }
        if valid {
            let variant = builder.level_seed.draw_below(group.variants as i32) as i32;
            let offset = (gw + 1) * (variant + 1);
            let wx = (group.origin[0] as i32 + offset) as usize;
            let wy = group.origin[1];
            for r in 0..group.size[1] {
                for c in 0..group.size[0] {
                    let wall = if has_wall {
                        rule.grid
                            .cell(Ds1Plane::Wall(0), wx + c, wy + r)
                            .map_err(invalid_data)?
                    } else {
                        0
                    };
                    let floor = if has_floor {
                        rule.grid
                            .cell(Ds1Plane::Floor(0), wx + c, wy + r)
                            .map_err(invalid_data)?
                    } else {
                        0
                    };
                    let (x, y) = (gs * c as i32 + base_x, gs * r as i32 + base_y);
                    if wall & 1 != 0 {
                        let main_plus1 = ((wall >> 8) & 0xff) as i32;
                        let main = main_plus1 - 1;
                        let def = act5_secondary_border_preset(
                            level,
                            (wall >> 20) & 0x3f,
                            main_plus1,
                        )?;
                        if def != -5 && main != PREVIOUS_BORDER_SENTINEL {
                            builder.spawn_preset_ex(x, y, def as u32, 0, true, presets)?;
                        }
                    } else {
                        let idx = builder.flat(x, y)?;
                        builder.preset[idx] = 0;
                        builder.outdoor[idx] = if floor & 2 != 0 { 0 } else { 0x100 };
                    }
                }
            }
            if rule.bord_type == 0 || rule.bord_type == 1 {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Build a [`MoorTileStage`] from the single preset for Arreat Summit (`0x78`)
/// or Nihlathak's Temple (`0x79`).
pub fn generate_act5_preset_stage(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
    level: i32,
) -> io::Result<(PrimaryBorder, MoorRooms, MoorTileStage)> {
    let def = match level {
        ARREAT_SUMMIT => 0x441,
        NIHILATHAKS_TEMPLE => 0x440,
        _ => {
            return Err(unsupported(format!(
                "level {level} is not a supported Act V preset level"
            )));
        }
    };
    let rows = read_level_defs(archives)?;
    let rect = level_def_rect(&rows, level, difficulty)?;
    let (vis, warp) = level_def_vis_warp(&rows, level)?;
    let mut act = Seed::from_words(map_seed, 666);
    let start_seed = act.draw();
    let mut level_seed = Seed::from_words(start_seed.wrapping_add(level as u32), 666);
    // Draw the preliminary slot even though both 0x440 and 0x441 declare one file.
    let preliminary_slot = level_seed.draw_below(1) as u8;
    let placement = Placement {
        level,
        moor: rect,
        town: Rect::default(),
        orths: Vec::new(),
        vis,
        warp,
        start_seed,
        wilderness_flags: 0,
    };
    let block = PresetBlock {
        origin: rect.origin,
        size: rect.size,
        def,
        preliminary_slot,
        committed_slot: 0,
        selection_draws: 0,
        source_cell: [0, 0],
    };
    build_preset_blocks_stage(archives, placement, level_seed, &[block])
}
