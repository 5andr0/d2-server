//! Activate Blood Moor rooms in caller order. Outdoor rooms process oriented walls before floors.
//! Presets process floors, oriented walls and shadows, applying FillBlanks on layer zero and
//! KillEdge at the far DS1 edge.
//!
//! Neighboring rooms can change each other's linked tiles. The owner supplies the seed for
//! replacement tiles, and allocated collision grids must reflect those changes. The single-level
//! path assumes no matching cross-level tiles and a warp node for each Den of Evil link.

use std::{io, sync::Arc};

use super::{
    PrimaryBorder,
    drlg_logic::{CoordEntry, CoordList, LogicalRoom, border_points, build_logical, point_inside, touching},
    room_grids::{MapPath, RoomGrids, RoomSource, SubPresetUnit, TileProjects, TileRecord, decide_units},
    rooms::MoorRooms,
    unsupported,
};
use crate::{
    preset_resources::{
        DataSource,
        act1_town::{LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER, rooms::units::Inclusion},
        compiled_rows,
        outdoor_grid::OutdoorRoomKind,
        read_table, word,
    },
    seed::Seed,
};

const BLOOD_MOOR: usize = 2;
const LEVEL_WARPS_MEMBER: &str = r"data\global\excel\lvlwarp.bin";
const LEVEL_WARP_RECORD_SIZE: usize = 0x30;
const LEVEL_WARP_OFFSET: usize = 0x68;
const SPECIAL: u32 = 0x8000_0000;
const SHADOW: u32 = 0x0800_0000;
const SHADOW_TYPE: i32 = 13;
const DIRECTION_BOTH: i32 = 0x62;
const DIRECTION_LEFT: i32 = 0x6c;
const DIRECTION_RIGHT: i32 = 0x72;
// Tile transitions use a row stride of seven.
const TYPE_MAPPING: [i32; 20] = [
    -1, 0, 1, 2, -1, 3, 4, 5, -2, -2, -1, -1, -1, -2, -1, -1, -1, -1, -1, -1,
];
const TYPE_TRANSITION: [i32; 43] = [
    0, 1, 3, 3, 4, 1, 3, 1, 1, 2, 3, 4, 3, 2, 2, 3, 3, 3, 4, 3, 3, 3, 1, 3, 3, 4, 5, 6, 1, 3, 2, 3,
    4, 3, 6, 2, 1, 2, 3, 4, 1, 2, 7,
];
pub(crate) const WARP_CACHE_OFFSETS: [[i32; 2]; 4] = [[0, 0], [1, 0], [0, 1], [1, 1]];

/// One room tile with its selected library record.
#[derive(Clone)]
pub(crate) struct MoorTile {
    pub(crate) position: [i32; 2],
    pub(crate) tile_type: i32,
    pub(crate) flags: u32,
    record: TileRecord,
    next: Option<TileRef>,
}

impl MoorTile {
    fn new(position: [i32; 2], tile_type: i32, record: TileRecord) -> Self {
        Self {
            position,
            tile_type,
            flags: 0,
            record,
            next: None,
        }
    }

    /// DT1 record ordinal and lower-case member name.
    pub(crate) fn library_entry(&self) -> (usize, &str) {
        (self.record.index, &self.record.file.name)
    }

    /// The DT1 (orientation, main, sub).
    pub(crate) fn key(&self) -> [i32; 3] {
        let record = self.record.get();
        [record.orientation, record.main, record.sub]
    }

    /// Tile-wide collision mask for doors, walls and objects.
    pub(crate) fn whole_tile_mask(&self) -> u16 {
        let mut mask = 0;
        if self.flags & 2 != 0 {
            mask = 0x10;
        }
        if self.flags & 0x40 != 0 {
            mask |= 1;
        }
        if self.flags & 0x80 != 0 {
            mask |= 4;
        }
        mask
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TileList {
    Floors,
    Walls,
    Roofs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TileRef {
    room: usize,
    list: TileList,
    index: usize,
}

/// Floor or non-floor chain with the newest tile first.
#[derive(Clone, Copy)]
struct Link {
    floor: bool,
    head: Option<TileRef>,
}

/// One lvlwarp.bin row.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WarpRow {
    pub id: i32,
    /// Exit walk offsets X and Y at 0x14 and 0x18 in lvlwarp.bin.
    pub exit_walk: [i32; 2],
    pub(crate) offset: [i32; 2],
    pub(crate) lit_version: i32,
    /// The Tiles column supplies the lit wall's orientation byte.
    pub(crate) tiles: i32,
    pub(crate) direction: i32,
}

#[derive(Clone)]
struct WarpNode {
    row: WarpRow,
    wall_head: Option<TileRef>,
}

impl WarpNode {
    fn new(row: WarpRow) -> Self {
        Self { row, wall_head: None }
    }
}

/// The `lvlwarp.bin` rows.
pub(crate) fn load_warp_rows(archives: &mut DataSource) -> io::Result<Vec<WarpRow>> {
    let warp_table = read_table(archives, LEVEL_WARPS_MEMBER)?;
    Ok(compiled_rows::<LEVEL_WARP_RECORD_SIZE>(&warp_table.bytes, LEVEL_WARPS_MEMBER)?
        .iter()
        .map(|row| {
            let field = |index: usize| i32::from_le_bytes(word(row, index * 4));
            WarpRow {
                id: field(0),
                exit_walk: [field(5), field(6)],
                offset: [field(7), field(8)],
                lit_version: field(9),
                tiles: field(10),
                direction: field(11) & 0xff,
            }
        })
        .collect())
}

/// Look up a warp row matching the requested direction.
pub(crate) fn find_warp_row(rows: &[WarpRow], id: i32, direction: i32) -> Option<WarpRow> {
    rows.iter().copied().find(|row| {
        row.id == id && (direction == DIRECTION_BOTH || row.direction == DIRECTION_BOTH || row.direction == direction)
    })
}

/// Active room state produced by the tile stage.
#[derive(Clone)]
pub struct ActiveRoom {
    pub seed: Seed,
    /// Subtile collision cells, `size * 5` wide, row-major.
    pub cells: Vec<u16>,
}

#[derive(Clone)]
enum Grids {
    Outdoor {
        orientation: Vec<u32>,
        wall: Vec<u32>,
        floor: Vec<u32>,
    },
    Preset {
        walls: Vec<Vec<u32>>,
        orientations: Vec<Vec<u32>>,
        floors: Vec<Vec<u32>>,
        shadow: Vec<u32>,
        fill_blanks: bool,
        kill_edge: [bool; 2],
    },
}

#[derive(Clone)]
pub struct MoorRoomTiles {
    /// ID of the level containing the room.
    pub level: i32,
    /// The level ids of the room level's `LevelDefs` Vis slots (-1: no warp).
    pub(crate) level_warps: [i32; 8],
    pub origin: [i32; 2],
    pub size: [i32; 2],
    grids: Grids,
    projects: Arc<TileProjects>,
    /// Room seed restarted before drawing grid cells.
    pub(crate) seed: Seed,
    has_tiles: bool,
    initialized: bool,
    pub(crate) floors: Vec<MoorTile>,
    pub(crate) walls: Vec<MoorTile>,
    pub(crate) roofs: Vec<MoorTile>,
    links: Vec<Link>,
    /// Warp presets, newest first, as (type, class ID, mode, room subtile x, y).
    pub(crate) units: Vec<[i32; 5]>,
    pub active: Option<ActiveRoom>,
    /// Warp flag set when the warp cache tiles are initialized.
    pub(crate) warp_flag: bool,
    warp_nodes: Vec<WarpNode>,
    /// Same-level neighbors, including the room itself.
    pub near: Vec<usize>,
    /// Room flags copied from the plan.
    pub flags: u32,
    /// Outdoor flag 0x80 marks a level border.
    pub(crate) border: bool,
    /// A preset room with logical coordinate regions.
    pub(crate) logicals: bool,
    /// Coordinate regions built with the tiles.
    pub(crate) coords: Option<CoordList>,
    /// Presets visited after `units`, in room subtiles. Outdoor stamps prepend LvlSub units,
    /// reversing copy order. Preset rooms take local DS1 objects and any Flavie spawn.
    pub(crate) preset_units: Vec<[i32; 5]>,
    /// DS1 paths by preset unit, shifted by the map offset into world subtiles.
    pub(crate) preset_map_ai: Vec<Option<MapPath>>,
    /// The undecided DS1 units of a room of an unscanned preset with conditional units; set
    /// until the first room of the preset gets its tile data.
    deferred_units: Option<DeferredPresetUnits>,
    /// Retain the first grid build so released tiles can be rebuilt from the same state.
    rebuild: Option<Box<RoomRebuild>>,
}

/// Grids, substitution shadows and seed after grid draws, before tile selection.
#[derive(Clone)]
struct RoomRebuild {
    seed: Seed,
    grids: Grids,
    roofs: Vec<MoorTile>,
}

/// When Scan and Pops are both clear, the first room to build tiles loads the shared file and
/// decides conditional units with its own seed. Each room keeps the units inside its bounds.
#[derive(Clone)]
pub(crate) struct DeferredPresetUnits {
    /// The preset's DRLG map within its level, shared by its rooms: an outdoor preset's anchor
    /// cell, or a maze map's id.
    map: [usize; 2],
    /// Initial room seed before grid draws.
    alloc_seed: Seed,
    placement: DeferredPlacement,
    /// The file's units head first, their inclusion rules and NPC paths.
    units: Arc<[SubPresetUnit]>,
    rules: Arc<[Option<Inclusion>]>,
    paths: Arc<[Option<MapPath>]>,
}

/// Where a room of a deferred preset finds its units in the file.
#[derive(Clone, Copy)]
enum DeferredPlacement {
    /// An outdoor level's preset room: its DS1 chunk.
    Outdoor { chunk: [usize; 2], def: i32, slot: u8, file_size: [i32; 2] },
    /// A maze room: the map's origin in tiles.
    Maze { map_origin: [i32; 2] },
}

impl DeferredPresetUnits {
    /// Maze room with its map ID, tile origin and initial seed.
    pub(crate) fn maze(
        map_id: usize,
        map_origin: [i32; 2],
        alloc_seed: Seed,
        units: &[SubPresetUnit],
        rules: &[Option<Inclusion>],
        paths: &[Option<MapPath>],
    ) -> Self {
        Self {
            map: [map_id, 0],
            alloc_seed,
            placement: DeferredPlacement::Maze { map_origin },
            units: units.into(),
            rules: rules.into(),
            paths: paths.into(),
        }
    }

    /// The units of `units` inside the room at `origin`/`size` (tiles), room subtiles.
    fn place(&self, level: i32, origin: [i32; 2], size: [i32; 2], units: &[SubPresetUnit], paths: &[Option<MapPath>]) -> (Vec<[i32; 5]>, Vec<Option<MapPath>>) {
        match self.placement {
            DeferredPlacement::Outdoor { chunk, def, slot, file_size } => {
                preset_room_units(level, origin, size, chunk, def, slot, units, paths, file_size)
            }
            DeferredPlacement::Maze { map_origin } => maze_room_units(map_origin, origin, size, units, paths),
        }
    }
}

impl MoorRoomTiles {
    /// Generated presets in room subtiles, before population checks their placement.
    #[cfg(any(test, feature = "test-support"))]
    pub fn preset_units(&self) -> &[[i32; 5]] {
        &self.preset_units
    }

    /// Leaves the room's preset units to the first room of its map to get tile data.
    pub(crate) fn defer_preset_units(&mut self, deferred: DeferredPresetUnits) {
        self.deferred_units = Some(deferred);
    }

    /// Builds a preset room for a maze or preset-only tile stage (before `activate`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_preset(
        level: i32,
        level_warps: [i32; 8],
        origin: [i32; 2],
        size: [i32; 2],
        flags: u32,
        initial_seed: u32,
        projects: Arc<TileProjects>,
        walls: Vec<Vec<u32>>,
        orientations: Vec<Vec<u32>>,
        floors: Vec<Vec<u32>>,
        shadow: Vec<u32>,
        fill_blanks: bool,
        kill_edge: [bool; 2],
        logicals: bool,
        preset_units: Vec<[i32; 5]>,
        preset_map_ai: Vec<Option<MapPath>>,
        warp_nodes: Vec<WarpRow>,
    ) -> Self {
        Self {
            level,
            level_warps,
            origin,
            size,
            grids: Grids::Preset {
                walls,
                orientations,
                floors,
                shadow,
                fill_blanks,
                kill_edge,
            },
            projects,
            seed: Seed::from_initial(initial_seed),
            has_tiles: false,
            initialized: false,
            floors: Vec::new(),
            walls: Vec::new(),
            roofs: Vec::new(),
            links: Vec::new(),
            units: Vec::new(),
            active: None,
            warp_flag: false,
            warp_nodes: warp_nodes.into_iter().map(WarpNode::new).collect(),
            near: Vec::new(),
            flags,
            border: false,
            logicals,
            coords: None,
            preset_units,
            preset_map_ai,
            deferred_units: None,
            rebuild: None,
        }
    }

    fn inside(&self, [x, y]: [i32; 2]) -> bool {
        (self.origin[0]..self.origin[0] + self.size[0]).contains(&x)
            && (self.origin[1]..self.origin[1] + self.size[1]).contains(&y)
    }

    fn inside_padded(&self, [x, y]: [i32; 2]) -> bool {
        (self.origin[0]..=self.origin[0] + self.size[0]).contains(&x)
            && (self.origin[1]..=self.origin[1] + self.size[1]).contains(&y)
    }

    fn contains_subtile(&self, [x, y]: [i32; 2]) -> bool {
        (self.origin[0] * 5..(self.origin[0] + self.size[0]) * 5).contains(&x)
            && (self.origin[1] * 5..(self.origin[1] + self.size[1]) * 5).contains(&y)
    }

    fn list(&self, list: TileList) -> &Vec<MoorTile> {
        match list {
            TileList::Floors => &self.floors,
            TileList::Walls => &self.walls,
            TileList::Roofs => &self.roofs,
        }
    }

    fn list_mut(&mut self, list: TileList) -> &mut Vec<MoorTile> {
        match list {
            TileList::Floors => &mut self.floors,
            TileList::Walls => &mut self.walls,
            TileList::Roofs => &mut self.roofs,
        }
    }

    fn find(&mut self, tile_type: i32, flags: u32) -> io::Result<TileRecord> {
        self.projects.find_record(&mut self.seed, tile_type, flags)
    }
}

/// Blood Moor rooms with their tiles, seeds and collision.
#[derive(Clone)]
pub struct MoorTileStage {
    pub rooms: Vec<MoorRoomTiles>,
    warps: Vec<WarpRow>,
    /// Combined neighbor order supplied by the act for cross-level tile searches.
    combined_near: Vec<Option<Vec<NearRoom>>>,
    /// Ordered collision changes as (owning room, first subtile, removed masks, added masks). The
    /// host replays them on allocated grids.
    pub collision_log: Vec<(usize, [i32; 2], [u8; 25], Option<[u8; 25]>)>,
    /// Last coordinate region index by level ID.
    coord_counters: Vec<(i32, i32)>,
}

/// An entry of a combined near list: a room of the searching room's own level or a room of
/// another level (the host's index for that level).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NearRoom {
    Own(usize),
    Other(usize),
}

/// Other levels' rooms included in a neighbor search.
pub trait OtherLevelLinks {
    /// Search the other level's linked tiles. A match uses the owner's seed and tile projects for
    /// any replacement. `current` is the searching room's tile origin.
    fn update_or_find(&mut self, owner: usize, current: [i32; 2], at: [i32; 2], raw: u32, tile_type: i32) -> io::Result<bool>;
}

/// No room of another level is tiled.
pub(crate) struct NoOtherLevel;

impl OtherLevelLinks for NoOtherLevel {
    fn update_or_find(&mut self, _: usize, _: [i32; 2], _: [i32; 2], _: u32, _: i32) -> io::Result<bool> {
        Ok(false)
    }
}

impl PrimaryBorder {
    /// Prepare tile state from each room's grids before activation.
    pub fn room_tile_stage(
        &self,
        rooms: &MoorRooms,
        archives: &mut DataSource,
    ) -> io::Result<MoorTileStage> {
        let sources = self.room_sources(rooms, archives)?;
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let level = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?
            .get(self.placement.level as usize)
            .ok_or_else(|| unsupported("leveldefs.bin has no wilderness level row"))?;
        let level_warps: [i32; 8] = std::array::from_fn(|slot| {
            i32::from_le_bytes(word(level, LEVEL_WARP_OFFSET + slot * 4))
        });
        let warps = load_warp_rows(archives)?;

        let mut out = Vec::with_capacity(sources.len());
        for (plan, RoomSource { grids, projects }) in rooms.plan.rooms.iter().zip(sources) {
            let mut room = MoorRoomTiles {
                level: self.placement.level,
                level_warps,
                origin: plan.origin,
                size: plan.size,
                grids: Grids::Outdoor {
                    orientation: Vec::new(),
                    wall: Vec::new(),
                    floor: Vec::new(),
                },
                projects,
                seed: Seed::from_initial(plan.initial_seed),
                has_tiles: false,
                initialized: false,
                floors: Vec::new(),
                walls: Vec::new(),
                roofs: Vec::new(),
                links: Vec::new(),
                units: Vec::new(),
                active: None,
                warp_flag: false,
                warp_nodes: Vec::new(),
                near: Vec::new(),
                flags: plan.flags,
                border: matches!(
                    plan.kind,
                    OutdoorRoomKind::Outdoor { outdoor_flags, .. } if outdoor_flags & 0x80 != 0
                ),
                logicals: false,
                coords: None,
                preset_units: Vec::new(),
                preset_map_ai: Vec::new(),
                deferred_units: None,
                rebuild: None,
            };
            match grids {
                RoomGrids::Outdoor {
                    orientation,
                    wall,
                    floor,
                    shadows,
                    seed,
                    units,
                    ..
                } => {
                    room.seed = seed;
                    room.preset_units = units
                        .iter()
                        .rev()
                        .map(|unit| {
                            [unit.kind, unit.class_id, unit.mode, unit.position[0], unit.position[1]]
                        })
                        .collect();
                    room.preset_map_ai = vec![None; room.preset_units.len()];
                    // Allocate tile storage for the initialized grids.
                    room.has_tiles = true;
                    // LvlSub shadow tiles are roof tiles outside the link chains.
                    for shadow in shadows {
                        let mut tile = MoorTile::new(
                            shadow.world_tile,
                            SHADOW_TYPE,
                            room.projects.record(shadow.descriptor),
                        );
                        grid_bits(&mut tile, shadow.flags);
                        library_bits(&mut tile);
                        room.roofs.push(tile);
                    }
                    room.grids = Grids::Outdoor {
                        orientation,
                        wall,
                        floor,
                    };
                }
                RoomGrids::Preset {
                    walls,
                    orientations,
                    floors,
                    shadow,
                    fill_blanks,
                    kill_edge,
                    units,
                    paths,
                    file_size,
                    logicals,
                    deferred_rules,
                    ..
                } => {
                    room.logicals = logicals;
                    let OutdoorRoomKind::Preset {
                        def,
                        committed_slot,
                        chunk,
                        ..
                    } = plan.kind
                    else {
                        return Err(unsupported("Blood Moor preset grids on an outdoor room"));
                    };
                    match deferred_rules {
                        None => {
                            (room.preset_units, room.preset_map_ai) = preset_room_units(
                                room.level, plan.origin, plan.size, chunk, def, committed_slot, &units, &paths, file_size,
                            );
                        }
                        Some(rules) => {
                            room.deferred_units = Some(DeferredPresetUnits {
                                map: plan.source_cell,
                                alloc_seed: plan.seed.clone(),
                                placement: DeferredPlacement::Outdoor { chunk, def, slot: committed_slot, file_size },
                                units: units.into(),
                                rules: rules.into(),
                                paths: paths.into(),
                            });
                        }
                    }
                    room.grids = Grids::Preset {
                        walls,
                        orientations,
                        floors,
                        shadow,
                        fill_blanks,
                        kill_edge,
                    };
                }
            }
            // Each Vis slot with a warp adds a node at the head of the list.
            for (slot, &id) in level_warps.iter().enumerate() {
                if plan.flags & (0x10 << slot) != 0 && id != -1 {
                    let row = *warps
                        .iter()
                        .find(|row| row.id == id)
                        .ok_or_else(|| unsupported("Blood Moor Vis warp has no LvlWarp row"))?;
                    room.warp_nodes.insert(0, WarpNode::new(row));
                }
            }
            out.push(room);
        }

        define_rooms_near(&mut out)?;
        Ok(MoorTileStage {
            rooms: out,
            warps,
            combined_near: Vec::new(),
            collision_log: Vec::new(),
            coord_counters: Vec::new(),
        })
    }
}

/// A room of an unscanned preset whose units are not decided yet (see [`DeferredPresetUnits`]).
#[cfg(test)]
pub(crate) struct DeferredPresetView {
    pub(crate) map: [usize; 2],
    pub(crate) alloc_seed: Seed,
    /// The DS1 origin in world subtiles.
    pub(crate) map_subtile: [i32; 2],
    pub(crate) units: Vec<SubPresetUnit>,
    pub(crate) rules: Vec<Option<Inclusion>>,
}

#[cfg(test)]
impl MoorTileStage {
    pub(crate) fn deferred_preset(&self, room: usize) -> Option<DeferredPresetView> {
        let r = &self.rooms[room];
        let deferred = r.deferred_units.as_ref()?;
        Some(DeferredPresetView {
            map: deferred.map,
            alloc_seed: deferred.alloc_seed.clone(),
            map_subtile: match deferred.placement {
                DeferredPlacement::Outdoor { chunk, .. } => {
                    [(r.origin[0] - chunk[0] as i32 * 8) * 5, (r.origin[1] - chunk[1] as i32 * 8) * 5]
                }
                DeferredPlacement::Maze { map_origin } => [map_origin[0] * 5, map_origin[1] * 5],
            },
            units: deferred.units.to_vec(),
            rules: deferred.rules.to_vec(),
        })
    }
}

impl MoorTileStage {
    /// Resolve the warp row by ID and direction in this room's cache.
    pub fn room_warp_row(&self, room: usize, id: i32) -> Option<WarpRow> {
        self.rooms
            .get(room)?
            .warp_nodes
            .iter()
            .map(|node| node.row)
            .find(|row| row.id == id)
    }
}

/// Build and reorder neighbor lists in level room order.
fn define_rooms_near(rooms: &mut [MoorRoomTiles]) -> io::Result<()> {
    let boxes: Vec<_> = rooms.iter().map(|room| (room.origin, room.size)).collect();
    for (index, room) in rooms.iter_mut().enumerate() {
        let ([x, y], [w, h]) = boxes[index];
        let mut near: Vec<usize> = boxes
            .iter()
            .enumerate()
            .filter(|&(_, &([ox, oy], [ow, oh]))| {
                let gap_x = if x < ox { ox - w - x } else { x - ow - ox };
                let gap_y = if y < oy { oy - h - y } else { y - oh - oy };
                gap_x < 6 && gap_y < 6
            })
            .map(|(other, _)| other)
            .collect();
        if near.len() > 30 {
            return Err(unsupported("Blood Moor room exceeds the near-room limit"));
        }
        for _ in 1..near.len() {
            for k in 0..near.len() - 1 {
                let ([cx, cy], _) = boxes[near[k]];
                let ([nx, ny], [nw, nh]) = boxes[near[k + 1]];
                if cx >= nw + nx || cy >= nh + ny {
                    near.swap(k, k + 1);
                }
            }
        }
        room.near = near;
    }
    Ok(())
}

fn layer_bits(raw: u32) -> u32 {
    (((raw >> 18) & 3) << 14) + 0x4000
}

/// Apply wall flags encoded in the grid cell.
fn grid_bits(tile: &mut MoorTile, raw: u32) {
    let flags = &mut tile.flags;
    if raw & 0x80 != 0 {
        *flags |= 1;
    }
    if raw & 0x1000_0000 != 0 {
        *flags |= 0x102;
    }
    if raw & 0x2_0000 != 0 {
        *flags |= 0x40;
    }
    if raw & 0x1_0000 != 0 {
        *flags |= 0x80;
    }
    if raw & 8 != 0 {
        *flags |= 4;
    }
    if raw & SPECIAL != 0 {
        *flags |= 8;
    } else {
        *flags &= !8;
    }
    if raw & 0x400_0000 != 0 {
        *flags |= 0x20c;
    }
    if raw & 0x2000_0000 != 0 {
        *flags |= 0x800;
    }
    if raw & 4 != 0 {
        *flags |= 0x2000;
    }
}

/// Apply wall flags from the selected DT1 record.
fn library_bits(tile: &mut MoorTile) {
    let library = tile.record.get().flags;
    if library & 1 != 0 {
        tile.flags |= 4;
    }
    if library & 4 != 0 {
        tile.flags |= 0x800;
    }
}

/// Combine layer, type, grid and library flags. Types 8 and 9 add no preset units on level 2.
fn set_wall_tile_flags(tile: &mut MoorTile, tile_type: i32, raw: u32) {
    if tile_type != SHADOW_TYPE {
        tile.flags |= layer_bits(raw);
    }
    if tile_type == 14 {
        tile.flags |= 4;
    } else if matches!(tile_type, 8..=11) {
        tile.flags |= 2;
    }
    grid_bits(tile, raw);
    library_bits(tile);
}

/// Reset the tile to a floor and combine its layer, grid and library flags.
fn fill_tile(tile: &mut MoorTile, raw: u32) {
    tile.tile_type = 0;
    tile.flags = layer_bits(raw);
    grid_bits(tile, raw);
    library_bits(tile);
}

impl MoorTileStage {
    /// Build same-level neighbor lists for prepared rooms sharing a warp table.
    pub(crate) fn from_rooms(mut rooms: Vec<MoorRoomTiles>, warps: Vec<WarpRow>) -> io::Result<Self> {
        define_rooms_near(&mut rooms)?;
        Ok(Self {
            rooms,
            warps,
            combined_near: Vec::new(),
            collision_log: Vec::new(),
            coord_counters: Vec::new(),
        })
    }

    fn tile(&self, at: TileRef) -> &MoorTile {
        &self.rooms[at.room].list(at.list)[at.index]
    }

    /// The first room to request tile data decides the units of an unscanned preset before creating
    /// tiles.
    pub fn create_monster_presets(&mut self, room: usize) -> io::Result<()> {
        self.create_deferred_preset_units(room)
    }

    /// Whether this room has built its tiles.
    pub fn is_initialized(&self, room: usize) -> bool {
        self.rooms[room].initialized
    }

    /// Tile positions on room `room`'s link chains; empty before its tile data exists.
    pub fn linked_positions(&self, room: usize) -> Vec<[i32; 2]> {
        let mut out = Vec::new();
        for link in &self.rooms[room].links {
            let mut next = link.head;
            while let Some(current) = next {
                let tile = self.tile(current);
                out.push(tile.position);
                next = tile.next;
            }
        }
        out
    }

    fn tile_mut(&mut self, at: TileRef) -> &mut MoorTile {
        &mut self.rooms[at.room].list_mut(at.list)[at.index]
    }

    /// Append the next level's rooms, shifting same-level neighbor indices by the current room
    /// count. Both levels share the warp table.
    pub fn append(&mut self, other: MoorTileStage) -> io::Result<()> {
        if !self.collision_log.is_empty() || !other.collision_log.is_empty() {
            return Err(unsupported("appending a tile stage that already stamped collision"));
        }
        let base = self.rooms.len();
        self.combined_near.resize(base, None);
        for (index, mut room) in other.rooms.into_iter().enumerate() {
            room.near.iter_mut().for_each(|near| *near += base);
            self.combined_near.push(other.combined_near.get(index).cloned().flatten().map(|near| {
                near.into_iter()
                    .map(|entry| match entry {
                        NearRoom::Own(r) => NearRoom::Own(r + base),
                        other => other,
                    })
                    .collect()
            }));
            self.rooms.push(room);
        }
        Ok(())
    }

    pub fn set_combined_near(&mut self, room: usize, near: Vec<NearRoom>) {
        if self.combined_near.len() < self.rooms.len() {
            self.combined_near.resize(self.rooms.len(), None);
        }
        self.combined_near[room] = Some(near);
    }

    /// Draw once per conditional unit on the first room's seed. Distribute kept units to every room
    /// of the preset so later rooms consume no draws.
    fn create_deferred_preset_units(&mut self, room: usize) -> io::Result<()> {
        let Some(first) = self.rooms[room].deferred_units.take() else { return Ok(()) };
        let level = self.rooms[room].level;
        let mut seed = first.alloc_seed.clone();
        let (units, paths) = decide_units(&first.units, &first.rules, &first.paths, || Ok(seed.draw()))?;
        let current = &mut self.rooms[room];
        (current.preset_units, current.preset_map_ai) = first.place(level, current.origin, current.size, &units, &paths);
        for other in &mut self.rooms {
            if other.level != level {
                continue;
            }
            let Some(deferred) = other.deferred_units.take_if(|deferred| deferred.map == first.map) else {
                continue;
            };
            (other.preset_units, other.preset_map_ai) = deferred.place(level, other.origin, other.size, &units, &paths);
        }
        Ok(())
    }

    /// Build tiles and roll the active seed once per room.
    pub(crate) fn activate(&mut self, room: usize) -> io::Result<()> {
        self.activate_with(room, &mut NoOtherLevel)
    }

    /// `activate` with the rooms of another level in the near lists.
    pub fn activate_with(&mut self, room: usize, other: &mut dyn OtherLevelLinks) -> io::Result<()> {
        if room >= self.rooms.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Blood Moor activation room index is outside the plan",
            ));
        }
        if self.rooms[room].initialized {
            return Ok(());
        }
        self.create_deferred_preset_units(room)?;
        let current = &mut self.rooms[room];
        if current.rebuild.is_none() {
            current.rebuild = Some(Box::new(RoomRebuild {
                seed: current.seed.clone(),
                grids: current.grids.clone(),
                roofs: current.roofs.clone(),
            }));
        }
        self.rooms[room].initialized = true;
        self.rooms[room].has_tiles = true;
        let grids = std::mem::replace(
            &mut self.rooms[room].grids,
            Grids::Outdoor {
                orientation: Vec::new(),
                wall: Vec::new(),
                floor: Vec::new(),
            },
        );
        let result = match &grids {
            Grids::Outdoor {
                orientation,
                wall,
                floor,
            } => self
                .init_room_tiles(room, wall, Some(orientation), false, [false; 2], other)
                .and_then(|()| self.init_room_tiles(room, floor, None, false, [false; 2], other)),
            Grids::Preset {
                walls,
                orientations,
                floors,
                shadow,
                fill_blanks,
                kill_edge,
            } => (|| {
                for (layer, floor) in floors.iter().enumerate() {
                    let fill = layer == 0 && *fill_blanks;
                    self.init_room_tiles(room, floor, None, fill, *kill_edge, other)?;
                }
                for (wall, orientation) in walls.iter().zip(orientations) {
                    self.init_room_tiles(room, wall, Some(orientation), false, *kill_edge, other)?;
                }
                self.init_room_tiles(room, shadow, None, false, *kill_edge, other)
            })(),
        };
        self.rooms[room].grids = grids;
        result?;
        self.init_coord_list(room)?;
        self.roll_seed(room);
        Ok(())
    }

    /// Split logical rooms into coordinate regions. Other rooms use one rectangle.
    fn init_coord_list(&mut self, room: usize) -> io::Result<()> {
        let level = self.rooms[room].level;
        if !self.rooms[room].logicals {
            *self.coord_counter(level) = 1;
            let current = &mut self.rooms[room];
            current.coords = Some(CoordList::single(current.origin, current.size));
            return Ok(());
        }
        let near = self.near_list(room);
        let [width, height] = self.rooms[room].size;
        let origin = self.rooms[room].origin;
        let stride = width as usize + 1;
        let count = stride * (height as usize + 1);
        // Mark the room's whole wall array, including its linked walls, before nearby rooms' wall
        // chains.
        let wall_bit = |tile: &MoorTile| tile.flags & 0x1_c000 == 0x4000 && tile.tile_type != 0xf && tile.flags & 0x800 == 0;
        let mut walls = vec![0u32; count];
        for tile in &self.rooms[room].walls {
            if wall_bit(tile) {
                let [x, y] = [tile.position[0] - origin[0], tile.position[1] - origin[1]];
                walls[y as usize * stride + x as usize] |= 1;
            }
        }
        for entry in &near {
            let NearRoom::Own(other) = *entry else { continue };
            if other == room || !self.rooms[other].has_tiles {
                continue;
            }
            for link in self.rooms[other].links.iter().filter(|link| !link.floor) {
                let mut next = link.head;
                while let Some(current) = next {
                    let tile = self.tile(current);
                    if wall_bit(tile) && point_inside(origin, [width, height], tile.position) {
                        let [x, y] = [tile.position[0] - origin[0], tile.position[1] - origin[1]];
                        walls[y as usize * stride + x as usize] |= 1;
                    }
                    next = tile.next;
                }
            }
        }
        // Set bit 8 for walls with flag 4 and no layer bits. Every wall in this layout already has
        // layer bits.
        let doors: Vec<[i32; 2]> = self.rooms[room]
            .walls
            .iter()
            .filter(|tile| tile.flags & 4 != 0 && tile.flags & 0x1_c000 == 0)
            .map(|tile| [tile.position[0] - origin[0], tile.position[1] - origin[1]])
            .collect();
        let Grids::Preset { walls: wall_layers, orientations, floors, .. } = &mut self.rooms[room].grids else {
            return Err(unsupported("Logicals on an outdoor room"));
        };
        if let Some(layer) = wall_layers.first_mut() {
            for [x, y] in doors {
                layer[y as usize * stride + x as usize] |= 8;
            }
        }
        let floor = floors.first().ok_or_else(|| unsupported("Logicals room without a floor layer"))?.clone();
        let orientation = orientations.first().cloned();
        let mut counter = *self.coord_counter(level);
        let list = build_logical(
            &LogicalRoom {
                origin,
                size: [width, height],
                walls: &walls,
                orientation: orientation.as_deref(),
                floor: &floor,
            },
            &mut counter,
        )?;
        *self.coord_counter(level) = counter;
        self.rooms[room].coords = Some(list);
        // Link coordinate regions across shared borders.
        for entry in near {
            let NearRoom::Own(source) = entry else { continue };
            if source == room || self.rooms[source].coords.is_none() {
                continue;
            }
            let src = (self.rooms[source].origin, self.rooms[source].size);
            if !touching((origin, [width, height]), src) {
                continue;
            }
            for point in border_points(origin, [width, height]) {
                self.link_coord_entry(room, source, point)?;
            }
        }
        Ok(())
    }

    fn coord_counter(&mut self, level: i32) -> &mut i32 {
        let slot = match self.coord_counters.iter().position(|&(id, _)| id == level) {
            Some(slot) => slot,
            None => {
                self.coord_counters.push((level, 0));
                self.coord_counters.len() - 1
            }
        };
        &mut self.coord_counters[slot].1
    }

    /// Use the combined neighbor order when the host supplies it.
    fn near_list(&self, room: usize) -> Vec<NearRoom> {
        match self.combined_near.get(room).and_then(Option::as_ref) {
            Some(near) => near.clone(),
            None => self.rooms[room].near.iter().map(|&r| NearRoom::Own(r)).collect(),
        }
    }

    /// Merge nonzero region indices at the shared point only when level and node flags match.
    fn link_coord_entry(&mut self, room: usize, source: usize, point: [i32; 2]) -> io::Result<()> {
        let (src_origin, src_size) = (self.rooms[source].origin, self.rooms[source].size);
        if !point_inside(src_origin, src_size, point) {
            return Ok(());
        }
        let entry_at = |stage: &Self, owner: usize| -> io::Result<CoordEntry> {
            let current = &stage.rooms[owner];
            let list = current.coords.as_ref().ok_or_else(|| unsupported("coord link without a coord list"))?;
            let slot = list
                .slot_at_cell([point[0] - current.origin[0], point[1] - current.origin[1]])
                .ok_or_else(|| unsupported("coord link outside the coord grid"))?;
            Ok(list.entry(slot))
        };
        let dest = entry_at(self, source)?;
        let this = entry_at(self, room)?;
        if dest.index == 0 || this.index == 0 {
            return Ok(());
        }
        if self.rooms[source].level != self.rooms[room].level || dest.index == this.index || dest.node != this.node {
            return Ok(());
        }
        self.rename_coord_index(room, this.index, dest.index);
        Ok(())
    }

    /// Rename matching indices here and propagate a match to same-level neighbors.
    fn rename_coord_index(&mut self, room: usize, from: i32, to: i32) {
        let found = self.rooms[room].coords.as_mut().is_some_and(|list| list.rename(from, to));
        if !found {
            return;
        }
        let level = self.rooms[room].level;
        for entry in self.near_list(room) {
            if let NearRoom::Own(near) = entry
                && near != room
                && self.rooms[near].level == level
            {
                self.rename_coord_index(near, from, to);
            }
        }
    }

    /// The room's coord list once its tiles exist.
    pub(crate) fn coord_list(&self, room: usize) -> Option<&CoordList> {
        self.rooms[room].coords.as_ref()
    }

    /// Scan (W+1)x(H+1) cells in row order. KillEdge omits the far line.
    fn init_room_tiles(
        &mut self,
        room: usize,
        grid: &[u32],
        types: Option<&Vec<u32>>,
        fill: bool,
        [kill_x, kill_y]: [bool; 2],
        other: &mut dyn OtherLevelLinks,
    ) -> io::Result<()> {
        let [width, height] = self.rooms[room].size;
        let [x0, y0] = self.rooms[room].origin;
        let stride = width as usize + 1;
        for row in 0..height + i32::from(!kill_y) {
            for col in 0..width + i32::from(!kill_x) {
                let cell = row as usize * stride + col as usize;
                let tile_type = types.map_or(0, |types| types[cell] as i32);
                self.process(room, grid[cell], [x0 + col, y0 + row], fill, tile_type, other)?;
            }
        }
        Ok(())
    }

    /// Resolve the cell's floor, wall and shadow tiles.
    fn process(
        &mut self,
        room: usize,
        mut raw: u32,
        at: [i32; 2],
        fill: bool,
        tile_type: i32,
        other: &mut dyn OtherLevelLinks,
    ) -> io::Result<()> {
        let main = (raw >> 20) & 0x3f;
        if matches!(tile_type, 10 | 11) && main >= 8 {
            return Ok(());
        }
        let sub = (raw >> 8) & 0xff;
        let blank = main == 0x1e && sub <= 1;
        if tile_type == 0 && blank {
            raw |= SPECIAL;
        }
        if raw & SPECIAL != 0 {
            if matches!(tile_type, 10 | 11) {
                self.create_exit_warp(room, at, tile_type, raw)?;
                return self.init_warp_cache(room, at, tile_type, raw);
            }
            if matches!(tile_type, 8 | 9) {
                let level_id = self.rooms[room].level;
                if !(0x6f..=0x70).contains(&level_id) && level_id != 0x75 {
                    self.creates_presets(room, at, raw, None, tile_type);
                    return Ok(());
                }
            }
        }
        if raw & 4 != 0 {
            if raw & 2 != 0 {
                if blank {
                    raw &= !0x80;
                }
                return self.update_or_add(room, at, 0, raw, other);
            }
            if raw & 1 != 0 {
                return self.update_or_add(room, at, tile_type, raw, other);
            }
            if raw & SHADOW != 0 && raw & SPECIAL == 0 {
                return self.update_or_add(room, at, SHADOW_TYPE, raw, other);
            }
        }
        if raw & 2 != 0 {
            let record = self.rooms[room].find(0, raw)?;
            let mut tile = MoorTile::new(at, 0, record);
            fill_tile(&mut tile, raw);
            self.rooms[room].floors.push(tile);
        } else if fill && self.rooms[room].inside(at) {
            let flags = (raw & !0x80) | SPECIAL;
            let blank_flags = if self.rooms[room].level == 0x4a { 0x1e0_0100 } else { 0x1e0_0000 };
            let record = self.rooms[room].find(0, blank_flags)?;
            let mut tile = MoorTile::new(at, 0, record);
            fill_tile(&mut tile, flags);
            self.rooms[room].floors.push(tile);
        }
        if raw & 1 != 0 {
            let record = self.rooms[room].find(tile_type, raw)?;
            let wall = self.create_wall(room, None, at, raw, record, tile_type)?;
            // Matron's Den (0x85) skips warp tile setup.
            if matches!(tile_type, 10 | 11) && self.rooms[room].level != 0x85 {
                self.setup_warp_tile(room, wall, raw, tile_type)?;
            }
        }
        if raw & SHADOW != 0 {
            let record = self.rooms[room].find(SHADOW_TYPE, raw)?;
            let at =
                self.push_linked(room, None, TileList::Roofs, MoorTile::new(at, SHADOW_TYPE, record));
            let tile = self.tile_mut(at);
            grid_bits(tile, raw);
            library_bits(tile);
        }
        Ok(())
    }

    /// Appends a tile and, with a link, prepends it to the chain.
    fn push_linked(
        &mut self,
        room: usize,
        link: Option<usize>,
        list: TileList,
        mut tile: MoorTile,
    ) -> TileRef {
        let at = TileRef {
            room,
            list,
            index: self.rooms[room].list(list).len(),
        };
        if let Some(link) = link {
            tile.next = self.rooms[room].links[link].head;
            self.rooms[room].links[link].head = Some(at);
        }
        self.rooms[room].list_mut(list).push(tile);
        at
    }

    /// Look up door and special wall tiles in the level's preset table and prepend matching units.
    fn creates_presets(
        &mut self,
        room: usize,
        at: [i32; 2],
        raw: u32,
        tile: Option<TileRef>,
        mut tile_type: i32,
    ) {
        if let Some(tile_ref) = tile {
            let t = self.tile(tile_ref);
            if t.flags & 0x20 != 0 {
                return;
            }
            tile_type = t.tile_type;
        }
        let level_id = self.rooms[room].level;
        let Some(entry) = crate::preset_resources::maze::tables::find_preset_type(
            level_id,
            raw,
            tile_type == 9,
        ) else {
            return;
        };
        let origin = self.rooms[room].origin;
        let size = self.rooms[room].size;
        let local_x = (at[0] - origin[0]) * 5 + entry.offset[0];
        let local_y = (at[1] - origin[1]) * 5 + entry.offset[1];
        if local_x < 0 || local_y < 0 || local_x >= size[0] * 5 || local_y >= size[1] * 5 {
            return;
        }
        let unit_type = entry.unit_type;
        let unit_id = entry.unit_id;
        let mode = if unit_type == 1 { 1 } else { 0 };
        let skip = unit_type == 2
            && (0x5b..=0x5c).contains(&unit_id)
            && self.rooms[room].seed.draw_below(3) == 0;
        if !skip {
            self.rooms[room]
                .units
                .insert(0, [unit_type, unit_id, mode, local_x, local_y]);
        }
        if let Some(tile_ref) = tile {
            self.tile_mut(tile_ref).flags |= 0x20;
        }
    }

    /// A type-3 wall also creates a type-4 companion.
    fn create_wall(
        &mut self,
        room: usize,
        link: Option<usize>,
        at: [i32; 2],
        raw: u32,
        record: TileRecord,
        tile_type: i32,
    ) -> io::Result<TileRef> {
        let wall = self
            .push_linked(room, link, TileList::Walls, MoorTile::new(at, tile_type, record));
        if matches!(tile_type, 8 | 9) {
            self.creates_presets(room, at, raw, Some(wall), 0);
        }
        set_wall_tile_flags(self.tile_mut(wall), tile_type, raw);
        if tile_type != 3 {
            return Ok(wall);
        }
        let record = self.rooms[room].find(4, raw)?;
        let companion = self.create_wall(room, link, at, raw, record, 4)?;
        let tile = self.tile_mut(companion);
        tile.flags |= layer_bits(raw);
        grid_bits(tile, raw);
        library_bits(tile);
        Ok(wall)
    }

    /// Search one neighbor's tile links for the requested position.
    fn find_tile_at(&self, raw: u32, room: usize, floor: bool, at: [i32; 2]) -> Option<TileRef> {
        let owner = &self.rooms[room];
        if !owner.has_tiles || !owner.inside_padded(at) {
            return None;
        }
        let layer = (raw >> 18) & 3;
        for link in owner.links.iter().filter(|link| link.floor == floor) {
            let mut next = link.head;
            while let Some(current) = next {
                let tile = self.tile(current);
                if tile.position == at
                    && tile.tile_type != 4
                    && (tile.tile_type == SHADOW_TYPE || raw & SHADOW == 0)
                    && (tile.flags & 0x1_c000 == 0 || ((tile.flags >> 14) & 7) - 1 == layer)
                {
                    return Some(current);
                }
                next = tile.next;
            }
        }
        None
    }

    /// Prepend a new chain to the room's links.
    fn link(&mut self, room: usize, floor: bool) -> usize {
        if let Some(index) = self.rooms[room].links.iter().position(|link| link.floor == floor) {
            return index;
        }
        self.rooms[room].links.insert(0, Link { floor, head: None });
        0
    }

    /// Update a matching neighbor tile or create a new linked tile.
    fn update_or_add(
        &mut self,
        room: usize,
        at: [i32; 2],
        tile_type: i32,
        raw: u32,
        other_level: &mut dyn OtherLevelLinks,
    ) -> io::Result<()> {
        let floor = tile_type == 0;
        let near: Vec<NearRoom> = match self.combined_near.get(room).and_then(Option::as_ref) {
            Some(near) => near.clone(),
            None => self.rooms[room].near.iter().map(|&r| NearRoom::Own(r)).collect(),
        };
        for entry in near {
            match entry {
                NearRoom::Own(other) => {
                    if other == room {
                        continue;
                    }
                    if let Some(tile) = self.find_tile_at(raw, other, floor, at) {
                        let origin = self.rooms[room].origin;
                        return self.update_tile_type(tile, Some(room), origin, other, tile_type, raw, at);
                    }
                }
                NearRoom::Other(owner) => {
                    if other_level.update_or_find(owner, self.rooms[room].origin, at, raw, tile_type)? {
                        return Ok(());
                    }
                }
            }
        }
        self.add_tile_data(room, tile_type, raw, at)
    }

    /// Add a linked floor, roof or wall. Warp tiles must lie inside the room.
    fn add_tile_data(&mut self, room: usize, tile_type: i32, raw: u32, at: [i32; 2]) -> io::Result<()> {
        if matches!(tile_type, 10 | 11) && !self.rooms[room].inside(at) {
            return Ok(());
        }
        let link = self.link(room, tile_type == 0);
        let record = self.rooms[room].find(tile_type, raw)?;
        match tile_type {
            0 => {
                let at = self
                    .push_linked(room, Some(link), TileList::Floors, MoorTile::new(at, 0, record));
                fill_tile(self.tile_mut(at), raw);
            }
            SHADOW_TYPE => {
                let at = self
                    .push_linked(room, Some(link), TileList::Roofs, MoorTile::new(at, SHADOW_TYPE, record));
                let tile = self.tile_mut(at);
                grid_bits(tile, raw);
                library_bits(tile);
            }
            _ => {
                let wall = self.create_wall(room, Some(link), at, raw, record, tile_type)?;
                if matches!(tile_type, 10 | 11) {
                    self.setup_warp_tile(room, wall, raw, tile_type)?;
                }
            }
        }
        Ok(())
    }

    /// Search `owner` on behalf of another level. A replacement draws from the owner's stream.
    /// `current` is the searching room's tile origin.
    pub fn merge_from_other_level(
        &mut self,
        owner: usize,
        current: [i32; 2],
        at: [i32; 2],
        raw: u32,
        tile_type: i32,
    ) -> io::Result<bool> {
        if owner >= self.rooms.len() {
            return Ok(false);
        }
        let Some(tile) = self.find_tile_at(raw, owner, tile_type == 0, at) else {
            return Ok(false);
        };
        self.update_tile_type(tile, None, current, owner, tile_type, raw, at)?;
        Ok(true)
    }

    /// Update a tile belonging to `owner`. The searching room supplies its tile origin and, for
    /// local searches, its room index.
    #[allow(clippy::too_many_arguments)]
    fn update_tile_type(
        &mut self,
        tile_at: TileRef,
        room: Option<usize>,
        origin: [i32; 2],
        owner: usize,
        incoming: i32,
        raw: u32,
        at: [i32; 2],
    ) -> io::Result<()> {
        let &mapped = TYPE_MAPPING
            .get(incoming as usize)
            .ok_or_else(|| unsupported("Blood Moor shared tile has an unmapped type"))?;
        let (existing, flags) = {
            let tile = self.tile(tile_at);
            (tile.tile_type, tile.flags)
        };
        if flags & 1 != 0 {
            if matches!(existing, 8 | 9) {
                if let Some(search_room) = room {
                    self.creates_presets(search_room, at, raw, Some(tile_at), 0);
                }
                set_wall_tile_flags(self.tile_mut(tile_at), existing, raw);
            }
            return Ok(());
        }
        let mut target = incoming;
        if raw & 0x80 == 0 {
            let mut apply = false;
            if matches!(incoming, 8 | 9) {
                apply = at[0] == origin[0] || at[1] == origin[1];
            } else if matches!(existing, 8 | 9) {
                let origin = self.rooms[owner].origin;
                if at[0] == origin[0] || at[1] == origin[1] {
                    return Ok(());
                }
            }
            if !apply {
                if mapped < 0 || existing > 7 {
                    if mapped != -1 {
                        return Ok(());
                    }
                } else {
                    target = TYPE_TRANSITION[mapped as usize * 7 + existing as usize];
                }
            }
        }
        if existing == 3 {
            if target != 3 {
                let companion = self
                    .tile(tile_at)
                    .next
                    .ok_or_else(|| unsupported("Blood Moor type-3 wall without a chained tile"))?;
                self.tile_mut(companion).flags |= 8;
                self.update_collision(owner, companion, None);
            }
        } else if target == 3 {
            // The companion wall goes into the searching room's own tile lists.
            let Some(room) = room else {
                return Err(unsupported("Blood Moor type-3 wall pair with a room of another level"));
            };
            self.tile_mut(tile_at).flags |= 0xc008;
            self.update_collision(owner, tile_at, None);
            let link = self.link(room, false);
            let record = self.rooms[room].find(3, raw)?;
            self.create_wall(room, Some(link), at, raw, record, 3)?;
        }
        let tile = self.tile(tile_at);
        let blank = tile.tile_type == 0 && {
            let record = tile.record.get();
            record.main == 0x1e && record.sub == 0
        };
        if target != tile.tile_type || blank {
            // Replacing the tile advances the owning room's stream.
            let record = self.rooms[owner].find(target, raw)?;
            let changed = !record.same(&self.tile(tile_at).record);
            self.tile_mut(tile_at).tile_type = target;
            if changed && self.rooms[owner].active.is_some() {
                self.update_collision(owner, tile_at, Some(&record));
            }
            self.tile_mut(tile_at).record = record;
        }
        let tile_type = self.tile(tile_at).tile_type;
        if matches!(tile_type, 8 | 9)
            && let Some(search_room) = room
        {
            self.creates_presets(search_room, at, raw, Some(tile_at), 0);
        }
        let tile = self.tile_mut(tile_at);
        set_wall_tile_flags(tile, tile_type, raw);
        Ok(())
    }

    /// Create a warp preset unless the row is missing or the tile lies on the far edge.
    fn create_exit_warp(
        &mut self,
        room: usize,
        at: [i32; 2],
        tile_type: i32,
        raw: u32,
    ) -> io::Result<bool> {
        let id = self.rooms[room].level_warps[((raw >> 20) & 0x3f) as usize];
        let Some(warp) = self.warp_row(id, direction(tile_type)) else {
            return Ok(false);
        };
        let current = &mut self.rooms[room];
        let local = [at[0] - current.origin[0], at[1] - current.origin[1]];
        if local[0] == current.size[0] || local[1] == current.size[1] {
            return Ok(false);
        }
        current.units.insert(0, [5, warp.id, 0, local[0] * 5 + warp.offset[0], local[1] * 5 + warp.offset[1]]);
        Ok(true)
    }

    /// Warp walls (10 and 11) require a cache entry. For orientation 0 or 4, stop if the exit
    /// cannot be created. Resolve direction before adding a lit wall with `Tiles << 8 | raw` and
    /// flag 8.
    fn setup_warp_tile(&mut self, room: usize, wall: TileRef, raw: u32, tile_type: i32) -> io::Result<()> {
        let id = self.rooms[room].level_warps[((raw >> 20) & 0x3f) as usize];
        let node = self.rooms[room]
            .warp_nodes
            .iter()
            .position(|node| node.row.id == id)
            .ok_or_else(|| unsupported("warp wall tile without a warp cache entry (the reference halts)"))?;
        let at = self.tile(wall).position;
        let orientation = (raw >> 8) & 0xff;
        if (orientation == 0 || orientation == 4) && !self.create_exit_warp(room, at, tile_type, raw)? {
            return Ok(());
        }
        self.set_warp_tile_direction(room, node, tile_type)?;
        // The warp selection list reuses the wall's next link. A border search reaching
        // this wall continues through earlier walls of this warp, losing the old map tail.
        let warp = &mut self.rooms[room].warp_nodes[node];
        let row = warp.row;
        let previous = warp.wall_head.replace(wall);
        self.tile_mut(wall).next = previous;
        if row.lit_version != 0 {
            let flags = ((row.tiles as u32) << 8) | raw;
            let record = self.rooms[room].find(tile_type, flags)?;
            let lit = self.create_wall(room, None, at, flags, record, tile_type)?;
            self.tile_mut(lit).flags |= 8;
        }
        Ok(())
    }

    /// Replace a one-way warp row with the row for this tile's direction.
    fn set_warp_tile_direction(&mut self, room: usize, node: usize, tile_type: i32) -> io::Result<()> {
        let want = direction(tile_type);
        let current = self.rooms[room].warp_nodes[node].row;
        if current.direction != DIRECTION_BOTH && current.direction != want {
            self.rooms[room].warp_nodes[node].row =
                self.warp_row(current.id, want).ok_or_else(|| unsupported("warp cache entry has no LvlWarp row"))?;
        }
        Ok(())
    }

    /// Look up the warp row matching the requested direction.
    fn warp_row(&self, id: i32, direction: i32) -> Option<WarpRow> {
        find_warp_row(&self.warps, id, direction)
    }

    /// Build lit floor tiles under the warp.
    fn init_warp_cache(&mut self, room: usize, at: [i32; 2], tile_type: i32, raw: u32) -> io::Result<()> {
        self.rooms[room].warp_flag = true;
        let id = self.rooms[room].level_warps[((raw >> 20) & 0x3f) as usize];
        let Some(node) = self.rooms[room].warp_nodes.iter().position(|node| node.row.id == id) else {
            return Ok(());
        };
        self.set_warp_tile_direction(room, node, tile_type)?;
        if self.rooms[room].warp_nodes[node].row.lit_version == 0 {
            return Ok(());
        }
        let sub = (raw >> 8) & 0xff;
        for (k, [dx, dy]) in WARP_CACHE_OFFSETS.into_iter().enumerate() {
            let flags = ((sub << 12) | k as u32 | 4) << 8;
            let record = self.rooms[room].find(0, flags)?;
            let mut tile = MoorTile::new([at[0] - 1 + dx, at[1] - 1 + dy], 0, record);
            fill_tile(&mut tile, flags);
            tile.flags |= 8;
            self.rooms[room].floors.push(tile);
        }
        Ok(())
    }

    /// Find the room containing the requested position among nearby rooms.
    pub(crate) fn better_room(&self, owner: usize, subtile: [i32; 2]) -> Option<usize> {
        if self.rooms[owner].contains_subtile(subtile) {
            return Some(owner);
        }
        self.rooms[owner].near.iter().copied().find(|&other| {
            self.rooms[other].active.is_some() && self.rooms[other].contains_subtile(subtile)
        })
    }

    /// Floor tiles in creation order with world tile positions and DT1 flags.
    pub(crate) fn floor_tiles(&self, room: usize) -> Vec<([i32; 2], u16)> {
        self.rooms[room].floors.iter().map(|tile| (tile.position, tile.record.get().flags)).collect()
    }

    /// Collision inputs for a neighbor's grid. Each floor, wall and roof contributes its subtile
    /// origin, DT1 subtile bytes and tile-wide mask.
    pub fn collision_tiles(&self, room: usize) -> Vec<([i32; 2], [u8; 25], u16)> {
        let r = &self.rooms[room];
        if r.active.is_none() {
            return Vec::new();
        }
        r.floors
            .iter()
            .chain(&r.walls)
            .chain(&r.roofs)
            .map(|tile| (tile.position.map(|axis| axis * 5), tile.record.get().collision, tile.whole_tile_mask()))
            .collect()
    }

    /// Apply or remove a tile's DT1 collision bytes.
    fn stamp(&mut self, room: usize, [col, row]: [i32; 2], record: &TileRecord, remove: bool) {
        let width = self.rooms[room].size[0] * 5;
        let cells = &mut self.rooms[room]
            .active
            .as_mut()
            .expect("collision on an active room")
            .cells;
        let masks = record.get().collision;
        for dr in 0..5 {
            for dc in 0..5 {
                let cell = &mut cells[((row + dr) * width + col + dc) as usize];
                let mask = u16::from(masks[(dr * 5 + dc) as usize]);
                if remove {
                    *cell &= !mask;
                } else {
                    *cell |= mask;
                }
            }
        }
    }

    /// Update collision when a linked tile changes.
    fn update_collision(&mut self, owner: usize, tile: TileRef, added: Option<&TileRecord>) {
        if self.rooms[owner].active.is_none() {
            return;
        }
        let [x, y] = self.tile(tile).position;
        let subtile = [x * 5, y * 5];
        let Some(better) = self.better_room(owner, subtile) else {
            return;
        };
        let origin = self.rooms[better].origin;
        let local = [subtile[0] - origin[0] * 5, subtile[1] - origin[1] * 5];
        let removed = self.tile(tile).record.clone();
        self.collision_log.push((better, subtile, removed.get().collision, added.map(|record| record.get().collision)));
        self.stamp(better, local, &removed, true);
        if let Some(added) = added {
            self.stamp(better, local, added, false);
        }
    }

    /// Release active state, coordinate regions, tiles, links and grids. Rebuild them from the
    /// initial seed on the next allocation. Keep warp nodes, flags and map presets. Recreate
    /// tile-generated units with the tiles so first-match lookups see the new entries.
    pub fn free_room_ex(&mut self, room: usize) {
        let current = &mut self.rooms[room];
        current.active = None;
        current.coords = None;
        if !current.initialized {
            return;
        }
        let Some(rebuild) = current.rebuild.as_deref() else { return };
        current.seed = rebuild.seed.clone();
        current.grids = rebuild.grids.clone();
        current.roofs = rebuild.roofs.clone();
        current.floors.clear();
        current.walls.clear();
        current.links.clear();
        for warp in &mut current.warp_nodes {
            warp.wall_head = None;
        }
        current.units.clear();
        current.has_tiles = false;
        current.initialized = false;
    }

    /// Roll the active room seed and allocate its collision grid.
    fn roll_seed(&mut self, room: usize) {
        let current = &mut self.rooms[room];
        if current.walls.is_empty() && current.floors.is_empty() {
            return;
        }
        let draw = current.seed.draw();
        let [width, height] = current.size;
        current.active = Some(ActiveRoom {
            seed: Seed::from_words(draw, 666),
            cells: vec![0; (width * 5 * height * 5) as usize],
        });
        let mut stamps = Vec::new();
        for &other in &self.rooms[room].near {
            let near = &self.rooms[other];
            if near.active.is_none() {
                continue;
            }
            for tile in near.floors.iter().chain(&near.walls).chain(&near.roofs) {
                let subtile = tile.position.map(|axis| axis * 5);
                if self.rooms[room].contains_subtile(subtile) {
                    stamps.push((subtile, tile.record.clone(), tile.whole_tile_mask()));
                }
            }
        }
        let origin = self.rooms[room].origin;
        let width = width * 5;
        for (subtile, record, mask) in stamps {
            let local = [subtile[0] - origin[0] * 5, subtile[1] - origin[1] * 5];
            self.stamp(room, local, &record, false);
            if mask != 0 {
                let cells = &mut self.rooms[room].active.as_mut().expect("active").cells;
                for dr in 0..5 {
                    for dc in 0..5 {
                        cells[((local[1] + dr) * width + local[0] + dc) as usize] |= mask;
                    }
                }
            }
        }
    }
}

/// Select maze units inside this room using map and room origins in tiles. Return positions in room
/// subtiles and NPC paths in world subtiles.
pub(crate) fn maze_room_units(
    map_origin: [i32; 2],
    origin: [i32; 2],
    size: [i32; 2],
    units: &[SubPresetUnit],
    paths: &[Option<MapPath>],
) -> (Vec<[i32; 5]>, Vec<Option<MapPath>>) {
    let map_sub = [map_origin[0] * 5, map_origin[1] * 5];
    let room_sub = [origin[0] * 5, origin[1] * 5];
    let [max_x, max_y] = [size[0] * 5, size[1] * 5];
    let mut out = Vec::new();
    let mut out_paths = Vec::new();
    for (k, unit) in units.iter().enumerate() {
        let x = map_sub[0] + unit.position[0] - room_sub[0];
        let y = map_sub[1] + unit.position[1] - room_sub[1];
        if (0..max_x).contains(&x) && (0..max_y).contains(&y) {
            out.push([unit.kind, unit.class_id, unit.mode, x, y]);
            let path = paths.get(k).cloned().flatten();
            out_paths.push(path.map(|pts| pts.into_iter().map(|(action, px, py)| (action, map_sub[0] + px, map_sub[1] + py)).collect()));
        }
    }
    (out, out_paths)
}

/// Copy DS1 objects head first into room subtiles. Blood Moor presets 4 through 7 with file 3 also
/// place Flavie (class 0x10a, mode 1) at the map center.
#[allow(clippy::too_many_arguments)]
fn preset_room_units(
    level: i32,
    origin: [i32; 2],
    size: [i32; 2],
    chunk: [usize; 2],
    def: i32,
    slot: u8,
    units: &[SubPresetUnit],
    paths: &[Option<MapPath>],
    file_size: [i32; 2],
) -> (Vec<[i32; 5]>, Vec<Option<MapPath>>) {
    // The DS1 origin in world subtiles; unit positions are relative to it.
    let map = [
        (origin[0] - chunk[0] as i32 * 8) * 5,
        (origin[1] - chunk[1] as i32 * 8) * 5,
    ];
    let relative = |at: [i32; 2]| [map[0] + at[0] - origin[0] * 5, map[1] + at[1] - origin[1] * 5];
    let inside = |[x, y]: [i32; 2]| (0..size[0] * 5).contains(&x) && (0..size[1] * 5).contains(&y);
    let mut out: Vec<[i32; 5]> = Vec::new();
    let mut out_paths = Vec::new();
    for (k, unit) in units.iter().enumerate() {
        let [x, y] = relative(unit.position);
        if inside([x, y]) {
            out.push([unit.kind, unit.class_id, unit.mode, x, y]);
            let path = paths.get(k).cloned().flatten();
            out_paths.push(path.map(|points| points.into_iter().map(|(action, px, py)| (action, map[0] + px, map[1] + py)).collect()));
        }
    }
    if level == 2 && (4..=7).contains(&def) && slot == 3 {
        let [x, y] = relative([(file_size[0] / 2) * 5, (file_size[1] / 2) * 5]);
        out.push([1, 0x10a, 1, x, y]);
        out_paths.push(None);
    }
    (out, out_paths)
}

pub(crate) fn direction(tile_type: i32) -> i32 {
    if tile_type == 11 {
        DIRECTION_RIGHT
    } else {
        DIRECTION_LEFT
    }
}

/// Digest words in order of counts, tiles, units, grid seed and active room seed.
#[cfg(test)]
pub(crate) fn room_words(room: &MoorRoomTiles, hash: impl Fn(&[u32]) -> u64) -> Vec<u32> {
    let mut words = vec![
        room.floors.len() as u32,
        room.walls.len() as u32,
        room.roofs.len() as u32,
    ];
    for tile in room.floors.iter().chain(&room.walls).chain(&room.roofs) {
        let (index, name) = tile.library_entry();
        let [orientation, main, sub] = tile.key();
        let name: Vec<u32> = name.bytes().map(u32::from).collect();
        words.extend([
            tile.position[0] as u32,
            tile.position[1] as u32,
            tile.tile_type as u32,
            tile.flags,
            main as u32,
            sub as u32,
            orientation as u32,
            index as u32,
            hash(&name) as u32,
        ]);
    }
    words.push(room.units.len() as u32);
    for unit in &room.units {
        words.extend(unit.map(|word| word as u32));
    }
    let (low, high) = room.seed.words();
    words.extend([low, high]);
    match &room.active {
        Some(active) => {
            let (low, high) = active.seed.words();
            words.extend([1, low, high]);
        }
        None => words.push(0),
    }
    words
}
