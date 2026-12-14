//! Act IV placement, the Pandemonium Fortress town preset (`0x67`) and outdoor
//! generation for the Outer Steppes (`0x68`), Plains of Despair (`0x69`),
//! City of the Damned (`0x6a`) and Chaos Sanctuary (`0x6c`).

use std::io;

use super::{
    CHAOS_SANCTUARY, CITY_OF_THE_DAMNED, OUTER_STEPPES, OutdoorBuilder, PANDEMONIUM_FORTRESS,
    PLAINS_OF_DESPAIR, apply_warp_targets, build_orths, level_def_i32, level_def_rect,
    level_def_vis_warp, read_level_defs, unsupported,
};
use crate::{
    preset_resources::{
        DataSource,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, Rect, TownLevel,
            moor_border::{
                PrimaryBorder, placement::Placement, secondary_border::BorderTemplate,
                wild::PresetTable,
            },
            rooms::tiles::cold_room::{self, TownPlan},
        },
    },
    seed::Seed,
};

pub(crate) const ACT4_LIST1_LEVELS: [i32; 4] = [
    PANDEMONIUM_FORTRESS,
    OUTER_STEPPES,
    PLAINS_OF_DESPAIR,
    CITY_OF_THE_DAMNED,
];
const ACT4_LIST1_PREV: [Option<usize>; 4] = [None, Some(0), Some(1), Some(2)];
const ACT4_BORDER_BASE: i32 = 799;

/// Base preset and scenery IDs for each outdoor level before the River of Flame.
const ACT4_PRESET_BASE: [u32; 3] = [0x32c, 0x331, 0x337];
const ACT4_SCENERY_BASE: [u32; 3] = [0x33c, 0x340, 0x340];

/// The Chaos Sanctuary is a 5x5 grid of presets, each covering 3x3 cells.
const CHAOS_SANCTUARY_PRESETS: [u32; 25] = [
    0x344, 0x344, 0x344, 0x344, 0x344,
    0x344, 0x344, 0x35d, 0x344, 0x344,
    0x344, 0x35a, 0x35e, 0x35b, 0x344,
    0x344, 0x344, 0x35c, 0x344, 0x344,
    0x344, 0x344, 0x359, 0x344, 0x344,
];

/// Committed Act IV placement: list 1 (`0x67..=0x6a`) and list 2 (`0x6c`).
#[derive(Clone, Debug)]
pub struct Act4Placement {
    pub(crate) list1_rects: [Rect; 4],
    pub(crate) chaos_rect: Rect,
    pub(crate) current_dir: [i32; 4],
    /// Mirrored placement flag for the Outer Steppes (`0x400000` or `0x800000`).
    pub(crate) flags_68: u32,
    pub(crate) start_seed: u32,
}

impl Act4Placement {
    pub fn place(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        difficulty: u8,
        map_seed: u32,
    ) -> io::Result<Self> {
        let mut list1_rects = [Rect::default(); 4];
        for (rect, &id) in list1_rects.iter_mut().zip(&ACT4_LIST1_LEVELS) {
            let d = 4 * usize::from(difficulty);
            rect.size = [
                level_def_i32(rows, id, 0x0c + d)?,
                level_def_i32(rows, id, 0x18 + d)?,
            ];
        }
        let mut act = Seed::from_words(map_seed, 666);
        let start_seed = act.draw();

        // The first placement list draws from its own copy of the act seed.
        let mut seed = act;
        let mut initial = [-1i32; 4];
        let mut current = [-1i32; 4];
        let mut flags_68 = 0u32;
        let mut node = 0usize;
        for _ in 0..1_000_000 {
            if node == 4 {
                break;
            }
            let placed = match node {
                0 => {
                    // Anchor the list at the Pandemonium Fortress.
                    let id = ACT4_LIST1_LEVELS[0];
                    list1_rects[0].origin = [
                        level_def_i32(rows, id, 0x24)?,
                        level_def_i32(rows, id, 0x28)?,
                    ];
                    true
                }
                1 => {
                    // Direction 3 is fixed. One bit chooses the vertical alignment.
                    initial[1] = 3;
                    current[1] = 3;
                    let ([px, py], [pw, ph]) = (list1_rects[0].origin, list1_rects[0].size);
                    let h = list1_rects[1].size[1];
                    if seed.draw() & 1 != 0 {
                        list1_rects[1].origin = [px + pw, ph - h + 8 + py];
                        flags_68 = 0x800000;
                    } else {
                        list1_rects[1].origin = [px + pw, py - 8];
                        flags_68 = 0x400000;
                    }
                    true
                }
                2 | 3 => {
                    // Roll the initial direction once, then try the remaining directions in order.
                    let next_dir = if initial[node] == -1 {
                        let first = (seed.draw() & 3) as i32;
                        initial[node] = first;
                        Some(first)
                    } else {
                        let cand = (current[node] + 1) % 4;
                        (cand != initial[node]).then_some(cand)
                    };
                    match next_dir {
                        None => false,
                        Some(d) => {
                            current[node] = d;
                            let prev = ACT4_LIST1_PREV[node].unwrap();
                            let ([px, py], [pw, ph]) =
                                (list1_rects[prev].origin, list1_rects[prev].size);
                            let [w, h] = list1_rects[node].size;
                            list1_rects[node].origin = match d {
                                0 => [px - 0x10, py + ph],
                                1 => [px - w, py - 0x10],
                                2 => [pw - w + px + 0x10, py - h],
                                _ => [px + pw, ph - h + 0x10 + py],
                            };
                            true
                        }
                    }
                }
                _ => unreachable!(),
            };
            if !placed {
                initial[node] = -1;
                current[node] = -1;
                node = node
                    .checked_sub(1)
                    .ok_or_else(|| unsupported("Act IV placement backtracks past node 0"))?;
            } else if (0..node)
                .all(|i| Some(i) == ACT4_LIST1_PREV[node] || !list1_rects[node].overlaps(list1_rects[i]))
            {
                // Only the preceding linked level may overlap this placement.
                node += 1;
            }
        }
        if node != 4 {
            return Err(unsupported("Act IV placement did not settle"));
        }

        // The Chaos Sanctuary forms a separate list at its declared position.
        let chaos_rect = level_def_rect(rows, CHAOS_SANCTUARY, difficulty)?;
        Ok(Self {
            list1_rects,
            chaos_rect,
            current_dir: current,
            flags_68,
            start_seed,
        })
    }

    pub(crate) fn rect(&self, level: i32) -> Option<Rect> {
        if level == CHAOS_SANCTUARY {
            return Some(self.chaos_rect);
        }
        ACT4_LIST1_LEVELS
            .iter()
            .position(|&id| id == level)
            .map(|i| self.list1_rects[i])
    }

    /// Resolve the Pandemonium Fortress (`0x67`) town map.
    pub fn plan_pandemonium_fortress(
        &self,
        archives: &mut DataSource,
    ) -> io::Result<TownPlan> {
        let rect = self.list1_rects[0];
        cold_room::plan_town(
            archives,
            TownLevel::PANDEMONIUM_FORTRESS,
            rect.origin,
            rect.size,
            0,
            self.start_seed,
        )
    }
}

/// Visibility and warp slots after committing reciprocal Act IV links.
pub(crate) fn act4_vis(
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    level: i32,
) -> io::Result<([i32; 8], [i32; 8])> {
    let (mut vis, mut warp) = level_def_vis_warp(rows, level)?;
    if let Some(node) = ACT4_LIST1_LEVELS.iter().position(|&id| id == level) {
        let mut targets = Vec::new();
        for (i, &prev) in ACT4_LIST1_PREV.iter().enumerate() {
            match prev {
                Some(p) if i == node => targets.push(ACT4_LIST1_LEVELS[p]),
                Some(p) if p == node => targets.push(ACT4_LIST1_LEVELS[i]),
                _ => {}
            }
        }
        apply_warp_targets(level, &mut vis, &mut warp, &targets)?;
    }
    Ok((vis, warp))
}

/// Generate an Act IV outdoor level (`0x68`, `0x69`, `0x6a` or `0x6c`).
pub fn generate_act4_outdoor(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
    level: i32,
) -> io::Result<(PrimaryBorder, Act4Placement)> {
    if !matches!(
        level,
        OUTER_STEPPES | PLAINS_OF_DESPAIR | CITY_OF_THE_DAMNED | CHAOS_SANCTUARY
    ) {
        return Err(unsupported(format!(
            "level {level} is not an Act IV outdoor level"
        )));
    }
    let rows = read_level_defs(archives)?;
    let act = Act4Placement::place(&rows, difficulty, map_seed)?;
    let presets = PresetTable::read(archives)?;
    let rect = act
        .rect(level)
        .ok_or_else(|| unsupported(format!("missing Act IV rect for {level}")))?;
    let (vis, warp) = act4_vis(&rows, level)?;
    // Only levels 0x67 through 0x6a receive open-border links.
    let orths = if (PANDEMONIUM_FORTRESS..=CITY_OF_THE_DAMNED).contains(&level) {
        build_orths(&rows, rect, &vis, &warp, |other| act.rect(other))?
    } else {
        Vec::new()
    };
    let flags = if level == OUTER_STEPPES {
        act.flags_68
    } else {
        0
    };
    let placement = Placement {
        level,
        moor: rect,
        town: act.list1_rects[0],
        orths,
        vis,
        warp,
        start_seed: act.start_seed,
        wilderness_flags: flags,
    };
    let mut builder = OutdoorBuilder::new(placement)?;

    if level == CHAOS_SANCTUARY {
        builder.set_out_grid_link_flags()?;
        for (idx, &def) in CHAOS_SANCTUARY_PRESETS.iter().enumerate() {
            builder.spawn_preset_ex((idx % 5) as i32 * 3, (idx / 5) as i32 * 3, def, -1, false, &presets)?;
        }
    } else {
        builder.set_out_grid_link_flags()?;
        builder.place_act14_borders(0x1b, &presets)?;
        // The placement flag selects the row of the special border preset.
        if builder.wilderness_flags & 0x400000 != 0 {
            builder.spawn_preset_ex(0, 1, 0x31e, -1, false, &presets)?;
        }
        if builder.wilderness_flags & 0x800000 != 0 {
            builder.spawn_preset_ex(0, 4, 0x31e, -1, false, &presets)?;
        }
        // Apply the three secondary borders in order with base 799.
        for template in [
            BorderTemplate::Middle,
            BorderTemplate::Diag,
            BorderTemplate::Border,
        ] {
            builder.add_secondary_border(archives, template, ACT4_BORDER_BASE, &presets)?;
        }
        // Place level-specific presets before scenery.
        if level == CITY_OF_THE_DAMNED {
            builder.spawn_outdoor_level_preset(0x32b, -1, 0, 0xf, &presets)?;
        }
        let idx = (level - OUTER_STEPPES) as usize;
        let base_a = ACT4_PRESET_BASE[idx];
        let base_b = ACT4_SCENERY_BASE[idx];
        for def in [
            base_a,
            base_a + 1,
            base_a + 1,
            base_a + 2,
            base_a + 2,
            base_a + 3,
            base_a + 3,
        ] {
            builder.spawn_outdoor_level_preset(def, -1, 0, 0xf, &presets)?;
        }
        if level == PLAINS_OF_DESPAIR {
            builder.spawn_outdoor_level_preset(0x336, -1, 0, 0xf, &presets)?;
        }
        for _ in 0..4 {
            builder.spawn_outdoor_level_preset(base_a + 4, -1, 0, 0xf, &presets)?;
        }
        for def in [
            base_b,
            base_b + 1,
            base_b + 1,
            base_b + 2,
            base_b + 2,
        ] {
            builder.spawn_outdoor_level_preset(def, -1, 0, 0xf, &presets)?;
        }
        for _ in 0..4 {
            builder.spawn_outdoor_level_preset(base_b + 3, -1, 0, 0xf, &presets)?;
        }
    }

    Ok((builder.into_primary_border(), act))
}
