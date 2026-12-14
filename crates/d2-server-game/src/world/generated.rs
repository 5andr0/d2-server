//! Generated act rooms share one activation and population order. Town rooms come first, followed
//! by each generated level in stage order. Logical neighbor lists include reordered links across
//! open borders. Allocated rooms keep a compact list of allocated neighbors, refreshed on both
//! sides of each allocation.
//!
//! Depth 3 loads tile data and creates monster presets. Depth 1 builds tiles and collision. A town
//! room draws its seed at allocation and stamps tiles from itself and allocated neighbors.
//! Population walks the act list head first, rolling for wandering monsters in every room and
//! placing presets, objects and monsters in new rooms.

#![cfg_attr(not(test), allow(dead_code))]

use std::io;
use std::sync::Arc;

use crate::shared::Shared;

use crate::live_handoff::{ClassTables, LiveGame, live_region};
use crate::{
    monster::{
        ai::{UnitId, mode},
        live::{
            Area, Barricade, MonsterTraits, Rules, SpawnSpec,
            ai_view::LiveRoom,
            inactive::{InactiveMonster, SaveRules},
        },
    },
    path::{CollisionMap, RoomGrid},
    seed::Seed,
    tile_collision::initial_spawn::SpawnPlacement,
    preset_resources::{
        act1_town::{
            cold_room::{self, TownPlan, start_placement},
            moor_border::{
                PrimaryBorder,
                desert::Act2Placement,
                jungle::Act3Placement,
                room_population::{
                    BARRICADE_PAIRS, DIABLO_CLONE, InactiveSpawn, MONSTER, MoorPopulation, OBJECT,
                    PopulationStart, PopulationTables, SpawnSource, TownPopRoom, WARP,
                },
                room_tiles::{MoorTileStage, NearRoom, OtherLevelLinks},
            },
            rooms::{PresetUnitKind, TownRooms, tiles::RoomTileActivation},
        },
        act45::{
            self,
            act4::Act4Placement,
            act5::Act5Placement,
            cow::generate_cow_level,
            rof::generate_river_of_flame_stage,
        },
        maze::{act2_tomb_levels, generate_indoor_level_cached, tile_stage::{MazeStageCache, maze_tile_stage_cached}},
        room_graph::{DestinationLoader, LogicalLevel, LogicalRoom, RoomId, resolve_open_border_vis},
        table_records,
    },
};
use crate::item::{
    ground::LootData,
    tables::{CHARSTATS_MEMBER, SKILLS_MEMBER},
};
use crate::monster::live::combat::{
    CombatRules,
    tables::{MISSCODE_MEMBER, MISSILES_MEMBER, SKILLSCODE_MEMBER, combat_rules},
};
use crate::monster::components::MonsterRegion;
use crate::monster::states::DIFFICULTYLEVELS_MEMBER;
use crate::monster::tables::{ANIMDATA_MEMBER, AnimData};
use crate::data_source::DataSource;
use crate::room_retirement::{IdleRoomWorld, retire_idle_rooms};
use crate::room_untile::{ActSide, DungeonMode, LevelClass, UntileLevel, UntileRoom, can_untile};

use super::activation::{Activation, INACTIVE};
use super::free_coords::{EXPFIELD_MEMBER, ExpField};
use super::portal::WorldObject;
use super::warp_tile::WorldWarp;

#[cfg(test)]
#[path = "mon_equip_tests.rs"]
mod mon_equip;

#[cfg(test)]
#[path = "inactive_item_tests.rs"]
mod inactive_item_tests;

pub(crate) const TOWN_LEVEL: i32 = 1;
pub(crate) const MOOR_LEVEL: i32 = 2;
pub(crate) const PLAINS_LEVEL: i32 = 3;
/// The map seed of the committed town and Blood Moor fixtures (`fill_tests`, `cold_room`).
pub(crate) const COMMITTED_MAP_SEED: u32 = 3;
/// The Cott4 room on map seed 3 uses its preset's logical regions for the coordinate list.
#[cfg(test)]
pub(crate) const MOOR_LOGICAL_ROOM: usize = 47;

fn unsupported(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, reason.into())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Source {
    Town(usize),
    /// A room of a generated level: the level id and its index in that level.
    Wild(i32, usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WorldRoom {
    pub(crate) level: i32,
    /// World tiles.
    pub(crate) origin: [i32; 2],
    pub(crate) size: [i32; 2],
    pub(crate) flags: u32,
    pub(crate) source: Source,
}

impl WorldRoom {
    pub(crate) fn contains_subtile(&self, [x, y]: [i32; 2]) -> bool {
        (self.origin[0] * 5..(self.origin[0] + self.size[0]) * 5).contains(&x)
            && (self.origin[1] * 5..(self.origin[1] + self.size[1]) * 5).contains(&y)
    }
}

/// The generated inputs the world borrows: the town plan and the moor's tables.
pub(crate) struct WorldSource {
    /// The act's town level (1 or 0x28).
    pub(crate) town_level: i32,
    pub(crate) town: TownPlan,
    /// The player's start: the size-two probe in the start room (`cold_room::start_placement`).
    pub(crate) start: SpawnPlacement<usize>,
    /// The data tables below do not depend on the map seed: sources of one install share them
    /// ([`WorldTables`]).
    pub(crate) tables: Arc<PopulationTables>,
    pub(crate) classes: Arc<ClassTables>,
    /// Each generated level of the stage in order: its id, primary-border `Vis` and warps.
    pub(crate) wild_levels: Arc<[WildLevelSource]>,
    /// Why a generated level after the Blood Moor ([`WILD_LEVELS`]) is not part of the act, when
    /// its generation failed: `level <id>: <error>` lines.
    pub(crate) plains_error: Option<String>,
    /// Levels with `LevelDefs.Portal` set, in table order.
    pub(crate) portal_levels: Arc<[i32]>,
    /// Whether to save monsters, by level ID.
    pub(crate) save_monsters: Arc<[bool]>,
    /// `LevelDefs.QuestFlag` and `QuestFlagEx` per level id.
    pub(crate) quest_flags: Arc<[[i32; 2]]>,
    /// `Levels.txt` `Waypoint` per level id (0xff: none).
    pub(crate) waypoint_ids: Arc<[u8]>,
    /// `LevelDefs.Position` per level id.
    pub(crate) level_positions: Arc<[i32]>,
    /// The installed player combat rows (`monster::combat_tables::combat_rules`, for `difficulty`).
    pub(crate) combat: Arc<CombatRules>,
    /// `DifficultyLevels.txt` `ResistPenalty` of `difficulty` (0 Normal, -40 Nightmare, -100 Hell).
    pub(crate) resist_penalty: i32,
    /// Difficulty used to build this source (0 Normal, 1 Nightmare, 2 Hell).
    pub(crate) difficulty: u8,
    /// Optional field table from `DATA\GLOBAL\expfield.d2`.
    pub(crate) field: Option<Arc<ExpField>>,
    /// Staff tomb level (0x42..=0x48 in Act II, zero elsewhere).
    pub(crate) staff_tomb_level: i32,
    /// Preset spawn points and post-generation seeds for non-town levels such as Tristram (0x26)
    /// and Uber Tristram (0x88).
    pub(crate) level_spawn_points: Arc<std::collections::BTreeMap<i32, (Vec<[i32; 3]>, Seed)>>,
}

/// One generated level of the act: its id, `Vis` and warps (`PrimaryBorder::vis`/`warp`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct WildLevelSource {
    pub(crate) id: i32,
    pub(crate) vis: [i32; 8],
    pub(crate) warp: [i32; 8],
}

/// The generated Act I levels after the Blood Moor: the Cold Plains, the Stony Field, the Dark
/// Wood, the Black Marsh, the Tamoe Highland, the Burial Grounds and the Secret Cow Level (0x27)
/// (`PrimaryBorder::generate_level` / `act45::cow::generate_cow_level`).
pub(crate) const WILD_LEVELS: [i32; 7] = [PLAINS_LEVEL, 4, 5, 6, 7, 0x11, act45::COW_LEVEL];
/// The generated Act I indoor/connector maze and preset levels (`generate_indoor_level`):
/// Den of Evil (`0x08`), Cave/Passage/Hole/Pit 1–2 (`0x09..=0x10`), Crypt & Mausoleum
/// (`0x12..=0x13`), Forgotten Tower & Cellars 1–5 (`0x14..=0x19`), Monastery Gate (`0x1a`),
/// Outer Cloister (`0x1b`, WP 5), Barracks (`0x1c`), Jail 1–3 (`0x1d..=0x1f`, WP 6), Inner
/// Cloister (`0x20`, WP 7), Cathedral (`0x21`), Catacombs 1–4 (`0x22..=0x25`, WP 8), and
/// Tristram (`0x26`).
pub(crate) const ACT1_MAZE_LEVELS: [i32; 30] = [
    0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17,
    0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26,
];
/// Act I levels generated after the Blood Moor, in strictly ascending level-id order for
/// `MoorPopulation` (`0x03..=0x27`, all 37 Act I non-town/non-moor levels).
const ACT1_LATER_LEVELS: [i32; 37] = [
    PLAINS_LEVEL, 4, 5, 6, 7, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, 0x11, 0x12,
    0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20, 0x21,
    0x22, 0x23, 0x24, 0x25, 0x26, act45::COW_LEVEL,
];

/// The Act II town and its generated outdoor levels: the Rocky Waste, the Dry Hills, the Far
/// Oasis, the Lost City, the Valley of Snakes and the Canyon of the Magi.
pub(crate) const LUT_GHOLEIN: i32 = 0x28;
pub(crate) const ACT2_WILD_LEVELS: [i32; 6] = [0x29, 0x2a, 0x2b, 0x2c, 0x2d, 0x2e];
/// All Act II indoor maze and boss preset levels (`generate_indoor_level`), in strictly ascending
/// order after [`ACT2_WILD_LEVELS`] (`0x2f..=0x4a`): Sewers 1–3 (`0x2f..=0x31`, WP 10), Harem 1–2
/// (`0x32..=0x33`), Palace Cellar 1–3 (`0x34..=0x36`, WP 15), Stony Tomb 1–2 (`0x37`, `0x3b`),
/// Halls of the Dead 1–3 (`0x38`, `0x39` WP 12, `0x3c`), Claw Viper Temple 1–2 (`0x3a`, `0x3d`),
/// Maggot Lair 1–3 (`0x3e..=0x40`), Ancient Tunnels (`0x41`), Tal Rasha's Tombs 1–7 (`0x42..=0x48`),
/// Duriel's Lair (`0x49`), and Arcane Sanctuary (`0x4a`, WP 16).
pub(crate) const ACT2_MAZE_LEVELS: [i32; 28] = [
    0x2f, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x3b, 0x3c, 0x3d,
    0x3e, 0x3f, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a,
];

/// The Act III town (Kurast Docks) and its generated outdoor/jungle/Kurast levels: Spider Forest,
/// Great Marsh, Flayer Jungle, Lower Kurast, Kurast Bazaar, Upper Kurast, Kurast Causeway and
/// Travincal.
pub(crate) const KURAST_DOCKTOWN: i32 = 0x4b;
pub(crate) const ACT3_WILD_LEVELS: [i32; 8] = [0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x52, 0x53];
/// All Act III indoor dungeon levels (`generate_indoor_level`), in strictly ascending order after
/// [`ACT3_WILD_LEVELS`] (`0x54..=0x66`): Spider Cave/Cavern (`0x54..=0x55`), Swampy Pit 1–3 &
/// Flayer Dungeon 1–3 (`0x56..=0x5b`), Kurast Sewers 1–2 (`0x5c..=0x5d`), Kurast Temples
/// (`0x5e..=0x63`), and Durance of Hate 1–3 (`0x64..=0x66`, WP 26 in `0x65`).
pub(crate) const ACT3_MAZE_LEVELS: [i32; 19] = [
    0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x5b, 0x5c, 0x5d, 0x5e, 0x5f, 0x60, 0x61, 0x62,
    0x63, 0x64, 0x65, 0x66,
];

/// The Act IV town and its generated levels: Outer Steppes, Plains of Despair, City of the
/// Damned, River of Flame (maze), and Chaos Sanctuary.
pub(crate) const PANDEMONIUM_FORTRESS: i32 = act45::PANDEMONIUM_FORTRESS;
pub(crate) const ACT4_WILD_LEVELS: [i32; 5] = [
    act45::OUTER_STEPPES,
    act45::PLAINS_OF_DESPAIR,
    act45::CITY_OF_THE_DAMNED,
    act45::RIVER_OF_FLAME,
    act45::CHAOS_SANCTUARY,
];

/// The Act V town and its generated outdoor/preset levels: Bloody Foothills, Frigid Highlands,
/// Arreat Plateau, Frozen Tundra, Arreat Summit, and Nihlathak's Temple.
pub(crate) const HARROGATH: i32 = act45::HARROGATH;
#[allow(dead_code)]
pub(crate) const ACT5_WILD_LEVELS: [i32; 6] = [
    act45::BLOODY_FOOTHILLS,
    act45::FRIGID_HIGHLANDS,
    act45::ARREAT_PLATEAU,
    act45::FROZEN_TUNDRA,
    act45::ARREAT_SUMMIT,
    act45::NIHILATHAKS_TEMPLE,
];
/// The Act V indoor maze and boss preset levels (`generate_indoor_level`): Crystalline Passage
/// (`0x71`, WP 33), Frozen River (`0x72`), Glacial Trail (`0x73`, WP 34), Drifter Cavern (`0x74`),
/// Ancients' Way (`0x76`, WP 37), Icy Cellar (`0x77`), Halls of Anguish/Pain/Vaught
/// (`0x7a..=0x7c`, WP 35), Abaddon / Pit of Acheron / Infernal Pit (`0x7d..=0x7f`), Worldstone
/// Keep 1–3 (`0x80..=0x82`, WP 38), Throne of Destruction (`0x83`), Worldstone Chamber (`0x84`),
/// Matron's Den (`0x85`), Furnace of Pain (`0x87`), and Uber Tristram (`0x88`).
pub(crate) const ACT5_MAZE_LEVELS: [i32; 20] = [
    0x71, 0x72, 0x73, 0x74, 0x76, 0x77, 0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f, 0x80, 0x81, 0x82, 0x83,
    0x84, act45::MATRONS_DEN, act45::FURNACE_OF_PAIN, act45::UBER_TRISTRAM,
];
/// All Act V levels after Harrogath (`0x6d`), in strictly ascending level-id order for
/// `MoorPopulation` (`0x6e..=0x88`, completing all 136/136 levels of `Levels.txt`).
pub(crate) const ACT5_LATER_LEVELS: [i32; 27] = [
    0x6e, 0x6f, 0x70, 0x71, 0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79,
    0x7a, 0x7b, 0x7c, 0x7d, 0x7e, 0x7f, 0x80, 0x81, 0x82, 0x83, 0x84,
    act45::MATRONS_DEN, act45::FORGOTTEN_SANDS, act45::FURNACE_OF_PAIN, act45::UBER_TRISTRAM,
];

/// Level `id` of [`ACT1_LATER_LEVELS`] (`PrimaryBorder::generate_level`, Cow Level `0x27`, or
/// `generate_indoor_level`) through its room stage.
fn wild_level(
    archives: &mut DataSource,
    map_seed: u32,
    difficulty: u8,
    id: i32,
    maze_cache: &mut MazeStageCache,
) -> io::Result<(WildLevelSource, MoorTileStage, LevelSpawnPoints)> {
    let points = |points: &Vec<[i32; 3]>, seed: &Seed| (!points.is_empty()).then(|| (points.clone(), seed.clone()));
    if ACT1_MAZE_LEVELS.contains(&id) {
        let maze = generate_indoor_level_cached(archives, maze_cache, map_seed, usize::from(difficulty), id)?;
        let stage = maze_tile_stage_cached(&maze, archives, maze_cache)?;
        let spawn = points(&maze.spawn_points, &maze.level_seed);
        return Ok((WildLevelSource { id: maze.level_id, vis: maze.vis, warp: maze.warp }, stage, spawn));
    }
    if id == act45::COW_LEVEL {
        let border = generate_cow_level(archives, map_seed, difficulty)?;
        let rooms = border.plan_rooms(archives)?;
        let stage = border.room_tile_stage(&rooms, archives)?;
        let spawn = points(&rooms.spawn_points, &rooms.plan.post_room_seed);
        return Ok((WildLevelSource { id: border.level_id(), vis: *border.vis(), warp: *border.warp() }, stage, spawn));
    }
    let (mut border, _) = PrimaryBorder::generate_level(archives, map_seed, difficulty, id)?;
    border.link_outdoor_room_exits()?;
    border.spawn_level_presets(archives)?;
    let rooms = border.plan_rooms(archives)?;
    let stage = border.room_tile_stage(&rooms, archives)?;
    let spawn = points(&rooms.spawn_points, &rooms.plan.post_room_seed);
    Ok((WildLevelSource { id: border.level_id(), vis: *border.vis(), warp: *border.warp() }, stage, spawn))
}

/// Preset spawn points and the level seed after generation.
type LevelSpawnPoints = Option<(Vec<[i32; 3]>, Seed)>;

/// Level definition record size and portal field offset.
const LEVEL_DEF_RECORD_SIZE: usize = 0x9c;
/// Level definition offsets for QuestFlag and QuestFlagEx.
const LEVEL_DEF_QUEST_FLAG: usize = 0x00;
const LEVEL_DEF_QUEST_FLAG_EX: usize = 0x04;
const LEVEL_DEF_PORTAL: usize = 0x8c;
const LEVEL_DEF_SAVE_MONSTERS: usize = 0x94;
/// Position lies between Portal (0x8c) and SaveMonsters (0x94).
const LEVEL_DEF_POSITION: usize = 0x90;
const LEVEL_RECORD_SIZE: usize = 0x220;
/// Waypoint offset in a level record.
const LEVEL_WAYPOINT: usize = 0xe4;

fn read_member(archives: &mut DataSource, member: &str) -> io::Result<Vec<u8>> {
    Ok(archives
        .read_gameplay(member)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("missing {member}")))?
        .bytes)
}

fn level_def_field(row: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(row[offset..offset + 4].try_into().unwrap())
}

/// Read portal levels in table order and the monster save flag for each level.
fn level_defs(archives: &mut DataSource) -> io::Result<(Vec<i32>, Vec<bool>, Vec<[i32; 2]>, Vec<u8>, Vec<i32>)> {
    let levels = read_member(archives, r"data\global\excel\levels.bin")?;
    let definitions = read_member(archives, r"data\global\excel\leveldefs.bin")?;
    let (level_count, level_rows) = table_records(&levels, "levels.bin", LEVEL_RECORD_SIZE)?;
    let waypoints = level_rows.chunks_exact(LEVEL_RECORD_SIZE).map(|row| row[LEVEL_WAYPOINT]).collect();
    let (_, definitions) = table_records(&definitions, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
    let portal = definitions
        .chunks_exact(LEVEL_DEF_RECORD_SIZE)
        .take(level_count as usize)
        .enumerate()
        .filter(|(_, row)| level_def_field(row, LEVEL_DEF_PORTAL) != 0)
        .map(|(id, _)| id as i32)
        .collect();
    let save = definitions.chunks_exact(LEVEL_DEF_RECORD_SIZE).map(|row| level_def_field(row, LEVEL_DEF_SAVE_MONSTERS) != 0).collect();
    let quest = definitions
        .chunks_exact(LEVEL_DEF_RECORD_SIZE)
        .map(|row| [level_def_field(row, LEVEL_DEF_QUEST_FLAG), level_def_field(row, LEVEL_DEF_QUEST_FLAG_EX)])
        .collect();
    let positions = definitions.chunks_exact(LEVEL_DEF_RECORD_SIZE).map(|row| level_def_field(row, LEVEL_DEF_POSITION)).collect();
    Ok((portal, save, quest, waypoints, positions))
}

/// `combat_rules` and `ResistPenalty` from the installed charstats, difficultylevels, missiles,
/// skills, the skill and missile calc code, item tables and AnimData for `difficulty` (`0/1/2`).
pub(crate) fn installed_combat_rules(archives: &mut DataSource, difficulty_index: u8) -> io::Result<(CombatRules, i32)> {
    let native = archives.is_native_d2r();
    let roster = crate::player_classes::PlayerClasses::for_source(archives);
    let mut read = |member: &str| -> io::Result<Vec<u8>> {
        Ok(archives.read_gameplay(member).map_err(io::Error::other)?.ok_or_else(|| unsupported(member))?.bytes)
    };
    let charstats = read(CHARSTATS_MEMBER)?;
    let difficulty = read(DIFFICULTYLEVELS_MEMBER)?;
    let missiles = read(MISSILES_MEMBER)?;
    let skills = read(SKILLS_MEMBER)?;
    let skill_code = read(SKILLSCODE_MEMBER)?;
    let miss_code = read(MISSCODE_MEMBER)?;
    let anim = AnimData::parse_for(&read(ANIMDATA_MEMBER)?, roster)?;
    let states = read(crate::item::tables::STATES_MEMBER)?;
    let levels = read(r"data\global\excel\levels.bin")?;
    let monstats = read(crate::monster::monstats::MONSTATS_MEMBER)?;
    let monstats2 = read(crate::monster::monstats::MONSTATS2_MEMBER)?;
    let overlay = read(r"data\global\excel\overlay.bin")?;
    let skilldesc = read(crate::item::skill_select::SKILLDESC_MEMBER)?;
    let skill_ext = native.then(|| read(r"data\global\excel\skills_ext.bin")).transpose()?;
    let tables = LootData::load(archives)?.tables;
    let resist_penalty = crate::monster::states::resist_penalty(&difficulty, difficulty_index)?;
    let mut rules = combat_rules(&charstats, &difficulty, &missiles, &skills, &skill_code, &miss_code, &tables, &anim, difficulty_index)?;
    if let Some(extra) = skill_ext {
        crate::monster::live::combat::tables::load_native_parameters(&mut rules, &charstats, &skills, &extra, &missiles)?;
        let (_, rows) = table_records(&levels, "levels.bin", LEVEL_RECORD_SIZE)?;
        rules.prevent_town_portal = rows.chunks_exact(LEVEL_RECORD_SIZE).map(|row| row[0x1ad] != 0).collect();
    }
    crate::monster::live::combat::tables::load_skilldesc(&mut rules, &skilldesc)?;
    // Overlay count for bounds checks. Each record occupies 0x84 bytes.
    rules.overlay_count = Some(crate::preset_resources::table_records(&overlay, "overlay.bin", 0x84)?.0 as u32);
    crate::monster::live::combat::skill_sor::load_tables(&mut rules.sorc, &states, &levels)?;
    crate::monster::live::combat::skill_druid::load_tables(&mut rules.druid, &states, &monstats, &monstats2, &anim)?;
    crate::monster::live::combat::summon::load_tables(&mut rules.summon, archives)?;
    crate::monster::live::combat::mon_skill::load_tables(&mut rules.monskill, archives)?;
    Ok((rules, resist_penalty))
}

/// The data tables of a world that depend neither on the map seed nor on the act, for one
/// install, difficulty and expansion mode: every act source built from them shares them.
#[derive(Clone)]
pub(crate) struct WorldTables {
    tables: Arc<PopulationTables>,
    classes: Arc<ClassTables>,
    portal_levels: Arc<[i32]>,
    save_monsters: Arc<[bool]>,
    quest_flags: Arc<[[i32; 2]]>,
    waypoint_ids: Arc<[u8]>,
    level_positions: Arc<[i32]>,
    combat: Arc<CombatRules>,
    resist_penalty: i32,
    field: Option<Arc<ExpField>>,
}

impl WorldTables {
    /// Read the tables of `difficulty` (`0/1/2`).
    pub(crate) fn read(archives: &mut DataSource, difficulty: u8) -> io::Result<Self> {
        let (portal_levels, save_monsters, quest_flags, waypoint_ids, level_positions) = level_defs(archives)?;
        let (combat, resist_penalty) = installed_combat_rules(archives, difficulty)?;
        Ok(Self {
            tables: Arc::new(PopulationTables::read(archives)?),
            classes: Arc::new(ClassTables::read(archives)?),
            portal_levels: portal_levels.into(),
            save_monsters: save_monsters.into(),
            quest_flags: quest_flags.into(),
            waypoint_ids: waypoint_ids.into(),
            level_positions: level_positions.into(),
            combat: Arc::new(combat),
            resist_penalty,
            field: match archives.read(EXPFIELD_MEMBER).map_err(io::Error::other)? {
                Some(member) => Some(Arc::new(ExpField::parse(&member.bytes)?)),
                None => None,
            },
        })
    }
}

impl WorldSource {
    /// Generate act 0..=4 using tables shared by the same installation, difficulty and expansion
    /// mode.
    pub(crate) fn generate_act(
        archives: &mut DataSource,
        act: u8,
        map_seed: u32,
        difficulty: u8,
        tables: &WorldTables,
    ) -> io::Result<(Self, MoorTileStage)> {
        let known = Some(tables);
        match act {
            0 => Self::act1_with(archives, map_seed, difficulty, known),
            1 => Self::act2_with(archives, map_seed, difficulty, known),
            2 => Self::act3_with(archives, map_seed, difficulty, known),
            3 => Self::act4_with(archives, map_seed, difficulty, known),
            4 => Self::act5_with(archives, map_seed, difficulty, known),
            _ => Err(io::Error::new(io::ErrorKind::Unsupported, format!("InitDrlgAct of act {act}"))),
        }
    }

    /// Generate the committed town and Blood Moor of map seed 3 (Normal).
    pub(crate) fn load(archives: &mut DataSource) -> io::Result<(Self, MoorTileStage)> {
        Self::generate(archives, COMMITTED_MAP_SEED)
    }

    /// Generate Act I on Normal from the low word of the initial seed.
    pub(crate) fn generate(archives: &mut DataSource, map_seed: u32) -> io::Result<(Self, MoorTileStage)> {
        Self::generate_for_difficulty(archives, map_seed, 0)
    }

    /// Generate Act I for the selected difficulty. Place the levels and town start before building
    /// Blood Moor exits, presets, rooms and tile data.
    pub(crate) fn generate_for_difficulty(archives: &mut DataSource, map_seed: u32, difficulty: u8) -> io::Result<(Self, MoorTileStage)> {
        Self::act1_with(archives, map_seed, difficulty, None)
    }

    fn act1_with(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        known: Option<&WorldTables>,
    ) -> io::Result<(Self, MoorTileStage)> {
        if difficulty >= 3 {
            return Err(unsupported(format!("invalid difficulty {difficulty}")));
        }
        let (mut border, committed) = PrimaryBorder::generate(archives, map_seed, difficulty)?;
        let moor = (committed.moor_origin.ok_or_else(|| unsupported("missing Blood Moor origin"))?, border.level_size());
        let town = cold_room::plan(archives, committed)?;
        border.link_outdoor_room_exits()?;
        border.spawn_level_presets(archives)?;
        let rooms = border.plan_rooms(archives)?;
        // Each later level joins the act when its generation runs; an unported case leaves the
        // level out and records why.
        let mut stage = border.room_tile_stage(&rooms, archives)?;
        let mut maze_cache = MazeStageCache::new(archives)?;
        let mut later = Vec::new();
        let mut level_spawn_points = std::collections::BTreeMap::new();
        let mut errors = Vec::new();
        for id in ACT1_LATER_LEVELS {
            match wild_level(archives, map_seed, difficulty, id, &mut maze_cache) {
                Ok((level, level_stage, spawn)) => {
                    stage.append(level_stage)?;
                    if let Some(spawn) = spawn {
                        level_spawn_points.insert(level.id, spawn);
                    }
                    later.push(level);
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let plains_error = (!errors.is_empty()).then(|| errors.join("\n"));
        // A start room the Blood Moor can reach takes its collision from both levels: clone the
        // cold tile stage for the scratch act instead of rebuilding every Act I level from MPQs.
        let (start, scratch) = if town.marker_reaches_moor(moor.0, moor.1)? {
            let placeholder = SpawnPlacement { room: town.marker.room_index, subtile: [0, 0] };
            (placeholder, Some(stage.clone()))
        } else {
            (town.activate_cold(moor.0, moor.1)?.placement, None)
        };
        let shared = match known {
            Some(known) => known.clone(),
            None => WorldTables::read(archives, difficulty)?,
        };
        let mut source = Self {
            town_level: TOWN_LEVEL,
            town,
            start,
            tables: shared.tables,
            classes: shared.classes,
            wild_levels: std::iter::once(WildLevelSource { id: MOOR_LEVEL, vis: *border.vis(), warp: *border.warp() })
                .chain(later)
                .collect(),
            plains_error,
            portal_levels: shared.portal_levels,
            save_monsters: shared.save_monsters,
            quest_flags: shared.quest_flags,
            waypoint_ids: shared.waypoint_ids,
            level_positions: shared.level_positions,
            combat: shared.combat,
            resist_penalty: shared.resist_penalty,
            difficulty,
            field: shared.field,
            staff_tomb_level: 0,
            level_spawn_points: Arc::new(level_spawn_points),
        };
        if let Some(stage) = scratch {
            source.start = source.act_start(stage)?;
        }
        Ok((source, stage))
    }

    /// Generate Act II on Normal.
    pub(crate) fn generate_act2(archives: &mut DataSource, map_seed: u32) -> io::Result<(Self, MoorTileStage)> {
        Self::generate_act2_for_difficulty(archives, map_seed, 0)
    }

    /// Generate Act II for the selected map seed and difficulty.
    pub(crate) fn generate_act2_for_difficulty(archives: &mut DataSource, map_seed: u32, difficulty: u8) -> io::Result<(Self, MoorTileStage)> {
        Self::act2_with(archives, map_seed, difficulty, None)
    }

    fn act2_with(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        known: Option<&WorldTables>,
    ) -> io::Result<(Self, MoorTileStage)> {
        if difficulty >= 3 {
            return Err(unsupported(format!("invalid difficulty {difficulty}")));
        }
        let definitions = read_member(archives, r"data\global\excel\leveldefs.bin")?;
        let (_, raw) = table_records(&definitions, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
        let rows: Vec<[u8; LEVEL_DEF_RECORD_SIZE]> =
            raw.chunks_exact(LEVEL_DEF_RECORD_SIZE).map(|row| row.try_into().expect("record size")).collect();
        let act = Act2Placement::place(&rows, difficulty, map_seed)?;
        let town = act.plan_lut_gholein(archives)?;
        let mut stage: Option<MoorTileStage> = None;
        let mut wild_levels = Vec::new();
        let mut errors = Vec::new();
        let mut level_spawn_points = std::collections::BTreeMap::new();
        for id in ACT2_WILD_LEVELS {
            let level = (|| {
                let (border, _) = PrimaryBorder::generate_desert_level(archives, map_seed, difficulty, id)?;
                let rooms = border.plan_rooms(archives)?;
                let level_stage = border.room_tile_stage(&rooms, archives)?;
                io::Result::Ok((border, rooms, level_stage))
            })();
            match level {
                Ok((border, rooms, level_stage)) => {
                    // Outdoor presets can supply a spawn point distinct from the waypoint.
                    if !rooms.spawn_points.is_empty() {
                        level_spawn_points.insert(id, (rooms.spawn_points, rooms.plan.post_room_seed));
                    }
                    wild_levels.push(WildLevelSource { id, vis: *border.vis(), warp: *border.warp() });
                    match stage.as_mut() {
                        Some(stage) => stage.append(level_stage)?,
                        None => stage = Some(level_stage),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let mut maze_cache = MazeStageCache::new(archives)?;
        for id in ACT2_MAZE_LEVELS {
            let level = (|| {
                let maze = generate_indoor_level_cached(archives, &mut maze_cache, map_seed, usize::from(difficulty), id)?;
                let level_stage = maze_tile_stage_cached(&maze, archives, &mut maze_cache)?;
                io::Result::Ok((maze, level_stage))
            })();
            match level {
                Ok((maze, level_stage)) => {
                    if !maze.spawn_points.is_empty() {
                        level_spawn_points.insert(id, (maze.spawn_points, maze.level_seed));
                    }
                    wild_levels.push(WildLevelSource { id, vis: maze.vis, warp: maze.warp });
                    match stage.as_mut() {
                        Some(stage) => stage.append(level_stage)?,
                        None => stage = Some(level_stage),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let stage = stage.ok_or_else(|| unsupported(format!("no Act II outdoor level generated: {}", errors.join("; "))))?;
        let shared = match known {
            Some(known) => known.clone(),
            None => WorldTables::read(archives, difficulty)?,
        };
        let start = SpawnPlacement { room: town.marker.room_index, subtile: [0, 0] };
        let source = Self {
            town_level: LUT_GHOLEIN,
            town,
            start,
            tables: shared.tables,
            classes: shared.classes,
            wild_levels: wild_levels.into(),
            plains_error: (!errors.is_empty()).then(|| errors.join("\n")),
            portal_levels: shared.portal_levels,
            save_monsters: shared.save_monsters,
            quest_flags: shared.quest_flags,
            waypoint_ids: shared.waypoint_ids,
            level_positions: shared.level_positions,
            combat: shared.combat,
            resist_penalty: shared.resist_penalty,
            difficulty,
            field: shared.field,
            staff_tomb_level: act2_tomb_levels(map_seed).0,
            level_spawn_points: Arc::new(level_spawn_points),
        };
        Ok((source, stage))
    }

    /// Generate Act III on Normal.
    pub(crate) fn generate_act3(archives: &mut DataSource, map_seed: u32) -> io::Result<(Self, MoorTileStage)> {
        Self::generate_act3_for_difficulty(archives, map_seed, 0)
    }

    /// Generate Act III for the selected map seed and difficulty.
    pub(crate) fn generate_act3_for_difficulty(archives: &mut DataSource, map_seed: u32, difficulty: u8) -> io::Result<(Self, MoorTileStage)> {
        Self::act3_with(archives, map_seed, difficulty, None)
    }

    fn act3_with(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        known: Option<&WorldTables>,
    ) -> io::Result<(Self, MoorTileStage)> {
        if difficulty >= 3 {
            return Err(unsupported(format!("invalid difficulty {difficulty}")));
        }
        let definitions = read_member(archives, r"data\global\excel\leveldefs.bin")?;
        let (_, raw) = table_records(&definitions, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
        let rows: Vec<[u8; LEVEL_DEF_RECORD_SIZE]> =
            raw.chunks_exact(LEVEL_DEF_RECORD_SIZE).map(|row| row.try_into().expect("record size")).collect();
        let act = Act3Placement::place(&rows, difficulty, map_seed)?;
        let town = act.plan_kurast_docks(archives)?;
        let mut stage: Option<MoorTileStage> = None;
        let mut wild_levels = Vec::new();
        let mut errors = Vec::new();
        for id in ACT3_WILD_LEVELS {
            let level = (|| {
                let (border, _) = PrimaryBorder::generate_jungle_level(archives, map_seed, difficulty, id)?;
                let rooms = border.plan_rooms(archives)?;
                let level_stage = border.room_tile_stage(&rooms, archives)?;
                io::Result::Ok((border, level_stage))
            })();
            match level {
                Ok((border, level_stage)) => {
                    wild_levels.push(WildLevelSource { id, vis: *border.vis(), warp: *border.warp() });
                    match stage.as_mut() {
                        Some(stage) => stage.append(level_stage)?,
                        None => stage = Some(level_stage),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let mut level_spawn_points = std::collections::BTreeMap::new();
        let mut maze_cache = MazeStageCache::new(archives)?;
        for id in ACT3_MAZE_LEVELS {
            let level = (|| {
                let maze = generate_indoor_level_cached(archives, &mut maze_cache, map_seed, usize::from(difficulty), id)?;
                let level_stage = maze_tile_stage_cached(&maze, archives, &mut maze_cache)?;
                io::Result::Ok((maze, level_stage))
            })();
            match level {
                Ok((maze, level_stage)) => {
                    if !maze.spawn_points.is_empty() {
                        level_spawn_points.insert(id, (maze.spawn_points, maze.level_seed));
                    }
                    wild_levels.push(WildLevelSource { id, vis: maze.vis, warp: maze.warp });
                    match stage.as_mut() {
                        Some(stage) => stage.append(level_stage)?,
                        None => stage = Some(level_stage),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let stage = stage.ok_or_else(|| unsupported(format!("no Act III outdoor level generated: {}", errors.join("; "))))?;
        let shared = match known {
            Some(known) => known.clone(),
            None => WorldTables::read(archives, difficulty)?,
        };
        let start = SpawnPlacement { room: town.marker.room_index, subtile: [0, 0] };
        let source = Self {
            town_level: KURAST_DOCKTOWN,
            town,
            start,
            tables: shared.tables,
            classes: shared.classes,
            wild_levels: wild_levels.into(),
            plains_error: (!errors.is_empty()).then(|| errors.join("\n")),
            portal_levels: shared.portal_levels,
            save_monsters: shared.save_monsters,
            quest_flags: shared.quest_flags,
            waypoint_ids: shared.waypoint_ids,
            level_positions: shared.level_positions,
            combat: shared.combat,
            resist_penalty: shared.resist_penalty,
            difficulty,
            field: shared.field,
            staff_tomb_level: 0,
            level_spawn_points: Arc::new(level_spawn_points),
        };
        Ok((source, stage))
    }

    /// Generate Act IV on Normal.
    pub(crate) fn generate_act4(archives: &mut DataSource, map_seed: u32) -> io::Result<(Self, MoorTileStage)> {
        Self::generate_act4_for_difficulty(archives, map_seed, 0)
    }

    /// Generate Act IV for the selected map seed and difficulty.
    pub(crate) fn generate_act4_for_difficulty(archives: &mut DataSource, map_seed: u32, difficulty: u8) -> io::Result<(Self, MoorTileStage)> {
        Self::act4_with(archives, map_seed, difficulty, None)
    }

    fn act4_with(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        known: Option<&WorldTables>,
    ) -> io::Result<(Self, MoorTileStage)> {
        if difficulty >= 3 {
            return Err(unsupported(format!("invalid difficulty {difficulty}")));
        }
        let definitions = read_member(archives, r"data\global\excel\leveldefs.bin")?;
        let (_, raw) = table_records(&definitions, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
        let rows: Vec<[u8; LEVEL_DEF_RECORD_SIZE]> =
            raw.chunks_exact(LEVEL_DEF_RECORD_SIZE).map(|row| row.try_into().expect("record size")).collect();
        let act = Act4Placement::place(&rows, difficulty, map_seed)?;
        let town = act.plan_pandemonium_fortress(archives)?;
        let mut stage: Option<MoorTileStage> = None;
        let mut wild_levels = Vec::new();
        let mut errors = Vec::new();
        for id in ACT4_WILD_LEVELS {
            let level = if id == act45::RIVER_OF_FLAME {
                generate_river_of_flame_stage(archives, map_seed, difficulty).map(|(b, _, s)| (b, s))
            } else {
                (|| {
                    let (border, _) = act45::act4::generate_act4_outdoor(archives, map_seed, difficulty, id)?;
                    let rooms = border.plan_rooms(archives)?;
                    let level_stage = border.room_tile_stage(&rooms, archives)?;
                    io::Result::Ok((border, level_stage))
                })()
            };
            match level {
                Ok((border, level_stage)) => {
                    wild_levels.push(WildLevelSource { id, vis: *border.vis(), warp: *border.warp() });
                    match stage.as_mut() {
                        Some(stage) => stage.append(level_stage)?,
                        None => stage = Some(level_stage),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let stage = stage.ok_or_else(|| unsupported(format!("no Act IV level generated: {}", errors.join("; "))))?;
        let shared = match known {
            Some(known) => known.clone(),
            None => WorldTables::read(archives, difficulty)?,
        };
        let start = SpawnPlacement { room: town.marker.room_index, subtile: [0, 0] };
        let source = Self {
            town_level: PANDEMONIUM_FORTRESS,
            town,
            start,
            tables: shared.tables,
            classes: shared.classes,
            wild_levels: wild_levels.into(),
            plains_error: (!errors.is_empty()).then(|| errors.join("\n")),
            portal_levels: shared.portal_levels,
            save_monsters: shared.save_monsters,
            quest_flags: shared.quest_flags,
            waypoint_ids: shared.waypoint_ids,
            level_positions: shared.level_positions,
            combat: shared.combat,
            resist_penalty: shared.resist_penalty,
            difficulty,
            field: shared.field,
            staff_tomb_level: 0,
            level_spawn_points: Arc::default(),
        };
        Ok((source, stage))
    }

    /// Generate Act V on Normal.
    pub(crate) fn generate_act5(archives: &mut DataSource, map_seed: u32) -> io::Result<(Self, MoorTileStage)> {
        Self::generate_act5_for_difficulty(archives, map_seed, 0)
    }

    /// Generate Act V for the selected map seed and difficulty.
    pub(crate) fn generate_act5_for_difficulty(archives: &mut DataSource, map_seed: u32, difficulty: u8) -> io::Result<(Self, MoorTileStage)> {
        Self::act5_with(archives, map_seed, difficulty, None)
    }

    fn act5_with(
        archives: &mut DataSource,
        map_seed: u32,
        difficulty: u8,
        known: Option<&WorldTables>,
    ) -> io::Result<(Self, MoorTileStage)> {
        if difficulty >= 3 {
            return Err(unsupported(format!("invalid difficulty {difficulty}")));
        }
        let definitions = read_member(archives, r"data\global\excel\leveldefs.bin")?;
        let (_, raw) = table_records(&definitions, "leveldefs.bin", LEVEL_DEF_RECORD_SIZE)?;
        let rows: Vec<[u8; LEVEL_DEF_RECORD_SIZE]> =
            raw.chunks_exact(LEVEL_DEF_RECORD_SIZE).map(|row| row.try_into().expect("record size")).collect();
        let act = Act5Placement::place(&rows, difficulty, map_seed)?;
        let town = act.plan_harrogath(archives)?;
        let mut stage: Option<MoorTileStage> = None;
        let mut wild_levels = Vec::new();
        let mut level_spawn_points = std::collections::BTreeMap::new();
        let mut errors = Vec::new();
        let mut maze_cache = MazeStageCache::new(archives)?;
        // The native Summit is a type-2 preset. Its LevelId selects the installed map,
        // whose scan supplies the return portal marker.
        let summit = archives.is_native_d2r().then_some(act45::COLOSSAL_SUMMIT);
        for id in ACT5_LATER_LEVELS.into_iter().chain(summit) {
            let level = if ACT5_MAZE_LEVELS.contains(&id) || id == act45::COLOSSAL_SUMMIT {
                (|| {
                    let maze = generate_indoor_level_cached(archives, &mut maze_cache, map_seed, usize::from(difficulty), id)?;
                    let level_stage = maze_tile_stage_cached(&maze, archives, &mut maze_cache)?;
                    if !maze.spawn_points.is_empty() {
                        level_spawn_points.insert(id, (maze.spawn_points.clone(), maze.level_seed.clone()));
                    }
                    io::Result::Ok((WildLevelSource { id, vis: maze.vis, warp: maze.warp }, level_stage))
                })()
            } else if id == act45::FORGOTTEN_SANDS {
                (|| {
                    let border = act45::ubers::generate_forgotten_sands(archives, map_seed, difficulty)?;
                    let rooms = border.plan_rooms(archives)?;
                    if !rooms.spawn_points.is_empty() {
                        level_spawn_points.insert(id, (rooms.spawn_points.clone(), rooms.plan.post_room_seed.clone()));
                    }
                    let level_stage = border.room_tile_stage(&rooms, archives)?;
                    io::Result::Ok((WildLevelSource { id, vis: *border.vis(), warp: *border.warp() }, level_stage))
                })()
            } else if matches!(id, act45::ARREAT_SUMMIT | act45::NIHILATHAKS_TEMPLE) {
                act45::act5::generate_act5_preset_stage(archives, map_seed, difficulty, id)
                    .map(|(border, rooms, stage)| {
                        if !rooms.spawn_points.is_empty() {
                            level_spawn_points.insert(id, (rooms.spawn_points, rooms.plan.post_room_seed));
                        }
                        (WildLevelSource { id, vis: *border.vis(), warp: *border.warp() }, stage)
                    })
            } else {
                (|| {
                    let (border, _) = act45::act5::generate_act5_outdoor(archives, map_seed, difficulty, id)?;
                    let rooms = border.plan_rooms(archives)?;
                    let level_stage = border.room_tile_stage(&rooms, archives)?;
                    io::Result::Ok((WildLevelSource { id, vis: *border.vis(), warp: *border.warp() }, level_stage))
                })()
            };
            match level {
                Ok((level_src, level_stage)) => {
                    wild_levels.push(level_src);
                    match stage.as_mut() {
                        Some(stage) => stage.append(level_stage)?,
                        None => stage = Some(level_stage),
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Unsupported => errors.push(format!("level {id}: {error}")),
                Err(error) => return Err(error),
            }
        }
        let stage = stage.ok_or_else(|| unsupported(format!("no Act V level generated: {}", errors.join("; "))))?;
        let shared = match known {
            Some(known) => known.clone(),
            None => WorldTables::read(archives, difficulty)?,
        };
        let start = SpawnPlacement { room: town.marker.room_index, subtile: [0, 0] };
        let source = Self {
            town_level: HARROGATH,
            town,
            start,
            tables: shared.tables,
            classes: shared.classes,
            wild_levels: wild_levels.into(),
            plains_error: (!errors.is_empty()).then(|| errors.join("\n")),
            portal_levels: shared.portal_levels,
            save_monsters: shared.save_monsters,
            quest_flags: shared.quest_flags,
            waypoint_ids: shared.waypoint_ids,
            level_positions: shared.level_positions,
            combat: shared.combat,
            resist_penalty: shared.resist_penalty,
            difficulty,
            field: shared.field,
            staff_tomb_level: 0,
            level_spawn_points: Arc::new(level_spawn_points),
        };
        Ok((source, stage))
    }

    /// Allocate the start room and cross-level neighbors in a scratch act before probing a size-two
    /// footprint.
    pub(super) fn act_start(&self, stage: MoorTileStage) -> io::Result<SpawnPlacement<usize>> {
        const UNPOPULATED: PopulationStart =
            PopulationStart { game_seed: Seed::from_words(0, 0), region_seed: 0, control_draw: 0, guids: [0; 3] };
        let game = LiveGame { difficulty: self.difficulty, expansion: true, multiplayer: true };
        let mut world = World::new(self, stage, UNPOPULATED, game)?;
        let mut map = world.map.take().ok_or_else(|| unsupported("scratch act without collision"))?;
        let owner = self.town.marker.room_index;
        world.swap_active(&mut map, None, Some(owner))?;
        let grid = &map.rooms[owner];
        start_placement(owner, [grid.x0, grid.y0], [grid.width, grid.height], &grid.cells, self.town.marker.tile)
    }
}

/// The act's generated levels as the cross-level near resolution loads them.
struct Levels(Vec<LogicalLevel>);

impl DestinationLoader for Levels {
    fn load_or_generate(&mut self, level_id: i32) -> io::Result<Option<&LogicalLevel>> {
        Ok(self.0.iter().find(|level| level.id == level_id))
    }
}

/// A new population unit that joins its room's update list ([`World::take_population_links`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PopulationLink {
    Object(u32),
    /// A warp: its `0x09 AssignWarp`.
    Warp(u32),
}

/// The act room set: activation, realization and population.
pub(crate) struct World<'a> {
    /// Town level of this act.
    pub(crate) town_level: i32,
    pub(crate) rooms: Vec<WorldRoom>,
    pub(crate) town_count: usize,
    pub(crate) activation: Activation,
    town: RoomTileActivation<'a>,
    pub(crate) population: MoorPopulation<'a>,
    classes: Arc<ClassTables>,
    /// The installed player combat rows.
    pub(crate) combat: Arc<CombatRules>,
    /// `DifficultyLevels.txt` `ResistPenalty` for this game's difficulty.
    pub(crate) resist_penalty: i32,
    game: LiveGame,
    /// Whether each room has been populated.
    pub(crate) populated: Vec<bool>,
    /// Client count per room.
    pub(crate) clients: Vec<u32>,
    /// Allocated neighbors of each allocated room.
    compact: Vec<Vec<usize>>,
    /// Population units already handed to the live area.
    pub(crate) handed: usize,
    /// Monster classes the area has rules for.
    pub(crate) known_classes: Vec<i32>,
    /// Rooms in allocation order (for the report).
    pub(crate) allocation_log: Vec<usize>,
    /// Positions where a town and a Blood Moor room both hold a linked tile:
    /// `(lower room, higher room, world tile)`.
    pub(crate) seam_links: Vec<(usize, usize, [i32; 2])>,
    /// Town owner, Blood Moor room and tile for each cross-level tile update.
    pub(crate) seam_merges: Vec<(usize, usize, [i32; 2])>,
    /// Logical neighbors of town rooms bordering the Blood Moor, including both levels.
    town_combined: Vec<Option<Vec<NearRoom>>>,
    /// The collision map until the live area takes it.
    pub(crate) map: Option<CollisionMap>,
    portal_levels: Arc<[i32]>,
    /// Portal flags per player, initially set for the Act I town.
    pub(crate) portal_flags: Vec<u32>,
    pub(crate) save_monsters: Arc<[bool]>,
    /// `LevelDefs.QuestFlag` / `QuestFlagEx` per level id.
    pub(crate) quest_flags: Arc<[[i32; 2]]>,
    /// Act rooms in list order, newest allocation first.
    pub(crate) act: Vec<usize>,
    /// Idle ticks per room.
    idle: Vec<i32>,
    /// Whether a portal keeps the room allocated.
    pub(crate) portal_hold: Vec<bool>,
    /// Field table for free-coordinate searches.
    pub(crate) field: Option<Arc<ExpField>>,
    /// Town spawn stream shared by player placement and return portals.
    pub(crate) town_level_seed: Seed,
    /// Clients in town or on a level whose Vis list includes town.
    town_active_count: usize,
    town_inactive_ticks: u8,
    /// Rooms on neighboring levels with an exit back to town.
    town_exit_rooms: Vec<usize>,
    town_plan: Arc<TownRooms>,
    wild_levels: Arc<[WildLevelSource]>,
    /// Stair and cave entrance units in creation order.
    pub(crate) warps: Vec<WorldWarp>,
    /// `(guid, linked objects before it)` of each warp a population pass created in a room a
    /// client holds: its `0x09 AssignWarp` reaches those clients through the room's update list
    /// after the first `n` entries of `linked_objects` and before the rest.
    pub(crate) linked_warps: Vec<(u32, usize)>,
    /// Rooms populated in the last `init_new_rooms` pass whose saved inactive items need restore.
    pub(crate) restored_item_rooms: Vec<usize>,
    /// The live objects (population, restores, portals), creation order.
    pub(crate) objects: Vec<WorldObject>,
    /// Portals detached from retired rooms, still addressable by their partner and owner.
    pub(crate) inactive_portals: Vec<WorldObject>,
    /// Frame, GUID, class, position and save outcome for each object processed at retirement.
    pub(crate) object_disposals: Vec<(u32, u32, i32, [i32; 2], bool)>,
    /// GUID, room, class and position for each restored object.
    pub(crate) object_restores: Vec<(u32, usize, i32, [i32; 2])>,
    /// Objects created in occupied rooms reach clients through the room update list before another
    /// reveal is needed.
    pub(crate) linked_objects: Vec<u32>,
    /// Objects created without the update flag skip 0x0E on their first client update.
    pub(crate) quiet_objects: Vec<u32>,
    /// Monster GUID, count of preceding objects and warps, and room link stamp, in creation order.
    /// [`super::host::link_population`] uses these to interleave updates and preserve room
    /// insertion order.
    pub(crate) population_monsters: Vec<(u32, usize, u64)>,
    /// Restored ground items use the same placement order as population monsters.
    pub(crate) population_items: Vec<(u32, usize, u64)>,
    /// Route planners only: a town grid stamps every tiled near room instead of the allocated
    /// ones. The result blocks every cell that some allocation order blocks, so a route planned
    /// on it stays open in any live order.
    pub(crate) stamp_all_near: bool,
    /// A test's change to each object as it goes live (a chest's trap byte).
    #[cfg(test)]
    pub(crate) object_patch: Option<fn(&mut super::portal::WorldObject)>,
    /// Pending deletions in insertion order, each with room, unit type and GUID.
    pub(crate) drlg_deletes: Vec<(usize, u8, u32)>,
    /// GUID of each player's own town portal.
    pub(crate) unique_ids: Vec<Option<u32>>,
    /// Every inactive monster record saved, by record index.
    pub(crate) records: Vec<InactiveMonster>,
    /// Records restored by the last [`World::init_new_rooms`], for the live area.
    pub(crate) restored: Vec<InactiveMonster>,
    /// The [`MonsterTraits`] of the monsters the last [`World::init_new_rooms`] created (not
    /// the restored ones), in creation order, for [`crate::monster::live::Area::apply_monster_traits`].
    pub(crate) spawn_traits: Vec<MonsterTraits>,
    /// Monsters spawned by object event 4 for transfer to the live area.
    pub(crate) trap_spawns: Vec<SpawnSpec>,
    /// Frame and room for each idle room freed.
    pub(crate) freed: Vec<(u32, usize)>,
    /// Frame, GUID and save outcome for each monster processed at retirement.
    pub(crate) unit_disposals: Vec<(u32, u32, bool)>,
    /// Last frame set by the host, used as the base for object timers.
    pub(crate) frame: u32,
    /// Day/night objects in every act use Act I's period for this frame.
    pub(crate) act_one_period: i32,
    /// Pending object events in insertion order.
    pub(crate) object_events: Vec<super::object_ops::ObjectEvent>,
    /// Objects linked for updates since the last [`World::take_object_updates`], in link order.
    pub(crate) object_links: Vec<u32>,
    /// Effects queued by object interactions and timers, in call order.
    pub(crate) object_requests: Vec<super::object_ops::ObjectRequest>,
    /// Trap monster class by level, or -1 until chosen.
    pub(crate) trap_monsters: std::collections::BTreeMap<i32, i32>,
    /// Waypoint records per player for the current difficulty.
    pub(crate) waypoints: Vec<[u16; 8]>,
    /// Object currently targeted for interaction by each player.
    pub(crate) interact: Vec<Option<u32>>,
    /// `Levels.txt` `Waypoint` per level id.
    pub(crate) waypoint_ids: Arc<[u8]>,
    /// Global room index offset of `rooms[0]` in a multi-act `CollisionMap` / `Area` (`0` in single-act).
    pub(crate) room_base: usize,
    /// Pandemonium Event mini-Uber portals opened in this game (`[0x85, 0x86, 0x87]`).
    pub(crate) pandemonium_portals: [bool; 3],
    /// Pandemonium Event finale portal (`0x88` Uber Tristram) opened in this game.
    pub(crate) uber_tristram_portal: bool,
}

impl<'a> World<'a> {
    pub(crate) fn new(source: &WorldSource, stage: MoorTileStage, start: PopulationStart, game: LiveGame) -> io::Result<Self> {
        let plan = &source.town.plan;
        let town_count = plan.rooms.len();
        let mut rooms: Vec<WorldRoom> = plan
            .rooms
            .iter()
            .enumerate()
            .map(|(index, room)| WorldRoom {
                level: source.town_level,
                origin: room.origin,
                size: room.size,
                flags: room.flags,
                source: Source::Town(index),
            })
            .collect();
        // Each generated level's first stage index.
        let mut level_starts: Vec<(i32, usize)> = Vec::new();
        for (index, room) in stage.rooms.iter().enumerate() {
            if level_starts.last().is_none_or(|&(id, _)| id != room.level) {
                level_starts.push((room.level, index));
            }
        }
        let wild_source = |id: i32| {
            source.wild_levels.iter().find(|level| level.id == id).copied().ok_or_else(|| unsupported(format!("no source of level {id}")))
        };
        for &(id, _) in &level_starts {
            wild_source(id)?;
        }
        let level_start = |id: i32| level_starts.iter().find(|&&(level, _)| level == id).map_or(0, |&(_, start)| start);
        rooms.extend(stage.rooms.iter().enumerate().map(|(index, room)| WorldRoom {
            level: room.level,
            origin: room.origin,
            size: room.size,
            flags: room.flags,
            source: Source::Wild(room.level, index - level_start(room.level)),
        }));
        let logical = |index: usize| {
            let room = rooms[index];
            let room_index = match room.source {
                Source::Town(i) | Source::Wild(_, i) => i,
            };
            LogicalRoom { id: RoomId { level: room.level, room: room_index }, origin: room.origin, size: room.size, flags: room.flags }
        };
        let mut levels = Levels(
            std::iter::once(LogicalLevel { id: source.town_level, vis: plan.vis, rooms: (0..town_count).map(logical).collect() })
                .chain(level_starts.iter().map(|&(id, _)| LogicalLevel {
                    id,
                    vis: wild_source(id).expect("checked level source").vis,
                    rooms: (town_count..rooms.len()).filter(|&index| rooms[index].level == id).map(logical).collect(),
                }))
                .collect(),
        );
        let world_index = |id: RoomId| if id.level == source.town_level { id.room } else { town_count + level_start(id.level) + id.room };
        let mut near = Vec::with_capacity(rooms.len());
        let mut town_exit_rooms = Vec::new();
        for index in 0..rooms.len() {
            let (same, vis, warp): (Vec<usize>, [i32; 8], [i32; 8]) = match rooms[index].source {
                Source::Town(i) => (plan.same_level_near_rooms(i)?.room_indices, plan.vis, plan.warp),
                Source::Wild(level, _) => {
                    let wild = wild_source(level)?;
                    if plan.vis.contains(&level) && wild.vis.iter().enumerate().any(|(slot, &dest)| {
                        dest == source.town_level && rooms[index].flags & (0x10 << slot) != 0
                    }) {
                        town_exit_rooms.push(index);
                    }
                    (stage.rooms[index - town_count].near.iter().map(|&r| town_count + r).collect(), wild.vis, wild.warp)
                }
            };
            let same: Vec<LogicalRoom> = same.into_iter().map(logical).collect();
            let resolved = resolve_open_border_vis(&logical(index), &same, &vis, &warp, &mut levels)?;
            near.push(resolved.near_rooms.into_iter().map(world_index).collect::<Vec<_>>());
        }
        let activation = Activation::new(near);
        let mut map = CollisionMap::default();
        for room in &rooms {
            map.add_room(RoomGrid::new(room.origin[0] * 5, room.origin[1] * 5, 0, 0, room.level == source.town_level));
        }
        map.adjacent = vec![Vec::new(); rooms.len()];
        let count = rooms.len();
        let mut population = MoorPopulation::with_town_difficulty(
            stage,
            &source.tables,
            start,
            town_population_rooms(plan)?,
            source.town_level,
            game.difficulty,
        )?;
        population.expansion = game.expansion;
        population.level_positions = Arc::clone(&source.level_positions);
        population.set_level_spawn_points(Arc::clone(&source.level_spawn_points));
        for room in 0..count {
            population.set_near(room, activation.near(room));
        }
        // Tile searches include neighbors across level borders. Generated rooms are available
        // directly and town rooms through `TownLinks`.
        for room in town_count..count {
            let near = activation.near(room);
            let level = rooms[room].level;
            if near.iter().all(|&r| rooms[r].level == level) {
                continue;
            }
            let wild = room - town_count;
            // Reordering all neighbors can change the relative order of same-level rooms.
            let mut own: Vec<usize> = near.iter().filter(|&&r| rooms[r].level == level).map(|&r| r - town_count).collect();
            let mut stage_near = population.stage.rooms[wild].near.clone();
            own.sort_unstable();
            stage_near.sort_unstable();
            if own != stage_near {
                return Err(unsupported(format!("level {level} near rooms differ from the level host's near list")));
            }
            let combined = near.iter().map(|&r| if r >= town_count { NearRoom::Own(r - town_count) } else { NearRoom::Other(r) }).collect();
            population.stage.set_combined_near(wild, combined);
        }
        // The town rooms beside the Blood Moor search its rooms the same way (the town stage
        // checks the town part against its own near rooms).
        let town_combined = (0..town_count)
            .map(|room| {
                let near = activation.near(room);
                near.iter().any(|&r| r >= town_count).then(|| {
                    near.iter().map(|&r| if r >= town_count { NearRoom::Other(r - town_count) } else { NearRoom::Own(r) }).collect()
                })
            })
            .collect();
        population.field = source.field.as_ref().map(Shared::from);
        population.staff_tomb_level = source.staff_tomb_level;
        let mut known_classes: Vec<_> = population.roster.iter().map(|field| field.class).collect();
        // The last throne wave transforms Baal without spawning the stairs class first.
        let stairs = crate::monster::live::ai_view::BAAL_TO_STAIRS;
        if source.town_level == HARROGATH && !known_classes.contains(&stairs) {
            known_classes.push(stairs);
        }
        Ok(Self {
            town_level: source.town_level,
            rooms,
            town_count,
            activation,
            town: RoomTileActivation::new(plan, &source.town.projects),
            population,
            classes: Arc::clone(&source.classes),
            combat: Arc::clone(&source.combat),
            resist_penalty: source.resist_penalty,
            game,
            populated: vec![false; count],
            clients: vec![0; count],
            compact: vec![Vec::new(); count],
            handed: 0,
            known_classes,
            allocation_log: Vec::new(),
            seam_links: Vec::new(),
            seam_merges: Vec::new(),
            town_combined,
            map: Some(map),
            portal_levels: Arc::clone(&source.portal_levels),
            portal_flags: Vec::new(),
            save_monsters: Arc::clone(&source.save_monsters),
            quest_flags: Arc::clone(&source.quest_flags),
            act: Vec::new(),
            idle: vec![0; count],
            portal_hold: vec![false; count],
            field: source.field.clone(),
            // Town seed after room allocation, before any spawn draw. The start probe's marker
            // selection is independent. Each live arrival draws from this seed.
            town_level_seed: source.town.plan.post_room_seed.clone(),
            town_active_count: 0,
            town_inactive_ticks: 0,
            town_exit_rooms,
            town_plan: Arc::clone(&source.town.plan),
            wild_levels: Arc::clone(&source.wild_levels),
            warps: Vec::new(),
            linked_warps: Vec::new(),
            restored_item_rooms: Vec::new(),
            objects: Vec::new(),
            inactive_portals: Vec::new(),
            drlg_deletes: Vec::new(),
            unique_ids: Vec::new(),
            records: Vec::new(),
            restored: Vec::new(),
            spawn_traits: Vec::new(),
            trap_spawns: Vec::new(),
            freed: Vec::new(),
            unit_disposals: Vec::new(),
            frame: 0,
            act_one_period: 0,
            object_events: Vec::new(),
            object_links: Vec::new(),
            object_requests: Vec::new(),
            trap_monsters: std::collections::BTreeMap::new(),
            waypoints: Vec::new(),
            interact: Vec::new(),
            waypoint_ids: Arc::clone(&source.waypoint_ids),
            room_base: 0,
            pandemonium_portals: [false; 3],
            uber_tristram_portal: false,
            object_disposals: Vec::new(),
            object_restores: Vec::new(),
            linked_objects: Vec::new(),
            quiet_objects: Vec::new(),
            population_monsters: Vec::new(),
            population_items: Vec::new(),
            stamp_all_near: false,
            #[cfg(test)]
            object_patch: None,
        })
    }

    /// Global room id corresponding to a local room index `0..self.rooms.len()`.
    pub(crate) fn global_room(&self, local: usize) -> usize {
        self.room_base + local
    }

    /// Local room index `0..self.rooms.len()` corresponding to a global room id, if in this act.
    pub(crate) fn local_room(&self, global: usize) -> Option<usize> {
        let local = global.checked_sub(self.room_base)?;
        (local < self.rooms.len()).then_some(local)
    }

    /// Portal bit for a level. Only the low five bits of the shift count matter.
    pub(crate) fn portal_flag(&self, level: i32) -> u32 {
        self.portal_levels.iter().position(|&id| id == level).map_or(0, |index| 1u32.wrapping_shl(index as u32))
    }

    /// Effective `(Vis, Warp)` arrays of `level` (town or generated level).
    pub(crate) fn level_vis_warp(&self, level: i32) -> Option<([i32; 8], [i32; 8])> {
        if level == self.town_level {
            return Some((self.town_plan.vis, self.town_plan.warp));
        }
        self.wild_levels
            .iter()
            .find(|entry| entry.id == level)
            .map(|entry| (entry.vis, entry.warp))
    }

    pub(crate) fn warp(&self, guid: u32) -> Option<WorldWarp> {
        self.warps.iter().copied().find(|warp| warp.guid == guid)
    }

    pub(crate) fn room_warps(&self, room: usize) -> Vec<WorldWarp> {
        self.warps.iter().copied().filter(|warp| warp.room == room).collect()
    }

    /// Exit walk offsets for the warp class in this room.
    pub(crate) fn warp_exit_walk(&self, room: usize, class: i32) -> [i32; 2] {
        let row = match self.rooms.get(room).map(|r| r.source) {
            Some(Source::Town(index)) => self
                .town
                .room(index)
                .and_then(|tiles| tiles.warp_nodes.iter().copied().find(|row| row.id == class)),
            Some(Source::Wild(..)) => self.population.stage.room_warp_row(room - self.town_count, class),
            None => None,
        };
        row.map_or([0, 0], |row| row.exit_walk)
    }

    /// Build the destination act from the same map seed. Carry over game and object seeds, GUID
    /// counters, unique boss flags and player waypoints. The starting state supplies the region
    /// seed.
    pub(crate) fn next_act<'b>(&self, source: &WorldSource, stage: MoorTileStage, start: PopulationStart) -> io::Result<World<'b>> {
        let mut next = World::new(source, stage, start, self.game)?;
        next.adopt_act_state(self);
        Ok(next)
    }

    /// The game-wide state `next_act` carries from `donor` into a new act: the game seed, the
    /// object control seed, the GUID counters, the SuperUnique flags, the Diablo Clone event and
    /// the players' waypoint records. An act built off the frame loop takes it at its install.
    pub(crate) fn adopt_act_state(&mut self, donor: &World<'_>) {
        self.population.game_seed = donor.population.game_seed.share();
        self.population.control = donor.population.control.share();
        self.population.guids = donor.population.guids;
        self.population.item_guid = donor.population.item_guid;
        self.population.shared_guids = donor.population.shared_guids.clone();
        self.population.boss_flags.clone_from(&donor.population.boss_flags);
        self.population.diablo_clone = donor.population.diablo_clone.clone();
        self.waypoints.clone_from(&donor.waypoints);
    }

    /// The game this act's world runs in.
    pub(crate) fn live_game(&self) -> LiveGame {
        self.game
    }

    /// Update the monster scaling mode before rooms populate.
    pub(crate) fn set_multiplayer(&mut self, multiplayer: bool) {
        self.game.multiplayer = multiplayer;
    }

    /// Register players with initial portal flags. Draw town spawns only when placing players in
    /// the act they join. Allocating another act must leave its spawn stream untouched.
    pub(crate) fn add_players(&mut self, count: usize) {
        let initial = self.portal_flag(self.town_level);
        self.portal_flags.resize(count, initial);
        self.unique_ids.resize(count, None);
        self.waypoints.resize(count, super::object_ops::new_waypoints());
        self.interact.resize(count, None);
    }

    /// Town spawn points and the room containing the requested tile.
    pub(crate) fn town_spawn_points(&self) -> &[crate::preset_resources::act1_town::rooms::SpawnPoint] {
        &self.town_plan.spawn_points
    }

    pub(crate) fn town_room_of_tile(&self, [x, y]: [i32; 2]) -> Option<usize> {
        (0..self.town_count).find(|&room| {
            let r = self.rooms[room];
            (r.origin[0]..r.origin[0] + r.size[0]).contains(&x) && (r.origin[1]..r.origin[1] + r.size[1]).contains(&y)
        })
    }

    /// Monster roster for the live area's region.
    pub(crate) fn region(&self) -> MonsterRegion {
        live_region(&self.population.roster)
    }

    /// The live area's region of each level of the act, by level id.
    pub(crate) fn level_regions(&self) -> Vec<(i32, MonsterRegion)> {
        self.population.rosters.iter().map(|(level, roster)| (*level, live_region(roster))).collect()
    }

    /// Rules for every class of the roster (the first is the area's primary rules).
    pub(crate) fn roster_rules(&self) -> io::Result<(Rules, Vec<Rules>)> {
        let mut rules = self.known_classes.iter().map(|&class| self.classes.rules(class, self.game)).collect::<io::Result<Vec<_>>>()?;
        if rules.is_empty() {
            return Err(unsupported("Blood Moor roster without monster classes"));
        }
        let primary = rules.remove(0);
        Ok((primary, rules))
    }

    /// Rules for a class the area does not know yet (a preset monster outside the roster).
    pub(crate) fn rules_for_new_class(&mut self, class: i32) -> io::Result<Option<Rules>> {
        if self.known_classes.contains(&class) {
            return Ok(None);
        }
        self.known_classes.push(class);
        self.classes.rules(class, self.game).map(Some)
    }

    pub(crate) fn near(&self, room: usize) -> &[usize] {
        self.activation.near(room)
    }

    /// Allocated neighbors of the room.
    pub(crate) fn adjacent(&self, room: usize) -> &[usize] {
        &self.compact[room]
    }

    /// The world room holding a subtile (level order, then room order).
    pub(crate) fn room_at(&self, at: [i32; 2]) -> Option<usize> {
        self.rooms.iter().position(|room| room.contains_subtile(at))
    }

    /// Whether all logical neighbors are allocated and populated.
    pub(crate) fn all_near_rooms_active(&self, room: usize) -> bool {
        self.compact[room].len() == self.near(room).len() && self.compact[room].iter().all(|&near| self.populated[near])
    }

    /// Swap the active room, preparing tile files and presets before constructing tiles in
    /// allocation order.
    pub(crate) fn swap_active(&mut self, map: &mut CollisionMap, old: Option<usize>, new: Option<usize>) -> io::Result<()> {
        self.activation.swap_active(old, new);
        for room in self.activation.take_tiled() {
            self.init_tile_data(room)?;
        }
        for room in self.activation.take_allocated() {
            self.allocate(map, room)?;
        }
        let old_level = old.map(|room| self.rooms[room].level);
        let new_level = new.map(|room| self.rooms[room].level);
        if old_level == new_level {
            return Ok(());
        }
        let holds_town = |level| {
            level == self.town_level || self.level_vis_warp(level).is_some_and(|(vis, _)| vis.contains(&self.town_level))
        };
        let left = old_level.is_some_and(holds_town);
        let entered = new_level.is_some_and(holds_town);
        if left && !entered {
            self.town_active_count = self.town_active_count.saturating_sub(1);
            self.town_inactive_ticks = 10;
        } else if entered && !left {
            self.town_active_count += 1;
        }
        Ok(())
    }

    /// The objects and warps the population passes linked since the last call
    /// ([`Self::linked_objects`], [`Self::linked_warps`]), in creation order.
    pub(crate) fn take_population_links(&mut self) -> Vec<PopulationLink> {
        let objects = std::mem::take(&mut self.linked_objects);
        let mut warps = std::mem::take(&mut self.linked_warps).into_iter().peekable();
        let mut links = Vec::with_capacity(objects.len() + warps.len());
        for (index, guid) in objects.into_iter().enumerate() {
            while let Some((warp, _)) = warps.next_if(|&(_, before)| before <= index) {
                links.push(PopulationLink::Warp(warp));
            }
            links.push(PopulationLink::Object(guid));
        }
        links.extend(warps.map(|(warp, _)| PopulationLink::Warp(warp)));
        links
    }

    /// Load tile files before creating monster presets. Town presets need no preparation.
    fn init_tile_data(&mut self, room: usize) -> io::Result<()> {
        if let Source::Wild(..) = self.rooms[room].source {
            self.population.stage.create_monster_presets(room - self.town_count)?;
        }
        Ok(())
    }

    /// Prepare and allocate a room for a spawn search outside normal activation.
    pub(crate) fn init_room_ex(&mut self, map: &mut CollisionMap, room: usize) -> io::Result<()> {
        if self.activation.is_allocated(room) {
            return Ok(());
        }
        self.activation.init_room_ex(room);
        self.init_tile_data(room)?;
        self.allocate(map, room)
    }

    /// Stitch new tiles to previously built neighbors before drawing the room seed and allocating
    /// the room.
    fn allocate(&mut self, map: &mut CollisionMap, room: usize) -> io::Result<()> {
        let fresh = !self.has_tiles(room);
        if fresh {
            self.realize(room)?;
        }
        self.apply_tile_collision(map);
        self.install(map, room)?;
        if fresh {
            self.check_seam(room);
        }
        Ok(())
    }

    /// Whether the room's tiles are built.
    fn has_tiles(&self, room: usize) -> bool {
        match self.rooms[room].source {
            Source::Town(index) => self.town.room(index).is_some(),
            Source::Wild(..) => self.population.stage.is_initialized(room - self.town_count),
        }
    }

    /// Build tiles for one room.
    fn realize(&mut self, room: usize) -> io::Result<()> {
        match self.rooms[room].source {
            Source::Town(index) => match &self.town_combined[index] {
                Some(combined) => {
                    let mut links = MoorLinks { stage: &mut self.population.stage, merges: Vec::new() };
                    self.town.activate_with(index, combined, &mut links)?;
                    for (owner, at) in links.merges {
                        self.seam_merges.push((self.town_count + owner, room, at));
                    }
                }
                None => self.town.activate_beside(index)?,
            },
            Source::Wild(..) => {
                let index = room - self.town_count;
                let mut links = TownLinks { town: &mut self.town, merges: Vec::new() };
                self.population.stage.activate_with(index, &mut links)?;
                let merges = links.merges;
                for (owner, at) in merges {
                    self.seam_merges.push((owner, room, at));
                }
            }
        }
        Ok(())
    }

    /// Replace old collision masks with new ones on allocated grids. Unallocated rooms use the
    /// current tiles when their grids are built.
    fn apply_tile_collision(&mut self, map: &mut CollisionMap) {
        let mut requests: Vec<(usize, [i32; 2], [u8; 25], Option<[u8; 25]>)> = Vec::new();
        for update in self.town.take_collision_updates() {
            requests.push((update.tile_owner, update.world_tile.map(|v| v * 5), update.removed_masks, Some(update.added_masks)));
        }
        // The Blood Moor stage logs the room holding the subtiles (its better room).
        for (better, subtile, removed, added) in std::mem::take(&mut self.population.stage.collision_log) {
            requests.push((self.town_count + better, subtile, removed, added));
        }
        for (owner, subtile, removed, added) in requests {
            if !self.activation.is_allocated(owner) {
                continue;
            }
            // Search the owner's allocated neighbors for the room containing these subtiles.
            let Some(better) = std::iter::once(owner)
                .chain(self.compact[owner].iter().copied())
                .find(|&r| self.activation.is_allocated(r) && self.rooms[r].contains_subtile(subtile))
            else {
                continue;
            };
            let grid = &mut map.rooms[better];
            let r = self.rooms[better];
            let width = (r.size[0] * 5) as usize;
            let local = [(subtile[0] - r.origin[0] * 5) as usize, (subtile[1] - r.origin[1] * 5) as usize];
            for dy in 0..5 {
                for dx in 0..5 {
                    let Some(cell) = grid.cells.get_mut((local[1] + dy) * width + local[0] + dx) else { continue };
                    *cell &= !u16::from(removed[dy * 5 + dx]);
                    if let Some(added) = added {
                        *cell |= u16::from(added[dy * 5 + dx]);
                    }
                }
            }
        }
    }

    /// Map-link tile positions of a room with tile data (town or Blood Moor).
    fn linked_positions(&self, room: usize) -> Vec<[i32; 2]> {
        match self.rooms[room].source {
            Source::Town(index) => self.town.room(index).map(|tiles| tiles.linked_positions()).unwrap_or_default(),
            Source::Wild(..) => self.population.stage.linked_positions(room - self.town_count),
        }
    }

    /// Blood Moor tile searches include neighboring town rooms. Town searches omit Blood Moor
    /// rooms, so record any linked position shared by both as an unsupported cross-level merge.
    fn check_seam(&mut self, room: usize) {
        let level = self.rooms[room].level;
        if level != self.town_level {
            return;
        }
        let own = self.linked_positions(room);
        for near in self.near(room).to_vec() {
            if self.rooms[near].level == level {
                continue;
            }
            for at in self.linked_positions(near) {
                if own.contains(&at) {
                    let pair = (room.min(near), room.max(near), at);
                    if !self.seam_links.contains(&pair) {
                        self.seam_links.push(pair);
                    }
                }
            }
        }
    }

    /// Build the collision grid before refreshing compact neighbor lists.
    fn install(&mut self, map: &mut CollisionMap, room: usize) -> io::Result<()> {
        let _install = crate::stall_profile::span("install room");
        let grid = match self.rooms[room].source {
            Source::Town(index) => {
                // Town rooms lead the room table, so a town index is its world room.
                let act = &self.act;
                let all = self.stamp_all_near;
                let stamped = self.town.compose_allocated_collision(index, |near| all || act.contains(&near))?;
                let r = self.rooms[room];
                if stamped.origin != [r.origin[0] * 5, r.origin[1] * 5] || stamped.extent != [r.size[0] as usize * 5, r.size[1] as usize * 5] {
                    return Err(unsupported("town collision grid outside its room"));
                }
                let mut grid = RoomGrid::new(stamped.origin[0], stamped.origin[1], stamped.extent[0] as i32, stamped.extent[1] as i32, true);
                let mut cells = stamped.cells;
                self.stamp_other_levels(room, &mut cells);
                let seed = self.town.allocate_room_seed(index).ok_or_else(|| unsupported("town room without tiles"))?;
                let units = self.town.room(index).map(|tiles| tiles.units.clone()).unwrap_or_default();
                self.population.activate_town(room, seed, cells.clone(), units)?;
                grid.cells = cells;
                grid
            }
            Source::Wild(..) => {
                let tiles = crate::stall_profile::span("wild tile stage");
                self.population.activate(room)?;
                drop(tiles);
                self.stamp_wild_other_levels(room)?;
                let tiles = &self.population.stage.rooms[room - self.town_count];
                let active = tiles.active.as_ref().ok_or_else(|| unsupported("Blood Moor room without tiles"))?;
                let mut grid = RoomGrid::new(tiles.origin[0] * 5, tiles.origin[1] * 5, tiles.size[0] * 5, tiles.size[1] * 5, false);
                grid.cells = active.cells.clone();
                grid
            }
        };
        map.rooms[room] = grid;
        self.allocation_log.push(room);
        // Prepend the new room with zero idle ticks and mark the act dirty.
        self.act.insert(0, room);
        self.idle[room] = 0;
        self.restored_item_rooms.push(room);
        self.population.mark_dirty();
        self.refresh(map, room);
        for near in self.compact[room].clone() {
            if near != room {
                self.refresh(map, near);
            }
        }
        Ok(())
    }

    /// A spawn search already prepared and allocated this room. Finish its grid, insert it at the
    /// act list head and refresh neighbors.
    fn install_external(&mut self, map: &mut CollisionMap, room: usize) -> io::Result<()> {
        let Source::Wild(..) = self.rooms[room].source else {
            return Err(unsupported("InitRoomEx of a town room during population"));
        };
        self.activation.init_room_ex(room);
        self.stamp_wild_other_levels(room)?;
        let tiles = &self.population.stage.rooms[room - self.town_count];
        let active = tiles.active.as_ref().ok_or_else(|| unsupported("Blood Moor room without tiles"))?;
        let mut grid = RoomGrid::new(tiles.origin[0] * 5, tiles.origin[1] * 5, tiles.size[0] * 5, tiles.size[1] * 5, false);
        grid.cells = active.cells.clone();
        map.rooms[room] = grid;
        self.allocation_log.push(room);
        self.act.insert(0, room);
        self.idle[room] = 0;
        self.restored_item_rooms.push(room);
        self.refresh(map, room);
        for near in self.compact[room].clone() {
            if near != room {
                self.refresh(map, near);
            }
        }
        self.check_seam(room);
        Ok(())
    }

    /// The tile stage stamps same-level neighbors. Merge floor, wall and roof masks from allocated
    /// neighbors across level boundaries into the new grid. Route planners use all tiled neighbors.
    fn stamp_other_levels(&self, room: usize, cells: &mut [u16]) {
        let r = self.rooms[room];
        let [x0, y0] = [r.origin[0] * 5, r.origin[1] * 5];
        let [w, h] = [r.size[0] * 5, r.size[1] * 5];
        for &near in self.activation.near(room) {
            if self.rooms[near].level == r.level || !(self.stamp_all_near || self.activation.is_allocated(near)) {
                continue;
            }
            let tiles = match self.rooms[near].source {
                Source::Town(index) => self.town.room(index).map(|tiles| tiles.collision_tiles()).unwrap_or_default(),
                Source::Wild(..) => self.population.stage.collision_tiles(near - self.town_count),
            };
            for ([x, y], masks, whole) in tiles {
                // Grid boundaries align with tiles, so checking the origin suffices.
                if x < x0 || y < y0 || x >= x0 + w || y >= y0 + h {
                    continue;
                }
                for dy in 0..5 {
                    for dx in 0..5 {
                        let cell = ((y - y0 + dy) * w + x - x0 + dx) as usize;
                        cells[cell] |= u16::from(masks[(dy * 5 + dx) as usize]) | whole;
                    }
                }
            }
        }
    }

    /// `stamp_other_levels` on a generated room's grid in the tile stage.
    fn stamp_wild_other_levels(&mut self, room: usize) -> io::Result<()> {
        let mut cells = self.population.active(room).ok_or_else(|| unsupported("generated room without tiles"))?.cells.clone();
        self.stamp_other_levels(room, &mut cells);
        self.population.active_mut(room).ok_or_else(|| unsupported("generated room without tiles"))?.cells = cells;
        Ok(())
    }

    fn refresh(&mut self, map: &mut CollisionMap, room: usize) {
        let compact: Vec<usize> = self.activation.near(room).iter().copied().filter(|&near| self.activation.is_allocated(near)).collect();
        map.adjacent[room] = compact.clone();
        self.compact[room] = compact;
    }

    /// Populate new rooms and return live monster spawns with world room IDs.
    pub(crate) fn init_new_rooms(&mut self, map: &mut CollisionMap) -> io::Result<Vec<SpawnSpec>> {
        self.init_new_rooms_with_items(map, None)
    }

    pub(crate) fn init_new_rooms_with_items(
        &mut self,
        map: &mut CollisionMap,
        loot: Option<&mut crate::item::ground::Loot>,
    ) -> io::Result<Vec<SpawnSpec>> {
        let pending: Vec<usize> =
            (0..self.rooms.len()).filter(|&room| self.activation.is_allocated(room) && !self.populated[room]).collect();
        if pending.is_empty() && !self.population.is_dirty() {
            return Ok(Vec::new());
        }
        self.populate_with_map(map, pending, loot, |population, _, restore| population.init_new_rooms_with_items(restore))
    }

    /// Roll for wandering monsters before populating a new room.
    pub(crate) fn set_some_room_flags(&mut self, map: &mut CollisionMap, room: usize) -> io::Result<Vec<SpawnSpec>> {
        self.set_room_flags_with_items(map, room, None)
    }

    pub(crate) fn set_room_flags_with_items(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        loot: Option<&mut crate::item::ground::Loot>,
    ) -> io::Result<Vec<SpawnSpec>> {
        self.populate_with_map(map, vec![room], loot, |population, _, restore| population.set_room_flags_with_items(room, restore))
    }

    /// Chest types 8 and 9 spawn trap monsters at the object in Skill1 mode on event 4.
    pub(crate) fn spawn_trap_monsters(&mut self, map: &mut CollisionMap, guid: u32, class: i32) -> io::Result<()> {
        let Some((room, at)) = self.objects.iter().find(|object| object.guid == guid).map(|object| (object.room, object.position)) else {
            return Ok(());
        };
        if self.population.active(room).is_none() {
            return Ok(());
        }
        let spawns = self.populate(map, Vec::new(), |population| population.spawn_random_monsters(room, at, class).map(drop))?;
        for spawn in &spawns {
            if let Some(traits) = self.spawn_traits.iter_mut().find(|traits| traits.guid == spawn.guid) {
                traits.mode = Some(super::object_ops::MONSTER_MODE_SKILL1);
            }
        }
        self.trap_spawns.extend(spawns);
        Ok(())
    }

    /// Operations 1 and 5 spawn a single trap monster at the object in Skill1 mode.
    pub(crate) fn spawn_monster_from_object(&mut self, map: &mut CollisionMap, guid: u32, class: i32) -> io::Result<()> {
        let Some((room, at)) = self.objects.iter().find(|object| object.guid == guid).map(|object| (object.room, object.position)) else {
            return Ok(());
        };
        if self.population.active(room).is_none() {
            return Ok(());
        }
        let spawns = self.populate(map, Vec::new(), |population| population.spawn_monster_from_object(room, at, class).map(drop))?;
        for spawn in &spawns {
            if let Some(traits) = self.spawn_traits.iter_mut().find(|traits| traits.guid == spawn.guid) {
                traits.mode = Some(super::object_ops::MONSTER_MODE_SKILL1);
            }
        }
        self.trap_spawns.extend(spawns);
        Ok(())
    }

    /// Operation 68 spawns a unique pack in the object's room for transfer with trap spawns.
    pub(crate) fn spawn_object_unique_pack(&mut self, map: &mut CollisionMap, guid: u32, class: i32) -> io::Result<()> {
        let Some(room) = self.objects.iter().find(|object| object.guid == guid).map(|object| object.room) else {
            return Ok(());
        };
        let (_, spawns) = self.spawn_room_unique_pack(map, room, class)?;
        self.trap_spawns.extend(spawns);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn spawn_group_for_test(&mut self, map: &mut CollisionMap, room: usize, class: i32) -> io::Result<Vec<SpawnSpec>> {
        self.populate(map, Vec::new(), |population| {
            population.spawn_group_for_test(room, class)?;
            Ok(())
        })
    }

    /// Return the population's chosen leader as well as every monster in the pack.
    pub(crate) fn spawn_room_unique_pack(&mut self, map: &mut CollisionMap, room: usize, class: i32) -> io::Result<(Option<u32>, Vec<SpawnSpec>)> {
        if self.population.active(room).is_none() {
            return Ok((None, Vec::new()));
        }
        let mut leader = None;
        let spawns = self.populate(map, Vec::new(), |population| {
            if let Some(unit) = population.spawn_room_unique_pack(room, class, true)? {
                leader = Some(population.units[unit].guid as u32);
            }
            Ok(())
        })?;
        Ok((leader, spawns))
    }

    /// Siege chests spawn a monster at the object in Neutral mode.
    pub(crate) fn spawn_monster_at_object(&mut self, map: &mut CollisionMap, guid: u32, class: i32) -> io::Result<()> {
        let Some((room, at)) = self.objects.iter().find(|object| object.guid == guid).map(|object| (object.room, object.position)) else {
            return Ok(());
        };
        if self.population.active(room).is_none() {
            return Ok(());
        }
        let spawns = self.populate(map, Vec::new(), |population| population.spawn_monster_at_object(room, at, class).map(drop))?;
        self.trap_spawns.extend(spawns);
        Ok(())
    }

    /// A missile preset already identifies the SuperUniques row, including its minion group.
    pub(crate) fn spawn_missile_super_unique(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        row: i32,
    ) -> io::Result<Vec<SpawnSpec>> {
        self.populate(map, Vec::new(), |population| population.spawn_super_unique(room, at, row).map(drop))
    }

    /// Spawn seal bosses (0x24..=0x26), Ancients (0x2b..=0x2d) or Nihlathak (0x3c). Return the boss
    /// GUID and all spawns. A replacement Diablo Clone does not count as the quest boss.
    pub(crate) fn spawn_quest_super_unique(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        hc_idx: i32,
    ) -> io::Result<(Option<u32>, Vec<SpawnSpec>)> {
        let mut boss_guid = None;
        let spawns = self.populate(map, Vec::new(), |population| {
            if let Some(unit) = population.spawn_super_unique_by_hc_idx(room, at, hc_idx)?
                && population.units[unit].class != DIABLO_CLONE
            {
                boss_guid = Some(population.units[unit].guid as u32);
            }
            Ok(())
        })?;
        Ok((boss_guid, spawns))
    }

    /// Place Diablo (0xf3), Izual's spirit (0x196), Tyrael (0x209), Larzuk (0x1ff) or captive
    /// barbarians (0x216) at a quest position.
    pub(crate) fn spawn_quest_monster_at(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        class: i32,
        mode: i32,
        radius: i32,
        flags: u32,
    ) -> io::Result<(Option<u32>, Vec<SpawnSpec>)> {
        let mut guid = None;
        let spawns = self.populate(map, Vec::new(), |population| {
            if let Some(unit) = population.spawn_quest_monster_at_room_pos(room, at, class, mode, radius, flags)? {
                guid = Some(population.units[unit].guid as u32);
            }
            Ok(())
        })?;
        if let Some(g) = guid
            && mode != 1
            && let Some(traits) = self.spawn_traits.iter_mut().find(|t| t.guid == g)
        {
            traits.mode = Some(mode);
        }
        Ok((guid, spawns))
    }

    /// Search near quest coordinates for thawed Anya (0x20f), town Anya (0x200) or town Nihlathak
    /// (0x202).
    pub(crate) fn spawn_quest_monster_near(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        at: [i32; 2],
        resurrect: bool,
        class: i32,
    ) -> io::Result<(Option<u32>, Vec<SpawnSpec>)> {
        let mut guid = None;
        let spawns = self.populate(map, Vec::new(), |population| {
            if let Some(unit) = population.quest_spawn_monster_near_coords(room, at, resurrect, class)? {
                guid = Some(population.units[unit].guid as u32);
            }
            Ok(())
        })?;
        Ok((guid, spawns))
    }

    /// Keep all of Cain's retries in one population pass. Failed probes advance the room seed
    /// but leave the collision grid unchanged.
    pub(crate) fn spawn_town_cain(
        &mut self,
        map: &mut CollisionMap,
        room: usize,
        marker: [i32; 2],
    ) -> io::Result<(Option<u32>, Vec<SpawnSpec>)> {
        let mut guid = None;
        let spawns = self.populate_with_map(map, Vec::new(), None, |population, map, _| {
            for (room, at, radius) in super::act45_live::town_cain_attempts(map, room, marker) {
                let class = crate::quest::a1q4::CAIN_TOWN;
                if let Some(index) = population.spawn_quest_monster_at_room_pos(room, at, class, 1, radius, 0)? {
                    let unit = &mut population.units[index];
                    unit.resurrect = true;
                    guid = Some(unit.guid as u32);
                    break;
                }
            }
            Ok(())
        })?;
        Ok((guid, spawns))
    }

    fn populate(
        &mut self,
        map: &mut CollisionMap,
        pending: Vec<usize>,
        pass: impl FnOnce(&mut MoorPopulation<'a>) -> io::Result<()>,
    ) -> io::Result<Vec<SpawnSpec>> {
        self.populate_with_map(map, pending, None, |population, _, _| pass(population))
    }

    fn populate_with_map(
        &mut self,
        map: &mut CollisionMap,
        pending: Vec<usize>,
        mut loot: Option<&mut crate::item::ground::Loot>,
        pass: impl FnOnce(&mut MoorPopulation<'a>, &CollisionMap, &mut dyn FnMut(usize, u32)) -> io::Result<()>,
    ) -> io::Result<Vec<SpawnSpec>> {
        // Town border flags affect the level room count only after neighbor lists exist.
        for room in 0..self.rooms.len() {
            if self.activation.near_initialized(room) {
                self.population.set_near_initialized(room);
            }
        }
        // The population probes see the area's current collision (terrain and unit stamps).
        let copy_in = crate::stall_profile::span("population cells in");
        let active: Vec<usize> =
            (0..self.rooms.len()).filter(|&room| self.activation.is_allocated(room) && self.population.active(room).is_some()).collect();
        for &room in &active {
            if let Some(stage) = self.population.active_mut(room) {
                stage.cells.clone_from(&map.rooms[room].cells);
            }
        }
        drop(copy_in);
        let with_clients: Vec<usize> = active.iter().copied().filter(|&room| self.clients[room] > 0).collect();
        self.population.set_clients(&with_clients);
        self.population.game_frame = self.frame;
        let population = crate::stall_profile::span("population pass");
        let mut item_rooms = Vec::new();
        let (base, frame) = (self.room_base, self.frame);
        pass(&mut self.population, map, &mut |room, placed| {
            let room = (base + room) as u32;
            if let Some(loot) = loot.as_deref_mut()
                && loot.reserve_inactive_items(room, frame)
            {
                item_rooms.push((placed, room));
            }
        })?;
        drop(population);
        for room in self.population.take_external() {
            self.install_external(map, room)?;
        }
        let new_units = self.handed..self.population.units.len();
        self.handed = self.population.units.len();
        let restored = std::mem::take(&mut self.population.restored);
        for record in std::mem::take(&mut self.population.relocated) {
            self.restored.push(self.records[record].clone());
        }
        let restored_objects = std::mem::take(&mut self.population.restored_objects);
        let hooks = std::mem::take(&mut self.population.hooks);
        for (room, pos) in std::mem::take(&mut self.population.grid_items) {
            self.object_requests.push(super::object_ops::ObjectRequest::GridItem { room, pos });
        }
        let mut spawns = Vec::new();
        // Include relinked portals at their new placement, alongside newly created units.
        // Each initialized object follows the units its initializer created.
        let first_new = new_units.start;
        let mut new_units: Vec<usize> = new_units.collect();
        new_units.extend(restored_objects.iter().copied().filter(|&index| index < first_new));
        new_units.sort_by_key(|&index| self.population.units[index].placed);
        // Restored items enter after the final monster placement and before
        // the first object or warp. The area's collision map is still borrowed.
        let mut item_rooms = item_rooms.into_iter().peekable();
        let mut link_items_before = |world: &mut Self, next: u32| {
            if let Some(loot) = loot.as_deref_mut() {
                while let Some((_, room)) = item_rooms.next_if(|&(placed, _)| placed < next) {
                    let before = world.linked_objects.len() + world.linked_warps.len();
                    loot.link_inactive_items(room, |guid, stamp| world.population_items.push((guid, before, stamp)));
                }
            }
        };
        for index in new_units {
            let placed = self.population.units[index].placed;
            link_items_before(self, placed);
            if index < first_new {
                self.relink_portal(index);
                continue;
            }
            let restored_record = restored.iter().find(|(unit, _)| *unit == index).map(|&(_, record)| record);
            if let Some(record) = restored_record {
                self.restored.push(self.records[record].clone());
            }
            let unit = &self.population.units[index];
            // Population objects keep their initial collision stamp. Portals already went live at
            // creation.
            if unit.kind == OBJECT && !self.objects.iter().any(|object| object.guid == unit.guid as u32) {
                let object = WorldObject::from_unit(unit, self.population.object_shape(unit.class)?);
                if restored_objects.contains(&index) {
                    self.object_restores.push((object.guid, object.room, object.class, object.position));
                }
                if self.clients[object.room] > 0 {
                    self.linked_objects.push(object.guid);
                    if !unit.object.as_ref().is_some_and(|state| state.do_update) {
                        self.quiet_objects.push(object.guid);
                    }
                }
                self.adopt_object(object, index);
            }
            let unit = &self.population.units[index];
            if unit.kind == WARP {
                if !self
                    .warps
                    .iter()
                    .any(|w| w.room == unit.room && w.class == unit.class && w.position == unit.position)
                {
                    let warp = WorldWarp {
                        guid: unit.guid as u32,
                        room: unit.room,
                        class: unit.class,
                        position: unit.position,
                        room_link: crate::unit_guids::next_room_link(),
                    };
                    if self.clients[warp.room] > 0 {
                        self.linked_warps.push((warp.guid, self.linked_objects.len()));
                    }
                    self.warps.push(warp);
                }
            }
            let unit = &self.population.units[index];
            if unit.kind != MONSTER {
                continue;
            }
            let linked = self.linked_objects.len() + self.linked_warps.len();
            self.population_monsters.push((unit.guid as u32, linked, crate::unit_guids::next_room_link()));
            let room = unit.monster.as_ref().and_then(|m| m.containing).unwrap_or(unit.room);
            // A restored monster carries the type its restore spawn set; its owner and minion
            // links come from the record (`restore_monster`).
            if let Some(m) = unit.monster.as_ref() {
                self.spawn_traits.push(MonsterTraits {
                    guid: unit.guid as u32,
                    spawn_coord: m.spawn_coord.map(|(room, slot)| ((self.room_base + room) as u32, slot)),
                    monster_type: m.monster_type,
                    herald_tier: 0,
                    umods: m.umods.iter().copied().take_while(|&umod| umod != 0).collect(),
                    owner: m.owner,
                    listed_by: m.listed_by,
                    ai_owner: m.ai_owner,
                    map_ai: m.map_ai.clone(),
                    resurrect: unit.resurrect,
                    name_seed: m.name_seed,
                    boss_no: (m.super_unique >= 0).then_some(m.super_unique as i16),
                    seed: (m.rolled_preset_delay || !m.inits.is_empty() || m.monster_type & 0x0C != 0)
                        .then(|| unit.seed.words()),
                    group_draws: m.group_draws,
                    umod_inits: m.inits.clone(),
                    // Presets include broken prison doors and bodies placed by MonPlace.
                    // The restore spawn has already selected Dead or the special pack's Neutral.
                    mode: (unit.mode == mode::NEUTRAL as i32
                        || (unit.mode == mode::DEAD as i32 && (m.source == SpawnSource::Preset || restored_record.is_some())))
                        .then_some(unit.mode),
                    summoner: m.summoner,
                    hooks: hooks.iter().filter(|&&(guid, _)| guid == unit.guid as u32).map(|&(_, hook)| hook).collect(),
                });
            }
            spawns.push(SpawnSpec {
                guid: unit.guid as u32,
                x: unit.position[0],
                y: unit.position[1],
                seed: unit.initial_seed.words(),
                room: room as u32,
                class: Some(unit.class),
                creation_level: unit.monster.as_ref().map(|m| m.creation_level),
            });
            // Remove the population stamp before the live area adds the same collision with the
            // monster's dynamic path.
            self.population.remove_unit_collision(index);
        }
        link_items_before(self, u32::MAX);
        // Return all rooms to the area, including those allocated during population.
        let _copy_out = crate::stall_profile::span("population cells out");
        for room in 0..self.rooms.len() {
            if self.activation.is_allocated(room)
                && let Some(stage) = self.population.active(room)
            {
                map.rooms[room].cells.clone_from(&stage.cells);
            }
        }
        for room in pending {
            self.populated[room] = self.population.populated[room];
        }
        Ok(spawns)
    }

    /// Search rooms by descending X, breaking ties by save order. Within a room the newest
    /// monster is first. Only the pending spawn is unlinked so other record indices stay valid.
    pub(crate) fn remove_inactive_monster(&mut self, class: i32) {
        let first = self.population.inactive.iter().enumerate()
            .filter_map(|(room, spawns)| {
                let index = spawns.iter().position(|spawn| spawn.class == class)?;
                let oldest = spawns.last()?.record;
                Some((std::cmp::Reverse(self.rooms[room].origin[0]), oldest, room, index))
            })
            .min();
        if let Some((_, _, room, index)) = first {
            self.population.inactive[room].remove(index);
        }
    }

    /// Cancel only pending participants. The record indices of unrelated
    /// monsters remain stable, including other occupants of the same room.
    pub(super) fn discard_inactive_colossal(&mut self) {
        for room in &mut self.population.inactive {
            room.retain(|spawn| !self.records[spawn.record].is_colossal_participant());
        }
    }

    /// Level cleanup follows room retirement on frames where both are due.
    pub(crate) fn cleanup_idle_rooms(&mut self, area: &mut Area, frame: u32) -> io::Result<()> {
        self.pull_room_seeds(area);
        let mut rooms = IdleRooms { world: self, area, frame, error: None };
        retire_idle_rooms(frame, &mut rooms);
        let result = rooms.error.map_or(Ok(()), Err);
        if (frame as i32) % 11 == 0 && self.town_active_count == 0 {
            self.retire_inactive_town();
        }
        self.push_rooms(area);
        result
    }

    /// The cached town plan survives a level unload. Rebuilding the same rooms would
    /// leave the level seed at the end of generation, before any arrival draws.
    fn retire_inactive_town(&mut self) {
        if self.town_inactive_ticks != 0 {
            self.town_inactive_ticks -= 1;
            return;
        }
        let mut rooms = (0..self.town_count).chain(self.town_exit_rooms.iter().copied());
        if rooms.any(|room| {
            let state = &self.activation.rooms[room];
            state.status < INACTIVE || state.allocated
        }) {
            self.town_inactive_ticks = 10;
        } else {
            self.town_level_seed = self.town_plan.post_room_seed.clone();
        }
    }

    /// Give live AI the room bounds, neighbors, seed, town status and level. Spawn searches advance
    /// the same room seeds as population, so retrieve them before the world's next draws.
    pub(crate) fn push_rooms(&self, area: &mut Area) {
        let base = self.room_base;
        let start = base as u32;
        let end = (base + self.rooms.len()) as u32;
        let rooms = self.population.act.iter().filter_map(|&room| {
            let active = self.population.active(room)?;
            let r = &self.rooms[room];
            let live = LiveRoom {
                rect: [r.origin[0] * 5, r.origin[1] * 5, r.size[0] * 5, r.size[1] * 5],
                near: self.compact[room].iter().map(|&near| (base + near) as u32).collect(),
                seed: active.seed.clone(),
                town: r.level == self.town_level,
                // Outdoor rooms always get this flag. Presets get it only when marked outdoors.
                los_draw: r.flags & 0x80000 != 0,
                level: r.level,
                populated: self.population.populated_level(room) != 0,
            };
            Some(((base + room) as u32, live))
        });
        area.replace_rooms_in_range(start, end, rooms);
        area.sync_inactive_catapults(self);
        if self.town_level == HARROGATH {
            area.sync_baal_portals(self);
            area.st.barricades.clear();
            for object in &self.objects {
                let Some((door_class, _)) = BARRICADE_PAIRS.into_iter().find(|&(_, class)| class == object.class) else { continue };
                area.st.barricades.push(Barricade {
                    door_class,
                    guid: object.guid,
                    room: self.global_room(object.room) as u32,
                    pos: (object.position[0], object.position[1]),
                    size: object.shape.size,
                    mask: object.shape.collision_type,
                });
            }
        }
        let levels: std::collections::BTreeSet<i32> = self.population.act.iter().map(|&room| self.rooms[room].level).collect();
        for &level in &levels {
            area.set_mon_spc_walk(level, self.population.level_mon_spc_walk(level));
        }
        let classes = crate::monster::live::ai_view::SPAWN_BASE_CLASSES;
        area.merge_level_bases(levels.iter().flat_map(|&level| classes.map(|class| ((level, class), self.population.level_base(level, class)))));
        let lists = self
            .population
            .act
            .iter()
            .filter_map(|&room| Some(((base + room) as u32, self.population.live_coords(room)?)));
        area.replace_coord_lists_in_range(start, end, lists);
    }

    /// The room seeds the live AI drew on since `push_rooms`.
    pub(crate) fn pull_room_seeds(&mut self, area: &Area) {
        for (&room, live) in &area.ai_ext().rooms {
            let Some(room) = self.local_room(room as usize) else { continue };
            if self.population.act.contains(&room)
                && let Some(active) = self.population.active_mut(room)
            {
                active.seed = live.seed.clone();
            }
        }
    }

    /// Unlink the room from the act and replace its slot in each neighbor list with the last entry.
    /// Preserve the population bit while freeing tiles and collision.
    pub(crate) fn remove_room_from_act(&mut self, map: &mut CollisionMap, room: usize, frame: u32) {
        self.act.retain(|&r| r != room);
        for near in self.compact[room].clone() {
            if near == room {
                continue;
            }
            if let Some(slot) = self.compact[near].iter().position(|&r| r == room) {
                self.compact[near].swap_remove(slot);
            }
            if let Some(slot) = map.adjacent[near].iter().position(|&r| r == room) {
                map.adjacent[near].swap_remove(slot);
            }
        }
        self.compact[room].clear();
        map.adjacent[room].clear();
        let r = self.rooms[room];
        map.rooms[room] = RoomGrid::new(r.origin[0] * 5, r.origin[1] * 5, 0, 0, r.level == self.town_level);
        self.activation.free(room);
        if let Source::Town(index) = self.rooms[room].source {
            self.town.free_room(index);
        }
        self.population.free(room);
        self.idle[room] = 0;
        self.freed.push((frame, room));
    }

}

/// Prepend town presets in map order using half-open room bounds and room-relative subtiles. Skip
/// objects with flag bit 0 set.
fn town_population_rooms(plan: &TownRooms) -> io::Result<Vec<TownPopRoom>> {
    let units = plan.preset_units.as_deref().ok_or_else(|| unsupported("Rogue Encampment without preset units"))?;
    let mut rooms: Vec<TownPopRoom> = plan
        .rooms
        .iter()
        .map(|room| TownPopRoom { origin: room.origin, size: room.size, flags: room.flags, presets: Vec::new(), map_ai: Vec::new(), tile_units: Vec::new(), active: None })
        .collect();
    for unit in units {
        let [x, y] = unit.position;
        let Some(room) = rooms.iter_mut().find(|r| {
            (r.origin[0] * 5..(r.origin[0] + r.size[0]) * 5).contains(&x) && (r.origin[1] * 5..(r.origin[1] + r.size[1]) * 5).contains(&y)
        }) else {
            continue;
        };
        let kind = match unit.kind {
            PresetUnitKind::Monster => MONSTER,
            PresetUnitKind::Object => {
                if unit.flags & 1 != 0 {
                    continue;
                }
                crate::preset_resources::act1_town::moor_border::room_population::OBJECT
            }
        };
        let local = [x - room.origin[0] * 5, y - room.origin[1] * 5];
        room.presets.insert(0, [kind, unit.class_id, unit.mode, local[0], local[1]]);
        room.map_ai.insert(0, unit.map_ai.clone());
    }
    Ok(rooms)
}

/// Expose the act room list and each room's live monsters to idle cleanup.
struct IdleRooms<'w, 'a, 'r> {
    world: &'w mut World<'a>,
    area: &'r mut Area,
    frame: u32,
    error: Option<io::Error>,
}

impl IdleRoomWorld for IdleRooms<'_, '_, '_> {
    type Room = usize;
    type Unit = UnitId;

    fn first_room(&self, act: usize) -> Option<usize> {
        if act == 0 { self.world.act.first().copied() } else { None }
    }

    fn next_room(&self, room: usize) -> Option<usize> {
        let at = self.world.act.iter().position(|&r| r == room)?;
        self.world.act.get(at + 1).copied()
    }

    fn has_clients(&self, room: usize) -> bool {
        self.world.clients[room] > 0
    }

    fn idle_samples_mut(&mut self, room: usize) -> &mut i32 {
        &mut self.world.idle[room]
    }

    /// Towns and the Summit wait until the entire level leaves the active neighborhood.
    fn can_untile(&self, _act: usize, room: usize) -> bool {
        let world = &*self.world;
        let level = world.rooms[room].level;
        let class = if level == world.town_level || level == act45::ARREAT_SUMMIT {
            LevelClass::Protected
        } else {
            LevelClass::Ordinary
        };
        let untile = UntileRoom {
            portal_hold: world.portal_hold[room],
            status: world.activation.rooms[room].status,
            level: Some(UntileLevel { dungeon: Some(DungeonMode::Server), class }),
        };
        let statuses = || (0..world.rooms.len()).filter(move |&r| world.rooms[r].level == level).map(|r| world.activation.rooms[r].status);
        can_untile(Some(ActSide::Server), Some(untile), statuses).unwrap_or(false)
    }

    fn first_unit(&self, room: usize) -> Option<UnitId> {
        self.area.room_monsters(self.world.global_room(room) as u32).first().copied()
    }

    fn next_unit(&self, unit: UnitId) -> Option<UnitId> {
        let room = self.area.monster_room(unit)?;
        let units = self.area.room_monsters(room);
        let at = units.iter().position(|&u| u == unit)?;
        units.get(at + 1).copied()
    }

    /// Save an inactive monster or discard it.
    fn save_or_detach(&mut self, unit: UnitId) {
        let Some(global) = self.area.monster_room(unit).map(|room| room as usize) else { return };
        let Some(room) = self.world.local_room(global) else { return };
        let world = &mut *self.world;
        let class = self.area.monster_class(unit);
        let rules = SaveRules {
            save_monsters: world.save_monsters.get(world.rooms[room].level as usize).copied().unwrap_or(false),
            restore: world.population.restore_flag(class),
        };
        let population = &mut world.population;
        let mut roll = || population.roll_room_seed(room);
        let guid = self.area.monster_guid(unit);
        let record = self.area.save_or_free_monster(unit, &rules, &mut roll);
        world.unit_disposals.push((self.frame, guid, record.is_some()));
        if let Some(mut record) = record {
            // Look up the monster's name seed and boss number by GUID.
            let (name_seed, boss_no) = world
                .population
                .units
                .iter()
                .rev()
                .find(|u| u.kind == MONSTER && u.guid == record.guid as i32)
                .and_then(|u| u.monster.as_ref())
                .map_or((0, 0), |m| (m.name_seed, m.super_unique));
            let spawn = InactiveSpawn {
                class: record.class_id,
                position: [record.pos.0, record.pos.1],
                guid: record.guid as i32,
                dead: record.dead,
                type_flags: record.type_flags,
                umods: record.umods,
                name_seed,
                boss_no,
                deleted: record.deleted,
                record: world.records.len(),
            };
            record.boss_no = boss_no;
            world.population.inactive[room].insert(0, spawn);
            world.records.push(record);
        }
    }

    /// Free flights while the global collision grid and its neighbors are still linked.
    /// Object cleanup then uses the act-local map.
    fn remove_room(&mut self, _act: usize, room: usize) {
        self.area.free_room_missiles(self.world.global_room(room), self.frame);
        let positions: Vec<(u32, i32, [i32; 2])> =
            self.world.room_objects(room).iter().map(|object| (object.guid, object.class, object.position)).collect();
        let base = self.world.room_base;
        let count = self.world.rooms.len();
        let act = crate::quest::act_of_level(self.world.town_level);
        let frame = self.frame;
        let world = &mut *self.world;
        let result = self.area.map_mut().with_act_slice(base, count, act, |map| {
            let result = world.save_or_free_objects(map, room, frame);
            world.remove_room_from_act(map, room, frame);
            result
        });
        match result {
            Ok(done) => {
                for (guid, saved) in done {
                    // Even a saved object leaves the live unit table. Its quest may still
                    // remember the GUID after the object is recreated with a new one.
                    if let Some(quests) = self.area.quests_mut() {
                        quests.units.remove(&crate::quest::UnitRef { unit_type: crate::quest::unit::OBJECT, guid });
                    }
                    let &(_, class, at) = positions.iter().find(|entry| entry.0 == guid).expect("saved object");
                    self.world.object_disposals.push((frame, guid, class, at, saved));
                }
            }
            Err(error) => {
                self.error.get_or_insert(error);
            }
        }
        self.area.save_inactive_items((base + room) as u32, self.frame);
    }
}

/// Town map links and tile merges available to neighboring Blood Moor rooms.
struct TownLinks<'t, 'a> {
    town: &'t mut RoomTileActivation<'a>,
    merges: Vec<(usize, [i32; 2])>,
}

/// Blood Moor rooms available for tile merges with neighboring town rooms.
struct MoorLinks<'s> {
    stage: &'s mut MoorTileStage,
    merges: Vec<(usize, [i32; 2])>,
}

impl OtherLevelLinks for MoorLinks<'_> {
    fn update_or_find(&mut self, owner: usize, current: [i32; 2], at: [i32; 2], raw: u32, tile_type: i32) -> io::Result<bool> {
        let found = self.stage.merge_from_other_level(owner, current, at, raw, tile_type)?;
        if found {
            self.merges.push((owner, at));
        }
        Ok(found)
    }
}

impl OtherLevelLinks for TownLinks<'_, '_> {
    fn update_or_find(&mut self, owner: usize, _current: [i32; 2], at: [i32; 2], raw: u32, tile_type: i32) -> io::Result<bool> {
        let found = self.town.merge_from_other_level(owner, at, raw, tile_type)?;
        if found {
            self.merges.push((owner, at));
        }
        Ok(found)
    }
}
