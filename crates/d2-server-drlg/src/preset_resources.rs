use std::{fmt, io, ops::Range};

#[allow(dead_code)]
pub mod archive_activation;

#[allow(dead_code)]

#[allow(dead_code)]
pub mod archive_runtime;

// The town plan can be consumed once ordinary room construction is available.
#[allow(dead_code)]
pub mod act1_town;

// Act IV, Act V outdoor/town/preset, River of Flame, and Secret Cow Level generation.
#[allow(dead_code)]
pub mod act45;

// Checked logical rooms from prepared outdoor grids.
#[allow(dead_code)]
pub mod outdoor_grid;

// Generic DRLG Type-1 indoor maze/dungeon generator.
#[allow(dead_code)]
pub mod maze;

pub mod monequip;
pub mod monstats;

// The resolver is consumed when logical level generation is bound to activation.
#[allow(dead_code)]
pub mod room_graph;

pub use crate::{archives::ArchiveMember, data_source::DataSource};

use crate::{
    ds1_header::Ds1Grid,
    dt1_record::{Dt1CollisionRecord, Dt1CollisionTable},
    seed::Seed,
};

pub const LEVEL_PRESETS_MEMBER: &str = r"data\global\excel\lvlprest.bin";
pub const LEVEL_TYPES_MEMBER: &str = r"data\global\excel\lvltypes.bin";
pub(crate) const LEVEL_PRESET_RECORD_SIZE: usize = 0x1b0;
pub(crate) const LEVEL_TYPE_RECORD_SIZE: usize = 0x788;

const FILE_SLOT_SIZE: usize = 0x3c;
pub(crate) const PRESET_DEF_OFFSET: usize = 0;
const PRESET_LEVEL_ID_OFFSET: usize = 4;
pub(crate) const PRESET_POPULATE_OFFSET: usize = 0x08;
pub(crate) const PRESET_LOGICALS_OFFSET: usize = 0x0c;
pub(crate) const PRESET_OUTDOORS_OFFSET: usize = 0x10;
pub(crate) const PRESET_ANIMATE_OFFSET: usize = 0x14;
pub(crate) const PRESET_KILL_EDGE_OFFSET: usize = 0x18;
pub(crate) const PRESET_FILL_BLANKS_OFFSET: usize = 0x1c;
const PRESET_EXPANSION_OFFSET: usize = 0x20;
pub(crate) const PRESET_SIZE_X_OFFSET: usize = 0x28;
pub(crate) const PRESET_SIZE_Y_OFFSET: usize = 0x2c;
pub(crate) const PRESET_SCAN_OFFSET: usize = 0x34;
pub(crate) const PRESET_POPS_OFFSET: usize = 0x38;
pub(crate) const PRESET_FILES_OFFSET: usize = 0x40;
pub(crate) const PRESET_FILE_OFFSET: usize = 0x44;
pub(crate) const PRESET_MASK_OFFSET: usize = 0x1ac;
const PRESET_FILE_SLOTS: usize = 6;
const DRLG_PRESET: u32 = 2;

const COMMON_TILE_MEMBERS: [&str; 3] = [
    r"DATA\GLOBAL\Tiles\Act1\Outdoors\Blank.dt1",
    r"DATA\GLOBAL\Tiles\Act1\Barracks\InvisWal.dt1",
    r"DATA\GLOBAL\Tiles\Act1\Barracks\Warp.dt1",
];

#[derive(Clone, Debug)]
pub enum DeclarationSource {
    TableSlot {
        table: &'static str,
        archive: String,
        ordinal: i32,
        slot: usize,
    },
    CommonTileLibrary,
    ExplicitMember,
}

impl fmt::Display for DeclarationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TableSlot {
                table,
                archive,
                ordinal,
                slot,
            } => write!(f, "{table} from {archive}, ordinal {ordinal}, slot {slot}"),
            Self::CommonTileLibrary => f.write_str("shared tile library"),
            Self::ExplicitMember => f.write_str("explicit archive member"),
        }
    }
}

#[derive(Debug)]
pub struct ResourceMember {
    pub raw_name: Option<String>,
    pub name: String,
    pub archive: String,
    pub decoded_bytes: usize,
    pub source: DeclarationSource,
}

#[derive(Debug)]
pub struct PresetResources {
    pub files: i32,
    pub dt1_mask: u32,
    pub ds1: ResourceMember,
    pub dt1: Vec<ResourceMember>,
}

pub struct CompiledPresetCatalog<'a> {
    types: &'a [[u8; LEVEL_TYPE_RECORD_SIZE]],
    presets: &'a [[u8; LEVEL_PRESET_RECORD_SIZE]],
}

/// Keeps the admission inputs after the compiled table bytes are dropped.
#[derive(Debug)]
pub struct LevelPresetLookup {
    pub level_type_count: i32,
    pub level_preset_count: i32,
    first_defs: Vec<Option<i32>>,
}

impl LevelPresetLookup {
    pub fn first_def(&self, level: u16) -> Option<i32> {
        self.first_defs.get(usize::from(level)).copied().flatten()
    }

    pub fn checked_town_preset(
        &self,
        level_id: u16,
        drlg_type: u32,
        level_type: i32,
    ) -> io::Result<Option<ValidatedLevelPreset>> {
        // Maze, preset, and wilderness all index LvlTypes by their selected ordinal.
        let level_type_count = self.level_type_count;
        if !(1..=3).contains(&drlg_type) || !(0..level_type_count).contains(&level_type) {
            return Err(invalid_data(format!(
                "legacy leveldefs.bin town row {level_id} has DrlgType {drlg_type} and LevelType {level_type} with {level_type_count} lvltypes.bin records"
            )));
        }
        if drlg_type != DRLG_PRESET {
            return Ok(None);
        }

        let def = self.first_def(level_id).ok_or_else(|| {
            invalid_data(format!(
                "legacy lvlprest.bin is missing town level {level_id}"
            ))
        })?;
        let count = self.level_preset_count;
        if !(0..count).contains(&def) {
            return Err(invalid_data(format!(
                "legacy lvlprest.bin town level {level_id} has Def {def} with {count} records"
            )));
        }
        Ok(Some(ValidatedLevelPreset {
            level_id,
            def,
            level_type,
        }))
    }
}

/// Ordinals checked against the compact level lookup without opening asset members.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ValidatedLevelPreset {
    level_id: u16,
    def: i32,
    level_type: i32,
}

impl ValidatedLevelPreset {
    #[cfg(any(test, feature = "test-support"))]
    pub fn ordinals(self) -> (i32, i32) {
        (self.def, self.level_type)
    }
}

impl<'a> CompiledPresetCatalog<'a> {
    pub fn parse(types: &'a [u8], presets: &'a [u8]) -> io::Result<Self> {
        Ok(Self {
            types: compiled_rows(types, "lvltypes.bin")?,
            presets: compiled_rows(presets, "lvlprest.bin")?,
        })
    }

    pub fn level_lookup(&self, level_count: usize) -> LevelPresetLookup {
        let mut first_defs = vec![None; level_count];
        // Keep the first matching LevelId, including an out-of-range Def.
        for preset in self.presets {
            let level = u32::from_le_bytes(word(preset, PRESET_LEVEL_ID_OFFSET));
            if level != 0
                && let Some(def) = first_defs.get_mut(level as usize)
            {
                def.get_or_insert_with(|| i32::from_le_bytes(word(preset, PRESET_DEF_OFFSET)));
            }
        }
        LevelPresetLookup {
            level_type_count: self.types.len() as i32,
            level_preset_count: self.presets.len() as i32,
            first_defs,
        }
    }
}

/// A start seed explicitly supplied by the authored preset owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthoredPresetStartSeed(pub u32);

/// The checked physical selection retains the level choice and the room candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SeededPresetSlot {
    level_slot: Option<usize>,
    room_candidate: usize,
}

impl SeededPresetSlot {
    fn selected_slot(&self) -> usize {
        self.level_slot.unwrap_or(self.room_candidate)
    }
}

fn select_seeded_slot(
    presets: &[[u8; LEVEL_PRESET_RECORD_SIZE]],
    preset: ValidatedLevelPreset,
    start_seed: AuthoredPresetStartSeed,
) -> io::Result<(&[u8; LEVEL_PRESET_RECORD_SIZE], SeededPresetSlot, Seed)> {
    let level_id = preset.level_id;
    let (first_ordinal, first) = presets
        .iter()
        .enumerate()
        .find(|(_, row)| {
            u32::from_le_bytes(word(*row, PRESET_LEVEL_ID_OFFSET)) == u32::from(level_id)
        })
        .ok_or_else(|| invalid_data(format!("legacy lvlprest.bin is missing level {level_id}")))?;
    let def = i32::from_le_bytes(word(first, PRESET_DEF_OFFSET));
    if def != preset.def {
        return Err(invalid_data(format!(
            "legacy lvlprest.bin level {level_id} first row {first_ordinal} has Def {def}, expected {}",
            preset.def
        )));
    }

    let resolved = selected_row(presets, LEVEL_PRESETS_MEMBER, def)?;
    let level_files = seeded_file_count(first, first_ordinal)?;
    let room_files = seeded_file_count(resolved, def as usize)?;

    // Level allocation and later room initialization each reset the level stream.
    let low = start_seed.0.wrapping_add(u32::from(level_id));
    let mut level_seed = Seed::from_words(low, 666);
    let level_slot = (level_files > 0).then(|| level_seed.draw_below(level_files) as usize);
    let mut room_seed = Seed::from_words(low, 666);
    let room_candidate = room_seed.draw_below(room_files) as usize;
    Ok((
        resolved,
        SeededPresetSlot {
            level_slot,
            room_candidate,
        },
        room_seed,
    ))
}

fn seeded_file_count(row: &[u8; LEVEL_PRESET_RECORD_SIZE], ordinal: usize) -> io::Result<i32> {
    let files = i32::from_le_bytes(word(row, PRESET_FILES_OFFSET));
    if !(0..=PRESET_FILE_SLOTS as i32).contains(&files) {
        return Err(invalid_data(format!(
            "{LEVEL_PRESETS_MEMBER} ordinal {ordinal} has Files {files} outside 0..={PRESET_FILE_SLOTS} for seeded selection"
        )));
    }
    Ok(files)
}

struct PresetDeclarations {
    files: i32,
    dt1_mask: u32,
    ds1: MemberDeclaration,
    dt1: Vec<MemberDeclaration>,
}

impl PresetDeclarations {
    fn read(
        archives: &mut DataSource,
        expansion: bool,
        preset_def: i32,
        level_type: i32,
        variant_slot: usize,
    ) -> io::Result<Self> {
        let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
        let types = read_table(archives, LEVEL_TYPES_MEMBER)?;
        Self::resolve(
            (&presets.bytes, &presets.archive),
            (&types.bytes, &types.archive),
            expansion,
            preset_def,
            level_type,
            variant_slot,
        )
    }

    fn resolve(
        (presets, preset_archive): (&[u8], &str),
        types: (&[u8], &str),
        expansion: bool,
        preset_def: i32,
        level_type: i32,
        variant_slot: usize,
    ) -> io::Result<Self> {
        let presets = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(presets, LEVEL_PRESETS_MEMBER)?;
        let preset = selected_row(presets, LEVEL_PRESETS_MEMBER, preset_def)?;
        Self::resolve_preset_row(
            (preset, preset_archive),
            types,
            expansion,
            preset_def,
            level_type,
            variant_slot,
        )
    }

    fn resolve_preset_row(
        (preset, preset_archive): (&[u8; LEVEL_PRESET_RECORD_SIZE], &str),
        (types, type_archive): (&[u8], &str),
        expansion: bool,
        preset_def: i32,
        level_type: i32,
        variant_slot: usize,
    ) -> io::Result<Self> {
        let types = compiled_rows::<LEVEL_TYPE_RECORD_SIZE>(types, LEVEL_TYPES_MEMBER)?;
        let tile_type = selected_row(types, LEVEL_TYPES_MEMBER, level_type)?;
        if variant_slot >= PRESET_FILE_SLOTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{LEVEL_PRESETS_MEMBER} ordinal {preset_def} has no physical variant slot {variant_slot}"
                ),
            ));
        }

        // Files bounds legacy selectors. The caller specifies a physical slot.
        let files = i32::from_le_bytes(word(preset, PRESET_FILES_OFFSET));
        let dt1_mask = u32::from_le_bytes(word(preset, PRESET_MASK_OFFSET));
        let normalize_preset = expansion || word(preset, PRESET_EXPANSION_OFFSET) == [0; 4];
        let start = PRESET_FILE_OFFSET + variant_slot * FILE_SLOT_SIZE;
        let ds1 = MemberDeclaration::from_slot(
            &preset[start..start + FILE_SLOT_SIZE],
            DeclarationSource::TableSlot {
                table: LEVEL_PRESETS_MEMBER,
                archive: preset_archive.to_owned(),
                ordinal: preset_def,
                slot: variant_slot,
            },
            normalize_preset,
        )?;

        // The room consumer follows mask positions, including positions after an unselected "0".
        let mut dt1 =
            Vec::with_capacity(dt1_mask.count_ones() as usize + COMMON_TILE_MEMBERS.len());
        for slot in 0..u32::BITS as usize {
            if dt1_mask & (1 << slot) != 0 {
                let start = slot * FILE_SLOT_SIZE;
                dt1.push(MemberDeclaration::from_slot(
                    &tile_type[start..start + FILE_SLOT_SIZE],
                    DeclarationSource::TableSlot {
                        table: LEVEL_TYPES_MEMBER,
                        archive: type_archive.to_owned(),
                        ordinal: level_type,
                        slot,
                    },
                    true,
                )?);
            }
        }
        dt1.extend(COMMON_TILE_MEMBERS.map(|name| MemberDeclaration {
            raw_name: None,
            name: name.to_owned(),
            source: DeclarationSource::CommonTileLibrary,
        }));
        Ok(Self {
            files,
            dt1_mask,
            ds1,
            dt1,
        })
    }
}

/// Resolve one caller-selected preset file slot and its initial tile libraries.
pub fn inspect(
    archives: &mut DataSource,
    expansion: bool,
    preset_def: i32,
    level_type: i32,
    variant_slot: usize,
) -> io::Result<PresetResources> {
    let PresetDeclarations {
        files,
        dt1_mask,
        ds1,
        dt1,
    } = PresetDeclarations::read(archives, expansion, preset_def, level_type, variant_slot)?;
    let ds1 = ds1.read(archives)?;
    let dt1 = dt1
        .into_iter()
        .map(|member| member.read(archives))
        .collect::<io::Result<Vec<_>>>()?;
    Ok(PresetResources {
        files,
        dt1_mask,
        ds1,
        dt1,
    })
}

/// Archive winners and checked source inputs in requested member and record order.
#[derive(Debug)]
pub struct LoadedCollisionInputs {
    pub ds1: ResourceMember,
    pub grid: Ds1Grid<'static>,
    pub dt1: Vec<(ResourceMember, Vec<Dt1CollisionRecord>)>,
}

/// Seeded inputs have room tile state only for the checked direct-tile subset.
#[derive(Debug)]
pub struct SeededPreparedCollision {
    inputs: LoadedCollisionInputs,
    weighted: Option<CheckedSeededTileRoom>,
}

impl SeededPreparedCollision {
    pub fn into_parts(self) -> (LoadedCollisionInputs, Option<CheckedSeededTileRoom>) {
        (self.inputs, self.weighted)
    }
}

/// The single realized room and the level stream after the map selector.
#[derive(Debug)]
pub struct CheckedSeededTileRoom {
    extent: [usize; 2],
    post_map_seed: Seed,
}

impl CheckedSeededTileRoom {
    pub fn extent(&self) -> [usize; 2] {
        self.extent
    }

    /// Call after proving the whole tile selection pass is supported.
    pub fn into_tile_seed(self) -> Seed {
        let mut level_seed = self.post_map_seed;
        // Fork the level stream and draw the room's initial word.
        let mut room_seed = Seed::from_words(level_seed.draw(), 666);
        // Reset to that word for tile selection.
        Seed::from_words(room_seed.draw(), 666)
    }
}

pub fn load_named_collision_inputs(
    archives: &mut DataSource,
    preset_name: &str,
    tile_names: &[String],
    crop: [Range<usize>; 2],
) -> io::Result<LoadedCollisionInputs> {
    let by_name = |name: &str| MemberDeclaration {
        raw_name: None,
        name: name.to_owned(),
        source: DeclarationSource::ExplicitMember,
    };
    read_collision_inputs(
        archives,
        by_name(preset_name),
        tile_names.iter().map(|name| by_name(name)),
        crop,
    )
}

/// Loads a checked preset's explicit physical slot and source crop.
pub fn load_level_collision_inputs(
    archives: &mut DataSource,
    expansion: bool,
    preset: ValidatedLevelPreset,
    variant_slot: usize,
    crop: [Range<usize>; 2],
) -> io::Result<LoadedCollisionInputs> {
    load_declared_collision_inputs(
        archives,
        expansion,
        preset.def,
        preset.level_type,
        variant_slot,
        crop,
    )
}

/// Commits the authored selection, then loads the declared slot and source crop.
/// The caller supplies its complete singleton scope before weighted eligibility is checked.
pub fn load_seeded_collision_inputs(
    archives: &mut DataSource,
    expansion: bool,
    preset: ValidatedLevelPreset,
    seed: AuthoredPresetStartSeed,
    crop: [Range<usize>; 2],
    complete_singleton: bool,
) -> io::Result<(SeededPreparedCollision, SeededPresetSlot)> {
    let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
    let types = read_table(archives, LEVEL_TYPES_MEMBER)?;
    let rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?;
    let (resolved, selection, post_map_seed) = select_seeded_slot(rows, preset, seed)?;
    let declarations = PresetDeclarations::resolve_preset_row(
        (resolved, &presets.archive),
        (&types.bytes, &types.archive),
        expansion,
        preset.def,
        preset.level_type,
        selection.selected_slot(),
    )?;
    let (ds1, source) = read_collision_source(archives, declarations.ds1)?;
    let weighted = if complete_singleton && weighted_project_list(&declarations.dt1) {
        weighted_room_extent(resolved, &crop)
            .filter(|&extent| source.is_padded_direct_tile_room(extent))
            .map(|extent| CheckedSeededTileRoom {
                extent,
                post_map_seed,
            })
    } else {
        None
    };
    let inputs = read_collision_crop(archives, ds1, source, declarations.dt1, crop)?;
    Ok((SeededPreparedCollision { inputs, weighted }, selection))
}

/// Loads the DS1 and DT1 members declared for explicitly selected table ordinals and slot.
pub fn load_declared_collision_inputs(
    archives: &mut DataSource,
    expansion: bool,
    def: i32,
    level_type: i32,
    variant_slot: usize,
    crop: [Range<usize>; 2],
) -> io::Result<LoadedCollisionInputs> {
    let declarations =
        PresetDeclarations::read(archives, expansion, def, level_type, variant_slot)?;
    read_collision_inputs(archives, declarations.ds1, declarations.dt1, crop)
}

fn read_collision_inputs(
    archives: &mut DataSource,
    preset: MemberDeclaration,
    tiles: impl IntoIterator<Item = MemberDeclaration>,
    crop: [Range<usize>; 2],
) -> io::Result<LoadedCollisionInputs> {
    let (ds1, source) = read_collision_source(archives, preset)?;
    read_collision_crop(archives, ds1, source, tiles, crop)
}

fn read_collision_source(
    archives: &mut DataSource,
    preset: MemberDeclaration,
) -> io::Result<(ResourceMember, Ds1Grid<'static>)> {
    let (ds1, bytes) = preset.read_bytes(archives)?;
    let source = Ds1Grid::parse_owned(bytes)
        .map_err(|error| invalid_data(format!("{}: {error}", ds1.name)))?;
    Ok((ds1, source))
}

fn read_collision_crop(
    archives: &mut DataSource,
    ds1: ResourceMember,
    source: Ds1Grid<'static>,
    tiles: impl IntoIterator<Item = MemberDeclaration>,
    [x, y]: [Range<usize>; 2],
) -> io::Result<LoadedCollisionInputs> {
    let [left, top] = [x.start, y.start];
    let grid = source
        .crop(x, y)
        .map_err(|error| invalid_data(format!("{}: DS1 cell ({left},{top}): {error}", ds1.name)))?;

    let mut dt1 = Vec::new();
    for declaration in tiles {
        dt1.push(read_dt1_records(archives, declaration)?);
    }
    Ok(LoadedCollisionInputs { ds1, grid, dt1 })
}

fn read_dt1_records(
    archives: &mut DataSource,
    declaration: MemberDeclaration,
) -> io::Result<(ResourceMember, Vec<Dt1CollisionRecord>)> {
    let (member, bytes) = declaration.read_bytes(archives)?;
    let table = Dt1CollisionTable::parse(&bytes)
        .map_err(|error| invalid_data(format!("{}: {error}", member.name)))?;
    let mut records = Vec::new();
    records.try_reserve(table.len()).map_err(io::Error::other)?;
    records.extend(table.iter());
    Ok((member, records))
}

fn weighted_room_extent(
    resolved: &[u8; LEVEL_PRESET_RECORD_SIZE],
    crop: &[Range<usize>; 2],
) -> Option<[usize; 2]> {
    let value = |offset| i32::from_le_bytes(word(resolved, offset));
    // The room takes its special-case Def from the resolved row's stored field.
    if matches!(value(PRESET_DEF_OFFSET), 1 | 0x6c)
        || value(PRESET_KILL_EDGE_OFFSET) == 0
        || [
            PRESET_POPULATE_OFFSET,
            PRESET_OUTDOORS_OFFSET,
            PRESET_ANIMATE_OFFSET,
            PRESET_FILL_BLANKS_OFFSET,
            PRESET_SCAN_OFFSET,
            PRESET_POPS_OFFSET,
        ]
        .into_iter()
        .any(|offset| value(offset) != 0)
    {
        return None;
    }

    // Require a single room chunk with explicitly declared positive dimensions.
    let [width, height] = [value(PRESET_SIZE_X_OFFSET), value(PRESET_SIZE_Y_OFFSET)];
    if !(3..=8).contains(&width) || !(3..=8).contains(&height) {
        return None;
    }
    let [width, height] = [width as usize, height as usize];
    (crop == &[0..width, 0..height]).then_some([width, height])
}

fn weighted_project_list(tiles: &[MemberDeclaration]) -> bool {
    tiles.len() <= 32
        && tiles.iter().enumerate().all(|(ordinal, tile)| {
            tiles[..ordinal]
                .iter()
                .all(|prior| !tile.name.eq_ignore_ascii_case(&prior.name))
        })
}

#[derive(Clone, Debug)]
pub(crate) struct MemberDeclaration {
    pub(crate) raw_name: Option<String>,
    pub(crate) name: String,
    pub(crate) source: DeclarationSource,
}

impl MemberDeclaration {
    fn from_slot(slot: &[u8], source: DeclarationSource, normalize: bool) -> io::Result<Self> {
        let invalid_slot = |reason| invalid_data(format!("{source} {reason}"));
        let end = slot
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(|| invalid_slot("is missing a NUL terminator"))?;
        let raw_name = std::str::from_utf8(&slot[..end])
            .map_err(|_| invalid_slot("cannot be represented by the archive name reader"))?;
        match raw_name {
            "" => return Err(invalid_slot("is empty")),
            "0" => return Err(invalid_slot("contains the literal \"0\"")),
            _ => {}
        }

        // Apply the path fixup after loading the raw table rows.
        let name = if normalize {
            let slash_fixed = raw_name.replace('/', "\\");
            if raw_name.len() > 1 {
                format!(r"DATA\GLOBAL\TILES\{slash_fixed}")
            } else {
                slash_fixed
            }
        } else {
            raw_name.to_owned()
        };
        Ok(Self {
            raw_name: Some(raw_name.to_owned()),
            name,
            source,
        })
    }

    fn read(self, archives: &mut DataSource) -> io::Result<ResourceMember> {
        self.read_bytes(archives).map(|(member, _)| member)
    }

    fn read_bytes(self, archives: &mut DataSource) -> io::Result<(ResourceMember, Vec<u8>)> {
        let member = archives
            .read(&self.name)
            .map_err(io::Error::other)?
            .ok_or_else(|| {
                let message = match &self.source {
                    DeclarationSource::ExplicitMember => {
                        format!("{}: missing from the configured archives", self.name)
                    }
                    source => format!("missing archive member {} declared by {source}", self.name),
                };
                io::Error::new(io::ErrorKind::NotFound, message)
            })?;
        let metadata = ResourceMember {
            raw_name: self.raw_name,
            name: self.name,
            archive: member.archive,
            decoded_bytes: member.bytes.len(),
            source: self.source,
        };
        Ok((metadata, member.bytes))
    }
}

pub fn read_table(archives: &mut DataSource, name: &str) -> io::Result<ArchiveMember> {
    archives
        .read_gameplay(name)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("missing {name}")))
}

fn compiled_rows<'a, const WIDTH: usize>(
    bytes: &'a [u8],
    name: &str,
) -> io::Result<&'a [[u8; WIDTH]]> {
    let (_, records) = table_records(bytes, name, WIDTH)?;
    Ok(records.as_chunks::<WIDTH>().0)
}

fn selected_row<'a, T>(records: &'a [T], name: &str, ordinal: i32) -> io::Result<&'a T> {
    records.get(ordinal as usize).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{name} ordinal {ordinal} is outside {} records",
                records.len()
            ),
        )
    })
}

fn word(record: &[u8], offset: usize) -> [u8; 4] {
    record[offset..offset + 4].try_into().unwrap()
}

pub fn table_records<'a>(
    bytes: &'a [u8],
    name: &str,
    record_size: usize,
) -> io::Result<(i32, &'a [u8])> {
    let (count, records) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| invalid_data(format!("legacy {name} is missing its record count")))?;
    let count = i32::from_le_bytes(*count);
    if count <= 0 {
        return Err(invalid_data(format!(
            "invalid legacy {name} record count {count}"
        )));
    }
    if (count as usize).checked_mul(record_size) != Some(records.len()) {
        return Err(invalid_data(format!(
            "legacy {name} record count {count} does not match {} payload bytes",
            records.len()
        )));
    }
    Ok((count, records))
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(any(test, feature = "test-support"))]
#[path = "../../../tests/support/authored_room.rs"]
pub mod fixtures;

#[cfg(test)]
mod act1_town_tests;

#[cfg(test)]
mod tests {
    use super::{fixtures::*, *};

    fn authored_seeded_rows() -> [[u8; LEVEL_PRESET_RECORD_SIZE]; 4] {
        let mut rows = [[0; LEVEL_PRESET_RECORD_SIZE]; 4];
        for (row, def, level_id, files) in [(1, 2_i32, 7_u32, 2_i32), (2, 3, 8, 3), (3, 0, 7, 7)] {
            rows[row][PRESET_DEF_OFFSET..PRESET_DEF_OFFSET + 4].copy_from_slice(&def.to_le_bytes());
            rows[row][PRESET_LEVEL_ID_OFFSET..PRESET_LEVEL_ID_OFFSET + 4]
                .copy_from_slice(&level_id.to_le_bytes());
            rows[row][PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4]
                .copy_from_slice(&files.to_le_bytes());
        }
        rows
    }

    fn checked_authored_seeded_level(
        presets: &[[u8; LEVEL_PRESET_RECORD_SIZE]],
    ) -> ValidatedLevelPreset {
        CompiledPresetCatalog {
            types: &[[0; LEVEL_TYPE_RECORD_SIZE]],
            presets,
        }
        .level_lookup(8)
        .checked_town_preset(7, DRLG_PRESET, 0)
        .unwrap()
        .unwrap()
    }

    #[test]
    fn seeded_preset_uses_first_level_row_and_restarts_at_def_phase() {
        let mut rows = authored_seeded_rows();
        let preset = checked_authored_seeded_level(&rows);
        let seed = AuthoredPresetStartSeed(u32::MAX - 2); // Adding LevelId 7 wraps to low word 4.

        let (resolved, selection, post_map_seed) = select_seeded_slot(&rows, preset, seed).unwrap();
        assert!(std::ptr::eq(resolved, &rows[2]));
        assert_eq!(selection.level_slot, Some(0));
        // A second draw from the level phase would produce 0 for this bound.
        assert_eq!(selection.room_candidate, 2);
        assert_eq!(selection.selected_slot(), 0);
        let room = CheckedSeededTileRoom {
            extent: [4, 3],
            post_map_seed,
        };
        let mut tile_seed = room.into_tile_seed();
        assert_eq!(tile_seed.draw(), 0xc94f_1c2b);
        assert_eq!(tile_seed.draw(), 0x3d82_18bd);

        rows[1][PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4].copy_from_slice(&0_i32.to_le_bytes());
        let (_, fallback, _) = select_seeded_slot(&rows, preset, seed).unwrap();
        assert_eq!(fallback.level_slot, None);
        assert_eq!(fallback.room_candidate, 2);
        assert_eq!(fallback.selected_slot(), 2);

        rows[2][PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4].copy_from_slice(&0_i32.to_le_bytes());
        let (_, zero, _) = select_seeded_slot(&rows, preset, seed).unwrap();
        assert_eq!(zero.level_slot, None);
        assert_eq!(zero.room_candidate, 0);
        assert_eq!(zero.selected_slot(), 0);

        rows[1][PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4].copy_from_slice(&6_i32.to_le_bytes());
        let seed = AuthoredPresetStartSeed(u32::MAX - 3); // Effective low word 3.
        let (_, committed, _) = select_seeded_slot(&rows, preset, seed).unwrap();
        assert_eq!(committed.level_slot, Some(5));
        assert_eq!(committed.room_candidate, 0);
        assert_eq!(committed.selected_slot(), 5);
    }

    #[test]
    fn seeded_preset_rechecks_the_admitted_level_and_both_physical_counts() {
        let valid = authored_seeded_rows();
        let preset = checked_authored_seeded_level(&valid);
        let seed = AuthoredPresetStartSeed(0);
        for (ordinal, files) in [(1, -1_i32), (2, 7_i32)] {
            let mut rows = valid;
            rows[ordinal][PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4]
                .copy_from_slice(&files.to_le_bytes());
            let error = select_seeded_slot(&rows, preset, seed).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(
                error.to_string(),
                format!(
                    "{LEVEL_PRESETS_MEMBER} ordinal {ordinal} has Files {files} outside 0..=6 for seeded selection"
                )
            );
        }

        let mut rows = valid;
        rows[1][PRESET_DEF_OFFSET..PRESET_DEF_OFFSET + 4].copy_from_slice(&0_i32.to_le_bytes());
        assert_eq!(
            select_seeded_slot(&rows, preset, seed)
                .unwrap_err()
                .to_string(),
            "legacy lvlprest.bin level 7 first row 1 has Def 0, expected 2"
        );
        for ordinal in [1, 3] {
            rows[ordinal][PRESET_LEVEL_ID_OFFSET..PRESET_LEVEL_ID_OFFSET + 4]
                .copy_from_slice(&0_u32.to_le_bytes());
        }
        assert_eq!(
            select_seeded_slot(&rows, preset, seed)
                .unwrap_err()
                .to_string(),
            "legacy lvlprest.bin is missing level 7"
        );
    }

    #[test]
    fn weighted_floor_requires_a_complete_ordinary_preset_and_distinct_projects() {
        let mut row = [0; LEVEL_PRESET_RECORD_SIZE];
        for (offset, value) in [
            (PRESET_DEF_OFFSET, 2_i32),
            (PRESET_SIZE_X_OFFSET, 4),
            (PRESET_SIZE_Y_OFFSET, 3),
            (PRESET_KILL_EDGE_OFFSET, 1),
        ] {
            row[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        let crop = [0..4, 0..3];
        assert_eq!(weighted_room_extent(&row, &crop), Some([4, 3]));
        assert_eq!(weighted_room_extent(&row, &[1..4, 0..3]), None);
        assert_eq!(weighted_room_extent(&row, &[0..4, 0..2]), None);
        for (offset, value) in [
            (PRESET_DEF_OFFSET, 1_i32),
            (PRESET_DEF_OFFSET, 0x6c),
            (PRESET_KILL_EDGE_OFFSET, 0),
            (PRESET_SIZE_X_OFFSET, 0),
            (PRESET_SIZE_Y_OFFSET, 9),
            (PRESET_POPULATE_OFFSET, 1),
            (PRESET_OUTDOORS_OFFSET, 1),
            (PRESET_ANIMATE_OFFSET, 1),
            (PRESET_FILL_BLANKS_OFFSET, 1),
            (PRESET_SCAN_OFFSET, 1),
            (PRESET_POPS_OFFSET, 1),
        ] {
            let mut unsupported = row;
            unsupported[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(weighted_room_extent(&unsupported, &crop), None);
        }

        let declaration = |name| MemberDeclaration {
            raw_name: None,
            name,
            source: DeclarationSource::ExplicitMember,
        };
        let projects: Vec<_> = (0..32)
            .map(|ordinal| declaration(format!("authored{ordinal}.dt1")))
            .collect();
        assert!(weighted_project_list(&projects));
        let mut projects = projects;
        projects.push(declaration("extra.dt1".to_owned()));
        assert!(!weighted_project_list(&projects));
        assert!(!weighted_project_list(&[
            declaration("whole.dt1".to_owned()),
            declaration("WHOLE.DT1".to_owned()),
        ]));
    }

    #[test]
    fn checked_level_reference_resolves_its_explicit_slot_and_ordered_typed_inputs() {
        use crate::ds1_header::Ds1Plane;

        let directory = authored_character_archives();
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let types = archives.read(LEVEL_TYPES_MEMBER).unwrap().unwrap();
        let presets = archives.read(LEVEL_PRESETS_MEMBER).unwrap().unwrap();
        let lookup = CompiledPresetCatalog::parse(&types.bytes, &presets.bytes)
            .unwrap()
            .level_lookup(2);
        let reference = lookup
            .checked_town_preset(1, DRLG_PRESET, 0)
            .unwrap()
            .unwrap();
        let sentinel =
            load_level_collision_inputs(&mut archives, false, reference, 0, [0..1, 0..1])
                .unwrap_err();
        assert_eq!(
            sentinel.to_string(),
            format!(
                "{LEVEL_PRESETS_MEMBER} from d2data.mpq, ordinal 2, slot 0 contains the literal \"0\""
            )
        );

        let crop = load_level_collision_inputs(&mut archives, false, reference, 4, [1..2, 0..1])
            .unwrap_err();
        assert_eq!(
            crop.to_string(),
            format!("{DS1_NAME}: DS1 cell (1,0): DS1 crop out of range")
        );
        let loaded =
            load_level_collision_inputs(&mut archives, false, reference, 4, [0..1, 0..1]).unwrap();
        drop(archives);

        assert_eq!(loaded.ds1.name, DS1_NAME);
        assert_eq!(loaded.ds1.archive, "Patch_D2.mpq");
        assert_eq!(loaded.ds1.decoded_bytes, 32);
        assert!(matches!(
            loaded.ds1.source,
            DeclarationSource::TableSlot {
                ordinal: 2,
                slot: 4,
                ..
            }
        ));
        assert_eq!(loaded.grid.cell(Ds1Plane::Floor(0), 0, 0), Ok(0x0050_0002));
        let slots: Vec<_> = loaded
            .dt1
            .iter()
            .map(|(member, _)| member.name.as_str())
            .collect();
        assert_eq!(
            slots,
            [
                FIRST_TILE,
                SECOND_TILE,
                COMMON_TILE_MEMBERS[0],
                COMMON_TILE_MEMBERS[1],
                COMMON_TILE_MEMBERS[2]
            ]
        );
        assert_eq!(loaded.dt1[0].0.archive, "Patch_D2.mpq");
        assert_eq!(loaded.dt1[1].0.archive, "d2data.mpq");
        let blocked_floor = loaded.dt1[0].1[0].collision;
        assert_eq!(blocked_floor[0], 0x80);
        assert!(blocked_floor[1..].iter().all(|&mask| mask == 0));
        let records: Vec<_> = loaded
            .dt1
            .into_iter()
            .flat_map(|(_, records)| records)
            .map(|record| (record.index, record.main))
            .collect();
        assert_eq!(records, [(0, 5), (1, 7), (0, 9)]);
    }

    #[test]
    fn named_loader_keeps_ds1_crop_ahead_of_ordered_tile_reads() {
        let directory = tempfile::tempdir().unwrap();
        write_archive(
            directory.path().join("d2data.mpq"),
            &[("probe.ds1", &one_cell_ds1(2)), ("broken.dt1", b"x")],
        );
        let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
        let tile_names = [String::from("unknown.dt1"), String::from("broken.dt1")];
        let error = |archives: &mut DataSource, prefab: &str, tiles: &[String], crop| {
            load_named_collision_inputs(archives, prefab, tiles, crop)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error(&mut archives, "missing.ds1", &tile_names, [0..1, 0..1]),
            "missing.ds1: missing from the configured archives"
        );
        assert_eq!(
            error(&mut archives, "probe.ds1", &tile_names, [1..2, 0..1]),
            "probe.ds1: DS1 cell (1,0): DS1 crop out of range"
        );
        assert_eq!(
            error(&mut archives, "probe.ds1", &tile_names, [0..1, 0..1]),
            "unknown.dt1: missing from the configured archives"
        );
        assert_eq!(
            error(&mut archives, "probe.ds1", &tile_names[1..], [0..1, 0..1]),
            "broken.dt1: truncated DT1 header"
        );
    }

    #[test]
    fn preset_inspection_reports_an_invalid_def_before_a_short_types_table() {
        use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

        let directory = tempfile::tempdir().unwrap();
        let mut archive = MpqArchive::create(
            directory.path().join("d2data.mpq"),
            CreateOptions::default(),
        )
        .unwrap();
        let mut presets = vec![0; 4 + 432];
        presets[..4].copy_from_slice(&1_i32.to_le_bytes());
        for (name, bytes) in [
            (LEVEL_PRESETS_MEMBER, presets.as_slice()),
            (LEVEL_TYPES_MEMBER, &[1, 0, 0]),
        ] {
            archive
                .add_file_from_bytes(name, bytes, AddFileOptions::default())
                .unwrap();
        }
        drop(archive);

        let mut archives = DataSource::open_legacy(directory.path(), false).unwrap();
        let bad_def = inspect(&mut archives, false, 1, 0, 6).unwrap_err();
        assert_eq!(bad_def.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            bad_def.to_string(),
            format!("{LEVEL_PRESETS_MEMBER} ordinal 1 is outside 1 records")
        );
        let short_types = inspect(&mut archives, false, 0, 0, 6).unwrap_err();
        assert_eq!(short_types.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            short_types.to_string(),
            format!("legacy {LEVEL_TYPES_MEMBER} is missing its record count")
        );

        let mut types = vec![0; 4 + 1928];
        types[..4].copy_from_slice(&1_i32.to_le_bytes());
        presets[4 + 0x1ac] = 1; // Both the chosen DS1 and the marked DT1 slot are empty.
        let error_at = |level_type, slot| {
            PresetDeclarations::resolve(
                (&presets, "fixture-preset.mpq"),
                (&types, "fixture-type.mpq"),
                false,
                0,
                level_type,
                slot,
            )
            .err()
            .unwrap()
            .to_string()
        };
        assert_eq!(
            error_at(1, 6),
            format!("{LEVEL_TYPES_MEMBER} ordinal 1 is outside 1 records")
        );
        assert_eq!(
            error_at(0, 6),
            format!("{LEVEL_PRESETS_MEMBER} ordinal 0 has no physical variant slot 6")
        );
        assert_eq!(
            error_at(0, 0),
            format!("{LEVEL_PRESETS_MEMBER} from fixture-preset.mpq, ordinal 0, slot 0 is empty")
        );
    }

    #[test]
    fn compiled_preset_catalog_keeps_the_first_def_and_physical_resource_slots() {
        let mut presets = vec![0; 4 + 3 * 432];
        presets[..4].copy_from_slice(&3_i32.to_le_bytes());
        // Two entries claim level 1. Its first Def points at a different physical row.
        presets[4..12].copy_from_slice(&[2, 0, 0, 0, 1, 0, 0, 0]);
        presets[436..444].copy_from_slice(&[1, 0, 0, 0, 1, 0, 0, 0]);
        let target = &mut presets[868..];
        target[0x44..0x44 + 19].copy_from_slice(b"generated/first.ds1");
        target[0x80] = b'0';
        target[0x134..0x134 + 20].copy_from_slice(b"generated/fourth.ds1");
        target[0x1ac..0x1b0].copy_from_slice(&0x8000_0012_u32.to_le_bytes());

        let mut types = vec![0; 4 + 1928];
        types[..4].copy_from_slice(&1_i32.to_le_bytes());
        types[4] = b'0';
        for (start, name) in [
            (64, b"generated/one.dt1".as_slice()),
            (244, b"generated/four.dt1".as_slice()),
            (1864, b"generated/last.dt1".as_slice()),
        ] {
            types[start..start + name.len()].copy_from_slice(name);
        }

        let catalog = CompiledPresetCatalog::parse(&types, &presets).unwrap();
        let lookup = catalog.level_lookup(2);
        assert_eq!(lookup.first_def(0), None);
        let def = lookup.first_def(1).unwrap();
        assert_eq!(def, 2);
        let resolve_slot = |slot| {
            PresetDeclarations::resolve(
                (&presets, "fixture-patch.mpq"),
                (&types, "fixture-base.mpq"),
                true,
                def,
                0,
                slot,
            )
        };
        let declarations = resolve_slot(4).unwrap();
        assert_eq!(declarations.files, 0);
        assert_eq!(declarations.dt1_mask, 0x8000_0012);
        assert_eq!(
            declarations.ds1.name,
            r"DATA\GLOBAL\TILES\generated\fourth.ds1"
        );
        assert!(matches!(
            declarations.ds1.source,
            DeclarationSource::TableSlot {
                ordinal: 2,
                slot: 4,
                ..
            }
        ));
        let names: Vec<_> = declarations
            .dt1
            .iter()
            .map(|member| member.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                r"DATA\GLOBAL\TILES\generated\one.dt1",
                r"DATA\GLOBAL\TILES\generated\four.dt1",
                r"DATA\GLOBAL\TILES\generated\last.dt1",
                COMMON_TILE_MEMBERS[0],
                COMMON_TILE_MEMBERS[1],
                COMMON_TILE_MEMBERS[2],
            ]
        );
        let missing = resolve_slot(1).err().unwrap();
        assert_eq!(missing.kind(), io::ErrorKind::InvalidData);
        assert!(
            missing
                .to_string()
                .contains("ordinal 2, slot 1 contains the literal \"0\"")
        );
    }
}

#[cfg(test)]
mod outdoor_grid_tests;

#[cfg(test)]
mod act1_cold_room_tests;

#[cfg(test)]
mod moor_primary_border_tests;

#[cfg(test)]
mod bordercliffs_group0_tests;

#[cfg(test)]
mod bordercliffs_continuation_tests;

#[cfg(test)]
mod border_middle_tests;

#[cfg(test)]
mod border_diag_tests;
