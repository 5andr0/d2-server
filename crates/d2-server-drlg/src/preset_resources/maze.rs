//! Generate indoor mazes from `lvlmaze.bin`, `leveldefs.bin`, `lvlprest.bin` and DS1 maps.
//! Build the room graph with 32-bit arithmetic, then split template rooms into preset
//! chunks in seed draw order. [`tile_stage::maze_tile_stage`] uses the resulting rooms
//! to prepare tiles, collision, preset units, warps and coordinate lists.

pub(crate) mod tables;
pub mod tile_stage;

#[cfg(test)]
mod maze_vectors;
#[cfg(test)]
mod maze_tests;
#[cfg(test)]
mod maze_layout_vectors;
#[cfg(test)]
mod maze_layout_tests;
#[cfg(test)]
mod act5_maze_vectors;
#[cfg(test)]
mod act5_maze_tests;
#[cfg(test)]
mod side_vectors;
#[cfg(test)]
mod side_dungeon_tests;

use std::{collections::HashMap, io, rc::Rc};

use crate::data_source::DataSource;

use crate::{
    preset_resources::{
        DeclarationSource, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER, MemberDeclaration,
        PRESET_DEF_OFFSET, PRESET_FILE_OFFSET, PRESET_FILES_OFFSET, PRESET_LOGICALS_OFFSET,
        PRESET_MASK_OFFSET, PRESET_OUTDOORS_OFFSET, PRESET_POPS_OFFSET, PRESET_POPULATE_OFFSET,
        PRESET_SCAN_OFFSET, PRESET_SIZE_X_OFFSET, PRESET_SIZE_Y_OFFSET,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER,
            moor_border::room_grids::{Ds1File, parse_ds1},
            rooms::units::MonsterTables,
        },
        compiled_rows, invalid_data, read_table, word,
    },
    seed::Seed,
};

use tables::*;

pub(crate) const LEVEL_MAZE_MEMBER: &str = r"data\global\excel\lvlmaze.bin";
pub(crate) const LEVEL_MAZE_RECORD_SIZE: usize = 0x1c;
pub(super) const OBJECTS_MEMBER: &str = r"data\global\excel\objects.bin";
pub(super) const OBJECTS_RECORD_SIZE: usize = 0x1c0;
pub(super) const OBJECT_SUBCLASS_OFFSET: usize = 0x167;
const OBJECT_SCAN_CLASS_LIMIT: i32 = 0x23d;
const FILE_SLOT_SIZE: usize = 60;
const PRESET_LEVEL_ID_OFFSET: usize = 0x04;

// Field offsets in leveldefs.bin.
const DEF_SIZE_X_OFFSET: usize = 0x0c;
const DEF_SIZE_Y_OFFSET: usize = 0x18;
const DEF_OFFSET_X: usize = 0x24;
const DEF_OFFSET_Y: usize = 0x28;
const DEF_DEPEND_OFFSET: usize = 0x2c;
const DEF_DRLG_TYPE_OFFSET: usize = 0x30;
const DEF_LEVEL_TYPE_OFFSET: usize = 0x34;
const DEF_VIS_OFFSET: usize = 0x48;
const DEF_WARP_OFFSET: usize = 0x68;

// Direction codes for room links.
const DIR_SE: u32 = 0;
const DIR_NE: u32 = 1;
const DIR_SW: u32 = 2;
const DIR_NW: u32 = 3;
const DIR_INVALID: u32 = u32::MAX;

fn unsupported(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, reason.into())
}

/// One `lvlmaze.bin` row with stride `0x1c`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LvlMazeRow {
    pub(crate) level: i32,
    pub(crate) rooms: [i32; 3],
    pub(crate) size_x: i32,
    pub(crate) size_y: i32,
    pub(crate) merge: i32,
}

impl LvlMazeRow {
    pub(crate) fn find(archives: &mut DataSource, level_id: i32) -> io::Result<Self> {
        let table = read_table(archives, LEVEL_MAZE_MEMBER)?;
        let rows = compiled_rows::<LEVEL_MAZE_RECORD_SIZE>(&table.bytes, LEVEL_MAZE_MEMBER)?;
        for raw in rows {
            let field = |offset| i32::from_le_bytes(word(raw, offset));
            if field(0x00) == level_id {
                return Ok(Self {
                    level: level_id,
                    rooms: [field(0x04), field(0x08), field(0x0c)],
                    size_x: field(0x10),
                    size_y: field(0x14),
                    merge: field(0x18),
                });
            }
        }
        Err(unsupported(format!("lvlmaze.bin has no row for level {level_id:#x}")))
    }
}

/// A final room cut from a preset map.
#[derive(Clone, Debug)]
pub(crate) struct MazeRoom {
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
    pub(crate) preset_def: i32,
    pub(crate) file_slot: usize,
    pub(crate) map_id: usize,
    pub(crate) map_origin: [i32; 2],
    pub(crate) chunk: [usize; 2],
    pub(crate) flags: u32,
    pub(crate) dt1_mask: u32,
    /// First draw from the room stream seeded by a level draw.
    pub(crate) initial_seed: u32,
    /// Room stream after allocation. When Scan and Pops are both zero, the first
    /// room initialized on a map uses this stream to select conditional units.
    pub(crate) post_alloc_seed: Seed,
    pub(crate) scanned: bool,
    pub(crate) logicals: bool,
    /// Level draws for conditional units when Scan or Pops is enabled.
    pub(crate) conditional_draws: Vec<u32>,
}

/// Generated rooms, spawn points and warp coordinates for an indoor level.
#[derive(Clone, Debug)]
pub struct MazeLevel {
    pub level_id: i32,
    pub(crate) level_type: i32,
    pub(crate) drlg_start_seed: u32,
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
    pub vis: [i32; 8],
    pub warp: [i32; 8],
    pub level_seed: Seed,
    /// Final rooms in head-first order.
    pub(crate) rooms: Vec<MazeRoom>,
    /// Warp coordinates in world subtiles.
    pub(crate) warp_coords: Vec<[i32; 2]>,
    /// Preset spawn markers stored as `[tile_x, tile_y, spawn_type]`.
    pub spawn_points: Vec<[i32; 3]>,
}

/// Node used for both template rooms and final rooms during generation.
#[derive(Clone)]
struct RoomNode {
    id: usize,
    origin: [i32; 2],
    size: [i32; 2],
    flags: u32,
    dt1_mask: u32,
    /// `(type: 1=room, target_node_id, dir)`, prepended head-first.
    orths: Vec<(u8, usize, u32)>,
    preset_def: i32,
    picked_file: i32,
    preset_flags: u32,
    seed: Seed,
    initial_seed: u32,
    post_alloc_seed: Seed,
    // Final room fields assigned during preset subdivision.
    built: bool,
    file_slot: usize,
    map_id: usize,
    map_origin: [i32; 2],
    chunk: [usize; 2],
    scanned: bool,
    logicals: bool,
    conditional_draws: Vec<u32>,
}

struct LinkNode {
    def: i32,
    files_count: u32,
    current: u32,
}

struct PresetRowInfo {
    def: i32,
    populate: bool,
    logicals: bool,
    outdoors: bool,
    size: [i32; 2],
    scan: bool,
    pops: i32,
    files_count: i32,
    dt1_mask: u32,
}

struct MazeBuilder<'a> {
    archives: &'a mut DataSource,
    preset_rows: &'a [[u8; LEVEL_PRESET_RECORD_SIZE]],
    preset_archive: &'a str,
    object_subclasses: &'a [u8],
    monsters: &'a MonsterTables,
    ds1_cache: &'a mut HashMap<String, Rc<Ds1File>>,
    level_id: i32,
    level_type: i32,
    difficulty: usize,
    drlg_start_seed: u32,
    outer_cloister: Option<([i32; 2], [i32; 2], i32)>,
    staff_tomb: i32,
    boss_tomb: i32,
    origin: [i32; 2],
    size: [i32; 2],
    vis: [i32; 8],
    warp: [i32; 8],
    maze_txt: LvlMazeRow,
    seed: Seed,
    /// Arena of allocated room nodes (indexed by `RoomNode::id`).
    nodes: Vec<Option<RoomNode>>,
    /// Active room IDs in head-first order.
    room_list: Vec<usize>,
    /// Preset file cycles in head-first order.
    link_nodes: Vec<LinkNode>,
    next_map_id: usize,
    spawn_points: Vec<[i32; 3]>,
}

fn coords_within_distance(a_pos: [i32; 2], a_size: [i32; 2], b_pos: [i32; 2], b_size: [i32; 2], dist: i32) -> (bool, i32, i32) {
    let dx = if a_pos[0] < b_pos[0] {
        b_pos[0] - a_size[0] - a_pos[0]
    } else {
        a_pos[0] - b_size[0] - b_pos[0]
    };
    let dy = if a_pos[1] < b_pos[1] {
        b_pos[1] - a_size[1] - a_pos[1]
    } else {
        a_pos[1] - b_size[1] - b_pos[1]
    };
    // The first result means clear. Both gaps must be below the threshold
    // for the rooms to count as close.
    let clear = !(dx < dist && dy < dist);
    (clear, dx, dy)
}

fn get_direction_from_coords(a_pos: [i32; 2], a_size: [i32; 2], b_pos: [i32; 2], b_size: [i32; 2]) -> u32 {
    if a_pos[0] > b_pos[0] {
        if a_pos[0] == b_size[0] + b_pos[0] {
            return DIR_SE;
        }
    } else if b_pos[0] == a_size[0] + a_pos[0] {
        return DIR_SW;
    }
    if a_pos[1] > b_pos[1] {
        if a_pos[1] == b_size[1] + b_pos[1] {
            return DIR_NE;
        }
    } else if b_pos[1] == a_size[1] + a_pos[1] {
        return DIR_NW;
    }
    DIR_INVALID
}

impl<'a> MazeBuilder<'a> {
    fn node(&self, id: usize) -> &RoomNode {
        self.nodes[id].as_ref().expect("live room node")
    }

    fn node_mut(&mut self, id: usize) -> &mut RoomNode {
        self.nodes[id].as_mut().expect("live room node")
    }

    /// Allocate a room and initialize its seed from the next level draw.
    fn alloc_room_ex(&mut self) -> usize {
        let drawn = self.seed.draw();
        let mut room_seed = Seed::from_initial(drawn);
        let initial_seed = room_seed.draw();
        let post_alloc_seed = room_seed.clone();
        let id = self.nodes.len();
        self.nodes.push(Some(RoomNode {
            id,
            origin: [0, 0],
            size: [0, 0],
            flags: 0,
            dt1_mask: 0,
            orths: Vec::new(),
            preset_def: 0,
            picked_file: 0,
            preset_flags: 0,
            seed: room_seed,
            initial_seed,
            post_alloc_seed,
            built: false,
            file_slot: 0,
            map_id: 0,
            map_origin: [0, 0],
            chunk: [0, 0],
            scanned: false,
            logicals: false,
            conditional_draws: Vec::new(),
        }));
        id
    }

    /// Prepend a room to the level's active list.
    fn add_room_ex(&mut self, id: usize) {
        self.room_list.insert(0, id);
    }

    /// Remove the room, its reciprocal links and its arena entry.
    fn free_room_ex(&mut self, id: usize) {
        let orths = self.node(id).orths.clone();
        for (kind, target, _) in orths {
            if kind == 1
                && let Some(target_node) = self.nodes.get_mut(target).and_then(Option::as_mut)
            {
                target_node.orths.retain(|&(k, t, _)| !(k == 1 && t == id));
            }
        }
        if let Some(pos) = self.room_list.iter().position(|&r| r == id) {
            self.room_list.remove(pos);
        }
        self.nodes[id] = None;
    }

    /// Add missing links in both directions.
    fn alloc_nodes_both(&mut self, a: usize, b: usize, dir: u32) {
        if !self.node(a).orths.iter().any(|&(k, t, _)| k == 1 && t == b) {
            self.node_mut(a).orths.insert(0, (1, b, dir));
        }
        let opp = dir.wrapping_sub(2) & 3;
        if !self.node(b).orths.iter().any(|&(k, t, _)| k == 1 && t == a) {
            self.node_mut(b).orths.insert(0, (1, a, opp));
        }
    }

    /// Check room clearance while skipping the specified neighbor.
    fn is_room_clear_of_others(&self, room: usize, skip: usize, dist: i32) -> bool {
        let (pos, size) = (self.node(room).origin, self.node(room).size);
        for &other in &self.room_list {
            if other != room && other != skip {
                let o = self.node(other);
                let (clear, _, _) = coords_within_distance(pos, size, o.origin, o.size, dist);
                if !clear {
                    return false;
                }
            }
        }
        true
    }

    /// Offset the new room from the source and check its placement.
    fn place_room_adjacent(&mut self, direction: u32, new_room: usize, src: usize) -> bool {
        let (sx, sy) = (self.node(src).origin[0], self.node(src).origin[1]);
        let (sw, sh) = (self.node(src).size[0], self.node(src).size[1]);
        let next_pos = match direction {
            0 => Some([sx - sw, sy]),
            1 => Some([sx, sy - sh]),
            2 => Some([sx + sw, sy]),
            3 => Some([sx, sy + sh]),
            4 => Some([sx - sw, sy - sh]),
            5 => Some([sx + sw, sy - sh]),
            6 => Some([sx + sw, sy + sh]),
            7 => Some([sx - sw, sy + sh]),
            _ => None,
        };
        if let Some(pos) = next_pos {
            self.node_mut(new_room).origin = pos;
        }
        let (npos, nsize) = (self.node(new_room).origin, self.node(new_room).size);
        let src_orths = self.node(src).orths.clone();
        for (_, target, _) in src_orths {
            let t = self.node(target);
            let (clear, _, _) = coords_within_distance(npos, nsize, t.origin, t.size, 0);
            if !clear {
                return false;
            }
        }
        self.is_room_clear_of_others(new_room, src, 0)
    }

    /// Choose a preset from the level type and connected directions.
    fn pick_room_preset(&mut self, room: usize, clear_flag: bool) -> io::Result<()> {
        let mut mask = 0usize;
        let mut variant = -1i32;
        for &(_, _, d) in &self.node(room).orths {
            match d {
                DIR_SE => mask |= 1,
                DIR_NE => mask |= 8,
                DIR_SW => mask |= 2,
                DIR_NW => mask |= 4,
                _ => {}
            }
        }
        let mut idx = match self.level_type {
            3 => mask as i32 + 0x34,
            4 => mask as i32 + 0x6c,
            7 => mask as i32 + 0xa7,
            8 => mask as i32 + 0xcd,
            10 => mask as i32 + 0x101,
            0xd => mask as i32 + 0x12d,
            0xe => MAZE_PRESET_LOOKUP[mask][0],
            0xf => {
                let p = MAZE_PRESET_LOOKUP[mask][1];
                if self.level_id == 0x34 && p == 0x169 {
                    variant = 2;
                }
                if self.level_id == 0x36 && (p == 0x169 || p == 0x167) {
                    variant = 3;
                }
                p
            }
            0x11 => mask as i32 + 0x19d,
            0x12 => mask as i32 + 0x1e1,
            0x13 => mask as i32 + 0x1fd,
            0x16 => mask as i32 + 0x2f1,
            0x17 => {
                let mut p = MAZE_PRESET_LOOKUP[mask][2];
                if self.level_id == 0x54 && p == 0x296 {
                    p = 0x298;
                }
                if self.level_id == 0x55 && p == 0x295 {
                    let r = self.node_mut(room);
                    r.preset_def = 0x297;
                    r.picked_file = variant;
                    if clear_flag { r.preset_flags &= !2; } else { r.preset_flags |= 2; }
                    return Ok(());
                }
                p
            }
            0x18 => mask as i32 + 0x298,
            0x19 => mask as i32 + 0x2c0,
            0x1c => mask as i32 + 0x344,
            0x21 => {
                if self.maze_txt.rooms[self.difficulty] == 1 {
                    mask as i32
                } else {
                    mask as i32 + 0x3ea
                }
            }
            0x20 => MAZE_PRESET_LOOKUP_EXT[mask][0],
            0x22 => mask as i32 + 0x422,
            0x23 => MAZE_PRESET_LOOKUP_EXT[mask][1],
            other => return Err(unsupported(format!("unsupported maze level type {other:#x}"))),
        };
        if idx == 0 {
            return Ok(());
        }
        let _ = &mut idx;
        let r = self.node_mut(room);
        r.preset_def = idx;
        r.picked_file = variant;
        if clear_flag {
            r.preset_flags &= !2;
        } else {
            r.preset_flags |= 2;
        }
        Ok(())
    }

    /// Roll for merging adjacent unlinked rooms and update their presets.
    fn pick_room_presets_merge(&mut self, room: usize) -> io::Result<()> {
        if self.node(room).preset_flags & 2 != 0 {
            return Ok(());
        }
        let merge = self.maze_txt.merge;
        let snapshot = self.room_list.clone();
        for neighbor in snapshot {
            if neighbor == room || self.node(neighbor).preset_flags & 2 != 0 {
                continue;
            }
            let (rpos, rsize) = (self.node(room).origin, self.node(room).size);
            let (npos, nsize) = (self.node(neighbor).origin, self.node(neighbor).size);
            let (clear, dx, dy) = coords_within_distance(rpos, rsize, npos, nsize, 1);
            if !clear && dx != dy {
                if self.node(room).orths.iter().any(|&(_, t, _)| t == neighbor) {
                    continue;
                }
                let roll = self.node_mut(neighbor).seed.draw();
                if ((roll % 1000) as i32) < merge {
                    let dir = get_direction_from_coords(npos, nsize, rpos, rsize);
                    if dir != DIR_INVALID {
                        self.alloc_nodes_both(neighbor, room, dir);
                        self.pick_room_preset(neighbor, true)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn try_alloc_and_link(
        &mut self,
        src: usize,
        dir: u32,
        pick_merge: bool,
        pick_src: bool,
        pick_new: bool,
    ) -> io::Result<Option<usize>> {
        let new_room = self.alloc_room_ex();
        let size = [self.maze_txt.size_x, self.maze_txt.size_y];
        self.node_mut(new_room).size = size;
        if !self.place_room_adjacent(dir, new_room, src) {
            self.free_room_ex(new_room);
            return Ok(None);
        }
        self.alloc_nodes_both(src, new_room, dir);
        if pick_merge {
            self.pick_room_presets_merge(new_room)?;
        }
        self.add_room_ex(new_room);
        if pick_src {
            self.pick_room_preset(src, true)?;
        }
        if pick_new {
            self.pick_room_preset(new_room, true)?;
        }
        Ok(Some(new_room))
    }

    /// Try to attach a room with a specific preset and file variant.
    fn alloc_room_and_set_preset(
        &mut self,
        dir: u32,
        src: usize,
        preset_id: i32,
        variant: i32,
        pick_src: bool,
    ) -> io::Result<Option<usize>> {
        let new_room = self.alloc_room_ex();
        let size = [self.maze_txt.size_x, self.maze_txt.size_y];
        self.node_mut(new_room).size = size;
        if !self.place_room_adjacent(dir, new_room, src) {
            self.free_room_ex(new_room);
            return Ok(None);
        }
        self.alloc_nodes_both(src, new_room, dir);
        self.add_room_ex(new_room);
        if pick_src {
            self.pick_room_preset(src, true)?;
        }
        let r = self.node_mut(new_room);
        r.preset_flags |= 2;
        r.preset_def = preset_id;
        r.picked_file = variant;
        Ok(Some(new_room))
    }

    /// Attach a special preset to the first eligible room with space.
    fn add_special_preset(&mut self, dir: u32, preset_id: i32, variant: i32) -> io::Result<Option<usize>> {
        let snapshot = self.room_list.clone();
        for room in snapshot {
            if self.node(room).preset_flags & 2 == 0
                && let Some(new_room) = self.alloc_room_and_set_preset(dir, room, preset_id, variant, true)?
            {
                return Ok(Some(new_room));
            }
        }
        Ok(None)
    }

    /// Link the perimeter of a square grid and close the loop at the starting room.
    fn build_room_grid(&mut self, grid_size: i32) -> io::Result<()> {
        let first = self.room_list[0];
        let mut cur = first;
        for _ in 0..(grid_size - 1).max(0) {
            cur = self.try_alloc_and_link(cur, 1, true, true, true)?.ok_or_else(|| unsupported("BuildRoomGrid dir 1 failed"))?;
        }
        for _ in 0..(grid_size - 1).max(0) {
            cur = self.try_alloc_and_link(cur, 0, true, true, true)?.ok_or_else(|| unsupported("BuildRoomGrid dir 0 failed"))?;
        }
        for _ in 0..(grid_size - 1).max(0) {
            cur = self.try_alloc_and_link(cur, 3, true, true, true)?.ok_or_else(|| unsupported("BuildRoomGrid dir 3 failed"))?;
        }
        for _ in 0..(grid_size - 2).max(0) {
            cur = self.try_alloc_and_link(cur, 2, true, true, true)?.ok_or_else(|| unsupported("BuildRoomGrid dir 2 failed"))?;
        }
        self.alloc_nodes_both(cur, first, 2);
        self.pick_room_preset(cur, true)?;
        self.pick_room_preset(first, true)?;
        Ok(())
    }

    /// Grow toward the difficulty's room count. The staff and boss tombs scale it by three and two.
    fn actual_level_generation(&mut self) -> io::Result<()> {
        let mut target = self.maze_txt.rooms[self.difficulty];
        if self.level_id == self.staff_tomb {
            target *= 3;
        }
        if self.level_id == self.boss_tomb {
            target *= 2;
        }
        while (self.room_list.len() as i32) < target {
            let pick = self.seed.draw_below(self.room_list.len() as i32) as usize;
            let room = self.room_list[pick];
            let dir = self.node_mut(room).seed.draw() & 3;
            if self.node(room).preset_flags & 2 == 0 {
                self.try_alloc_and_link(room, dir, true, true, true)?;
            }
        }
        Ok(())
    }

    /// Replace the first eligible match or try attaching the destination preset.
    fn replace_room(&mut self, rule: ReplaceRule, roll: Option<&mut usize>) -> io::Result<()> {
        let found = self
            .room_list
            .iter()
            .copied()
            .find(|&id| {
                let r = self.node(id);
                r.preset_flags & 2 == 0 && r.preset_def == rule.source_preset
            });
        if let Some(id) = found {
            let r = self.node_mut(id);
            r.preset_flags |= 2;
            r.preset_def = rule.dest_preset;
            r.picked_file = rule.dest_picked_file;
        } else {
            self.add_special_preset(rule.direction, rule.dest_preset, rule.dest_picked_file)?;
        }
        if let Some(roll) = roll {
            *roll = (*roll + 1) % 4;
        }
        Ok(())
    }

    /// Test a free direction by allocating and then discarding a temporary room.
    fn can_place_in_dir(&mut self, room: usize, dir: u32) -> io::Result<bool> {
        if self.node(room).preset_flags & 2 != 0 {
            return Ok(false);
        }
        if self.node(room).orths.iter().any(|&(_, _, d)| d == dir) {
            return Ok(false);
        }
        let test = self.alloc_room_ex();
        let size = [self.maze_txt.size_x, self.maze_txt.size_y];
        self.node_mut(test).size = size;
        if !self.place_room_adjacent(dir, test, room) {
            self.free_room_ex(test);
            return Ok(false);
        }
        self.alloc_nodes_both(room, test, dir);
        self.add_room_ex(test);
        self.pick_room_preset(test, true)?;
        self.free_room_ex(test);
        Ok(true)
    }

    fn find_top_most(&mut self) -> io::Result<Option<usize>> {
        let snapshot = self.room_list.clone();
        let mut best: Option<usize> = None;
        for r in snapshot {
            if best.is_none_or(|b| self.node(r).origin[1] < self.node(b).origin[1])
                && self.can_place_in_dir(r, DIR_NE)?
            {
                best = Some(r);
            }
        }
        Ok(best)
    }

    fn find_right_most(&mut self) -> io::Result<Option<usize>> {
        let snapshot = self.room_list.clone();
        let mut best: Option<usize> = None;
        for r in snapshot {
            if best.is_none_or(|b| self.node(r).origin[0] > self.node(b).origin[0])
                && self.can_place_in_dir(r, DIR_SW)?
            {
                best = Some(r);
            }
        }
        Ok(best)
    }

    fn find_left_most(&mut self) -> io::Result<Option<usize>> {
        let snapshot = self.room_list.clone();
        let mut best: Option<usize> = None;
        for r in snapshot {
            if best.is_none_or(|b| self.node(r).origin[0] < self.node(b).origin[0])
                && self.can_place_in_dir(r, DIR_SE)?
            {
                best = Some(r);
            }
        }
        Ok(best)
    }

    fn find_bottom_most(&mut self) -> io::Result<Option<usize>> {
        let snapshot = self.room_list.clone();
        let mut best: Option<usize> = None;
        for r in snapshot {
            if best.is_none_or(|b| self.node(r).origin[1] > self.node(b).origin[1])
                && self.can_place_in_dir(r, DIR_NW)?
            {
                best = Some(r);
            }
        }
        Ok(best)
    }

    /// Build the Barracks layout aligned with the Outer Cloister.
    fn generate_barracks_layout(&mut self) -> io::Result<()> {
        let ([oc_x, oc_y], [oc_w, oc_h], variant) = self
            .outer_cloister
            .ok_or_else(|| unsupported("Barracks (0x1c) missing Outer Cloister (0x1b) alignment"))?;
        let mut roll = variant as usize;
        let (ox, oy) = match variant {
            0 => {
                let edge = self.find_right_most()?.ok_or_else(|| unsupported("Barracks 0x1c: no right-most room"))?;
                let conn = self
                    .alloc_room_and_set_preset(DIR_SW, edge, 0xa7, 0, true)?
                    .ok_or_else(|| unsupported("Barracks 0x1c: SW connector failed"))?;
                let cp = self.node(conn).origin;
                (oc_x - (cp[0] + self.maze_txt.size_x), oc_y + oc_h / 2 - cp[1])
            }
            1 => {
                let edge = self.find_bottom_most()?.ok_or_else(|| unsupported("Barracks 0x1c: no bottom-most room"))?;
                let conn = self
                    .alloc_room_and_set_preset(DIR_NW, edge, 0xa7, 1, true)?
                    .ok_or_else(|| unsupported("Barracks 0x1c: NW connector failed"))?;
                let cp = self.node(conn).origin;
                (oc_x - 6 + (oc_w / 2 - cp[0]), oc_y - (cp[1] + self.maze_txt.size_y))
            }
            2 => {
                let edge = self.find_left_most()?.ok_or_else(|| unsupported("Barracks 0x1c: no left-most room"))?;
                let conn = self
                    .alloc_room_and_set_preset(DIR_SE, edge, 0xa7, 2, true)?
                    .ok_or_else(|| unsupported("Barracks 0x1c: SE connector failed"))?;
                let cp = self.node(conn).origin;
                (oc_x + oc_w - cp[0], oc_y + 1 + (oc_h / 2 - cp[1]))
            }
            other => return Err(unsupported(format!("Barracks 0x1c: unexpected Outer Cloister variant {other}"))),
        };
        let dvar1 = self.seed.draw();
        if dvar1 & 1 != 0 {
            self.replace_room(BARRACKS_A[roll], Some(&mut roll))?;
            self.replace_room(BARRACKS_B[roll], Some(&mut roll))?;
        } else {
            self.replace_room(BARRACKS_B[roll], Some(&mut roll))?;
            self.replace_room(BARRACKS_A[roll], Some(&mut roll))?;
        }
        for &id in &self.room_list.clone() {
            let r = self.node_mut(id);
            r.origin[0] += ox;
            r.origin[1] += oy;
        }
        let first = self.node(*self.room_list.first().ok_or_else(|| unsupported("empty Barracks"))?);
        let (mut min_x, mut min_y) = (first.origin[0], first.origin[1]);
        let (mut max_x, mut max_y) = (first.origin[0] + first.size[0], first.origin[1] + first.size[1]);
        for &id in &self.room_list {
            let r = self.node(id);
            min_x = min_x.min(r.origin[0]);
            min_y = min_y.min(r.origin[1]);
            max_x = max_x.max(r.origin[0] + r.size[0]);
            max_y = max_y.max(r.origin[1] + r.size[1]);
        }
        self.origin = [min_x, min_y];
        self.size = [max_x - min_x, max_y - min_y];
        Ok(())
    }

    /// Extend the first Catacombs floor on four sides and later floors along one axis.
    fn expand_catacombs(&mut self, is_cata1: bool) -> io::Result<()> {
        let start = self.room_list[0];
        if is_cata1 {
            for dir in [1, 2, 3, 0] {
                self.try_alloc_and_link(start, dir, true, true, true)?;
            }
            let r = self.node_mut(start);
            r.preset_def = 0x122;
            r.preset_flags |= 2;
            r.picked_file = -1;
            return Ok(());
        }
        let roll = self.seed.draw();
        if roll & 1 != 0 {
            self.try_alloc_and_link(start, 0, true, true, true)?;
            self.try_alloc_and_link(start, 2, true, true, true)?;
            let r = self.node_mut(start);
            r.preset_def = 0x120;
            r.preset_flags |= 2;
            r.picked_file = -1;
            return Ok(());
        }
        self.try_alloc_and_link(start, 1, true, true, true)?;
        self.try_alloc_and_link(start, 3, true, true, true)?;
        let r = self.node_mut(start);
        r.preset_def = 0x121;
        r.preset_flags |= 2;
        r.picked_file = -1;
        Ok(())
    }

    /// Try three consecutive directions and choose the start preset by the unused direction.
    fn generate_worldstone_and_tombs(&mut self) -> io::Result<()> {
        let start = self.room_list[0];
        let mut roll = (self.seed.draw() & 3) as usize;
        for _ in 0..3 {
            self.try_alloc_and_link(start, roll as u32, true, true, true)?;
            roll = (roll + 1) % 4;
        }
        match self.level_type {
            0x11 => {
                let r = self.node_mut(start);
                r.preset_def = WORLDSTONE_TOMB_START[roll][0];
                r.preset_flags |= 2;
                r.picked_file = -1;
            }
            0x22 => {
                let r = self.node_mut(start);
                r.preset_def = WORLDSTONE_TOMB_START[roll][1];
                r.preset_flags |= 2;
                r.picked_file = -1;
            }
            _ => {}
        }
        Ok(())
    }

    /// Try all eight neighbors of each original room, excluding the optional skipped room.
    fn expand_rooms_with_presets(&mut self, default_preset_id: i32, skip: Option<usize>) -> io::Result<()> {
        let snapshot = self.room_list.clone();
        let size = [self.maze_txt.size_x, self.maze_txt.size_y];
        for room in snapshot {
            if Some(room) == skip {
                continue;
            }
            for dir in 0..8u32 {
                let expanded = self.alloc_room_ex();
                self.node_mut(expanded).size = size;
                if !self.place_room_adjacent(dir, expanded, room) {
                    self.free_room_ex(expanded);
                } else {
                    self.alloc_nodes_both(room, expanded, dir);
                    self.add_room_ex(expanded);
                    let r = self.node_mut(expanded);
                    r.preset_flags |= 2;
                    r.preset_def = default_preset_id;
                    r.picked_file = -1;
                }
            }
        }
        Ok(())
    }

    /// Choose a pair of lava presets from the starting room's seed, then fill around them.
    fn place_act5_lava_presets(&mut self) -> io::Result<()> {
        let start = self.room_list[0];
        let dir = (self.node_mut(start).seed.draw() & 3) as usize;
        let base = dir * 6;
        self.alloc_room_and_set_preset(
            ACT5_LAVA_PRESETS[base + 1],
            start,
            ACT5_LAVA_PRESETS[base] as i32,
            ACT5_LAVA_PRESETS[base + 2] as i32,
            true,
        )?;
        self.alloc_room_and_set_preset(
            ACT5_LAVA_PRESETS[base + 4],
            start,
            ACT5_LAVA_PRESETS[base + 3] as i32,
            ACT5_LAVA_PRESETS[base + 5] as i32,
            true,
        )?;
        self.expand_rooms_with_presets(0x344, None)
    }

    /// Lay out the four arms of the Arcane Sanctuary with a random starting orientation.
    fn roll_arcane_type_path(&mut self) -> io::Result<()> {
        let start = self.room_list[0];
        let base_dir = self.seed.draw() & 3;
        let mut ptrs: [Option<usize>; 60] = [None; 60];
        for arm in 0..4usize {
            let base = arm * 15;
            let d0 = (arm & 3) as u32;
            let d_prev = ((arm + 3) % 4) as u32;
            let d_next = ((arm + 1) % 4) as u32;
            let d_opp = ((arm + 2) % 4) as u32;
            ptrs[base] = self.try_alloc_and_link(start, d0, true, true, true)?;
            ptrs[base + 1] = self.try_alloc_and_link(ptrs[base].unwrap(), d0, true, true, true)?;
            ptrs[base + 2] = self.try_alloc_and_link(ptrs[base + 1].unwrap(), d_prev, true, true, true)?;
            ptrs[base + 3] = self.try_alloc_and_link(ptrs[base + 2].unwrap(), d0, true, true, true)?;
            ptrs[base + 4] = self.try_alloc_and_link(ptrs[base + 3].unwrap(), d0, true, true, true)?;
            ptrs[base + 5] = self.try_alloc_and_link(ptrs[base + 4].unwrap(), d0, true, true, true)?;
            ptrs[base + 6] = self.try_alloc_and_link(ptrs[base + 5].unwrap(), d0, true, true, true)?;
            ptrs[base + 7] = self.try_alloc_and_link(ptrs[base + 6].unwrap(), d_next, true, true, true)?;
            let _ = self.try_alloc_and_link(ptrs[base + 7].unwrap(), d0, true, true, true)?;
            ptrs[base + 9] = self.try_alloc_and_link(ptrs[base + 7].unwrap(), d_next, true, true, true)?;
            ptrs[base + 10] = self.try_alloc_and_link(ptrs[base + 9].unwrap(), d_opp, true, true, true)?;
            ptrs[base + 11] = self.try_alloc_and_link(ptrs[base + 10].unwrap(), d_opp, true, true, true)?;
            let _ = self.try_alloc_and_link(ptrs[base + 11].unwrap(), d_prev, true, true, true)?;
            ptrs[base + 13] = self.try_alloc_and_link(ptrs[base + 11].unwrap(), d_opp, true, true, true)?;
            ptrs[base + 14] = self.try_alloc_and_link(ptrs[base + 13].unwrap(), d_opp, true, true, true)?;
        }
        for (i, room) in ptrs.into_iter().enumerate() {
            if let Some(r) = room {
                self.node_mut(r).picked_file = (((i as u32) / 15 + base_dir) & 3) as i32;
            }
        }
        self.node_mut(start).picked_file = 4;
        Ok(())
    }

    fn caves(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(CAVES_A[roll], Some(&mut roll))?;
        if self.level_id == 8 {
            self.replace_room(CAVES_B[roll], Some(&mut roll))?;
        } else {
            self.replace_room(CAVES_C[roll], Some(&mut roll))?;
        }
        if self.level_id == 9 {
            self.replace_room(CAVES_D[roll], Some(&mut roll))?;
        }
        if self.level_id == 10 {
            self.replace_room(CAVES_E[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn crypt(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(CRYPT_A[roll], Some(&mut roll))?;
        if self.level_id == 0x12 {
            self.replace_room(CRYPT_B[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x13 || self.level_id == 0x85 {
            self.replace_room(CRYPT_C[roll], Some(&mut roll))?;
        }
        if (0x15..=0x18).contains(&self.level_id) {
            self.replace_room(CRYPT_D[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn roll_rooms_jail(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(JAIL_E[roll], Some(&mut roll))?;
        if self.level_id == 0x1d {
            self.replace_room(JAIL_C[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x1e {
            self.replace_room(JAIL_D[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x1f {
            self.replace_room(JAIL_A[roll], Some(&mut roll))?;
            return Ok(());
        }
        self.replace_room(JAIL_B[roll], Some(&mut roll))
    }

    fn replace_catacombs(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(CATACOMBS_A[roll], Some(&mut roll))?;
        if self.level_id == 0x23 {
            self.replace_room(CATACOMBS_B[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn generate_sewer(&mut self) -> io::Result<()> {
        let s1 = self.seed.draw();
        let edir = ((s1 & 1) * 2) | DIR_NE;
        let mut roll = (self.seed.draw() & 3) as usize;
        match self.level_id {
            0x2f => {
                let top = self.find_top_most()?.ok_or_else(|| unsupported("sewer 0x2f: no top room"))?;
                let t1 = self.try_alloc_and_link(top, 1, true, true, true)?.ok_or_else(|| unsupported("sewer 0x2f t1"))?;
                let t2 = self.try_alloc_and_link(t1, 1, true, true, true)?.ok_or_else(|| unsupported("sewer 0x2f t2"))?;
                self.alloc_room_and_set_preset(DIR_SE, t2, 0x14d, 0, true)?;
                let right = self.find_right_most()?.ok_or_else(|| unsupported("sewer 0x2f: no right room"))?;
                let r1 = self.try_alloc_and_link(right, 2, true, true, true)?.ok_or_else(|| unsupported("sewer 0x2f r1"))?;
                let r2 = self.try_alloc_and_link(r1, 2, true, true, true)?.ok_or_else(|| unsupported("sewer 0x2f r2"))?;
                let r3 = self.alloc_room_and_set_preset(edir, r2, 0x150, 0, true)?.ok_or_else(|| unsupported("sewer 0x2f r3"))?;
                self.try_alloc_and_link(r3, edir, false, false, true)?;
                self.replace_room(SEWER_C[roll], Some(&mut roll))?;
            }
            0x30 => {
                self.replace_room(SEWER_AREA[roll], Some(&mut roll))?;
                self.replace_room(SEWER_D[roll], Some(&mut roll))?;
                self.replace_room(SEWER_C[roll], Some(&mut roll))?;
            }
            0x31 => {
                self.replace_room(SEWER_AREA[roll], Some(&mut roll))?;
                self.replace_room(SEWER_A[roll], Some(&mut roll))?;
            }
            0x41 => {
                self.replace_room(SEWER_AREA[roll], Some(&mut roll))?;
                self.replace_room(SEWER_B[roll], Some(&mut roll))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn replace_areas_tombs(&mut self) -> io::Result<()> {
        let marker_def = self
            .room_list
            .iter()
            .map(|&id| self.node(id).preset_def)
            .find(|&def| def > 0x1ac)
            .ok_or_else(|| unsupported("Tombs ReplaceAreas: no orientation marker room"))?;
        let mut roll = match marker_def {
            0x1be => 0,
            0x1bd => 1,
            0x1bf => 2,
            0x1bc => 3,
            other => return Err(unsupported(format!("Tombs ReplaceAreas: unexpected marker {other:#x}"))),
        };
        if (0x37..=0x3a).contains(&self.level_id) {
            self.replace_room(TOMB_A[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x39 {
            self.replace_room(TOMB_B[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x3b || self.level_id == 0x3d {
            self.replace_room(TOMB_AB[roll], Some(&mut roll))?;
        }
        if (0x42..=0x48).contains(&self.level_id) && self.level_id != self.staff_tomb {
            self.replace_room(TOMB_AB[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x3b {
            self.replace_room(TOMB_C[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x3c {
            self.replace_room(TOMB_D[roll], Some(&mut roll))?;
        }
        if self.level_id == 0x3b || self.level_id == 0x3d {
            self.replace_room(TOMB_E[roll], Some(&mut roll))?;
        }
        if self.level_id == self.staff_tomb {
            self.replace_room(TOMB_F[roll], Some(&mut roll))?;
        }
        if self.level_id == self.boss_tomb {
            self.replace_room(TOMB_G[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn lair(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        if self.level_id == 0x40 {
            self.replace_room(LAIR_40_ENTRY, Some(&mut roll))?;
            roll = 3;
            self.replace_room(LAIR_40_UPPER, Some(&mut roll))?;
        } else {
            self.replace_room(LAIR_A[roll], Some(&mut roll))?;
        }
        self.replace_room(LAIR_B[roll], Some(&mut roll))
    }

    fn pick_summoner_location(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(ARCANE_SUMMONER[roll], Some(&mut roll))
    }

    fn dungeon_roll(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(ACT3_DUNGEON_1[roll], Some(&mut roll))?;
        self.replace_room(ACT3_DUNGEON_2[roll], Some(&mut roll))
    }

    fn replace_sewer_rooms_act3(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(ACT3_SEWERS_1[roll], Some(&mut roll))?;
        self.replace_room(ACT3_SEWERS_2[roll], Some(&mut roll))
    }

    fn replace_durance(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(DURANCE_ENTRY[roll], Some(&mut roll))?;
        if self.level_id == 0x65 {
            self.replace_room(DURANCE_WAYPOINT[roll], Some(&mut roll))?;
            self.replace_room(DURANCE_EXIT[roll], Some(&mut roll))?;
        }
        if self.level_id == 100 {
            self.replace_room(DURANCE_EXIT[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn replace_rooms_act5_temples(&mut self) -> io::Result<()> {
        let init_roll = (self.seed.draw() % 3) as usize;
        let mut roll = init_roll;
        if self.level_id != 0x7c {
            self.replace_room(ACT5_TEMPLE_A[init_roll], Some(&mut roll))?;
        }
        if self.level_id != 0x7b {
            return Ok(());
        }
        if roll == init_roll {
            return Err(unsupported("Act 5 Temple 0x7b replacement A did not advance roll"));
        }
        self.replace_room(ACT5_TEMPLE_B[roll], Some(&mut roll))
    }

    fn put_red_next_level_areas(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(WORLDSTONE_NEXT[roll], Some(&mut roll))?;
        if self.level_id == 0x81 {
            self.replace_room(WORLDSTONE_WAYPOINT[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn replace_ice_caves(&mut self) -> io::Result<()> {
        let mut roll = (self.seed.draw() & 3) as usize;
        self.replace_room(ICECAVES_1[roll], Some(&mut roll))?;
        self.replace_room(ICECAVES_2[roll], Some(&mut roll))?;
        self.replace_room(ICECAVES_3[roll], Some(&mut roll))?;
        if self.level_id == 0x73 {
            self.replace_room(ICECAVES_4[roll], Some(&mut roll))?;
            self.replace_room(ICECAVES_5[roll], Some(&mut roll))?;
        } else if self.level_id == 0x71 || self.level_id == 0x76 {
            self.replace_room(ICECAVES_5[roll], Some(&mut roll))?;
        }
        Ok(())
    }

    fn patch_unflagged_preset(&mut self, from_def: i32, to_def: i32) -> io::Result<()> {
        let id = self
            .room_list
            .iter()
            .copied()
            .find(|&id| {
                let r = self.node(id);
                r.preset_flags & 2 == 0 && r.preset_def == from_def
            })
            .ok_or_else(|| unsupported(format!("Act 3 sewer 0x5c missing room {from_def:#x}")))?;
        let r = self.node_mut(id);
        r.preset_flags |= 2;
        r.preset_def = to_def;
        r.picked_file = -1;
        Ok(())
    }

    /// Check the maze extent and shift its minimum coordinates to the level origin.
    fn adjust_room_coordinates(&mut self) -> io::Result<()> {
        let first = self.node(*self.room_list.first().ok_or_else(|| unsupported("empty maze level"))?);
        let mut min_x = first.origin[0];
        let mut min_y = first.origin[1];
        let mut max_x = first.origin[0] + first.size[0];
        let mut max_y = first.origin[1] + first.size[1];
        for &id in &self.room_list {
            let r = self.node(id);
            max_x = max_x.max(r.origin[0] + r.size[0]);
            min_x = min_x.min(r.origin[0]);
            max_y = max_y.max(r.origin[1] + r.size[1]);
            min_y = min_y.min(r.origin[1]);
        }
        if self.size[0] < max_x - min_x || self.size[1] < max_y - min_y {
            return Err(unsupported(format!(
                "maze level {:#x} extent ({}, {}) exceeds level size {:?}",
                self.level_id,
                max_x - min_x,
                max_y - min_y,
                self.size
            )));
        }
        let dx = self.origin[0] - min_x;
        let dy = self.origin[1] - min_y;
        for &id in &self.room_list.clone() {
            let r = self.node_mut(id);
            r.origin[0] += dx;
            r.origin[1] += dy;
        }
        Ok(())
    }

    /// Shuffle preset substitutions for eligible levels, excluding the Den of Evil.
    fn for_all_but_den_of_evil(&mut self) {
        let first_off = match self.level_type {
            3 => 0x34,
            4 => 0x6c,
            7 => 0xa7,
            8 => 0xcd,
            10 => 0x101,
            0xd => 0x12d,
            0x11 => 0x19d,
            0x16 => 0x2f1,
            0x18 => 0x298,
            0x19 => 0x2c0,
            _ => return,
        };
        if self.level_id == 8 {
            return;
        }
        let mut table: [i32; 15] = std::array::from_fn(|i| i as i32);
        let mut pos = (self.seed.draw() % 15) as usize;
        let mut target_count = (self.room_list.len() as i32 / 5 + 1).max(2);
        let mut max_tries = (self.room_list.len() as i32) * 2;
        for _ in 0..15 {
            let a = (self.seed.draw() % 15) as usize;
            let b = (self.seed.draw() % 15) as usize;
            table.swap(a, b);
        }
        while target_count > 0 && max_tries > 0 {
            max_tries -= 1;
            let src = table[pos] + first_off;
            let dst = src + 15;
            for &id in &self.room_list.clone() {
                let r = self.node_mut(id);
                if r.preset_flags & 2 == 0 && r.preset_def == src {
                    r.preset_flags |= 2;
                    target_count -= 1;
                    r.preset_def = dst;
                    r.picked_file = -1;
                    break;
                }
            }
            pos = (pos + 1) % 15;
        }
    }

    /// Honor an explicit slot, cycle eligible presets and otherwise keep the initial draw.
    fn select_random_preset_file(&mut self, picked_file: i32, def_id: i32, files_count: i32, initial: usize) -> usize {
        if picked_file != -1 {
            return picked_file as usize;
        }
        let base = match self.level_type {
            3 => 0x34,
            4 => 0x6c,
            7 => 0xa7,
            8 => 0xcd,
            10 => 0x101,
            13 => 0x12d,
            17 => 0x19d,
            18 => 0x1e1,
            22 => 0x2f1,
            24 => 0x298,
            25 => 0x2c0,
            28 => 0x344,
            33 => 0x3ea,
            34 => 0x422,
            35 => 0x41c,
            _ => return initial,
        };
        if def_id <= base || def_id >= base + 0x10 {
            return initial;
        }
        if let Some(node) = self.link_nodes.iter_mut().find(|n| n.def == def_id) {
            node.current = (node.current + 1) % node.files_count;
            return node.current as usize;
        }
        let drawn = self.seed.draw_below(files_count);
        let next = (drawn + 1) % (files_count as u32);
        self.link_nodes.insert(0, LinkNode {
            def: def_id,
            files_count: files_count as u32,
            current: next,
        });
        next as usize
    }

    fn preset_info(&self, def_id: i32) -> io::Result<(&'a [u8; LEVEL_PRESET_RECORD_SIZE], PresetRowInfo)> {
        let raw = self
            .preset_rows
            .get(def_id as usize)
            .ok_or_else(|| unsupported(format!("lvlprest.bin missing def {def_id}")))?;
        let val = |offset| i32::from_le_bytes(word(raw, offset));
        let info = PresetRowInfo {
            def: val(PRESET_DEF_OFFSET),
            populate: val(PRESET_POPULATE_OFFSET) != 0,
            logicals: val(PRESET_LOGICALS_OFFSET) != 0,
            outdoors: val(PRESET_OUTDOORS_OFFSET) != 0,
            size: [val(PRESET_SIZE_X_OFFSET), val(PRESET_SIZE_Y_OFFSET)],
            scan: val(PRESET_SCAN_OFFSET) != 0,
            pops: val(PRESET_POPS_OFFSET),
            files_count: val(PRESET_FILES_OFFSET),
            dt1_mask: val(PRESET_MASK_OFFSET) as u32,
        };
        Ok((raw, info))
    }

    fn load_ds1(&mut self, raw: &[u8; LEVEL_PRESET_RECORD_SIZE], def_id: i32, slot: usize) -> io::Result<Rc<Ds1File>> {
        let start = PRESET_FILE_OFFSET + slot * FILE_SLOT_SIZE;
        let declaration = MemberDeclaration::from_slot(
            &raw[start..start + FILE_SLOT_SIZE],
            DeclarationSource::TableSlot {
                table: LEVEL_PRESETS_MEMBER,
                archive: self.preset_archive.to_owned(),
                ordinal: def_id,
                slot,
            },
            true,
        )?;
        let key = declaration.name.to_ascii_lowercase();
        if let Some(cached) = self.ds1_cache.get(&key) {
            return Ok(cached.clone());
        }
        let (member, bytes) = declaration.read_bytes(self.archives)?;
        let parsed = Rc::new(parse_ds1(self.archives, &member.name, &bytes, false, &self.monsters)?);
        self.ds1_cache.insert(key, parsed.clone());
        Ok(parsed)
    }

    /// Select a map file and subdivide one template room into final rooms.
    fn init_all_rooms_ex(&mut self, tmpl: usize) -> io::Result<()> {
        let (def_id, picked_file, rx, ry, rw, rh, orths) = {
            let t = self.node(tmpl);
            (t.preset_def, t.picked_file, t.origin[0], t.origin[1], t.size[0], t.size[1], t.orths.clone())
        };
        let (raw, info) = self.preset_info(def_id)?;
        let initial_sel = self.seed.draw_below(info.files_count) as usize;
        let file_slot = self.select_random_preset_file(picked_file, info.def, info.files_count, initial_sel);
        let single_room = rw < 13 && rh < 13;
        let last_built = self.build_area(raw, &info, file_slot, rx, ry, rw, rh, single_room)?;

        if let Some(built) = last_built {
            for (kind, target, dir) in orths {
                if kind == 1 && self.nodes.get(target).and_then(Option::as_ref).is_some() {
                    self.alloc_nodes_both(built, target, dir);
                }
            }
        }
        self.free_room_ex(tmpl);
        Ok(())
    }

    /// Split a preset into room chunks and record scan results and unit draws.
    fn build_area(
        &mut self,
        raw: &[u8; LEVEL_PRESET_RECORD_SIZE],
        info: &PresetRowInfo,
        file_slot: usize,
        rx: i32,
        ry: i32,
        rw: i32,
        rh: i32,
        single_room: bool,
    ) -> io::Result<Option<usize>> {
        let def_id = info.def;
        let [map_w, map_h] = if info.size[0] != 0 && info.size[1] != 0 {
            info.size
        } else {
            [rw, rh]
        };

        let mut base_flags = if info.outdoors { 0x80000 } else { 0 };
        for i in 0..8 {
            if self.vis[i] != 0 && self.warp[i] == -1 {
                base_flags |= 0x10 << i;
            }
        }
        let gw = (map_w / 8 + 1) as usize;
        let gh = (map_h / 8 + 1) as usize;
        let mut grid = vec![base_flags; gw * gh];
        let scanned = info.scan || info.pops != 0;
        let mut conditional_draws = Vec::new();
        if scanned {
            let ds1 = self.load_ds1(raw, def_id, file_slot)?;
            if ds1.width as i32 != map_w || ds1.height as i32 != map_h {
                return Err(invalid_data(format!(
                    "maze preset {def_id} slot {file_slot}: DS1 ({}, {}) != ({map_w}, {map_h})",
                    ds1.width, ds1.height
                )));
            }
            for rule in ds1.draws.iter().flatten() {
                let _ = rule;
                conditional_draws.push(self.seed.draw());
            }
            let stride = ds1.width + 1;
            for (wall, orient) in ds1.walls.iter().zip(&ds1.orientations) {
                for y in 0..ds1.height {
                    for x in 0..ds1.width {
                        let o = orient[y * stride + x];
                        if o == 10 || o == 11 {
                            let raw_cell = wall[y * stride + x];
                            let sub = (raw_cell >> 8) & 0xff;
                            let main = (raw_cell >> 20) & 0x3f;
                            if info.scan && main <= 7 && (sub == 0 || sub == 4 || raw_cell & 0x8000_0000 != 0) {
                                let (cx, cy) = if single_room { (0, 0) } else { (x / 8, y / 8) };
                                grid[cy * gw + cx] |= 1u32 << (main + 4);
                            }
                            if info.scan && (0x1e..=0x21).contains(&main) {
                                let spawn_type = match main {
                                    0x1e => sub as i32,
                                    0x1f => sub as i32 + 5,
                                    0x20 => 10,
                                    _ => 11,
                                };
                                self.spawn_points.push([rx + x as i32, ry + y as i32, spawn_type]);
                            }
                        }
                    }
                }
            }
            if info.scan {
                for unit in &ds1.units {
                    if unit.kind == 2
                        && unit.class_id >= 0
                        && unit.class_id < OBJECT_SCAN_CLASS_LIMIT
                        && (self.object_subclasses.get(unit.class_id as usize).copied().unwrap_or(0) & 0x40) != 0
                    {
                        let (cx, cy) = if single_room {
                            (0, 0)
                        } else {
                            (((unit.position[0] / 5) / 8) as usize, ((unit.position[1] / 5) / 8) as usize)
                        };
                        grid[cy * gw + cx] |= 0x30000;
                    }
                }
            }
        }

        let map_id = self.next_map_id;
        self.next_map_id += 1;
        let mut last_built = None;
        if single_room {
            let r_id = self.alloc_room_ex();
            let mut flags = grid[0];
            if !info.populate {
                flags |= 0x800000;
            }
            {
                let r = self.node_mut(r_id);
                r.flags |= flags;
                r.dt1_mask = info.dt1_mask;
                r.origin = [rx, ry];
                r.size = [map_w, map_h];
                r.preset_def = info.def;
                r.preset_flags = 1;
                r.built = true;
                r.file_slot = file_slot;
                r.map_id = map_id;
                r.map_origin = [rx, ry];
                r.chunk = [0, 0];
                r.scanned = scanned;
                r.logicals = info.logicals;
                r.conditional_draws = conditional_draws;
            }
            self.add_room_ex(r_id);
            last_built = Some(r_id);
        } else {
            let x_end = rx + map_w;
            let y_end = ry + map_h;
            let mut y = ry;
            let mut row_i = 0usize;
            while y < y_end {
                let mut x = rx;
                let mut col_i = 0usize;
                while x < x_end {
                    let cw = (x_end - x).min(8);
                    let ch = (y_end - y).min(8);
                    if cw > 0 && ch > 0 {
                        let r_id = self.alloc_room_ex();
                        let mut flags = grid[row_i * gw + col_i];
                        if !info.populate {
                            flags |= 0x800000;
                        }
                        {
                            let r = self.node_mut(r_id);
                            r.flags |= flags;
                            r.dt1_mask = info.dt1_mask;
                            r.origin = [x, y];
                            r.size = [cw, ch];
                            r.preset_def = info.def;
                            r.preset_flags = 0;
                            r.built = true;
                            r.file_slot = file_slot;
                            r.map_id = map_id;
                            r.map_origin = [rx, ry];
                            r.chunk = [col_i, row_i];
                            r.scanned = scanned;
                            r.logicals = info.logicals;
                            r.conditional_draws = conditional_draws.clone();
                        }
                        self.add_room_ex(r_id);
                        last_built = Some(r_id);
                    }
                    col_i += 1;
                    x += 8;
                }
                row_i += 1;
                y += 8;
            }
        }
        Ok(last_built)
    }

    /// Generation restarts the level stream. Keep the file picked at allocation or
    /// overridden by placement, but repeat the map's file draw before scanning units.
    fn run_preset(mut self, def_id: i32, picked_file: i32) -> io::Result<MazeLevel> {
        let (raw, info) = self.preset_info(def_id)?;
        self.seed = Seed::from_initial(self.drlg_start_seed.wrapping_add(self.level_id as u32));
        let initial_sel = self.seed.draw_below(info.files_count) as usize;
        let file_slot = if picked_file != -1 { picked_file as usize } else { initial_sel };
        let [ox, oy] = self.origin;
        let [sw, sh] = self.size;
        self.build_area(raw, &info, file_slot, ox, oy, sw, sh, false)?;
        Ok(self.finish_level())
    }

    fn finish_level(self) -> MazeLevel {
        // Record the centers of rooms with warp markers or linked warp slots in world subtiles.
        let mut warp_coords = Vec::new();
        for &id in &self.room_list {
            let r = self.node(id);
            let mut found = r.flags & 0x30000 != 0;
            if (r.flags & 0xff0) != 0 && !found {
                for slot in 0..8 {
                    if (r.flags & (0x10 << slot)) != 0 && self.warp[slot] != -1 {
                        found = true;
                        break;
                    }
                }
            }
            if found {
                warp_coords.push([(r.size[0] / 2 + r.origin[0]) * 5, (r.size[1] / 2 + r.origin[1]) * 5]);
            }
        }

        let rooms = self
            .room_list
            .iter()
            .map(|&id| {
                let r = self.node(id);
                MazeRoom {
                    origin: r.origin,
                    size: r.size,
                    preset_def: r.preset_def,
                    file_slot: r.file_slot,
                    map_id: r.map_id,
                    map_origin: r.map_origin,
                    chunk: r.chunk,
                    flags: r.flags,
                    dt1_mask: r.dt1_mask,
                    initial_seed: r.initial_seed,
                    post_alloc_seed: r.post_alloc_seed.clone(),
                    scanned: r.scanned,
                    logicals: r.logicals,
                    conditional_draws: r.conditional_draws.clone(),
                }
            })
            .collect();

        MazeLevel {
            level_id: self.level_id,
            level_type: self.level_type,
            drlg_start_seed: self.drlg_start_seed,
            origin: self.origin,
            size: self.size,
            vis: self.vis,
            warp: self.warp,
            level_seed: self.seed,
            rooms,
            warp_coords,
            spawn_points: self.spawn_points,
        }
    }

    fn run(mut self) -> io::Result<MazeLevel> {
        let root = self.alloc_room_ex();
        let rw = self.maze_txt.size_x;
        let rh = self.maze_txt.size_y;
        {
            let origin = [(self.size[0] - rw) / 2 + self.origin[0], (self.size[1] - rh) / 2 + self.origin[1]];
            let r = self.node_mut(root);
            r.size = [rw, rh];
            r.origin = origin;
        }
        self.add_room_ex(root);

        match self.level_type {
            3 => {
                self.actual_level_generation()?;
                self.caves()?;
            }
            4 => {
                self.actual_level_generation()?;
                self.crypt()?;
            }
            7 => {
                self.build_room_grid(2)?;
                self.actual_level_generation()?;
            }
            0x1c => {
                self.actual_level_generation()?;
            }
            8 => {
                self.build_room_grid(2)?;
                self.actual_level_generation()?;
                self.roll_rooms_jail()?;
            }
            10 => {
                self.expand_catacombs(self.level_id == 0x22)?;
                self.actual_level_generation()?;
                self.replace_catacombs()?;
            }
            0xd => {
                self.build_room_grid(2)?;
                self.actual_level_generation()?;
                self.generate_sewer()?;
            }
            0xe | 0xf | 0x17 => {
                self.build_room_grid(2)?;
            }
            0x11 => {
                if self.level_id == 0x3d {
                    let r = self.node_mut(root);
                    r.preset_flags |= 2;
                    r.preset_def = 0x1e0;
                    r.picked_file = -1;
                } else {
                    self.generate_worldstone_and_tombs()?;
                    self.actual_level_generation()?;
                    self.replace_areas_tombs()?;
                }
            }
            0x12 => {
                self.build_room_grid(2)?;
                self.actual_level_generation()?;
                self.lair()?;
            }
            0x13 => {
                self.roll_arcane_type_path()?;
                self.pick_summoner_location()?;
            }
            0x16 => {
                self.build_room_grid(2)?;
                self.actual_level_generation()?;
                self.replace_durance()?;
            }
            0x18 => {
                self.build_room_grid(2)?;
                self.actual_level_generation()?;
                self.dungeon_roll()?;
            }
            0x19 => {
                if self.level_id != 0x5c {
                    self.build_room_grid(2)?;
                    self.actual_level_generation()?;
                    self.replace_sewer_rooms_act3()?;
                } else {
                    self.build_room_grid(5)?;
                    self.patch_unflagged_preset(0x2c5, 0x2df)?;
                    self.patch_unflagged_preset(0x2c6, 0x2e0)?;
                    self.patch_unflagged_preset(0x2c9, 0x2e1)?;
                    self.patch_unflagged_preset(0x2ca, 0x2e2)?;
                    self.actual_level_generation()?;
                    self.replace_sewer_rooms_act3()?;
                }
            }
            0x20 => {
                self.build_room_grid(2)?;
                self.replace_rooms_act5_temples()?;
            }
            0x21 => match self.level_id {
                0x72 => {
                    let variant = self.seed.draw_below(2);
                    let r = self.node_mut(root);
                    r.preset_flags |= 2;
                    r.preset_def = if variant != 0 { 0x40e } else { 0x40f };
                    r.picked_file = -1;
                }
                0x74 => {
                    let r = self.node_mut(root);
                    r.preset_flags |= 2;
                    r.preset_def = 0x410;
                    r.picked_file = -1;
                }
                0x77 => {
                    let r = self.node_mut(root);
                    r.preset_flags |= 2;
                    r.preset_def = 0x411;
                    r.picked_file = -1;
                }
                _ => {
                    self.build_room_grid(2)?;
                    self.actual_level_generation()?;
                    self.replace_ice_caves()?;
                }
            },
            0x22 => {
                self.generate_worldstone_and_tombs()?;
                self.actual_level_generation()?;
                self.put_red_next_level_areas()?;
            }
            0x23 => {
                self.place_act5_lava_presets()?;
            }
            other => return Err(unsupported(format!("unknown maze level type {other:#x}"))),
        }

        if self.level_id == 0x1c {
            self.generate_barracks_layout()?;
        } else if self.level_id == 0x6b {
            return Err(unsupported(format!(
                "level {:#x} requires adjacent preset level alignment (River of Flames)",
                self.level_id
            )));
        } else {
            self.adjust_room_coordinates()?;
        }
        self.for_all_but_den_of_evil();

        let templates = self.room_list.clone();
        for tmpl in templates {
            self.init_all_rooms_ex(tmpl)?;
        }

        Ok(self.finish_level())
    }
}

/// Choose distinct Act II staff and boss tombs in `0x42..=0x48` from the map seed.
pub fn act2_tomb_levels(map_seed: u32) -> (i32, i32) {
    let mut act_seed = Seed::from_initial(map_seed);
    let _drlg_start_seed = act_seed.draw();
    loop {
        let s1 = (act_seed.draw() % 7) as i32;
        let s2 = (act_seed.draw() % 7) as i32;
        if s1 != s2 {
            return (s1 + 0x42, s2 + 0x42);
        }
    }
}

/// Generate a type-1 maze from the initial map seed and difficulty (`0..=2`).
pub(crate) fn generate_maze_level(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: usize,
    level_id: i32,
) -> io::Result<MazeLevel> {
    if difficulty >= 3 {
        return Err(unsupported(format!("invalid difficulty {difficulty}")));
    }
    // Draw the act start seed and resolve the two special Act II tombs.
    let mut act_seed = Seed::from_initial(map_seed);
    let drlg_start_seed = act_seed.draw();
    let (staff_tomb, boss_tomb) = if (0x28..0x4b).contains(&level_id) {
        act2_tomb_levels(map_seed)
    } else {
        (0, 0)
    };

    let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let def_rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
    let row = def_rows
        .get(level_id as usize)
        .ok_or_else(|| unsupported(format!("leveldefs.bin has no row {level_id:#x}")))?;
    let field = |r: &[u8; LEVEL_DEF_RECORD_SIZE], offset: usize| i32::from_le_bytes(word(r, offset));
    let drlg_type = field(row, DEF_DRLG_TYPE_OFFSET);
    if drlg_type != 1 {
        return Err(unsupported(format!("level {level_id:#x} has DrlgType {drlg_type}, expected 1")));
    }
    let level_type = field(row, DEF_LEVEL_TYPE_OFFSET);
    let size = [
        field(row, DEF_SIZE_X_OFFSET + 4 * difficulty),
        field(row, DEF_SIZE_Y_OFFSET + 4 * difficulty),
    ];
    let origin = level_origin(def_rows, level_id)?;
    let vis: [i32; 8] = std::array::from_fn(|i| field(row, DEF_VIS_OFFSET + 4 * i));
    let warp: [i32; 8] = std::array::from_fn(|i| field(row, DEF_WARP_OFFSET + 4 * i));

    let maze_txt = LvlMazeRow::find(archives, level_id)?;
    let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    let preset_rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?;
    let outer_cloister = if level_id == 0x1c {
        let oc_row = def_rows
            .get(0x1b)
            .ok_or_else(|| unsupported("leveldefs.bin missing Outer Cloister 0x1b"))?;
        let oc_origin = level_origin(def_rows, 0x1b)?;
        let oc_size = [
            field(oc_row, DEF_SIZE_X_OFFSET + 4 * difficulty),
            field(oc_row, DEF_SIZE_Y_OFFSET + 4 * difficulty),
        ];
        let oc_picked = outer_cloister_picked_file(def_rows, preset_rows, difficulty, map_seed)?;
        Some((oc_origin, oc_size, oc_picked))
    } else {
        None
    };
    let objects_table = read_table(archives, OBJECTS_MEMBER)?;
    let object_subclasses: Vec<u8> = compiled_rows::<OBJECTS_RECORD_SIZE>(&objects_table.bytes, OBJECTS_MEMBER)?
        .iter()
        .map(|row| row[OBJECT_SUBCLASS_OFFSET])
        .collect();
    let monsters = MonsterTables::read(archives)?;

    let mut ds1_cache = HashMap::new();
    let builder = MazeBuilder {
        archives,
        preset_rows,
        preset_archive: &presets.archive,
        object_subclasses: &object_subclasses,
        monsters: &monsters,
        ds1_cache: &mut ds1_cache,
        level_id,
        level_type,
        difficulty,
        drlg_start_seed,
        outer_cloister,
        staff_tomb,
        boss_tomb,
        origin,
        size,
        vis,
        warp,
        maze_txt,
        seed: Seed::from_initial(drlg_start_seed.wrapping_add(level_id as u32)),
        nodes: Vec::new(),
        room_list: Vec::new(),
        link_nodes: Vec::new(),
        next_map_id: 0,
        spawn_points: Vec::new(),
    };
    builder.run()
}

/// Resolve the level origin recursively through `LevelDefs.Depend`.
fn level_origin(def_rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], level_id: i32) -> io::Result<[i32; 2]> {
    let field = |r: &[u8; LEVEL_DEF_RECORD_SIZE], offset: usize| i32::from_le_bytes(word(r, offset));
    let mut x = 0i32;
    let mut y = 0i32;
    let mut cur = level_id;
    for _ in 0..16 {
        let row = def_rows
            .get(cur as usize)
            .ok_or_else(|| unsupported(format!("leveldefs.bin missing row {cur:#x}")))?;
        x += field(row, DEF_OFFSET_X);
        y += field(row, DEF_OFFSET_Y);
        let dep = field(row, DEF_DEPEND_OFFSET);
        if dep == 0 {
            return Ok([x, y]);
        }
        cur = dep;
    }
    Err(unsupported(format!("leveldefs.bin Depend cycle at level {level_id:#x}")))
}

/// The first matching LevelId supplies the allocation draw. Its Def can point
/// to a different row, whose file count is used later when allocating the map.
fn pick_level_preset(
    rows: &[[u8; LEVEL_PRESET_RECORD_SIZE]],
    level_id: i32,
    seed: &mut Seed,
) -> io::Result<(i32, i32)> {
    let (ordinal, row) = rows
        .iter()
        .enumerate()
        .find(|(_, raw)| i32::from_le_bytes(word(*raw, PRESET_LEVEL_ID_OFFSET)) == level_id)
        .ok_or_else(|| unsupported(format!("lvlprest.bin has no row for LevelId {level_id:#x}")))?;
    let def = i32::from_le_bytes(word(row, PRESET_DEF_OFFSET));
    let files = super::seeded_file_count(row, ordinal)?;
    let picked = if files == 0 { -1 } else { seed.draw_below(files) as i32 };
    Ok((def, picked))
}

/// Choose the Outer Cloister (`0x1b`) file variant (0, 1 or 2).
fn outer_cloister_picked_file(
    def_rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    preset_rows: &[[u8; LEVEL_PRESET_RECORD_SIZE]],
    difficulty: usize,
    map_seed: u32,
) -> io::Result<i32> {
    let mut drlg_seed = Seed::from_initial(map_seed);
    let start_seed = drlg_seed.draw();
    let mut lvl_seed = Seed::from_initial(start_seed.wrapping_add(0x1b));
    let (_, mut picked) = pick_level_preset(preset_rows, 0x1b, &mut lvl_seed)?;

    let bm_dir = second_list_black_marsh_dir(def_rows, difficulty, map_seed)?;
    if bm_dir == 1 {
        let v = drlg_seed.draw();
        picked = if v & 1 != 0 { 1 } else { 2 };
    } else if bm_dir == 3 {
        let v = drlg_seed.draw();
        picked = (!v & 1) as i32;
    }
    Ok(picked)
}

/// Resolve the direction from Tamoe Highland (`0x07`) to Black Marsh (`0x06`)
/// in the second Act I placement list.
fn second_list_black_marsh_dir(
    def_rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    difficulty: usize,
    map_seed: u32,
) -> io::Result<i32> {
    const LEVELS: [usize; 5] = [39, 26, 7, 6, 5];
    const PREV: [Option<usize>; 5] = [None, None, Some(1), Some(2), Some(3)];
    let field = |id: usize, offset: usize| -> io::Result<i32> {
        let row = def_rows.get(id).ok_or_else(|| unsupported(format!("leveldefs.bin missing row {id}")))?;
        Ok(i32::from_le_bytes(word(row, offset)))
    };
    let mut sizes = [[0i32; 2]; 5];
    for (slot, &id) in LEVELS.iter().enumerate() {
        sizes[slot] = [field(id, DEF_SIZE_X_OFFSET + 4 * difficulty)?, field(id, DEF_SIZE_Y_OFFSET + 4 * difficulty)?];
    }
    let mut origins = [[0i32; 2]; 5];
    let overlaps = |ap: [i32; 2], asz: [i32; 2], bp: [i32; 2], bsz: [i32; 2]| {
        let dx = if ap[0] < bp[0] { bp[0] - asz[0] - ap[0] } else { ap[0] - bsz[0] - bp[0] };
        let dy = if ap[1] < bp[1] { bp[1] - asz[1] - ap[1] } else { ap[1] - bsz[1] - bp[1] };
        dx < 0 && dy < 0
    };
    let valid = |origins: &[[i32; 2]; 5], node: usize| -> bool {
        if !(0..node).all(|j| Some(j) == PREV[node] || !overlaps(origins[node], sizes[node], origins[j], sizes[j])) {
            return false;
        }
        if node == 0 {
            return true;
        }
        !overlaps([origins[0][0], origins[0][1] - 200], [sizes[0][0], sizes[0][1] + 200], origins[node], sizes[node])
    };
    let mut seed = Seed::from_initial(map_seed);
    seed.draw();
    let mut initial = [-1i32; 5];
    let mut current = [-1i32; 6];
    let mut node = 0usize;
    for _ in 0..100_000 {
        if node == LEVELS.len() {
            return Ok(current[3]);
        }
        let Some(prev) = PREV[node] else {
            let id = LEVELS[node];
            origins[node] = [field(id, DEF_OFFSET_X)?, field(id, DEF_OFFSET_Y)?];
            if !valid(&origins, node) {
                return Err(unsupported("ACT1_D2DrlgLevelData2 fixed node overlap"));
            }
            node += 1;
            continue;
        };
        let dir = if node == 2 {
            initial[node] = 0;
            0
        } else if initial[node] == -1 {
            initial[node] = (seed.draw() & 3) as i32;
            initial[node]
        } else {
            let next = (current[node] + 1) % 4;
            if next == initial[node] {
                initial[node] = -1;
                current[node] = -1;
                node -= 1;
                continue;
            }
            next
        };
        current[node] = dir;
        let ([px, py], [pw, ph]) = (origins[prev], sizes[prev]);
        let [w, h] = sizes[node];
        origins[node] = if node == 2 {
            [px, py + ph]
        } else {
            match dir {
                0 => [px - 0x10, py + ph],
                1 => [px - w, py - 0x10],
                2 => [px + pw - w + 0x10, py - h],
                _ => [px + pw, py + ph - h + 0x10],
            }
        };
        if valid(&origins, node) {
            node += 1;
        } else if node == 2 {
            return Err(unsupported("Tamoe Highland placement failed"));
        }
    }
    Err(unsupported("ACT1_D2DrlgLevelData2 did not settle"))
}

/// Build a type-2 preset level with rooms and warp coordinates ready for
/// [`tile_stage::maze_tile_stage`].
pub(crate) fn generate_preset_level(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: usize,
    level_id: i32,
) -> io::Result<MazeLevel> {
    if difficulty >= 3 {
        return Err(unsupported(format!("invalid difficulty {difficulty}")));
    }
    let mut act_seed = Seed::from_initial(map_seed);
    let drlg_start_seed = act_seed.draw();
    let (staff_tomb, boss_tomb) = if (0x28..0x4b).contains(&level_id) {
        act2_tomb_levels(map_seed)
    } else {
        (0, 0)
    };

    let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let def_rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
    let row = def_rows
        .get(level_id as usize)
        .ok_or_else(|| unsupported(format!("leveldefs.bin has no row {level_id:#x}")))?;
    let field = |r: &[u8; LEVEL_DEF_RECORD_SIZE], offset: usize| i32::from_le_bytes(word(r, offset));
    let drlg_type = field(row, DEF_DRLG_TYPE_OFFSET);
    if drlg_type != 2 {
        return Err(unsupported(format!("level {level_id:#x} has DrlgType {drlg_type}, expected 2")));
    }
    let level_type = field(row, DEF_LEVEL_TYPE_OFFSET);
    let size = [
        field(row, DEF_SIZE_X_OFFSET + 4 * difficulty),
        field(row, DEF_SIZE_Y_OFFSET + 4 * difficulty),
    ];
    let origin = level_origin(def_rows, level_id)?;
    let mut vis: [i32; 8] = std::array::from_fn(|i| field(row, DEF_VIS_OFFSET + 4 * i));
    let warp: [i32; 8] = std::array::from_fn(|i| field(row, DEF_WARP_OFFSET + 4 * i));
    if level_id == 0x1a {
        // Tamoe Highland (node 2) follows Monastery Gate (node 1) in the second
        // placement list, so the two levels share a reciprocal open border.
        if let Some(slot) = (0..8).find(|&i| vis[i] == 0 && warp[i] == -1) {
            vis[slot] = 7;
        }
    }

    let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    let preset_rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?;
    let mut level_seed = Seed::from_initial(drlg_start_seed.wrapping_add(level_id as u32));
    let (def_id, mut picked_file) = pick_level_preset(preset_rows, level_id, &mut level_seed)?;
    if level_id == 0x1b {
        picked_file = outer_cloister_picked_file(def_rows, preset_rows, difficulty, map_seed)?;
    }

    let objects_table = read_table(archives, OBJECTS_MEMBER)?;
    let object_subclasses: Vec<u8> = compiled_rows::<OBJECTS_RECORD_SIZE>(&objects_table.bytes, OBJECTS_MEMBER)?
        .iter()
        .map(|row| row[OBJECT_SUBCLASS_OFFSET])
        .collect();
    let monsters = MonsterTables::read(archives)?;

    let mut ds1_cache = HashMap::new();
    let builder = MazeBuilder {
        archives,
        preset_rows,
        preset_archive: &presets.archive,
        object_subclasses: &object_subclasses,
        monsters: &monsters,
        ds1_cache: &mut ds1_cache,
        level_id,
        level_type,
        difficulty,
        drlg_start_seed,
        outer_cloister: None,
        staff_tomb,
        boss_tomb,
        origin,
        size,
        vis,
        warp,
        maze_txt: LvlMazeRow { level: level_id, rooms: [0; 3], size_x: size[0], size_y: size[1], merge: 0 },
        seed: level_seed,
        nodes: Vec::new(),
        room_list: Vec::new(),
        link_nodes: Vec::new(),
        next_map_id: 0,
        spawn_points: Vec::new(),
    };
    builder.run_preset(def_id, picked_file)
}

/// Dispatches `DrlgType == 1` ([`generate_maze_level`]) and `DrlgType == 2` ([`generate_preset_level`]).
pub(crate) fn generate_indoor_level(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: usize,
    level_id: i32,
) -> io::Result<MazeLevel> {
    let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let def_rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
    let row = def_rows
        .get(level_id as usize)
        .ok_or_else(|| unsupported(format!("leveldefs.bin has no row {level_id:#x}")))?;
    match i32::from_le_bytes(word(row, DEF_DRLG_TYPE_OFFSET)) {
        1 => generate_maze_level(archives, map_seed, difficulty, level_id),
        2 => generate_preset_level(archives, map_seed, difficulty, level_id),
        other => Err(unsupported(format!("level {level_id:#x} has DrlgType {other}, expected 1 or 2"))),
    }
}

/// Cached variant of [`generate_indoor_level`] reusing the immutable `.bin` tables and parsed DS1
/// cache inside [`tile_stage::MazeStageCache`] across all indoor levels of an act.
pub fn generate_indoor_level_cached(
    archives: &mut DataSource,
    cache: &mut tile_stage::MazeStageCache,
    map_seed: u32,
    difficulty: usize,
    level_id: i32,
) -> io::Result<MazeLevel> {
    if difficulty >= 3 {
        return Err(unsupported(format!("invalid difficulty {difficulty}")));
    }
    let mut act_seed = Seed::from_initial(map_seed);
    let drlg_start_seed = act_seed.draw();
    let (staff_tomb, boss_tomb) = if (0x28..0x4b).contains(&level_id) {
        act2_tomb_levels(map_seed)
    } else {
        (0, 0)
    };
    let field = |r: &[u8; LEVEL_DEF_RECORD_SIZE], offset: usize| i32::from_le_bytes(word(r, offset));
    let row = *cache
        .def_rows
        .get(level_id as usize)
        .ok_or_else(|| unsupported(format!("leveldefs.bin has no row {level_id:#x}")))?;
    let drlg_type = field(&row, DEF_DRLG_TYPE_OFFSET);
    let level_type = field(&row, DEF_LEVEL_TYPE_OFFSET);
    let size = [
        field(&row, DEF_SIZE_X_OFFSET + 4 * difficulty),
        field(&row, DEF_SIZE_Y_OFFSET + 4 * difficulty),
    ];
    let origin = level_origin(&cache.def_rows, level_id)?;
    let mut vis: [i32; 8] = std::array::from_fn(|i| field(&row, DEF_VIS_OFFSET + 4 * i));
    let warp: [i32; 8] = std::array::from_fn(|i| field(&row, DEF_WARP_OFFSET + 4 * i));

    match drlg_type {
        1 => {
            let maze_txt = *cache
                .maze_rows
                .get(&level_id)
                .ok_or_else(|| unsupported(format!("lvlmaze.bin has no row for level {level_id:#x}")))?;
            let outer_cloister = if level_id == 0x1c {
                let oc_row = cache
                    .def_rows
                    .get(0x1b)
                    .ok_or_else(|| unsupported("leveldefs.bin missing Outer Cloister 0x1b"))?;
                let oc_origin = level_origin(&cache.def_rows, 0x1b)?;
                let oc_size = [
                    field(oc_row, DEF_SIZE_X_OFFSET + 4 * difficulty),
                    field(oc_row, DEF_SIZE_Y_OFFSET + 4 * difficulty),
                ];
                let oc_picked =
                    outer_cloister_picked_file(&cache.def_rows, &cache.preset_rows, difficulty, map_seed)?;
                Some((oc_origin, oc_size, oc_picked))
            } else {
                None
            };
            let builder = MazeBuilder {
                archives,
                preset_rows: &cache.preset_rows,
                preset_archive: &cache.preset_archive,
                object_subclasses: &cache.object_subclasses,
                monsters: &cache.monsters,
                ds1_cache: &mut cache.ds1_cache,
                level_id,
                level_type,
                difficulty,
                drlg_start_seed,
                outer_cloister,
                staff_tomb,
                boss_tomb,
                origin,
                size,
                vis,
                warp,
                maze_txt,
                seed: Seed::from_initial(drlg_start_seed.wrapping_add(level_id as u32)),
                nodes: Vec::new(),
                room_list: Vec::new(),
                link_nodes: Vec::new(),
                next_map_id: 0,
                spawn_points: Vec::new(),
            };
            builder.run()
        }
        2 => {
            if level_id == 0x1a
                && let Some(slot) = (0..8).find(|&i| vis[i] == 0 && warp[i] == -1)
            {
                vis[slot] = 7;
            }
            let mut level_seed = Seed::from_initial(drlg_start_seed.wrapping_add(level_id as u32));
            let (def_id, mut picked_file) = pick_level_preset(&cache.preset_rows, level_id, &mut level_seed)?;
            if level_id == 0x1b {
                picked_file =
                    outer_cloister_picked_file(&cache.def_rows, &cache.preset_rows, difficulty, map_seed)?;
            }
            let builder = MazeBuilder {
                archives,
                preset_rows: &cache.preset_rows,
                preset_archive: &cache.preset_archive,
                object_subclasses: &cache.object_subclasses,
                monsters: &cache.monsters,
                ds1_cache: &mut cache.ds1_cache,
                level_id,
                level_type,
                difficulty,
                drlg_start_seed,
                outer_cloister: None,
                staff_tomb,
                boss_tomb,
                origin,
                size,
                vis,
                warp,
                maze_txt: LvlMazeRow { level: level_id, rooms: [0; 3], size_x: size[0], size_y: size[1], merge: 0 },
                seed: level_seed,
                nodes: Vec::new(),
                room_list: Vec::new(),
                link_nodes: Vec::new(),
                next_map_id: 0,
                spawn_points: Vec::new(),
            };
            builder.run_preset(def_id, picked_file)
        }
        other => Err(unsupported(format!("level {level_id:#x} has DrlgType {other}, expected 1 or 2"))),
    }
}
