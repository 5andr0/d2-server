//! Build the indoor tile stage from DS1 maps, tile libraries and preset units.

use std::{collections::HashMap, io, rc::Rc, sync::Arc};

use crate::data_source::DataSource;

use crate::preset_resources::{
    DeclarationSource, LEVEL_PRESET_RECORD_SIZE, LEVEL_PRESETS_MEMBER, LEVEL_TYPE_RECORD_SIZE,
    LEVEL_TYPES_MEMBER, MemberDeclaration, PRESET_ANIMATE_OFFSET, PRESET_DEF_OFFSET,
    PRESET_FILE_OFFSET, PRESET_FILL_BLANKS_OFFSET, PRESET_KILL_EDGE_OFFSET,
    act1_town::{
        LEVEL_DEF_RECORD_SIZE, LEVEL_DEFS_MEMBER,
        moor_border::{
            room_grids::{Ds1File, Dt1Cache, Grid, MapPath, SubPresetUnit, TileProjects, parse_ds1},
            room_tiles::{DeferredPresetUnits, MoorRoomTiles, MoorTileStage, load_warp_rows, maze_room_units},
        },
        rooms::units::MonsterTables,
    },
    compiled_rows, invalid_data, read_table, word,
};

use super::{
    FILE_SLOT_SIZE, LEVEL_MAZE_MEMBER, LEVEL_MAZE_RECORD_SIZE, LvlMazeRow, MazeLevel, MazeRoom,
    OBJECT_SUBCLASS_OFFSET, OBJECTS_MEMBER, OBJECTS_RECORD_SIZE, unsupported,
};

/// Shared immutable tables, DT1 files, `TileProjects` indexes, and parsed DS1 files reused across
/// all indoor maze/preset levels built for one act (identical results, avoiding redundant MPQ reads
/// and DT1 index rebuilds per room/level).
pub struct MazeStageCache {
    type_archive: String,
    type_rows: Vec<[u8; LEVEL_TYPE_RECORD_SIZE]>,
    pub(super) def_rows: Vec<[u8; LEVEL_DEF_RECORD_SIZE]>,
    pub(super) maze_rows: HashMap<i32, LvlMazeRow>,
    pub(super) preset_archive: String,
    pub(super) preset_rows: Vec<[u8; LEVEL_PRESET_RECORD_SIZE]>,
    pub(super) object_subclasses: Vec<u8>,
    pub(super) monsters: MonsterTables,
    warps: Vec<crate::preset_resources::act1_town::moor_border::room_tiles::WarpRow>,
    dt1_cache: Dt1Cache,
    projects_cache: HashMap<(i32, u32), Arc<TileProjects>>,
    pub(super) ds1_cache: HashMap<String, Rc<Ds1File>>,
}

impl MazeStageCache {
    pub fn new(archives: &mut DataSource) -> io::Result<Self> {
        let types = read_table(archives, LEVEL_TYPES_MEMBER)?;
        let type_rows = compiled_rows::<LEVEL_TYPE_RECORD_SIZE>(&types.bytes, LEVEL_TYPES_MEMBER)?.to_vec();
        let definitions = read_table(archives, LEVEL_DEFS_MEMBER)?;
        let def_rows = compiled_rows::<LEVEL_DEF_RECORD_SIZE>(&definitions.bytes, LEVEL_DEFS_MEMBER)?.to_vec();
        let maze_table = read_table(archives, LEVEL_MAZE_MEMBER)?;
        let mut maze_rows = HashMap::new();
        for raw in compiled_rows::<LEVEL_MAZE_RECORD_SIZE>(&maze_table.bytes, LEVEL_MAZE_MEMBER)? {
            let field = |offset| i32::from_le_bytes(word(raw, offset));
            let level = field(0x00);
            maze_rows.insert(
                level,
                LvlMazeRow {
                    level,
                    rooms: [field(0x04), field(0x08), field(0x0c)],
                    size_x: field(0x10),
                    size_y: field(0x14),
                    merge: field(0x18),
                },
            );
        }
        let presets = read_table(archives, LEVEL_PRESETS_MEMBER)?;
        let preset_rows = compiled_rows::<LEVEL_PRESET_RECORD_SIZE>(&presets.bytes, LEVEL_PRESETS_MEMBER)?.to_vec();
        let objects_table = read_table(archives, OBJECTS_MEMBER)?;
        let object_subclasses = compiled_rows::<OBJECTS_RECORD_SIZE>(&objects_table.bytes, OBJECTS_MEMBER)?
            .iter()
            .map(|row| row[OBJECT_SUBCLASS_OFFSET])
            .collect();
        let monsters = MonsterTables::read(archives)?;
        let warps = load_warp_rows(archives)?;
        Ok(Self {
            type_archive: types.archive,
            type_rows,
            def_rows,
            maze_rows,
            preset_archive: presets.archive,
            preset_rows,
            object_subclasses,
            monsters,
            warps,
            dt1_cache: Dt1Cache::new(),
            projects_cache: HashMap::new(),
            ds1_cache: HashMap::new(),
        })
    }
}

/// Prepare a [`MoorTileStage`] for room activation, collision stamping,
/// coordinate lists and population.
pub(crate) fn maze_tile_stage(
    level: &MazeLevel,
    archives: &mut DataSource,
) -> io::Result<MoorTileStage> {
    let mut cache = MazeStageCache::new(archives)?;
    maze_tile_stage_cached(level, archives, &mut cache)
}

/// Builds a [`MoorTileStage`] using a shared [`MazeStageCache`].
pub fn maze_tile_stage_cached(
    level: &MazeLevel,
    archives: &mut DataSource,
    cache: &mut MazeStageCache,
) -> io::Result<MoorTileStage> {
    let level_type = *cache
        .type_rows
        .get(level.level_type as usize)
        .ok_or_else(|| unsupported(format!("lvltypes.bin has no row {}", level.level_type)))?;

    let mut map_units: HashMap<usize, (Vec<SubPresetUnit>, Vec<Option<MapPath>>)> = HashMap::new();

    let mut out = Vec::with_capacity(level.rooms.len());
    for room in &level.rooms {
        let size = [room.size[0] as usize, room.size[1] as usize];
        let (grid_width, grid_height) = (size[0] + 1, size[1] + 1);

        let projects = match cache.projects_cache.get(&(level.level_type, room.dt1_mask)) {
            Some(existing) => Arc::clone(existing),
            None => {
                let loaded = Arc::new(TileProjects::load_for_type(
                    level.level_type,
                    &level_type,
                    &cache.type_archive,
                    room.dt1_mask,
                    &mut cache.dt1_cache,
                    archives,
                )?);
                cache
                    .projects_cache
                    .insert((level.level_type, room.dt1_mask), Arc::clone(&loaded));
                loaded
            }
        };

        let raw = cache
            .preset_rows
            .get(room.preset_def as usize)
            .filter(|raw| i32::from_le_bytes(word(&raw[..], PRESET_DEF_OFFSET)) == room.preset_def)
            .ok_or_else(|| {
                unsupported(format!(
                    "maze level {:#x} missing lvlprest.bin row {}",
                    level.level_id, room.preset_def
                ))
            })?;
        let field = |offset| i32::from_le_bytes(word(&raw[..], offset));
        // Animated presets such as Act V lava (0x7d..=0x7f) need only client-side
        // frame lists. Animation leaves the random stream and collision unchanged.
        let _ = field(PRESET_ANIMATE_OFFSET);
        if room.file_slot >= 6 {
            return Err(unsupported(format!(
                "invalid maze preset file slot {} for def {}",
                room.file_slot, room.preset_def
            )));
        }

        let start = PRESET_FILE_OFFSET + room.file_slot * FILE_SLOT_SIZE;
        let declaration = MemberDeclaration::from_slot(
            &raw[start..start + FILE_SLOT_SIZE],
            DeclarationSource::TableSlot {
                table: LEVEL_PRESETS_MEMBER,
                archive: cache.preset_archive.clone(),
                ordinal: room.preset_def,
                slot: room.file_slot,
            },
            true,
        )?;
        let name = declaration.name.clone();
        let file = match cache.ds1_cache.get(&name.to_ascii_lowercase()) {
            Some(file) => file.clone(),
            None => {
                let (member, bytes) = declaration.read_bytes(archives)?;
                let parsed = Rc::new(parse_ds1(archives, &member.name, &bytes, false, &cache.monsters)?);
                cache.ds1_cache.insert(name.to_ascii_lowercase(), parsed.clone());
                parsed
            }
        };

        let stride = file.width + 1;
        let [px, py] = [room.chunk[0] * 8, room.chunk[1] * 8];
        if px + grid_width > stride || py + grid_height > file.height + 1 {
            return Err(invalid_data(format!(
                "{name}: maze room chunk {:?} ({:?}) outside DS1 ({}x{})",
                room.chunk, room.size, file.width, file.height
            )));
        }

        let view = |plane: &[u32]| Grid {
            width: grid_width,
            height: grid_height,
            cells: (0..grid_height)
                .flat_map(|y| plane[(py + y) * stride + px..][..grid_width].iter().copied())
                .collect(),
        };

        let mut walls: Vec<Grid> = file.walls.iter().map(|plane| view(plane)).collect();
        let orientations: Vec<Grid> = file.orientations.iter().map(|plane| view(plane)).collect();
        if let Some(first) = walls.first_mut() {
            first.or_border(0x84);
        }
        for (layer, wall) in walls.iter_mut().enumerate().skip(1) {
            wall.cells
                .iter_mut()
                .for_each(|cell| *cell |= (layer as u32) << 18);
        }
        let mut floors: Vec<Grid> = file.floors.iter().map(|plane| view(plane)).collect();
        for (layer, floor) in floors.iter_mut().enumerate() {
            floor
                .cells
                .iter_mut()
                .for_each(|cell| *cell |= (layer as u32) << 18);
            floor.or_border(0x84);
        }
        let mut shadow = view(&file.shadow);
        shadow.or_border(0x84);

        let kill = field(PRESET_KILL_EDGE_OFFSET) != 0;
        let kill_edge = [
            kill && px + size[0] == file.width,
            kill && py + size[1] == file.height,
        ];
        let fill_blanks = field(PRESET_FILL_BLANKS_OFFSET) != 0;

        // The first room to load tiles on an unscanned map selects conditional units
        // for the entire map.
        let deferred = !room.scanned && file.draws.iter().any(Option::is_some);
        let (preset_units, preset_map_ai) = if deferred {
            (Vec::new(), Vec::new())
        } else {
            let (included_units, included_paths) = match map_units.get(&room.map_id) {
                Some(cached) => cached,
                None => {
                    let resolved = resolve_map_units(&file, &name, room)?;
                    map_units.entry(room.map_id).or_insert(resolved)
                }
            };
            maze_room_units(room.map_origin, room.origin, room.size, included_units, included_paths)
        };

        let mut warp_nodes = Vec::new();
        for (slot, &id) in level.warp.iter().enumerate() {
            if room.flags & (0x10 << slot) != 0 && id != -1 {
                let row = *cache
                    .warps
                    .iter()
                    .find(|row| row.id == id)
                    .ok_or_else(|| {
                        unsupported(format!(
                            "maze level {:#x} Vis slot {slot} warp {id} has no LvlWarp row",
                            level.level_id
                        ))
                    })?;
                warp_nodes.insert(0, row);
            }
        }

        let mut tiles = MoorRoomTiles::new_preset(
            level.level_id,
            level.warp,
            room.origin,
            room.size,
            room.flags,
            room.initial_seed,
            projects,
            walls.into_iter().map(|g| g.cells).collect(),
            orientations.into_iter().map(|g| g.cells).collect(),
            floors.into_iter().map(|g| g.cells).collect(),
            shadow.cells,
            fill_blanks,
            kill_edge,
            room.logicals,
            preset_units,
            preset_map_ai,
            warp_nodes,
        );
        if deferred {
            tiles.defer_preset_units(DeferredPresetUnits::maze(
                room.map_id,
                room.map_origin,
                room.post_alloc_seed.clone(),
                &file.units,
                &file.draws,
                &file.paths,
            ));
        }
        out.push(tiles);
    }

    MoorTileStage::from_rooms(out, cache.warps.clone())
}

/// Resolve conditional units for one scanned preset using the level draws
/// saved in `room.conditional_draws` when Scan or Pops was enabled.
/// Unscanned maps defer these choices until room activation.
fn resolve_map_units(
    file: &Ds1File,
    name: &str,
    room: &MazeRoom,
) -> io::Result<(Vec<SubPresetUnit>, Vec<Option<MapPath>>)> {
    if file.draws.iter().all(Option::is_none) {
        return Ok((file.units.clone(), file.paths.clone()));
    }
    if !room.scanned {
        return Err(invalid_data(format!("{name}: unscanned conditional units are decided at activation")));
    }
    let mut units = Vec::with_capacity(file.units.len());
    let mut paths = Vec::with_capacity(file.units.len());
    let mut lows = room.conditional_draws.iter();
    for ((unit, rule), path) in file.units.iter().zip(&file.draws).zip(&file.paths) {
        let keep = match rule {
            None => true,
            Some(rule) => {
                let low = lows.next().ok_or_else(|| {
                    invalid_data(format!("{name}: fewer level draws than conditional units"))
                })?;
                rule.accepts_low(*low)
            }
        };
        if keep {
            units.push(*unit);
            paths.push(path.clone());
        }
    }
    if lows.next().is_some() {
        return Err(invalid_data(format!(
            "{name}: more level draws than conditional units"
        )));
    }
    Ok((units, paths))
}
