//! Build the River of Flame maze, connect its bridges to the Chaos Sanctuary
//! and select the preset files for each block.

use std::io;

use super::{
    PresetBlock, RIVER_OF_FLAME, act4::Act4Placement, build_preset_blocks_stage, level_def_rect,
    level_def_vis_warp, read_level_defs, unsupported,
};
use crate::{
    preset_resources::{
        DataSource,
        act1_town::{
            Rect,
            moor_border::{
                PrimaryBorder,
                placement::{Placement, direction_between},
                room_tiles::MoorTileStage,
                rooms::MoorRooms,
                wild::PresetTable,
            },
        },
        compiled_rows, read_table, word,
    },
    seed::Seed,
};

const LEVEL_MAZE_MEMBER: &str = r"data\global\excel\lvlmaze.bin";
const LEVEL_MAZE_RECORD_SIZE: usize = 0x18;

#[derive(Clone, Debug)]
struct MazeRoom {
    id: usize,
    origin: [i32; 2],
    size: [i32; 2],
    seed: Seed,
    flags: u32,
    preset: u32,
    picked_file: i32,
    /// Prepend each `(direction, other_room_id)` link.
    orths: Vec<(u8, usize)>,
}

/// One resolved 24x24 maze block in head-first room order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RiverOfFlameRoom {
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
    pub(crate) preset: u32,
    pub(crate) preliminary_slot: u8,
    pub(crate) committed_slot: u8,
    /// File selection takes one level draw for the preliminary slot and another
    /// when this block starts a new file cycle.
    pub(crate) selection_draws: u8,
}

/// River of Flame layout after file selection, before subdivision into rooms.
#[derive(Clone, Debug)]
pub(crate) struct RiverOfFlamePlan {
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
    pub(crate) vis: [i32; 8],
    pub(crate) warp: [i32; 8],
    pub(crate) start_seed: u32,
    /// Level seed after maze generation and before file selection.
    pub(crate) post_maze_seed: Seed,
    /// Level seed after file selection and nine room draws per 24x24 block.
    pub(crate) post_init_seed: Seed,
    pub(crate) rooms: Vec<RiverOfFlameRoom>,
}

fn separated(a: Rect, b: Rect) -> bool {
    !a.overlaps(b)
}

fn within_distance(a: Rect, b: Rect, dist: i32) -> (bool, i32, i32) {
    let dx = if a.origin[0] < b.origin[0] {
        b.origin[0] - a.size[0] - a.origin[0]
    } else {
        a.origin[0] - b.size[0] - b.origin[0]
    };
    let dy = if a.origin[1] < b.origin[1] {
        b.origin[1] - a.size[1] - a.origin[1]
    } else {
        a.origin[1] - b.size[1] - b.origin[1]
    };
    if dx < dist && dy < dist {
        (false, dx, dy)
    } else {
        (true, dx, dy)
    }
}

fn read_lvl_maze(
    archives: &mut DataSource,
    level: i32,
    difficulty: u8,
) -> io::Result<(usize, [i32; 2], i32)> {
    let table = read_table(archives, LEVEL_MAZE_MEMBER)?;
    let rows = compiled_rows::<LEVEL_MAZE_RECORD_SIZE>(&table.bytes, LEVEL_MAZE_MEMBER)?;
    for row in rows {
        let id = i32::from_le_bytes(word(row, 0));
        if id == level {
            let rooms = i32::from_le_bytes(word(row, 4 + 4 * usize::from(difficulty))) as usize;
            let sx = i32::from_le_bytes(word(row, 0x10));
            let sy = i32::from_le_bytes(word(row, 0x14));
            // Short 0x18-byte rows end after SizeY and use a merge value of 500.
            return Ok((rooms, [sx, sy], 500));
        }
    }
    Err(unsupported(format!("lvlmaze.bin has no row {level}")))
}

fn read_lvl_maze_full(
    archives: &mut DataSource,
    level: i32,
    difficulty: u8,
) -> io::Result<(usize, [i32; 2], i32)> {
    let table = read_table(archives, LEVEL_MAZE_MEMBER)?;
    // A full 0x1c-byte row holds the level, three room counts, SizeX, SizeY and Merge at 0x18.
    if (table.bytes.len() - 4) % 0x1c == 0 {
        let rows = compiled_rows::<0x1c>(&table.bytes, LEVEL_MAZE_MEMBER)?;
        for row in rows {
            if i32::from_le_bytes(word(row, 0)) == level {
                let rooms = i32::from_le_bytes(word(row, 4 + 4 * usize::from(difficulty))) as usize;
                let sx = i32::from_le_bytes(word(row, 0x10));
                let sy = i32::from_le_bytes(word(row, 0x14));
                let merge = i32::from_le_bytes(word(row, 0x18));
                return Ok((rooms, [sx, sy], merge));
            }
        }
        return Err(unsupported(format!("lvlmaze.bin has no row {level}")));
    }
    read_lvl_maze(archives, level, difficulty)
}

/// Generate the River of Flame (`0x6b`) room layout.
pub(crate) fn generate_river_of_flame_plan(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
) -> io::Result<RiverOfFlamePlan> {
    let def_rows = read_level_defs(archives)?;
    let act = Act4Placement::place(&def_rows, difficulty, map_seed)?;
    let chaos_rect = act.chaos_rect;
    let lv_rect = level_def_rect(&def_rows, RIVER_OF_FLAME, difficulty)?;
    let (vis, warp) = level_def_vis_warp(&def_rows, RIVER_OF_FLAME)?;
    let (target_rooms, [size_x, size_y], merge) =
        read_lvl_maze_full(archives, RIVER_OF_FLAME, difficulty)?;
    let presets = PresetTable::read(archives)?;

    let mut level_seed = Seed::from_words(act.start_seed.wrapping_add(RIVER_OF_FLAME as u32), 666);
    let mut next_id = 0usize;
    let mut rooms: Vec<MazeRoom> = Vec::new(); // New rooms go at the head.

    let alloc_room = |seed: &mut Seed, next_id: &mut usize| -> MazeRoom {
        let low = seed.draw();
        let mut rseed = Seed::from_words(low, 666);
        let _initial = rseed.draw();
        let id = *next_id;
        *next_id += 1;
        MazeRoom {
            id,
            origin: [0, 0],
            size: [size_x, size_y],
            seed: rseed,
            flags: 0,
            preset: 0,
            picked_file: -1,
            orths: Vec::new(),
        }
    };

    let room_pos = |rooms: &[MazeRoom], id: usize| -> Option<usize> {
        rooms.iter().position(|r| r.id == id)
    };

    let link_one = |rooms: &mut [MazeRoom], a_id: usize, b_id: usize, dir: u8| {
        if let Some(a) = rooms.iter_mut().find(|r| r.id == a_id) {
            if !a.orths.iter().any(|&(_, other)| other == b_id) {
                a.orths.insert(0, (dir, b_id));
            }
        }
    };

    let link_both = |rooms: &mut [MazeRoom], a_id: usize, b_id: usize, dir: u8| {
        link_one(rooms, a_id, b_id, dir);
        link_one(rooms, b_id, a_id, dir.wrapping_sub(2) & 3);
    };

    let free_room = |rooms: &mut Vec<MazeRoom>, id: usize| {
        if let Some(pos) = rooms.iter().position(|r| r.id == id) {
            rooms.remove(pos);
        }
        for r in rooms.iter_mut() {
            r.orths.retain(|&(_, other)| other != id);
        }
    };

    let place_adjacent =
        |rooms: &[MazeRoom], dir: u8, new_rm: &mut MazeRoom, src_id: usize| -> bool {
            let src = &rooms[room_pos(rooms, src_id).unwrap()];
            let [sx, sy] = src.origin;
            let [sw, sh] = src.size;
            new_rm.origin = match dir {
                0 => [sx - sw, sy],
                1 => [sx, sy - sh],
                2 => [sx + sw, sy],
                3 => [sx, sy + sh],
                4 => [sx - sw, sy - sh],
                5 => [sx + sw, sy - sh],
                6 => [sx + sw, sy + sh],
                7 => [sx - sw, sy + sh],
                _ => new_rm.origin,
            };
            let nr = Rect {
                origin: new_rm.origin,
                size: new_rm.size,
            };
            for &(_, other_id) in &src.orths {
                if let Some(o) = rooms.iter().find(|r| r.id == other_id) {
                    if !separated(nr, Rect { origin: o.origin, size: o.size }) {
                        return false;
                    }
                }
            }
            for it in rooms {
                if it.id != new_rm.id && it.id != src_id {
                    if !separated(nr, Rect { origin: it.origin, size: it.size }) {
                        return false;
                    }
                }
            }
            true
        };

    let pick_room_preset = |rooms: &mut [MazeRoom], id: usize, clear_flag: bool| {
        if let Some(rm) = rooms.iter_mut().find(|r| r.id == id) {
            let mut mask = 0u32;
            for &(d, _) in &rm.orths {
                match d {
                    0 => mask |= 1,
                    1 => mask |= 8,
                    2 => mask |= 2,
                    3 => mask |= 4,
                    _ => {}
                }
            }
            let pid = mask + 0x344;
            if pid != 0 {
                rm.preset = pid;
                rm.picked_file = -1;
                if clear_flag {
                    rm.flags &= !2;
                } else {
                    rm.flags |= 2;
                }
            }
        }
    };

    // Center the root room in the level rectangle.
    let mut root = alloc_room(&mut level_seed, &mut next_id);
    root.origin = [
        (lv_rect.size[0] - size_x) / 2 + lv_rect.origin[0],
        (lv_rect.size[1] - size_y) / 2 + lv_rect.origin[1],
    ];
    rooms.insert(0, root);

    // Grow the maze to the requested room count.
    while rooms.len() < target_rooms {
        let sel = level_seed.draw_below(rooms.len() as i32) as usize;
        let rm_id = rooms[sel].id;
        let dir = (rooms[sel].seed.draw() & 3) as u8;
        if rooms[sel].flags & 2 == 0 {
            let mut nr = alloc_room(&mut level_seed, &mut next_id);
            let nr_id = nr.id;
            if place_adjacent(&rooms, dir, &mut nr, rm_id) {
                rooms.insert(0, nr);
                // Scan the existing rooms in head-first order when selecting links and presets.
                // The new room already occupies index 0, so start at index 1 to exclude it.
                link_both(&mut rooms, rm_id, nr_id, dir);
                if rooms[0].flags & 2 == 0 {
                    let nr_rect = Rect {
                        origin: rooms[0].origin,
                        size: rooms[0].size,
                    };
                    let existing_ids: Vec<usize> = rooms[1..].iter().map(|r| r.id).collect();
                    for nb_id in existing_ids {
                        let nb_idx = room_pos(&rooms, nb_id).unwrap();
                        if rooms[nb_idx].flags & 2 != 0 {
                            continue;
                        }
                        let nb_rect = Rect {
                            origin: rooms[nb_idx].origin,
                            size: rooms[nb_idx].size,
                        };
                        let (ok, dx, dy) = within_distance(nr_rect, nb_rect, 1);
                        if ok || dx == dy {
                            continue;
                        }
                        if rooms[0].orths.iter().any(|&(_, o)| o == nb_id) {
                            continue;
                        }
                        if (rooms[nb_idx].seed.draw() % 1000) as i32 >= merge {
                            continue;
                        }
                        if let Some(d) = direction_between(nb_rect, nr_rect) {
                            link_both(&mut rooms, nb_id, nr_id, d);
                            pick_room_preset(&mut rooms, nb_id, true);
                        }
                    }
                }
                pick_room_preset(&mut rooms, rm_id, true);
                pick_room_preset(&mut rooms, nr_id, true);
            }
        }
    }

    // Allocating a temporary room consumes one level draw even if placement fails.
    let can_place_in_dir =
        |rooms: &mut Vec<MazeRoom>, level_seed: &mut Seed, next_id: &mut usize, rm_id: usize, dir: u8| -> bool {
            let idx = room_pos(rooms, rm_id).unwrap();
            if rooms[idx].flags & 2 != 0 {
                return false;
            }
            if rooms[idx].orths.iter().any(|&(od, _)| od == dir) {
                return false;
            }
            let mut test_rm = alloc_room(level_seed, next_id);
            let test_id = test_rm.id;
            if !place_adjacent(rooms, dir, &mut test_rm, rm_id) {
                return false;
            }
            rooms.insert(0, test_rm);
            link_both(rooms, rm_id, test_id, dir);
            pick_room_preset(rooms, test_id, true);
            free_room(rooms, test_id);
            true
        };

    // Start the special rooms at the greatest Y with direction 3 (northwest) clear.
    let mut bottom_id: Option<usize> = None;
    let mut bottom_y = i32::MIN;
    let snap: Vec<usize> = rooms.iter().map(|r| r.id).collect();
    for id in snap {
        let y = rooms[room_pos(&rooms, id).unwrap()].origin[1];
        if (bottom_id.is_none() || y > bottom_y)
            && can_place_in_dir(&mut rooms, &mut level_seed, &mut next_id, id, 3)
        {
            bottom_id = Some(id);
            bottom_y = y;
        }
    }
    let bottom_id = bottom_id.ok_or_else(|| unsupported("RoF: no bottom-most room"))?;
    // Attach preset 0x354 to the northwest of the bottom room.
    let mut warp_mesa = alloc_room(&mut level_seed, &mut next_id);
    let warp_id = warp_mesa.id;
    if !place_adjacent(&rooms, 3, &mut warp_mesa, bottom_id) {
        return Err(unsupported("RoF: failed to place WarpMesa 0x354"));
    }
    warp_mesa.flags |= 2;
    warp_mesa.preset = 0x354;
    warp_mesa.picked_file = -1;
    rooms.insert(0, warp_mesa);
    link_both(&mut rooms, bottom_id, warp_id, 3);
    pick_room_preset(&mut rooms, bottom_id, true);

    // Find the smallest Y with direction 1 (northeast) clear.
    let mut top_id: Option<usize> = None;
    let mut top_y = i32::MAX;
    let snap: Vec<usize> = rooms.iter().map(|r| r.id).collect();
    for id in snap {
        let y = rooms[room_pos(&rooms, id).unwrap()].origin[1];
        if (top_id.is_none() || y < top_y)
            && can_place_in_dir(&mut rooms, &mut level_seed, &mut next_id, id, 1)
        {
            top_id = Some(id);
            top_y = y;
        }
    }
    let top_id = top_id.ok_or_else(|| unsupported("RoF: no top-most room"))?;
    let mut bridge_lava = alloc_room(&mut level_seed, &mut next_id);
    let bridge_lava_id = bridge_lava.id;
    if !place_adjacent(&rooms, 1, &mut bridge_lava, top_id) {
        return Err(unsupported("RoF: failed to place BridgeLava 0x357"));
    }
    bridge_lava.flags |= 2;
    bridge_lava.preset = 0x357;
    bridge_lava.picked_file = -1;
    rooms.insert(0, bridge_lava);
    link_both(&mut rooms, top_id, bridge_lava_id, 1);
    pick_room_preset(&mut rooms, top_id, true);

    // Place two 0x358 bridge rooms to the northeast.
    let mut b1 = alloc_room(&mut level_seed, &mut next_id);
    let b1_id = b1.id;
    if !place_adjacent(&rooms, 1, &mut b1, bridge_lava_id) {
        return Err(unsupported("RoF: failed to place Bridge1 #1"));
    }
    b1.flags |= 2;
    b1.preset = 0x358;
    b1.picked_file = -1;
    rooms.insert(0, b1);
    link_both(&mut rooms, bridge_lava_id, b1_id, 1);

    let mut b2 = alloc_room(&mut level_seed, &mut next_id);
    let b2_id = b2.id;
    if !place_adjacent(&rooms, 1, &mut b2, b1_id) {
        return Err(unsupported("RoF: failed to place Bridge1 #2"));
    }
    b2.flags |= 2;
    b2.preset = 0x358;
    b2.picked_file = -1;
    rooms.insert(0, b2);
    link_both(&mut rooms, b1_id, b2_id, 1);

    // One bit chooses between replacing 0x345 with 0x355 (direction 2)
    // and 0x346 with 0x356 (direction 0).
    let (src_pid, dst_pid, rep_dir) = if level_seed.draw() & 1 == 0 {
        (0x345, 0x355, 2u8)
    } else {
        (0x346, 0x356, 0u8)
    };
    if let Some(rm) = rooms
        .iter_mut()
        .find(|r| r.flags & 2 == 0 && r.preset == src_pid)
    {
        rm.flags |= 2;
        rm.preset = dst_pid;
        rm.picked_file = -1;
    } else {
        let cand_ids: Vec<usize> = rooms
            .iter()
            .filter(|r| r.flags & 2 == 0)
            .map(|r| r.id)
            .collect();
        for rm_id in cand_ids {
            let mut sp = alloc_room(&mut level_seed, &mut next_id);
            let sp_id = sp.id;
            if place_adjacent(&rooms, rep_dir, &mut sp, rm_id) {
                sp.flags |= 2;
                sp.preset = dst_pid;
                sp.picked_file = -1;
                rooms.insert(0, sp);
                link_both(&mut rooms, rm_id, sp_id, rep_dir);
                pick_room_preset(&mut rooms, rm_id, true);
                break;
            }
        }
    }

    // Fill neighboring spaces with 0x344, skipping the second bridge.
    let snap: Vec<usize> = rooms.iter().map(|r| r.id).collect();
    for rm_id in snap {
        if rm_id == b2_id {
            continue;
        }
        for dir in 0..8u8 {
            let mut ex = alloc_room(&mut level_seed, &mut next_id);
            let ex_id = ex.id;
            if place_adjacent(&rooms, dir, &mut ex, rm_id) {
                ex.flags |= 2;
                ex.preset = 0x344;
                ex.picked_file = -1;
                rooms.insert(0, ex);
                link_both(&mut rooms, rm_id, ex_id, dir);
            }
        }
    }

    // Shift all rooms to align with Chaos Sanctuary
    let b2_ref = &rooms[room_pos(&rooms, b2_id).unwrap()];
    let shift_x = b2_ref.size[0] * 2 - b2_ref.origin[0] + chaos_rect.origin[0];
    let shift_y = chaos_rect.size[1] - b2_ref.origin[1] + chaos_rect.origin[1];
    for rm in &mut rooms {
        rm.origin[0] += shift_x;
        rm.origin[1] += shift_y;
    }

    let min_x = rooms.iter().map(|r| r.origin[0]).min().unwrap_or(0);
    let min_y = rooms.iter().map(|r| r.origin[1]).min().unwrap_or(0);
    let max_x = rooms.iter().map(|r| r.origin[0] + r.size[0]).max().unwrap_or(0);
    let max_y = rooms.iter().map(|r| r.origin[1] + r.size[1]).max().unwrap_or(0);

    let post_maze_seed = level_seed.clone();

    // Draw a preliminary file, resolve the file cycle and account for nine room draws.
    let mut trackers: Vec<[u32; 3]> = Vec::new();
    let mut out_rooms = Vec::with_capacity(rooms.len());
    for rm in &rooms {
        let (files, _) = presets.get(rm.preset)?;
        let preliminary_slot = level_seed.draw_below(files as i32) as u8;
        let mut selection_draws = 1;
        let committed_slot = if rm.picked_file != -1 {
            rm.picked_file as u8
        } else if (0x345..0x354).contains(&rm.preset) {
            let idx = match trackers.iter().position(|n| n[0] == rm.preset) {
                Some(i) => i,
                None => {
                    let initial = level_seed.draw_below(files as i32);
                    selection_draws += 1;
                    trackers.insert(0, [rm.preset, files, initial]);
                    0
                }
            };
            let node = &mut trackers[idx];
            node[2] = (node[2] + 1) % node[1];
            node[2] as u8
        } else {
            preliminary_slot
        };
        out_rooms.push(RiverOfFlameRoom {
            origin: rm.origin,
            size: rm.size,
            preset: rm.preset,
            preliminary_slot,
            committed_slot,
            selection_draws,
        });
        for _ in 0..9 {
            level_seed.draw();
        }
    }

    Ok(RiverOfFlamePlan {
        origin: [min_x, min_y],
        size: [max_x - min_x, max_y - min_y],
        vis,
        warp,
        start_seed: act.start_seed,
        post_maze_seed,
        post_init_seed: level_seed,
        rooms: out_rooms,
    })
}

/// Generate River of Flame (`0x6b`) through its room/tile stage ready for [`World`].
pub fn generate_river_of_flame_stage(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
) -> io::Result<(PrimaryBorder, MoorRooms, MoorTileStage)> {
    let plan = generate_river_of_flame_plan(archives, map_seed, difficulty)?;
    let placement = Placement {
        level: RIVER_OF_FLAME,
        moor: Rect {
            origin: plan.origin,
            size: plan.size,
        },
        town: Rect::default(),
        orths: Vec::new(),
        vis: plan.vis,
        warp: plan.warp,
        start_seed: plan.start_seed,
        wilderness_flags: 0,
    };
    let blocks: Vec<PresetBlock> = plan
        .rooms
        .iter()
        .map(|rm| PresetBlock {
            origin: rm.origin,
            size: rm.size,
            def: rm.preset as i32,
            preliminary_slot: rm.preliminary_slot,
            committed_slot: rm.committed_slot,
            selection_draws: rm.selection_draws,
            source_cell: [
                ((rm.origin[0] - plan.origin[0]) / 8) as usize,
                ((rm.origin[1] - plan.origin[1]) / 8) as usize,
            ],
        })
        .collect();
    build_preset_blocks_stage(archives, placement, plan.post_maze_seed, &blocks)
}
