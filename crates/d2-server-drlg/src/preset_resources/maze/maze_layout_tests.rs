//! Layout, tile, collision and population tests for Act I-III indoor levels.
//!
//! - The 28 layout cases across seeds `0..4` cover Arcane Sanctuary (`0x4a`), Durance of Hate Level 2 (`0x65`),
//!   Barracks (`0x1c`), Outer Cloister (`0x1b`), Inner Cloister (`0x20`), Catacombs 4 (`0x25`),
//!   and Durance of Hate 3 (`0x66`).
//! - Tile and population checks cover dungeons, connectors and waypoint levels
//!   (`0x1a`, `0x1b`, `0x1c`, `0x1e`, `0x1f`, `0x20`, `0x21`, `0x22`, `0x24`, `0x25`,
//!   `0x2f`, `0x31`, `0x35`, `0x36`, `0x38`, `0x3a`, `0x3c`, `0x4a`, `0x64`, `0x65`, `0x66`).

use std::path::PathBuf;

use crate::data_source::DataSource;

use crate::{
    preset_resources::act1_town::moor_border::room_population::{
        MoorPopulation, OBJECT, PopulationStart, PopulationTables, WARP,
    },
    seed::Seed,
};

use super::{
    generate_indoor_level, generate_indoor_level_cached,
    maze_layout_vectors::EXPECTED_MAZE_LAYOUTS,
    maze_tests::layout_seeds,
    tile_stage::{MazeStageCache, maze_tile_stage},
};

const TEST_DATA_ENV: &str = "D2_SERVER_TEST_DATA";

/// Expected level ID, name, waypoint and exit warps for each tested level.
const INDOOR_MAZE_LEVELS: [(i32, &str, bool, bool); 21] = [
    // Act I
    (0x1a, "Monastery Gate", false, false),
    (0x1b, "Outer Cloister", true, false),
    (0x1c, "Barracks", false, true),
    (0x1e, "Jail Level 2", false, true),
    (0x1f, "Jail Level 3", false, true),
    (0x20, "Inner Cloister", true, true),
    (0x21, "Cathedral", false, true),
    (0x22, "Catacombs Level 1", false, true),
    (0x24, "Catacombs Level 3", false, true),
    (0x25, "Catacombs Level 4", false, true),
    // Act II
    (0x2f, "Sewers Level 1", false, true),
    (0x31, "Sewers Level 3", false, true),
    (0x35, "Palace Cellar Level 2", false, true),
    (0x36, "Palace Cellar Level 3", false, true),
    (0x38, "Halls of the Dead Level 1", false, true),
    (0x3a, "Claw Viper Temple Level 1", false, true),
    (0x3c, "Halls of the Dead Level 3", false, true),
    (0x4a, "Arcane Sanctuary", true, false),
    // Act III
    (0x64, "Durance of Hate Level 1", false, true),
    (0x65, "Durance of Hate Level 2", true, true),
    (0x66, "Durance of Hate Level 3", false, true),
];

fn open_archives() -> Option<DataSource> {
    let dir = std::env::var_os(TEST_DATA_ENV).map(PathBuf::from)?;
    Some(DataSource::open_legacy(&dir, true).expect("open legacy archives"))
}

#[test]
fn indoor_preset_uses_the_first_level_count_before_the_map_count() {
    use super::{
        FILE_SLOT_SIZE, PRESET_DEF_OFFSET, PRESET_FILE_OFFSET, PRESET_FILES_OFFSET,
        PRESET_LEVEL_ID_OFFSET, word,
    };

    let Some(mut archives) = open_archives() else {
        eprintln!("skipping preset selection test: {TEST_DATA_ENV} not set");
        return;
    };
    let mut cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    let level_id = 0x25;
    let first = *cache
        .preset_rows
        .iter()
        .find(|row| i32::from_le_bytes(word(&row[..], PRESET_LEVEL_ID_OFFSET)) == level_id)
        .expect("Catacombs IV preset");
    let def = i32::from_le_bytes(word(&first, PRESET_DEF_OFFSET));
    assert!(def > 0);

    // Give the same map two physical slots so the choice changes only the
    // slot number. An earlier LevelId match controls the allocation draw.
    let map = &mut cache.preset_rows[def as usize];
    map[PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4].copy_from_slice(&2_i32.to_le_bytes());
    let second = PRESET_FILE_OFFSET + FILE_SLOT_SIZE;
    map.copy_within(PRESET_FILE_OFFSET..second, second);
    cache.preset_rows[0] = first;

    // With map seed zero the first level draw is odd. A single level file
    // commits slot zero, while zero files leaves the map's slot one in force.
    let mut generate = |files: i32, slot: usize| {
        cache.preset_rows[0][PRESET_FILES_OFFSET..PRESET_FILES_OFFSET + 4]
            .copy_from_slice(&files.to_le_bytes());
        let level = generate_indoor_level_cached(&mut archives, &mut cache, 0, 0, level_id).unwrap();
        assert!(!level.rooms.is_empty());
        for room in &level.rooms {
            assert_eq!((room.preset_def, room.file_slot), (def, slot));
        }
        level.level_seed
    };
    assert_eq!(generate(1, 0), generate(0, 1));
}

#[test]
fn preset_generation_restarts_the_level_seed_before_room_allocation() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping preset generation test: {TEST_DATA_ENV} not set");
        return;
    };
    let mut cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    // The first room draws use level draw 13 in Catacombs IV and 24 in Tristram
    // for the two chunks below. Both counts include one map file selection.
    for (id, origin, expected) in [(0x25, [4516, 1924], 0x8286_0a97), (0x26, [5032, 1024], 0xf78f_86e1)] {
        for level in [
            generate_indoor_level(&mut archives, 3, 0, id).unwrap(),
            generate_indoor_level_cached(&mut archives, &mut cache, 3, 0, id).unwrap(),
        ] {
            let room = level.rooms.iter().find(|room| room.origin == origin).expect("preset room");
            assert_eq!(room.initial_seed, expected, "level {id} room {origin:?}");
        }
    }
}

#[test]
fn arcane_durance_barracks_and_presets_match_expected_layout() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping maze layout generation test: {TEST_DATA_ENV} not set");
        return;
    };

    assert_eq!(EXPECTED_MAZE_LAYOUTS.len(), 28, "expected 7 levels x 4 seeds");
    let cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    for case in EXPECTED_MAZE_LAYOUTS {
        let (level_seed, room_seeds) = layout_seeds(case, &cache);
        let level = generate_indoor_level(&mut archives, case.seed, 0, case.level).unwrap_or_else(
            |err| panic!("generate_indoor_level({:#x}, seed={}) failed: {err}", case.level, case.seed),
        );

        assert_eq!(level.origin, case.origin, "level {:#x} seed {}: origin", case.level, case.seed);
        assert_eq!(level.size, case.size, "level {:#x} seed {}: size", case.level, case.seed);
        assert_eq!(
            level.level_seed.words(),
            level_seed,
            "level {:#x} seed {}: final level_seed",
            case.level,
            case.seed
        );
        assert_eq!(
            level.warp_coords, case.warp_coords,
            "level {:#x} seed {}: warp_coords",
            case.level, case.seed
        );
        assert_eq!(
            level.rooms.len(),
            case.rooms.len(),
            "level {:#x} seed {}: room count",
            case.level,
            case.seed
        );

        for (idx, (got, exp)) in level.rooms.iter().zip(case.rooms.iter()).enumerate() {
            let ctx = format!("level {:#x} seed {} room {idx}", case.level, case.seed);
            assert_eq!(got.origin, exp.origin, "{ctx}: origin");
            assert_eq!(got.size, exp.size, "{ctx}: size");
            assert_eq!(got.preset_def, exp.def, "{ctx}: preset_def");
            assert_eq!(got.file_slot, exp.file, "{ctx}: file_slot");
            assert_eq!(got.chunk, exp.chunk, "{ctx}: chunk");
            assert_eq!(got.flags, exp.flags, "{ctx}: flags");
            assert_eq!(got.dt1_mask, exp.dt1_mask, "{ctx}: dt1_mask");
            assert_eq!(got.initial_seed, room_seeds[idx], "{ctx}: initial_seed");
        }
    }
}

#[test]
fn indoor_levels_realize_tiles_collision_and_populate_across_seeds() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping maze layout realization test: {TEST_DATA_ENV} not set");
        return;
    };

    let tables = PopulationTables::read(&mut archives).expect("read population tables");
    let start = PopulationStart {
        game_seed: Seed::from_words(0x1234_5678, 666),
        region_seed: 0x9abc_def0,
        control_draw: 0x1111_2222,
        guids: [1, 1, 1],
    };

    for &(level_id, name, has_waypoint, has_exit_warps) in &INDOOR_MAZE_LEVELS {
        for map_seed in 0..4_u32 {
            let level = generate_indoor_level(&mut archives, map_seed, 0, level_id)
                .unwrap_or_else(|e| panic!("{name} ({level_id:#x}) seed {map_seed} gen: {e}"));
            let stage = maze_tile_stage(&level, &mut archives)
                .unwrap_or_else(|e| panic!("{name} ({level_id:#x}) seed {map_seed} stage: {e}"));
            let room_count = stage.rooms.len();
            assert!(room_count > 0, "{name} seed {map_seed}: expected non-empty room list");

            let mut pop = MoorPopulation::new(stage, &tables, start.clone())
                .unwrap_or_else(|e| panic!("{name} ({level_id:#x}) seed {map_seed} pop init: {e}"));

            for room_idx in 0..room_count {
                pop.activate(room_idx).unwrap_or_else(|e| {
                    panic!("{name} ({level_id:#x}) seed {map_seed} room {room_idx} activate: {e}")
                });
            }
            pop.init_new_rooms().unwrap_or_else(|e| {
                panic!("{name} ({level_id:#x}) seed {map_seed} init_new_rooms: {e}")
            });

            let mut total_floors = 0_usize;
            let mut walkable_cells = 0_usize;
            for (room_idx, room) in pop.stage.rooms.iter().enumerate() {
                total_floors += room.floors.len();
                let active = room.active.as_ref().unwrap_or_else(|| {
                    panic!("{name} seed {map_seed} room {room_idx}: missing ActiveRoom")
                });
                assert_eq!(
                    active.cells.len(),
                    (room.size[0] * 5 * room.size[1] * 5) as usize,
                    "{name} seed {map_seed} room {room_idx}: collision grid size"
                );
                walkable_cells += active.cells.iter().filter(|&&c| c & 0x1c01 == 0).count();
                assert!(
                    room.coords.is_some(),
                    "{name} seed {map_seed} room {room_idx}: missing CoordList"
                );
            }
            assert!(total_floors > 0, "{name} seed {map_seed}: expected floor tiles");
            assert!(walkable_cells > 0, "{name} seed {map_seed}: expected walkable subtiles");

            let monster_count = pop.units.iter().filter(|u| u.kind == 1).count();
            let warp_count = pop.units.iter().filter(|u| u.kind == WARP).count();
            let waypoint_count = pop
                .units
                .iter()
                .filter(|u| {
                    u.kind == OBJECT
                        && tables
                            .object(u.class)
                            .is_ok_and(|row| row.sub_class & 0x40 != 0)
                })
                .count();

            // Monastery Gate (0x1a) and Inner Cloister (0x20) have Populate=0 or small monster counts;
            // every combat dungeon/cloister floor must populate cleanly without panicking.
            if !matches!(level_id, 0x1a | 0x20) {
                assert!(
                    monster_count > 0,
                    "{name} ({level_id:#x}) seed {map_seed}: expected populated monsters"
                );
            }
            if has_exit_warps {
                assert!(
                    warp_count > 0,
                    "{name} ({level_id:#x}) seed {map_seed}: expected exit warp units"
                );
            }
            if has_waypoint {
                assert_eq!(
                    waypoint_count, 1,
                    "{name} ({level_id:#x}) seed {map_seed}: expected exactly 1 waypoint object"
                );
            } else {
                assert_eq!(
                    waypoint_count, 0,
                    "{name} ({level_id:#x}) seed {map_seed}: unexpected waypoint object"
                );
            }
        }
    }
}
