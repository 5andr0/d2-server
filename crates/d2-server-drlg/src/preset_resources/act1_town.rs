//! The first Act I outdoor placement list through the Rogue Encampment map allocation.

use super::{
    AuthoredPresetStartSeed, CompiledPresetCatalog, Ds1Grid, LEVEL_PRESETS_MEMBER,
    LEVEL_TYPES_MEMBER, DataSource, MemberDeclaration, PRESET_ANIMATE_OFFSET,
    PRESET_FILL_BLANKS_OFFSET, PRESET_KILL_EDGE_OFFSET, PRESET_OUTDOORS_OFFSET,
    PRESET_POPULATE_OFFSET, PRESET_POPS_OFFSET, PRESET_SCAN_OFFSET, PRESET_SIZE_X_OFFSET,
    PRESET_SIZE_Y_OFFSET, PresetDeclarations, ResourceMember, Seed, ValidatedLevelPreset,
    compiled_rows, invalid_data, io, read_collision_source, read_table, select_seeded_slot, word,
};

pub mod moor_border;
pub mod rooms;
pub use rooms::tiles::cold_room;

pub(crate) const LEVEL_DEFS_MEMBER: &str = r"data\global\excel\leveldefs.bin";
pub(crate) const LEVEL_DEF_RECORD_SIZE: usize = 0x9c;
const ROGUE_ENCAMPMENT: u16 = 1;
const LEVELS: [usize; 5] = [4, 3, 2, ROGUE_ENCAMPMENT as usize, 17];
const PARENT: [usize; 5] = [0, 0, 1, 2, 1];
const MOOR: usize = 2;
const CAMP: usize = 3;
const BURIAL: usize = 4;
// Valid combinations of the camp and Moor directions and flips.
const CAMP_SIDES: [usize; 16] = [0, 1, 9, 19, 21, 24, 30, 31, 33, 39, 41, 53, 54, 56, 62, 63];

/// Game seed state immediately after the monster-region and object-control seed forks.
#[derive(Debug)]
pub(crate) struct GameSeeds {
    pub(crate) wire_game_seed: u32,
    pub(crate) wire_object_seed: u32,
    pub(crate) game_rng: Seed,
}

impl GameSeeds {
    /// Initialize a forced seed after the caller has handled the configuration sentinel.
    pub(crate) fn from_forced(seed: u32) -> Self {
        Self::after_roll_seed(seed, Seed::from_words(seed, 666))
    }

    /// Accept the resolved wire word and game stream, which can differ.
    pub(crate) fn after_roll_seed(wire_game_seed: u32, mut game_rng: Seed) -> Self {
        // Monster-region work uses a separate seed fork. Object control consumes the next draw.
        game_rng.draw();
        let wire_object_seed = game_rng.draw();
        Self {
            wire_game_seed,
            wire_object_seed,
            game_rng,
        }
    }
}

#[derive(Debug)]
pub(crate) struct TableSource {
    pub(crate) archive: String,
    pub(crate) record_count: usize,
}

#[derive(Debug)]
pub(crate) struct TownLevelDefinition {
    pub(crate) source: TableSource,
    pub(crate) depend: i32,
    pub(crate) vis: [i32; 8],
    pub(crate) warp: [i32; 8],
    pub(crate) position: bool,
}

#[derive(Debug)]
pub(crate) struct TownPresetDefinition {
    pub(crate) room_def: i32,
    pub(crate) source: TableSource,
    pub(crate) files: i32,
    pub(crate) scan: bool,
    pub(crate) pops: i32,
    pub(crate) populate: bool,
    pub(crate) outdoors: bool,
    pub(crate) animate: bool,
    pub(crate) kill_edge: bool,
    pub(crate) fill_blanks: bool,
    pub(crate) dt1_mask: u32,
}

#[derive(Debug)]
pub(crate) struct TownMap {
    pub(crate) town_level: TownLevel,
    pub(crate) preset: ValidatedLevelPreset,
    pub(crate) level_definition: TownLevelDefinition,
    pub(crate) preset_definition: TownPresetDefinition,
    pub(crate) level_types: TableSource,
    pub(crate) file_slot: usize,
    /// Origin and size in world tiles from the accepted placement list.
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
    /// Logical DS1 extent before adding the padding row and column.
    pub(crate) map_size: [i32; 2],
    pub(crate) member: ResourceMember,
    pub(crate) grid: Ds1Grid<'static>,
    /// Ordered declarations under Dt1Mask, followed by the common project members.
    pub(crate) dt1: Vec<MemberDeclaration>,
    pub(crate) drlg_start_seed: u32,
    pub(crate) level_reset_seed: Seed,
    pub(crate) preliminary_file_slot: Option<usize>,
    pub(crate) map_file_candidate: usize,
    /// Level stream after map allocation and before room subdivision.
    pub(crate) post_map_seed: Seed,
}

/// Resolve an Act I plan from the low word of the initial game seed.
pub(crate) fn load(
    archives: &mut DataSource,
    expansion: bool,
    map_seed: u32,
    difficulty: u8,
) -> io::Result<TownMap> {
    if difficulty > 2 {
        return Err(invalid_data(format!("invalid Act I difficulty {difficulty}")));
    }

    let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
    let rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?;
    let (list, drlg_start_seed) = PlacementList::from_act(rows, difficulty, map_seed)?;

    load_map(
        archives,
        expansion,
        &definitions.archive,
        rows,
        list.rects[CAMP],
        list.sides[CAMP].dir,
        drlg_start_seed,
        TownLevel::ROGUE_ENCAMPMENT,
    )
}

/// A preset town level and the outdoor level its first placement list links to it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TownLevel {
    pub(crate) id: u16,
    pub(crate) link: i32,
}

impl TownLevel {
    pub(crate) const ROGUE_ENCAMPMENT: Self = Self { id: ROGUE_ENCAMPMENT, link: 2 };
    pub(crate) const LUT_GHOLEIN: Self = Self { id: 0x28, link: 0x29 };
    pub(crate) const KURAST_DOCKTOWN: Self = Self { id: 0x4b, link: 0x4c };
    pub(crate) const PANDEMONIUM_FORTRESS: Self = Self { id: 0x67, link: 0x68 };
    pub(crate) const HARROGATH: Self = Self { id: 0x6d, link: 0x6e };
}

// Both placement boundaries use the same physical-slot handoff and independent phase resets.
fn load_map(
    archives: &mut DataSource,
    expansion: bool,
    definitions_archive: &str,
    rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
    Rect { origin, size }: Rect,
    file_slot: usize,
    drlg_start_seed: u32,
    level: TownLevel,
) -> io::Result<TownMap> {
    let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    let types = read_table(archives, LEVEL_TYPES_MEMBER)?;
    let catalog = CompiledPresetCatalog::parse(&types.bytes, &presets.bytes)?;
    let town = rows
        .get(usize::from(level.id))
        .ok_or_else(|| invalid_data(format!("leveldefs.bin has no town row {}", level.id)))?;
    let preset = catalog
        .level_lookup(usize::from(level.id) + 1)
        .checked_town_preset(
            level.id,
            u32::from_le_bytes(word(town, 0x30)),
            i32::from_le_bytes(word(town, 0x34)),
        )?
        .ok_or_else(|| invalid_data(format!("town level {} requires a preset level", level.id)))?;
    let (row, draw, post_map_seed) = select_seeded_slot(
        catalog.presets,
        preset,
        AuthoredPresetStartSeed(drlg_start_seed),
    )?;
    let level_reset_seed = Seed::from_words(
        drlg_start_seed.wrapping_add(u32::from(level.id)),
        666,
    );

    // Placement fixes the file slot, but map allocation still draws for the resolved Def.
    let declarations = PresetDeclarations::resolve_preset_row(
        (row, &presets.archive),
        (&types.bytes, &types.archive),
        expansion,
        preset.def,
        preset.level_type,
        file_slot,
    )?;

    let row_value = |offset| i32::from_le_bytes(word(row, offset));
    let preset_size = [
        row_value(PRESET_SIZE_X_OFFSET),
        row_value(PRESET_SIZE_Y_OFFSET),
    ];
    let map_size = if preset_size.contains(&0) {
        size
    } else {
        preset_size
    };
    Rect {
        origin,
        size: map_size,
    }
    .validate_extent(usize::from(level.id))?;
    let scan = row_value(PRESET_SCAN_OFFSET) != 0;
    let pops = row_value(PRESET_POPS_OFFSET);
    if pops < 0 {
        return Err(invalid_data(format!(
            "Act I preset Def {} has negative Pops",
            preset.def
        )));
    }
    let (member, grid) = read_collision_source(archives, declarations.ds1)?;
    // Check dimensions when scanning the preset, excluding DS1 padding.
    if (scan || pops != 0)
        && grid.bounds().map(|axis| axis.len()) != map_size.map(|size| size as usize + 1)
    {
        return Err(invalid_data(format!(
            "{} does not match Act I preset Def {} dimensions {map_size:?} with padding",
            member.name, preset.def
        )));
    }

    let town_value = |offset| i32::from_le_bytes(word(town, offset));
    Ok(TownMap {
        town_level: level,
        preset,
        level_definition: TownLevelDefinition {
            source: TableSource {
                archive: definitions_archive.to_owned(),
                record_count: rows.len(),
            },
            depend: town_value(0x2c),
            vis: std::array::from_fn(|i| town_value(0x48 + i * 4)),
            warp: std::array::from_fn(|i| town_value(0x68 + i * 4)),
            position: town_value(0x90) != 0,
        },
        preset_definition: TownPresetDefinition {
            room_def: row_value(super::PRESET_DEF_OFFSET),
            source: TableSource {
                archive: presets.archive,
                record_count: catalog.presets.len(),
            },
            files: declarations.files,
            scan,
            pops,
            populate: row_value(PRESET_POPULATE_OFFSET) != 0,
            outdoors: row_value(PRESET_OUTDOORS_OFFSET) != 0,
            animate: row_value(PRESET_ANIMATE_OFFSET) != 0,
            kill_edge: row_value(PRESET_KILL_EDGE_OFFSET) != 0,
            fill_blanks: row_value(PRESET_FILL_BLANKS_OFFSET) != 0,
            dt1_mask: declarations.dt1_mask,
        },
        level_types: TableSource {
            archive: types.archive,
            record_count: catalog.types.len(),
        },
        file_slot,
        origin,
        size,
        map_size,
        member,
        grid,
        dt1: declarations.dt1,
        drlg_start_seed,
        level_reset_seed,
        preliminary_file_slot: draw.level_slot,
        map_file_candidate: draw.room_candidate,
        post_map_seed,
    })
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rect {
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
}

impl Rect {
    fn validate_extent(self, level: usize) -> io::Result<()> {
        for (origin, size) in self.origin.into_iter().zip(self.size) {
            if size <= 0 || origin.checked_add(size).is_none() {
                return Err(invalid_data(format!(
                    "invalid Act I placement rectangle for level {level}"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn overlaps(self, other: Self) -> bool {
        (0..2).all(|axis| {
            let a = i64::from(self.origin[axis]);
            let b = i64::from(other.origin[axis]);
            a < b + i64::from(other.size[axis]) && b < a + i64::from(self.size[axis])
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Side {
    dir: usize,
    flip: usize,
}

struct PlacementList {
    rects: [Rect; 5],
    sides: [Side; 5],
}

impl PlacementList {
    /// The accepted first list mutates its temporary copy of the act stream.
    fn from_act(
        rows: &[[u8; LEVEL_DEF_RECORD_SIZE]],
        difficulty: u8,
        map_seed: u32,
    ) -> io::Result<(Self, u32)> {
        let mut list = PlacementList::read(rows, difficulty)?;
        let mut placement_seed = Seed::from_words(map_seed, 666);
        // Save the low word as the start seed. Placement draws from a temporary
        // copy of both words of the act stream.
        let drlg_start_seed = placement_seed.draw();
        if !list.search(1, &mut placement_seed)? {
            return Err(invalid_data(
                "no layout satisfies Act I's first placement list",
            ));
        }
        Ok((list, drlg_start_seed))
    }

    fn read(rows: &[[u8; LEVEL_DEF_RECORD_SIZE]], difficulty: u8) -> io::Result<Self> {
        let difficulty_offset = 4 * usize::from(difficulty);
        let mut rects = [Rect::default(); 5];
        for (i, id) in LEVELS.into_iter().enumerate() {
            let row = rows.get(id).ok_or_else(|| {
                invalid_data(format!("{LEVEL_DEFS_MEMBER} missing placement level {id}"))
            })?;
            let int = |offset| i32::from_le_bytes(word(row, offset));
            rects[i].size = [int(0x0c + difficulty_offset), int(0x18 + difficulty_offset)];
            if i != MOOR && rects[i].size.iter().any(|&v| v <= 0) {
                return Err(invalid_data(format!("invalid Act I level {id} size")));
            }
            if i == 0 {
                rects[i].origin = [int(0x24), int(0x28)];
                rects[i].validate_extent(id)?;
            }
        }
        Ok(Self {
            rects,
            sides: [Side::default(); 5],
        })
    }

    // Entering a node rolls fresh initial candidates. Trying its next candidate is draw-free.
    // A failed child unwinds to its parent, retaining every draw on this temporary stream.
    fn search(&mut self, node: usize, seed: &mut Seed) -> io::Result<bool> {
        let flipped = matches!(node, MOOR | CAMP);
        let mut dir = (seed.draw() & 3) as usize;
        let mut flip = if flipped {
            (seed.draw() & 1) as usize
        } else {
            1
        };
        for _ in 0..if flipped { 8 } else { 4 } {
            self.sides[node] = Side { dir, flip };
            self.place(node)?;
            if self.valid(node) && (node == BURIAL || self.search(node + 1, seed)?) {
                return Ok(true);
            }
            dir = (dir + flip) % 4;
            if flipped {
                flip ^= 1;
            }
        }
        Ok(false)
    }

    fn valid(&self, node: usize) -> bool {
        let rect = self.rects[node];
        if (0..node).any(|i| i != PARENT[node] && rect.overlaps(self.rects[i])) {
            return false;
        }
        let moor = self.sides[MOOR];
        let side = self.sides[node];
        match node {
            CAMP => {
                CAMP_SIDES.contains(&(side.dir + 4 * side.flip + 8 * moor.dir + 32 * moor.flip))
            }
            BURIAL => side.dir != moor.dir,
            _ => true,
        }
    }

    fn place(&mut self, node: usize) -> io::Result<()> {
        let Side { dir, flip } = self.sides[node];
        let p = self.rects[PARENT[node]];
        let rect = &mut self.rects[node];
        if node == MOOR {
            rect.size = if dir % 2 == 0 { [56, 96] } else { [96, 56] };
        }
        let [pw, ph] = p.size.map(i64::from);
        let [w, h] = rect.size.map(i64::from);
        // Shift ordinary near and far corners outward by 16 tiles.
        // The camp sits flush along X with an eight-tile inset along Y.
        let (near_x, far_x, near_y, far_y) = if node == CAMP {
            (0, pw - w, 8, ph - h - 8)
        } else {
            (-16, pw - w + 16, -16, ph - h + 16)
        };
        let [dx, dy] = match dir {
            0 => [if flip == 1 { near_x } else { far_x }, ph],
            1 => [-w, if flip == 1 { near_y } else { far_y }],
            2 => [if flip == 1 { far_x } else { near_x }, -h],
            _ => [pw, if flip == 1 { far_y } else { near_y }],
        };
        let [x, y] = p.origin.map(i64::from);
        let coord = |value| {
            i32::try_from(value).map_err(|_| {
                invalid_data(format!(
                    "Act I placement coordinate overflow for level {}",
                    LEVELS[node]
                ))
            })
        };
        rect.origin = [coord(x + dx)?, coord(y + dy)?];
        rect.validate_extent(LEVELS[node])
    }
}
