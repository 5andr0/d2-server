//! Build grids for planned rooms, restarting each room's seed before drawing tiles. Act I outdoor
//! rooms start with floor 0x40002. Two-cell-wide exit paths set neighbor masks for wall
//! orientations. Apply waypoint, shrine and theme substitutions in order, copying units and
//! choosing shadow tiles by rarity. Mark floor and wall borders with bit 4.
//!
//! Preset rooms read (W+1)x(H+1) chunks of the DS1 layers. Adjacent chunks OR the same 0x84 bits
//! into their shared borders, so room order does not affect the result. Upper wall and floor layers
//! carry their index shifted left 18 bits. Keep object presets for population.
//!
//! `Trees.ds1` declares 14 groups but ends after the x coordinate of group 13. Keep all 14 choices
//! in the draw. The remaining fields of the last group rely on the zero-padding assumption in
//! `Words::next_in_buffer`.

use super::{PrimaryBorder, rooms::MoorRooms, unsupported};
use crate::{
    dt1_record::Dt1CollisionRecord,
    preset_resources::{
        COMMON_TILE_MEMBERS, DeclarationSource, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER,
        LEVEL_TYPE_RECORD_SIZE, LEVEL_TYPES_MEMBER, DataSource, MemberDeclaration,
        PRESET_DEF_OFFSET, PRESET_FILE_OFFSET, PRESET_FILL_BLANKS_OFFSET,
        PRESET_KILL_EDGE_OFFSET, PRESET_LOGICALS_OFFSET, PRESET_POPS_OFFSET, PRESET_SCAN_OFFSET,
        act1_town::{
            LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER,
            rooms::{
                tiles::TileDescriptor,
                units::{Inclusion, MonsterTables, Resolved, object_class},
            },
        },
        compiled_rows, invalid_data,
        outdoor_grid::{OutdoorRoomKind, OutdoorRoomPlan},
        read_dt1_records, read_table, word,
    },
    seed::Seed,
};
use std::{collections::{HashMap, hash_map::Entry}, io, rc::Rc, sync::Arc};

const BLOOD_MOOR: usize = 2;
const LEVEL_SUB_MEMBER: &str = r"data\global\excel\lvlsub.bin";
const LEVEL_SUB_RECORD_SIZE: usize = 0x15c;
const LEVEL_TYPE_OFFSET: usize = 0x34;
const SUB_TYPE_OFFSET: usize = 0x38;
const SUB_THEME_OFFSET: usize = 0x3c;
const SUB_WAYPOINT_OFFSET: usize = 0x40;
const SUB_SHRINE_OFFSET: usize = 0x44;
const SUB_FILE: std::ops::Range<usize> = 4..64;
const SUB_CHECK_ALL_OFFSET: usize = 0x40;
const SUB_TRIALS_OFFSET: usize = 0x130;
const SUB_MAX_OFFSET: usize = 0x144;
const FILE_SLOT_SIZE: usize = 60;
const SHADOW_TILE_TYPE: i32 = 13;
const MAX_PROJECT_SLOTS: usize = 32;
const MAX_CANDIDATES: usize = 40;
const FALLBACK_KEY: (i32, i32, i32) = (10, 0, 0);

/// Wall orientation by eight-neighbor occupancy mask.
const WALL_NEIGHBOR_ORIENTATION: [u8; 256] = [
    0x00, 0x00, 0x10, 0x10, 0x00, 0x00, 0x10, 0x10, 0x0e, 0x0e, 0x06, 0x13, 0x0e, 0x0e, 0x06, 0x13,
    0x0f, 0x0f, 0x05, 0x05, 0x0f, 0x0f, 0x15, 0x15, 0x08, 0x08, 0x0a, 0x26, 0x08, 0x08, 0x28, 0x14,
    0x00, 0x00, 0x10, 0x10, 0x00, 0x00, 0x10, 0x10, 0x0e, 0x0e, 0x06, 0x13, 0x0e, 0x0e, 0x06, 0x13,
    0x0f, 0x0f, 0x05, 0x05, 0x0f, 0x0f, 0x15, 0x15, 0x08, 0x08, 0x0a, 0x26, 0x08, 0x08, 0x28, 0x14,
    0x0d, 0x0d, 0x07, 0x07, 0x0d, 0x0d, 0x0d, 0x07, 0x04, 0x04, 0x0b, 0x25, 0x04, 0x04, 0x0b, 0x2b,
    0x03, 0x03, 0x0c, 0x0c, 0x03, 0x03, 0x27, 0x27, 0x09, 0x09, 0x02, 0x2b, 0x09, 0x09, 0x2c, 0x1a,
    0x0d, 0x0d, 0x07, 0x07, 0x0d, 0x0d, 0x0d, 0x07, 0x17, 0x17, 0x29, 0x11, 0x17, 0x17, 0x29, 0x11,
    0x03, 0x03, 0x0c, 0x0c, 0x03, 0x03, 0x27, 0x27, 0x2a, 0x2a, 0x2e, 0x2a, 0x2a, 0x2a, 0x21, 0x1f,
    0x00, 0x00, 0x10, 0x10, 0x00, 0x00, 0x10, 0x10, 0x0e, 0x0e, 0x06, 0x13, 0x0e, 0x0e, 0x06, 0x13,
    0x0f, 0x0f, 0x05, 0x05, 0x0f, 0x0f, 0x15, 0x15, 0x08, 0x08, 0x0a, 0x26, 0x08, 0x08, 0x23, 0x14,
    0x00, 0x00, 0x10, 0x10, 0x00, 0x00, 0x10, 0x10, 0x0e, 0x0e, 0x06, 0x13, 0x0e, 0x0e, 0x06, 0x13,
    0x0f, 0x0f, 0x05, 0x05, 0x0f, 0x0f, 0x15, 0x15, 0x08, 0x08, 0x0a, 0x26, 0x08, 0x08, 0x28, 0x14,
    0x0d, 0x0d, 0x07, 0x07, 0x0d, 0x0d, 0x0d, 0x07, 0x04, 0x04, 0x0b, 0x25, 0x04, 0x04, 0x0b, 0x25,
    0x12, 0x12, 0x23, 0x23, 0x12, 0x12, 0x16, 0x16, 0x24, 0x24, 0x2d, 0x22, 0x24, 0x24, 0x1c, 0x1d,
    0x0d, 0x0d, 0x07, 0x07, 0x0d, 0x0d, 0x0d, 0x07, 0x17, 0x17, 0x29, 0x11, 0x17, 0x17, 0x29, 0x11,
    0x12, 0x12, 0x23, 0x23, 0x12, 0x12, 0x16, 0x16, 0x18, 0x18, 0x19, 0x20, 0x18, 0x18, 0x1e, 0x01,
];

/// Shadow tile selected during a LvlSub stamp.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ShadowTile {
    pub(crate) world_tile: [i32; 2],
    pub(crate) flags: u32,
    pub(crate) descriptor: TileDescriptor,
}

/// Preset unit copied from a LvlSub stamp in room subtiles.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct SubPresetUnit {
    pub(crate) kind: i32,
    pub(crate) class_id: i32,
    pub(crate) mode: i32,
    pub(crate) position: [i32; 2],
}

#[derive(Debug)]
pub(crate) enum RoomGrids {
    Outdoor {
        orientation: Vec<u32>,
        wall: Vec<u32>,
        floor: Vec<u32>,
        shadows: Vec<ShadowTile>,
        units: Vec<SubPresetUnit>,
        /// Applied LvlSub stamps: room cell and group origin.
        placements: Vec<[i32; 4]>,
        seed: Seed,
    },
    Preset {
        file: String,
        walls: Vec<Vec<u32>>,
        orientations: Vec<Vec<u32>>,
        floors: Vec<Vec<u32>>,
        shadow: Vec<u32>,
        /// LvlPrest FillBlanks: the first floor layer fills blank cells.
        fill_blanks: bool,
        /// LvlPrest KillEdge where the room ends on the DS1's far edge (x, y).
        kill_edge: [bool; 2],
        /// The DS1's object presets, head first, in DS1 subtiles.
        units: Vec<SubPresetUnit>,
        /// Per unit, its NPC path in DS1 subtiles.
        paths: Vec<Option<MapPath>>,
        /// The DS1 size in tiles.
        file_size: [i32; 2],
        /// LvlPrest Logicals splits the room into coordinate regions.
        logicals: bool,
        /// For unscanned presets with conditional units, keep every unit and its inclusion rule.
        /// The first room to receive tile data decides which units survive.
        deferred_rules: Option<Vec<Option<Inclusion>>>,
    },
}

/// Room grids and their DT1 slots.
pub(super) struct RoomSource {
    pub(super) grids: RoomGrids,
    pub(super) projects: Arc<TileProjects>,
}

impl RoomGrids {
    /// The canonical word stream of the room's grids, tiles, units and room seed.
    pub(crate) fn words(&self) -> Vec<u32> {
        match self {
            Self::Outdoor {
                orientation,
                wall,
                floor,
                shadows,
                units,
                seed,
                ..
            } => {
                let mut words = vec![0];
                words.extend(orientation.iter().chain(wall).chain(floor));
                words.push(shadows.len() as u32);
                for tile in shadows {
                    words.extend([
                        tile.world_tile[0] as u32,
                        tile.world_tile[1] as u32,
                        tile.flags,
                        tile.descriptor.project_slot as u32,
                        tile.descriptor.record_index as u32,
                    ]);
                }
                words.push(units.len() as u32);
                for unit in units {
                    words.extend([
                        unit.kind as u32,
                        unit.class_id as u32,
                        unit.mode as u32,
                        unit.position[0] as u32,
                        unit.position[1] as u32,
                    ]);
                }
                let (low, high) = seed.words();
                words.extend([low, high]);
                words
            }
            Self::Preset {
                walls,
                orientations,
                floors,
                shadow,
                ..
            } => {
                let mut words = vec![1, walls.len() as u32, floors.len() as u32];
                for (wall, orientation) in walls.iter().zip(orientations) {
                    words.extend(wall.iter().chain(orientation));
                }
                for floor in floors {
                    words.extend(floor);
                }
                words.extend(shadow);
                words
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Grid {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) cells: Vec<u32>,
}

impl Grid {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            cells: vec![0; width * height],
        }
    }

    fn get(&self, x: usize, y: usize) -> u32 {
        self.cells[y * self.width + x]
    }

    fn set(&mut self, x: usize, y: usize, value: u32) {
        self.cells[y * self.width + x] = value;
    }

    fn or(&mut self, x: usize, y: usize, flag: u32) {
        self.cells[y * self.width + x] |= flag;
    }

    /// Set the given bits along all four edges.
    pub(crate) fn or_border(&mut self, flag: u32) {
        let last = self.height - 1;
        for x in 0..self.width {
            self.or(x, 0, flag);
            self.or(x, last, flag);
        }
        for y in 1..self.height {
            self.or(0, y, flag);
            self.or(self.width - 1, y, flag);
        }
    }
}

/// Read DS1 words, returning `None` past the file end.
struct Words<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl Words<'_> {
    fn next(&mut self) -> Option<i32> {
        let word = self
            .bytes
            .get(self.offset..self.offset + 4)
            .map(|word| i32::from_le_bytes(word.try_into().unwrap()));
        self.offset += 4;
        word
    }

    /// Allow reads within 800 bytes of padding after the file. Assume fresh, zeroed storage. Reused
    /// storage could contain older bytes.
    fn next_in_buffer(&mut self) -> Option<i32> {
        let start = self.offset;
        self.offset += 4;
        if start + 4 <= self.bytes.len() {
            return Some(i32::from_le_bytes(self.bytes[start..start + 4].try_into().unwrap()));
        }
        (start + 4 <= self.bytes.len() + LOAD_SLACK).then(|| {
            let mut word = [0; 4];
            for (i, byte) in word.iter_mut().enumerate() {
                *byte = self.bytes.get(start + i).copied().unwrap_or(0);
            }
            i32::from_le_bytes(word)
        })
    }

    fn required(&mut self, name: &str) -> io::Result<i32> {
        self.next()
            .ok_or_else(|| invalid_data(format!("{name}: DS1 ends inside its layers")))
    }
}

/// Padding available beyond the file length.
const LOAD_SLACK: usize = 800;

pub(crate) struct Ds1File {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) walls: Vec<Vec<u32>>,
    pub(crate) orientations: Vec<Vec<u32>>,
    pub(crate) floors: Vec<Vec<u32>>,
    pub(crate) shadow: Vec<u32>,
    /// Object presets in reverse file order because each record is prepended.
    pub(crate) units: Vec<SubPresetUnit>,
    /// Per-unit inclusion rules for LvlPrest files.
    pub(crate) draws: Vec<Option<Inclusion>>,
    /// Substitution groups; a rect with a word past the load buffer is `None`.
    pub(crate) groups: Vec<Option<[i32; 4]>>,
    /// NPC path for each unit in LvlPrest files from DS1 version 14 onward. Points are (action, x,
    /// y) in DS1 subtiles.
    pub(crate) paths: Vec<Option<MapPath>>,
}

/// NPC path points as (action, x, y).
pub(crate) type MapPath = Vec<(i32, i32, i32)>;

/// Decode objects and monsters for every DS1 file and retain substitution groups only for LvlSub.
pub(crate) fn parse_ds1(archives: &mut DataSource, name: &str, bytes: &[u8], sub_file: bool, monsters: &MonsterTables) -> io::Result<Ds1File> {
    let mut words = Words { bytes, offset: 0 };
    let version = words.required(name)?;
    let width = words.required(name)?;
    let height = words.required(name)?;
    let mut act = 0;
    if version >= 8 {
        act = words.required(name)?.clamp(0, 4);
    }
    let tag_type = if version >= 10 {
        words.required(name)?
    } else {
        0
    };
    if version >= 3 {
        for _ in 0..words.required(name)? {
            let rest = bytes
                .get(words.offset..)
                .ok_or_else(|| invalid_data(format!("{name}: DS1 file list overruns")))?;
            let end = rest
                .iter()
                .position(|&byte| byte == 0)
                .ok_or_else(|| invalid_data(format!("{name}: DS1 file list overruns")))?;
            words.offset += end + 1;
        }
    }
    if !(7..=18).contains(&version) || width < 0 || height < 0 {
        return Err(unsupported("unqualified Blood Moor DS1 version"));
    }
    if (9..=13).contains(&version) {
        words.offset += 8;
    }
    let (width, height) = (width as usize, height as usize);
    let cells = (width + 1) * (height + 1);
    let wall_count = words.required(name)?;
    let floor_count = if version >= 16 {
        words.required(name)?
    } else {
        1
    };
    if !(0..=4).contains(&wall_count) || !(0..=2).contains(&floor_count) {
        return Err(invalid_data(format!("{name}: invalid DS1 layer counts")));
    }
    let plane = |words: &mut Words<'_>| -> io::Result<Vec<u32>> {
        (0..cells)
            .map(|_| words.required(name).map(|word| word as u32))
            .collect()
    };
    let mut walls = Vec::new();
    let mut orientations = Vec::new();
    for _ in 0..wall_count {
        walls.push(plane(&mut words)?);
        orientations.push(plane(&mut words)?);
    }
    let mut floors = Vec::new();
    for _ in 0..floor_count {
        floors.push(plane(&mut words)?);
    }
    let shadow = plane(&mut words)?;
    let tagged = matches!(tag_type, 1 | 2);
    if tagged {
        plane(&mut words)?;
    }
    let mut units = Vec::new();
    let mut draws = Vec::new();
    let mut groups = Vec::new();
    // Both LvlSub and LvlPrest files supply object presets.
    {
        for _ in 0..words.required(name)? {
            let kind = words.required(name)?;
            let id = words.required(name)?;
            let x = words.required(name)?;
            let y = words.required(name)?;
            let flags = words.required(name)?;
            if !matches!(kind, 1 | 2) || version <= 5 {
                return Err(unsupported(format!("unqualified Blood Moor DS1 preset unit {kind} {id} act {act} in {name}")));
            }
            // Skip units with flag bit 0 set, including those in the Worldstone Chamber's
            // wstone01.ds1.
            if !sub_file && flags & 1 != 0 {
                continue;
            }
            let (kind, class_id, mode) = if kind == 1 {
                // Unit type 1: the MonPreset record of the file's act, with the act 2 and act 4
                // object remaps; monsters take mode 1.
                match monsters.resolve(act as usize, id)? {
                    None => continue,
                    Some(Resolved::Object(class_id)) => (2, class_id, 0),
                    Some(Resolved::Monster(class_id)) => {
                        // LvlSub stamps copy their units without the conditional level draw.
                        if sub_file && monsters.is_conditional(class_id) {
                            return Err(unsupported(format!("conditional LvlSub preset monster {class_id} in {name}")));
                        }
                        (1, class_id, 1)
                    }
                }
            } else {
                let Some(class_id) = object_class(archives, version, act as usize, id)? else {
                    continue;
                };
                (2, class_id, 0)
            };
            if class_id >= 0 {
                // Conditional classes use a level-seed draw to decide inclusion.
                let rule = match (sub_file, kind) {
                    (true, _) => None,
                    (false, 1) => monsters.inclusion(class_id),
                    (false, _) => Inclusion::for_object(class_id),
                };
                draws.insert(0, rule);
                units.insert(
                    0,
                    SubPresetUnit {
                        kind,
                        class_id,
                        mode,
                        position: [x, y],
                    },
                );
            }
        }
    }
    let mut paths = vec![None; units.len()];
    {
        if version >= 12 && tagged {
            if version >= 18 {
                words.offset += 4;
            }
            // A LvlPrest file reads its groups only to reach the NPC paths.
            let count = if sub_file { words.required(name)? } else { words.next_in_buffer().unwrap_or(0) };
            for _ in 0..count.max(0) {
                let rect = [(); 4].map(|_| words.next_in_buffer());
                if version >= 13 {
                    words.next_in_buffer();
                }
                groups.push(
                    rect.iter()
                        .all(Option::is_some)
                        .then(|| rect.map(Option::unwrap)),
                );
            }
        }
        // DS1 version 14 adds paths keyed by unit position. Each point stores x and y, plus an
        // action from version 15 onward (otherwise 1). Attach each nonempty path to the first
        // matching unit in head-first order.
        if !sub_file && version >= 14 {
            let count = words.next_in_buffer().unwrap_or(0);
            'paths: for _ in 0..count.max(0) {
                let (Some(points), Some(x), Some(y)) = (words.next_in_buffer(), words.next_in_buffer(), words.next_in_buffer()) else {
                    break;
                };
                let mut list = Vec::new();
                for _ in 0..points.max(0) {
                    let (Some(px), Some(py)) = (words.next_in_buffer(), words.next_in_buffer()) else {
                        break 'paths;
                    };
                    let action = if version >= 15 {
                        match words.next_in_buffer() {
                            Some(action) => action,
                            None => break 'paths,
                        }
                    } else {
                        1
                    };
                    list.push((action, px, py));
                }
                if list.is_empty() {
                    continue;
                }
                if let Some(k) = units.iter().position(|unit: &SubPresetUnit| unit.position == [x, y]) {
                    paths[k] = Some(list);
                }
            }
        }
    }
    Ok(Ds1File {
        width,
        height,
        walls,
        orientations,
        floors,
        shadow,
        units,
        draws,
        groups,
        paths,
    })
}

/// The units of a preset room's DS1 and, for an unscanned preset with conditional units, the
/// inclusion rules its first activated room decides.
type IncludedUnits = (Vec<SubPresetUnit>, Vec<Option<MapPath>>, Option<Vec<Option<Inclusion>>>);

/// For scanned presets, test conditional units head first against the anchor's recorded level
/// draws. When Scan and Pops are both zero, defer those decisions to the first room's tile pass and
/// use its seed instead.
fn included_units(
    file: &Ds1File,
    name: &str,
    plan: &OutdoorRoomPlan,
    source_cell: [usize; 2],
    scanned: bool,
) -> io::Result<IncludedUnits> {
    if file.draws.iter().all(Option::is_none) {
        return Ok((file.units.clone(), file.paths.clone(), None));
    }
    if !scanned {
        return Ok((file.units.clone(), file.paths.clone(), Some(file.draws.clone())));
    }
    let recorded = plan
        .preset_draws
        .iter()
        .find(|(cell, _)| *cell == source_cell)
        .map(|(_, draws)| draws.as_slice())
        .ok_or_else(|| unsupported(format!("{name}: conditional preset units without BuildPresetArea draws")))?;
    let mut lows = recorded.iter();
    let (units, paths) = decide_units(&file.units, &file.draws, &file.paths, || {
        lows.next()
            .copied()
            .ok_or_else(|| invalid_data(format!("{name}: fewer level draws than conditional units")))
    })?;
    if lows.next().is_some() {
        return Err(invalid_data(format!("{name}: more level draws than conditional units")));
    }
    Ok((units, paths, None))
}

/// Consume one low word per conditional unit in head-first order.
pub(crate) fn decide_units(
    units: &[SubPresetUnit],
    rules: &[Option<Inclusion>],
    paths: &[Option<MapPath>],
    mut low: impl FnMut() -> io::Result<u32>,
) -> io::Result<(Vec<SubPresetUnit>, Vec<Option<MapPath>>)> {
    let mut kept = Vec::with_capacity(units.len());
    let mut kept_paths = Vec::with_capacity(units.len());
    for ((unit, rule), path) in units.iter().zip(rules).zip(paths) {
        let keep = match rule {
            None => true,
            Some(rule) => rule.accepts_low(low()?),
        };
        if keep {
            kept.push(*unit);
            kept_paths.push(path.clone());
        }
    }
    Ok((kept, kept_paths))
}

/// One loaded LvlSub row and its substitution groups.
struct SubRow {
    file: String,
    check_all: bool,
    trials: [i32; 5],
    max: [i32; 5],
    walls: Vec<Grid>,
    orientations: Vec<Grid>,
    floor: Option<Grid>,
    shadow: Grid,
    units: Vec<SubPresetUnit>,
    groups: Vec<Option<[i32; 4]>>,
}

struct SubTable<'a> {
    monsters: MonsterTables,
    rows: &'a [[u8; LEVEL_SUB_RECORD_SIZE]],
    archive: String,
    loaded: HashMap<usize, Rc<SubRow>>,
}

impl SubTable<'_> {
    /// Find the first row of the requested subtype.
    fn line(&self, sub_type: i32) -> io::Result<usize> {
        self.rows
            .iter()
            .position(|row| i32::from_le_bytes(word(row, 0)) == sub_type)
            .ok_or_else(|| unsupported("missing Blood Moor LvlSub type"))
    }

    fn load(&mut self, index: usize, archives: &mut DataSource) -> io::Result<Rc<SubRow>> {
        if let Some(row) = self.loaded.get(&index) {
            return Ok(row.clone());
        }
        let raw = self
            .rows
            .get(index)
            .ok_or_else(|| unsupported("Blood Moor LvlSub mask runs past the table"))?;
        let declaration = MemberDeclaration::from_slot(
            &raw[SUB_FILE],
            DeclarationSource::TableSlot {
                table: LEVEL_SUB_MEMBER,
                archive: self.archive.clone(),
                ordinal: index as i32,
                slot: 0,
            },
            true,
        )?;
        let (member, bytes) = declaration.read_bytes(archives)?;
        let file = parse_ds1(archives, &member.name, &bytes, true, &self.monsters)?;
        if file.groups.is_empty() {
            return Err(invalid_data(format!(
                "{}: LvlSub DS1 has no groups",
                member.name
            )));
        }
        let (width, height) = (file.width + 1, file.height + 1);
        let grid = |cells: Vec<u32>| Grid {
            width,
            height,
            cells,
        };
        let mut walls: Vec<Grid> = file.walls.into_iter().map(grid).collect();
        for (layer, wall) in walls.iter_mut().enumerate().skip(1) {
            wall.cells
                .iter_mut()
                .for_each(|cell| *cell |= (layer as u32) << 18);
        }
        let ints =
            |offset: usize| std::array::from_fn(|k| i32::from_le_bytes(word(raw, offset + 4 * k)));
        let row = Rc::new(SubRow {
            file: member.name,
            check_all: i32::from_le_bytes(word(raw, SUB_CHECK_ALL_OFFSET)) != 0,
            trials: ints(SUB_TRIALS_OFFSET),
            max: ints(SUB_MAX_OFFSET),
            walls,
            orientations: file.orientations.into_iter().map(grid).collect(),
            floor: file.floors.into_iter().next().map(grid),
            shadow: grid(file.shadow),
            units: file.units,
            groups: file.groups,
        });
        self.loaded.insert(index, row.clone());
        Ok(row)
    }
}

/// Room DT1 slots and their tile lookup chains, shared by every room with the same slots.
pub(crate) struct TileProjects {
    slots: Vec<TileFile>,
    candidates: HashMap<(i32, i32, i32), Vec<(TileDescriptor, i32)>>,
}

/// One loaded DT1 resource, shared by every room slot that declares it.
#[derive(Clone)]
pub(crate) struct TileFile {
    /// Lower-case archive member name.
    pub(super) name: Arc<str>,
    pub(super) records: Arc<Vec<Dt1CollisionRecord>>,
}

/// A tile record and the shared DT1 resource containing it.
#[derive(Clone)]
pub(super) struct TileRecord {
    pub(super) file: TileFile,
    pub(super) index: usize,
}

impl TileRecord {
    pub(super) fn get(&self) -> &Dt1CollisionRecord {
        &self.file.records[self.index]
    }

    /// Compare by resource and record identity.
    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.file.records, &other.file.records) && self.index == other.index
    }
}

pub(crate) type Dt1Cache = HashMap<String, TileFile>;

impl TileProjects {
    fn load(
        level_type: &[u8; LEVEL_TYPE_RECORD_SIZE],
        type_archive: &str,
        dt1_mask: u32,
        cache: &mut Dt1Cache,
        archives: &mut DataSource,
    ) -> io::Result<Self> {
        Self::load_for_type(BLOOD_MOOR as i32, level_type, type_archive, dt1_mask, cache, archives)
    }

    pub(crate) fn load_for_type(
        level_type_id: i32,
        level_type: &[u8; LEVEL_TYPE_RECORD_SIZE],
        type_archive: &str,
        dt1_mask: u32,
        cache: &mut Dt1Cache,
        archives: &mut DataSource,
    ) -> io::Result<Self> {
        let mut declarations = Vec::new();
        for slot in 0..u32::BITS as usize {
            if dt1_mask & (1 << slot) != 0 {
                let start = slot * FILE_SLOT_SIZE;
                declarations.push(MemberDeclaration::from_slot(
                    &level_type[start..start + FILE_SLOT_SIZE],
                    DeclarationSource::TableSlot {
                        table: LEVEL_TYPES_MEMBER,
                        archive: type_archive.to_owned(),
                        ordinal: level_type_id,
                        slot,
                    },
                    true,
                )?);
            }
        }
        declarations.extend(COMMON_TILE_MEMBERS.map(|name| MemberDeclaration {
            raw_name: None,
            name: name.to_owned(),
            source: DeclarationSource::CommonTileLibrary,
        }));
        if declarations.len() > MAX_PROJECT_SLOTS {
            return Err(invalid_data(
                "Blood Moor room exceeds the native DT1 slot count",
            ));
        }
        let mut candidates: HashMap<_, Vec<_>> = HashMap::new();
        let mut slots = Vec::with_capacity(declarations.len());
        for (project_slot, declaration) in declarations.into_iter().enumerate() {
            let key = declaration.name.to_ascii_lowercase();
            let file = match cache.get(&key) {
                Some(file) => file.clone(),
                None => {
                    let file = TileFile {
                        name: key.as_str().into(),
                        records: Arc::new(read_dt1_records(archives, declaration)?.1),
                    };
                    cache.insert(key, file.clone());
                    file
                }
            };
            let records = file.records.clone();
            slots.push(file);
            // Prepend tiles in file order, then visit slots in order until 40 candidates have been
            // collected.
            for record in records.iter().rev() {
                let choices = candidates
                    .entry((record.orientation, record.main, record.sub))
                    .or_default();
                if choices.len() < MAX_CANDIDATES {
                    choices.push((
                        TileDescriptor {
                            project_slot,
                            record_index: record.index,
                        },
                        record.rarity,
                    ));
                }
            }
        }
        Ok(Self { slots, candidates })
    }

    pub(super) fn record(&self, descriptor: TileDescriptor) -> TileRecord {
        TileRecord {
            file: self.slots[descriptor.project_slot].clone(),
            index: descriptor.record_index,
        }
    }

    /// Return the selected tile's library record.
    pub(super) fn find_record(
        &self,
        seed: &mut Seed,
        tile_type: i32,
        flags: u32,
    ) -> io::Result<TileRecord> {
        self.find(seed, tile_type, flags)
            .map(|descriptor| self.record(descriptor))
    }

    /// Choose by rarity. If the key is missing, use the first fallback tile.
    fn find(&self, seed: &mut Seed, tile_type: i32, flags: u32) -> io::Result<TileDescriptor> {
        let (main, sub) = if flags != 0 {
            (((flags >> 20) & 0x3f) as i32, i32::from((flags >> 8) as u8))
        } else {
            (0, 0)
        };
        let Some(choices) = self.candidates.get(&(tile_type, main, sub)) else {
            return self
                .candidates
                .get(&FALLBACK_KEY)
                .and_then(|choices| choices.first())
                .map(|&(descriptor, _)| descriptor)
                .ok_or_else(|| invalid_data("Blood Moor DT1 lookup has no (10,0,0) fallback"));
        };
        let total = choices.iter().try_fold(0_i32, |sum, &(_, rarity)| {
            sum.checked_add(rarity).filter(|_| rarity >= 0)
        });
        let total = total.ok_or_else(|| invalid_data("invalid Blood Moor DT1 rarity sum"))?;
        let mut left = seed.draw_below(total) as i64 + 1;
        let mut index = 0;
        if total != 0 {
            while choices.len() > 1 && left > 0 {
                left -= i64::from(choices[index].1);
                index += 1;
            }
            index = index.saturating_sub(1);
        }
        Ok(choices[index].0)
    }
}

pub struct OutdoorRoom<'a> {
    pub origin: [i32; 2],
    pub size: [usize; 2],
    seed: Seed,
    projects: &'a TileProjects,
    orientation: Grid,
    wall: Grid,
    floor: Grid,
    shadows: Vec<ShadowTile>,
    units: Vec<SubPresetUnit>,
    placements: Vec<[i32; 4]>,
}

impl OutdoorRoom<'_> {
    /// Check whether a substitution group fits without overlapping existing tiles.
    fn fits(&self, [x, y]: [usize; 2], [gx, gy, gw, gh]: [i32; 4], sub: &SubRow) -> bool {
        for dy in 0..gh as usize {
            for dx in 0..gw as usize {
                let (sx, sy) = (gx as usize + dx, gy as usize + dy);
                let floor = sub.floor.as_ref().map_or(0, |grid| grid.get(sx, sy));
                let wall = sub.walls.first().map_or(0, |grid| grid.get(sx, sy));
                if floor & 2 != 0 || wall & 1 != 0 {
                    let room_floor = self.floor.get(x + dx, y + dy);
                    if room_floor & 0x3f0ff00 != 0 || room_floor & 2 == 0 {
                        return false;
                    }
                    if self.wall.get(x + dx, y + dy) & 1 != 0 {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Stamp the selected layers and copy preset units into room coordinates.
    fn apply(
        &mut self,
        [x, y]: [usize; 2],
        [gx, gy, gw, gh]: [i32; 4],
        sub: &SubRow,
    ) -> io::Result<()> {
        self.placements.push([x as i32, y as i32, gx, gy]);
        for row in 0..gh as usize {
            for col in 0..gw as usize {
                let (sx, sy) = (gx as usize + col, gy as usize + row);
                let floor = sub.floor.as_ref().map_or(0, |grid| grid.get(sx, sy));
                if floor & 2 != 0 {
                    self.floor.set(x + col, y + row, floor | 0x80);
                }
                // The room holds one wall layer; higher sub layers find no room grid.
                if let (Some(wall), Some(orientation)) =
                    (sub.walls.first(), sub.orientations.first())
                {
                    let flags = wall.get(sx, sy);
                    if flags & 1 != 0 {
                        self.wall.set(x + col, y + row, flags);
                    }
                    let flags = orientation.get(sx, sy);
                    if flags != 0 {
                        self.orientation.set(x + col, y + row, flags);
                    }
                }
                let shadow = sub.shadow.get(sx, sy);
                if shadow & 0x800_0000 != 0 {
                    let descriptor =
                        self.projects
                            .find(&mut self.seed, SHADOW_TILE_TYPE, shadow)?;
                    self.shadows.push(ShadowTile {
                        world_tile: [
                            self.origin[0] + (x + col) as i32,
                            self.origin[1] + (y + row) as i32,
                        ],
                        flags: shadow,
                        descriptor,
                    });
                }
            }
        }
        let [x0, y0, w, h] = [gx * 5, gy * 5, gw * 5, gh * 5];
        for unit in &sub.units {
            let [px, py] = unit.position;
            if px > x0 && py > y0 && px < w + x0 && py < h + y0 {
                self.units.push(SubPresetUnit {
                    position: [px - x0 + x as i32 * 5, py - y0 + y as i32 * 5],
                    ..*unit
                });
            }
        }
        Ok(())
    }

    /// Try random groups up to the row limit. A trial count of -1 shuffles all positions before
    /// searching.
    fn do_not_check_all(&mut self, sub: &SubRow, index: usize) -> io::Result<()> {
        let max = sub.max[index];
        if sub.groups.is_empty() || max <= 0 {
            return Ok(());
        }
        for _ in 0..max {
            let picked = self.seed.draw_below(sub.groups.len() as i32) as usize;
            let group = sub.groups[picked].ok_or_else(|| {
                unsupported(format!(
                    "LvlSub group read past the DS1 end (unresolved heap bytes): {} group {picked} of {}",
                    sub.file,
                    sub.groups.len()
                ))
            })?;
            let free = [
                self.size[0] as i32 - group[2],
                self.size[1] as i32 - group[3],
            ];
            if free[0] < 1 || free[1] < 1 {
                continue;
            }
            let trials = sub.trials[index];
            if trials == -1 {
                let total = free[0] * free[1];
                let mut positions: Vec<[i32; 2]> =
                    (0..total).map(|i| [i % free[0], i / free[0]]).collect();
                for _ in 0..total {
                    let a = self.seed.draw_below(total) as usize;
                    let b = self.seed.draw_below(total) as usize;
                    positions.swap(a, b);
                }
                if let Some(&[px, py]) = positions
                    .iter()
                    .find(|&&[px, py]| self.fits([px as usize + 1, py as usize + 1], group, sub))
                {
                    self.apply([px as usize + 1, py as usize + 1], group, sub)?;
                }
            } else {
                for _ in 0..trials.max(0) {
                    let px = self.seed.draw_below(free[0]) as usize + 1;
                    let py = self.seed.draw_below(free[1]) as usize + 1;
                    if self.fits([px, py], group, sub) {
                        self.apply([px, py], group, sub)?;
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Apply waypoint, shrine and theme substitutions selected by the room flags.
    fn sub_type_pass(
        &mut self,
        subs: &mut SubTable<'_>,
        archives: &mut DataSource,
        lookup: i32,
        index: i32,
        mut mask: u32,
    ) -> io::Result<()> {
        if lookup == -1 || mask == 0 {
            return Ok(());
        }
        let index = usize::try_from(index)
            .ok()
            .filter(|&index| index < 5)
            .ok_or_else(|| unsupported("unqualified Blood Moor LvlSub theme"))?;
        let mut line = subs.line(lookup)?;
        while mask != 0 {
            if mask & 1 != 0 {
                let sub = subs.load(line, archives)?;
                if sub.check_all {
                    return Err(unsupported("unqualified Blood Moor CheckAll substitution"));
                }
                self.do_not_check_all(&sub, index)?;
            }
            mask >>= 1;
            line += 1;
        }
        Ok(())
    }
}

/// Mark a two-cell-wide path with bit 1.
fn draw_edge(cells: &mut Grid, [x0, y0]: [i32; 2], [x1, y1]: [i32; 2], origin: [i32; 2]) {
    const WIDTH: i32 = 2;
    let (width, height) = (cells.width as i32, cells.height as i32);
    let inside = |x: i32, y: i32| {
        x >= origin[0] && y >= origin[1] && x < origin[0] + width && y < origin[1] + height
    };
    let mut points = Vec::new();
    let (mut x, mut y) = (x0, y0);
    let (dx, dy) = ((x1 - x0).abs(), (y1 - y0).abs());
    let (step_x, step_y) = ((x1 - x0).signum().max(-1), (y1 - y0).signum());
    let step_x = if x1 < x0 { -1 } else { step_x.max(1) };
    let step_y = if y1 < y0 { -1 } else { step_y.max(1) };
    let mut error = 0;
    if dx < dy {
        points.extend((0..WIDTH).map(|i| [x + i, y]));
        for _ in 0..dy {
            y += step_y;
            error += dx;
            if error > dy {
                x += step_x;
                error -= dy;
            }
            points.extend((0..WIDTH).map(|i| [x + i, y]));
        }
    } else {
        points.extend((0..WIDTH).map(|i| [x, y + i]));
        for _ in 0..dx {
            x += step_x;
            error += dy;
            if error > dx {
                y += step_y;
                error -= dx;
            }
            points.extend((0..WIDTH).map(|i| [x, y + i]));
        }
    }
    for [px, py] in points {
        if inside(px, py) {
            cells.or((px - origin[0]) as usize, (py - origin[1]) as usize, 1);
        }
    }
}

/// Derive wall orientations from the surrounding path cells.
fn wall_orientations(cells: &Grid, floor: &mut Grid, [width, height]: [usize; 2]) {
    for x in 1..=width + 1 {
        for row in (1..=height + 1).rev() {
            let at = |dx: usize, dy: usize| cells.get(x + dx - 1, row + dy - 1) != 0;
            if !at(1, 1) {
                continue;
            }
            // Bits 7..0: (x+1,r-1) (x+1,r) (x+1,r+1) (x,r-1) (x,r+1) (x-1,r-1) (x-1,r) (x-1,r+1).
            let neighbors = [
                at(2, 0),
                at(2, 1),
                at(2, 2),
                at(1, 0),
                at(1, 2),
                at(0, 0),
                at(0, 1),
                at(0, 2),
            ];
            let mask = neighbors
                .iter()
                .fold(0_usize, |mask, &set| mask << 1 | usize::from(set));
            let orientation = WALL_NEIGHBOR_ORIENTATION[mask];
            if mask != 0 && orientation != 0 {
                floor.set(x - 1, row - 1, u32::from(orientation) << 8 | 0x82);
            }
        }
    }
}

impl PrimaryBorder {
    /// Initialize grids for every room in plan order.
    pub(crate) fn init_room_grids(
        &self,
        rooms: &MoorRooms,
        archives: &mut DataSource,
    ) -> io::Result<Vec<RoomGrids>> {
        Ok(self
            .room_sources(rooms, archives)?
            .into_iter()
            .map(|source| source.grids)
            .collect())
    }

    /// Initialize grids and load DT1 slots in plan order.
    pub(super) fn room_sources(
        &self,
        rooms: &MoorRooms,
        archives: &mut DataSource,
    ) -> io::Result<Vec<RoomSource>> {
        // Act II and III outdoor rooms have no exit paths to draw.
        let paths = match &self.exit_links {
            Some(links) => &links.paths[..],
            None if self.desert() || self.jungle() || self.placement.level == 0x27 || self.placement.level >= 0x67 => &[][..],
            None => return Err(unsupported("Blood Moor room grids require the exit links")),
        };
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let level_rows =
            compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
        let level = level_rows
            .get(self.placement.level as usize)
            .ok_or_else(|| unsupported("leveldefs.bin has no wilderness level row"))?;
        let field = |offset| i32::from_le_bytes(word(level, offset));
        // The level type determines whether empty floors receive a flag.
        let empty_floor = match field(LEVEL_TYPE_OFFSET) {
            2 | 0x1d | 0x1e => 0,
            0x10 => 0x100,
            0x15 => 0x120000,
            0x16 => 0x100000,
            0x1b => 0xa0_0000,
            0x1c => 0x160_0000,
            0x1f => if self.placement.level == 0x75 { 0x60_0000 } else { 0 },
            _ => return Err(unsupported("unqualified outdoor LevelType")),
        };
        // Only Act I wilderness levels (1..0x27) draw these paths.
        let act1 = (1..0x27).contains(&self.placement.level);
        let types = read_table(archives, LEVEL_TYPES_MEMBER)?;
        let type_rows = compiled_rows::<LEVEL_TYPE_RECORD_SIZE>(&types.bytes, LEVEL_TYPES_MEMBER)?;
        let level_type = &type_rows[field(LEVEL_TYPE_OFFSET) as usize];
        let subs_source = read_table(archives, LEVEL_SUB_MEMBER)?;
        let mut subs = SubTable {
            monsters: MonsterTables::read(archives)?,
            rows: compiled_rows::<LEVEL_SUB_RECORD_SIZE>(&subs_source.bytes, LEVEL_SUB_MEMBER)?,
            archive: subs_source.archive.clone(),
            loaded: HashMap::new(),
        };
        let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
        let preset_rows =
            compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?;
        let mut dt1_cache = Dt1Cache::new();
        let mut projects_cache: HashMap<u32, Arc<TileProjects>> = HashMap::new();
        let mut preset_files: HashMap<String, Rc<Ds1File>> = HashMap::new();

        let mut out = Vec::with_capacity(rooms.plan.rooms.len());
        for room in &rooms.plan.rooms {
            let size = room.size.map(|axis| axis as usize);
            let valid_size = match room.kind {
                OutdoorRoomKind::Outdoor { .. } => room.size == [8, 8],
                OutdoorRoomKind::Preset { .. } => {
                    (1..=8).contains(&room.size[0]) && (1..=8).contains(&room.size[1])
                }
            };
            if !valid_size {
                return Err(unsupported("unqualified Blood Moor room size"));
            }
            let (grid_width, grid_height) = (size[0] + 1, size[1] + 1);
            let projects = match projects_cache.entry(room.dt1_mask) {
                Entry::Occupied(shared) => Arc::clone(shared.get()),
                Entry::Vacant(slot) => {
                    let loaded = TileProjects::load(level_type, &types.archive, room.dt1_mask, &mut dt1_cache, archives)?;
                    Arc::clone(slot.insert(Arc::new(loaded)))
                }
            };
            let grids = match &room.kind {
                &OutdoorRoomKind::Outdoor {
                    substitution_mask, ..
                } => {
                    let mut grids = OutdoorRoom {
                        origin: room.origin,
                        size,
                        seed: Seed::from_initial(room.initial_seed),
                        projects: &projects,
                        orientation: Grid::new(grid_width, grid_height),
                        wall: Grid::new(grid_width, grid_height),
                        floor: Grid::new(grid_width, grid_height),
                        shadows: Vec::new(),
                        units: Vec::new(),
                        placements: Vec::new(),
                    };
                    for y in 0..8 {
                        for x in 0..8 {
                            grids.floor.set(x, y, 0x40002);
                        }
                    }
                    if act1 {
                        let mut cells = Grid::new(size[0] + 3, size[1] + 3);
                        let origin = [room.origin[0] - 1, room.origin[1] - 1];
                        for path in paths {
                            for edge in path.vertices.windows(2) {
                                draw_edge(&mut cells, edge[0], edge[1], origin);
                            }
                        }
                        wall_orientations(&cells, &mut grids.floor, size);
                    }
                    let waypoints = room.flags >> 16 & 3;
                    let shrines = room.flags >> 12 & 0xf;
                    grids.sub_type_pass(
                        &mut subs,
                        archives,
                        field(SUB_WAYPOINT_OFFSET),
                        0,
                        waypoints,
                    )?;
                    grids.sub_type_pass(
                        &mut subs,
                        archives,
                        field(SUB_SHRINE_OFFSET),
                        0,
                        shrines,
                    )?;
                    grids.sub_type_pass(
                        &mut subs,
                        archives,
                        field(SUB_TYPE_OFFSET),
                        field(SUB_THEME_OFFSET),
                        substitution_mask,
                    )?;
                    if empty_floor != 0 {
                        for y in 0..grid_height {
                            for x in 0..grid_width {
                                if grids.floor.get(x, y) & 0x3f0ff80 == 0 {
                                    grids.floor.or(x, y, empty_floor);
                                }
                            }
                        }
                    }
                    grids.wall.or_border(4);
                    grids.floor.or_border(4);
                    RoomGrids::Outdoor {
                        orientation: grids.orientation.cells,
                        wall: grids.wall.cells,
                        floor: grids.floor.cells,
                        shadows: grids.shadows,
                        units: grids.units,
                        placements: grids.placements,
                        seed: grids.seed,
                    }
                }
                &OutdoorRoomKind::Preset {
                    def,
                    committed_slot,
                    chunk,
                    ..
                } => {
                    let raw = preset_rows
                        .get(def as usize)
                        .filter(|raw| i32::from_le_bytes(word(&raw[..], PRESET_DEF_OFFSET)) == def)
                        .ok_or_else(|| unsupported("missing Blood Moor preset row"))?;
                    let slot = usize::from(committed_slot);
                    if slot >= 6 {
                        return Err(unsupported("unqualified Blood Moor preset slot"));
                    }
                    let start = PRESET_FILE_OFFSET + slot * FILE_SLOT_SIZE;
                    let declaration = MemberDeclaration::from_slot(
                        &raw[start..start + FILE_SLOT_SIZE],
                        DeclarationSource::TableSlot {
                            table: LEVEL_PRESETS_MEMBER,
                            archive: presets.archive.clone(),
                            ordinal: def,
                            slot,
                        },
                        true,
                    )?;
                    let name = declaration.name.clone();
                    let file = match preset_files.get(&name.to_ascii_lowercase()) {
                        Some(file) => file.clone(),
                        None => {
                            let (member, bytes) = declaration.read_bytes(archives)?;
                            let file = Rc::new(parse_ds1(archives, &member.name, &bytes, false, &subs.monsters)?);
                            preset_files.insert(name.to_ascii_lowercase(), file.clone());
                            file
                        }
                    };
                    let stride = file.width + 1;
                    let [px, py] = chunk.map(|axis| axis * 8);
                    if px + grid_width > stride || py + grid_height > file.height + 1 {
                        return Err(invalid_data(format!("{name}: room chunk outside the DS1")));
                    }
                    let view = |plane: &[u32]| Grid {
                        width: grid_width,
                        height: grid_height,
                        cells: (0..grid_height)
                            .flat_map(|y| {
                                plane[(py + y) * stride + px..][..grid_width]
                                    .iter()
                                    .copied()
                            })
                            .collect(),
                    };
                    let mut walls: Vec<Grid> = file.walls.iter().map(|plane| view(plane)).collect();
                    let orientations: Vec<Grid> =
                        file.orientations.iter().map(|plane| view(plane)).collect();
                    if let Some(first) = walls.first_mut() {
                        first.or_border(0x84);
                    }
                    for (layer, wall) in walls.iter_mut().enumerate().skip(1) {
                        wall.cells
                            .iter_mut()
                            .for_each(|cell| *cell |= (layer as u32) << 18);
                    }
                    let mut floors: Vec<Grid> =
                        file.floors.iter().map(|plane| view(plane)).collect();
                    for (layer, floor) in floors.iter_mut().enumerate() {
                        floor
                            .cells
                            .iter_mut()
                            .for_each(|cell| *cell |= (layer as u32) << 18);
                    }
                    let mut shadow = view(&file.shadow);
                    for floor in &mut floors {
                        floor.or_border(0x84);
                    }
                    shadow.or_border(0x84);
                    let field = |offset| i32::from_le_bytes(word(&raw[..], offset));
                    // Animate cycles client tile frames, including Act IV lava, without changing
                    // collision or room grids.
                    let kill = field(PRESET_KILL_EDGE_OFFSET) != 0;
                    // Only Scan or Pops presets decide unit inclusion at build time.
                    let scanned = field(PRESET_SCAN_OFFSET) != 0 || field(PRESET_POPS_OFFSET) != 0;
                    let (units, paths, deferred_rules) =
                        included_units(&file, &name, &rooms.plan, room.source_cell, scanned)?;
                    RoomGrids::Preset {
                        file: name,
                        walls: walls.into_iter().map(|grid| grid.cells).collect(),
                        orientations: orientations.into_iter().map(|grid| grid.cells).collect(),
                        floors: floors.into_iter().map(|grid| grid.cells).collect(),
                        shadow: shadow.cells,
                        fill_blanks: field(PRESET_FILL_BLANKS_OFFSET) != 0,
                        kill_edge: [
                            kill && px + size[0] == file.width,
                            kill && py + size[1] == file.height,
                        ],
                        units,
                        paths,
                        file_size: [file.width as i32, file.height as i32],
                        logicals: field(PRESET_LOGICALS_OFFSET) != 0,
                        deferred_rules,
                    }
                }
            };
            out.push(RoomSource { grids, projects });
        }
        Ok(out)
    }
}
