//! Act V indoor layouts, tiles, collision and population across map seeds `0..4`.
//!
//! - The 40 layout cases cover Crystalline Passage (`0x71`, WP 33), Frozen River (`0x72`),
//!   Glacial Trail (`0x73`, WP 34), Drifter Cavern (`0x74`), Ancients' Way (`0x76`, WP 37),
//!   Halls of Pain (`0x7b`, WP 35), Abaddon (`0x7d`), Worldstone Keep Level 2 (`0x81`, WP 38),
//!   Throne of Destruction (`0x83`), and Worldstone Chamber (`0x84`).
//! - Tile and population checks cover all 17 Act V indoor levels (`0x71..=0x74`,
//!   `0x76..=0x77`, `0x7a..=0x84`) and Act I-III side caves, crypts, towers, tombs,
//!   maggot lairs and temples.

use std::path::PathBuf;

use crate::data_source::DataSource;

use crate::{
    preset_resources::act1_town::moor_border::room_population::{
        MoorPopulation, OBJECT, PopulationStart, PopulationTables, WARP,
    },
    seed::Seed,
};

use super::{
    act5_maze_vectors::EXPECTED_ACT5_MAZE,
    generate_indoor_level, generate_indoor_level_cached,
    maze_tests::layout_seeds,
    tile_stage::{MazeStageCache, maze_tile_stage_cached},
};

const TEST_DATA_ENV: &str = "D2_SERVER_TEST_DATA";

/// Expected level ID, name, waypoint, exit warps and monster presence for all 17
/// Act V indoor levels (`0x71..=0x74`, `0x76..=0x77`, `0x7a..=0x84`).
const ACT5_INDOOR_LEVELS: [(i32, &str, bool, bool, bool); 17] = [
    (0x71, "Crystalline Passage", true, true, true),
    (0x72, "Frozen River", false, true, true),
    (0x73, "Glacial Trail", true, true, true),
    (0x74, "Drifter Cavern", false, true, true),
    (0x76, "Ancients' Way", true, true, true),
    (0x77, "Icy Cellar", false, true, true),
    (0x7a, "Halls of Anguish", false, true, true),
    (0x7b, "Halls of Pain", true, true, true),
    (0x7c, "Halls of Vaught", false, true, true),
    (0x7d, "Abaddon", false, false, true),
    (0x7e, "Pit of Acheron", false, false, true),
    (0x7f, "Infernal Pit", false, false, true),
    (0x80, "Worldstone Keep Level 1", false, true, true),
    (0x81, "Worldstone Keep Level 2", true, true, true),
    (0x82, "Worldstone Keep Level 3", false, true, true),
    (0x83, "Throne of Destruction", false, true, true),
    (0x84, "Worldstone Chamber", false, false, true),
];

/// Remaining Act I–III side caves, crypts, towers, harems, tombs, lairs, sewers, and temples.
const SIDE_DUNGEON_LEVELS: [(i32, &str, bool, bool); 48] = [
    // Act I
    (0x09, "Cave Level 1", true, true),
    (0x0a, "Underground Passage Level 1", true, true),
    (0x0b, "Hole Level 1", true, true),
    (0x0c, "Pit Level 1", true, true),
    (0x0d, "Cave Level 2", true, true),
    (0x0e, "Underground Passage Level 2", true, true),
    (0x0f, "Hole Level 2", true, true),
    (0x10, "Pit Level 2", true, true),
    (0x12, "Crypt", true, true),
    (0x13, "Mausoleum", true, true),
    (0x14, "Forgotten Tower", true, false),
    (0x15, "Tower Cellar Level 1", true, true),
    (0x16, "Tower Cellar Level 2", true, true),
    (0x17, "Tower Cellar Level 3", true, true),
    (0x18, "Tower Cellar Level 4", true, true),
    (0x19, "Tower Cellar Level 5", true, true),
    (0x26, "Tristram", false, true),
    // Act II
    (0x32, "Harem Level 1", true, false),
    (0x33, "Harem Level 2", true, true),
    (0x37, "Stony Tomb Level 1", true, true),
    (0x3b, "Stony Tomb Level 2", true, true),
    (0x3d, "Claw Viper Temple Level 2", true, true),
    (0x3e, "Maggot Lair Level 1", true, true),
    (0x3f, "Maggot Lair Level 2", true, true),
    (0x40, "Maggot Lair Level 3", true, true),
    (0x41, "Ancient Tunnels", true, true),
    (0x42, "Tal Rasha's Tomb 1", true, true),
    (0x43, "Tal Rasha's Tomb 2", true, true),
    (0x44, "Tal Rasha's Tomb 3", true, true),
    (0x45, "Tal Rasha's Tomb 4", true, true),
    (0x46, "Tal Rasha's Tomb 5", true, true),
    (0x47, "Tal Rasha's Tomb 6", true, true),
    (0x48, "Tal Rasha's Tomb 7", true, true),
    (0x49, "Duriel's Lair", false, true),
    // Act III
    (0x54, "Spider Cave", true, true),
    (0x55, "Spider Cavern", true, true),
    (0x56, "Swampy Pit Level 1", true, true),
    (0x57, "Swampy Pit Level 2", true, true),
    (0x58, "Flayer Dungeon Level 1", true, true),
    (0x59, "Flayer Dungeon Level 2", true, true),
    (0x5a, "Swampy Pit Level 3", true, true),
    (0x5b, "Flayer Dungeon Level 3", true, true),
    (0x5c, "Kurast Sewers Level 1", true, true),
    (0x5d, "Kurast Sewers Level 2", true, true),
    (0x5e, "Ruined Temple", true, true),
    (0x5f, "Disused Fane", true, true),
    (0x60, "Forgotten Reliquary", true, true),
    (0x61, "Forgotten Temple", true, true),
    // 0x62 Ruined Fane, 0x63 Disused Reliquary checked below as well
];

fn open_archives() -> Option<DataSource> {
    let dir = std::env::var_os(TEST_DATA_ENV).map(PathBuf::from)?;
    Some(DataSource::open_legacy(&dir, true).expect("open legacy archives"))
}

#[test]
fn act5_indoor_mazes_and_presets_match_expected_layout() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping act5 maze generation test: {TEST_DATA_ENV} not set");
        return;
    };

    assert_eq!(EXPECTED_ACT5_MAZE.len(), 40, "expected 10 levels x 4 seeds");
    let cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    for case in EXPECTED_ACT5_MAZE {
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
fn act5_indoor_levels_realize_tiles_collision_and_populate_across_seeds() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping act5 maze realization test: {TEST_DATA_ENV} not set");
        return;
    };

    let tables = PopulationTables::read(&mut archives).expect("read population tables");
    let mut cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    let start = PopulationStart {
        game_seed: Seed::from_words(0x1234_5678, 666),
        region_seed: 0x9abc_def0,
        control_draw: 0x1111_2222,
        guids: [1, 1, 1],
    };

    for &(level_id, name, has_waypoint, has_exit_warps, expect_monsters) in &ACT5_INDOOR_LEVELS {
        for map_seed in 0..4_u32 {
            let level = generate_indoor_level_cached(&mut archives, &mut cache, map_seed, 0, level_id)
                .unwrap_or_else(|e| panic!("{name} ({level_id:#x}) seed {map_seed} gen: {e}"));
            let stage = maze_tile_stage_cached(&level, &mut archives, &mut cache)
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

            if expect_monsters {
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

#[test]
fn side_dungeon_levels_realize_tiles_collision_and_populate_across_seeds() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping side dungeon realization test: {TEST_DATA_ENV} not set");
        return;
    };

    let tables = PopulationTables::read(&mut archives).expect("read population tables");
    let mut cache = MazeStageCache::new(&mut archives).expect("maze stage cache");
    let start = PopulationStart {
        game_seed: Seed::from_words(0x1234_5678, 666),
        region_seed: 0x9abc_def0,
        control_draw: 0x1111_2222,
        guids: [1, 1, 1],
    };

    let all_sides = SIDE_DUNGEON_LEVELS
        .iter()
        .copied()
        .chain([(0x62, "Ruined Fane", true, true), (0x63, "Disused Reliquary", true, true)]);

    let mut failures = Vec::new();
    for (level_id, name, has_exit_warps, expect_monsters) in all_sides {
        let mut total_monsters = 0_usize;
        for map_seed in 0..4_u32 {
            let res: Result<(), String> = (|| {
                let level = generate_indoor_level_cached(&mut archives, &mut cache, map_seed, 0, level_id)
                    .map_err(|e| format!("gen: {e}"))?;
                let stage = maze_tile_stage_cached(&level, &mut archives, &mut cache)
                    .map_err(|e| format!("stage: {e}"))?;
                let room_count = stage.rooms.len();
                if room_count == 0 {
                    return Err("empty rooms".into());
                }
                let mut pop = MoorPopulation::new(stage, &tables, start.clone())
                    .map_err(|e| format!("pop init: {e}"))?;
                for room_idx in 0..room_count {
                    pop.activate(room_idx)
                        .map_err(|e| format!("room {room_idx} activate: {e}"))?;
                }
                pop.init_new_rooms()
                    .map_err(|e| format!("init_new_rooms: {e}"))?;
                let monster_count = pop.units.iter().filter(|u| u.kind == 1).count();
                total_monsters += monster_count;
                let warp_count = pop.units.iter().filter(|u| u.kind == WARP).count();
                // Tower Cellar Level 2 (0x16) has only 6 small rooms in Normal and can legitimately
                // roll 0 random packs on a single seed; check aggregate monsters across seeds 0..4.
                if expect_monsters && level_id != 0x16 && monster_count == 0 {
                    return Err("0 monsters".into());
                }
                if has_exit_warps && warp_count == 0 {
                    return Err("0 exit warps".into());
                }
                Ok(())
            })();
            if let Err(err) = res {
                failures.push(format!("{name} ({level_id:#x}) seed {map_seed}: {err}"));
                break;
            }
        }
        if expect_monsters && level_id == 0x16 && total_monsters == 0 {
            failures.push(format!("{name} ({level_id:#x}): 0 monsters across all seeds 0..4"));
        }
    }
    assert!(
        failures.is_empty(),
        "side dungeon failures:\n{}",
        failures.join("\n")
    );
}
