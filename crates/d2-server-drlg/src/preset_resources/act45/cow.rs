//! Secret Cow Level (`0x27`, Moo Moo Farm) terrain, border junctions and presets.

use std::io;

use super::{
    COW_LEVEL, OutdoorBuilder, level_def_rect, level_def_vis_warp, read_level_defs,
};
use crate::{
    preset_resources::{
        DataSource,
        act1_town::{
            Rect,
            moor_border::{
                PrimaryBorder, placement::Placement, secondary_border::BorderTemplate,
                wild::PresetTable,
            },
        },
    },
    seed::Seed,
};

const ACT1_BORDER_BASE: i32 = 4;

/// Mark junctions where outdoor border segments meet.
fn mark_border_junctions(builder: &mut OutdoorBuilder) {
    let n = builder.vertices.len();
    if n == 0 {
        return;
    }
    let start = 0usize;
    let mut cur = 0usize;
    let mut prev = n - 1;
    let mut complete = false;
    loop {
        let next_i = (cur + 1) % n;
        let cv = builder.vertices[cur];
        let nv = builder.vertices[next_i];
        let pv = builder.vertices[prev];
        let cond1 = cv[0] < nv[0] && pv[1] > cv[1] && (cv[2] & 1 == 0) && (pv[2] & 1 == 0);
        let cond2 = cv[1] > nv[1] && pv[0] > cv[0] && (cv[2] & 1 == 0) && (pv[2] & 1 == 0);
        let mut nxt = cur;
        if cond1 || cond2 {
            let mut last: Option<usize> = None;
            loop {
                if nxt == start {
                    complete = true;
                }
                let d1 = (nxt + 1) % n;
                let nxt_v = builder.vertices[nxt];
                let d1_v = builder.vertices[d1];
                if nxt_v[1] < d1_v[1]
                    || nxt_v[0] > d1_v[0]
                    || (nxt_v[2] & 1 != 0)
                    || (d1_v[2] & 1 != 0)
                {
                    break;
                }
                let d2 = (d1 + 1) % n;
                let d2_v = builder.vertices[d2];
                let c1 = nxt_v[0] < d1_v[0] && d1_v[1] < d2_v[1] && (d1_v[2] & 1 == 0);
                let c2 = nxt_v[1] > d1_v[1] && d1_v[0] < d2_v[0] && (d1_v[2] & 1 == 0);
                if c1 || c2 {
                    last = Some(nxt);
                }
                nxt = d1;
                if d1 == cur {
                    break;
                }
            }
            if let Some(last_idx) = last {
                while cur != last_idx {
                    builder.directions[cur] = 1;
                    cur = (cur + 1) % n;
                }
                builder.directions[cur] = 1;
                builder.wilderness_flags |= 0x20;
            }
        }
        cur = (nxt + 1) % n;
        if complete || cur == start {
            return;
        }
        prev = nxt;
    }
}

/// Generate the Secret Cow Level (`0x27`) for the given map seed and difficulty.
pub fn generate_cow_level(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
) -> io::Result<PrimaryBorder> {
    let rows = read_level_defs(archives)?;
    let presets = PresetTable::read(archives)?;
    let mut act = Seed::from_words(map_seed, 666);
    let start_seed = act.draw();
    let rect = level_def_rect(&rows, COW_LEVEL, difficulty)?;
    let (vis, warp) = level_def_vis_warp(&rows, COW_LEVEL)?;
    let placement = Placement {
        level: COW_LEVEL,
        moor: rect,
        town: Rect::default(),
        orths: Vec::new(),
        vis,
        warp,
        start_seed,
        wilderness_flags: 0,
    };
    let mut builder = OutdoorBuilder::new(placement)?;
    mark_border_junctions(&mut builder);
    builder.set_out_grid_link_flags()?;
    builder.place_act14_borders(2, &presets)?;
    for template in [
        BorderTemplate::Cliffs,
        BorderTemplate::Middle,
        BorderTemplate::Diag,
        BorderTemplate::Border,
    ] {
        builder.add_secondary_border(archives, template, ACT1_BORDER_BASE, &presets)?;
    }
    // The two shared presets 0x1d and 0x1e follow the five level-specific ones.
    for def in [0x32, 0x2e, 0x1f, 0x26, 0x27, 0x1d, 0x1e] {
        builder.spawn_outdoor_level_preset(def, -1, 0, 0xf, &presets)?;
    }
    Ok(builder.into_primary_border())
}
