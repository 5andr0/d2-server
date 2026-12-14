//! Layout, tile, collision and population tests for six indoor mazes.
//! Act I covers Den of Evil (`0x08`), Jail Level 1 (`0x1d`) and Catacombs Level 2 (`0x23`).
//! Act II covers Sewers Level 2 (`0x30`), Halls of the Dead Level 2 (`0x39`) and Palace Cellar Level 1 (`0x34`).

use std::path::PathBuf;

use crate::data_source::DataSource;

use crate::{
    preset_resources::act1_town::moor_border::room_population::{
        MoorPopulation, OBJECT, PopulationStart, PopulationTables, WARP,
    },
    seed::Seed,
};

use super::{
    generate_maze_level,
    maze_vectors::{EXPECTED_MAZE, ExpectedMazeLevel},
    tile_stage::{MazeStageCache, maze_tile_stage},
};

const TEST_DATA_ENV: &str = "D2_SERVER_TEST_DATA";

const REPRESENTATIVE_MAZE_LEVELS: [(i32, &str, bool); 6] = [
    (0x08, "Den of Evil", false),
    (0x1d, "Jail Level 1", true),
    (0x23, "Catacombs Level 2", true),
    (0x30, "Sewers Level 2", true),
    (0x39, "Halls of the Dead Level 2", true),
    (0x34, "Palace Cellar Level 1", true),
];

fn open_archives() -> Option<DataSource> {
    let dir = std::env::var_os(TEST_DATA_ENV).map(PathBuf::from)?;
    Some(DataSource::open_legacy(&dir, true).expect("open legacy archives"))
}

/// The preset layout fixtures counted the allocation file pick and the map file
/// pick on a continuous stream. Undo the extra draw using the recorded final
/// words. Rooms are stored in reverse allocation order, so each step back gives
/// the preceding room's input. Check every original seed before shifting it.
pub(super) fn layout_seeds(case: &ExpectedMazeLevel, cache: &MazeStageCache) -> ((u32, u32), Vec<u32>) {
    let row = &cache.def_rows[case.level as usize];
    if i32::from_le_bytes(super::word(row, super::DEF_DRLG_TYPE_OFFSET)) != 2 {
        return (case.seed_words, case.rooms.iter().map(|room| room.initial_seed).collect());
    }

    fn previous((low, high): (u32, u32)) -> (u32, u32) {
        let value = u64::from(high) << 32 | u64::from(low);
        ((value / 0x6ac6_90c5) as u32, (value % 0x6ac6_90c5) as u32)
    }

    let mut words = case.seed_words;
    let mut rooms = Vec::with_capacity(case.rooms.len());
    for room in case.rooms {
        assert_eq!(Seed::from_initial(words.0).draw(), room.initial_seed);
        words = previous(words);
        rooms.push(Seed::from_initial(words.0).draw());
    }
    (previous(case.seed_words), rooms)
}

#[test]
fn maze_generator_matches_expected_layout_for_all_representative_levels() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping maze generation test: {TEST_DATA_ENV} not set");
        return;
    };

    assert_eq!(EXPECTED_MAZE.len(), 24, "expected 6 representative levels x 4 seeds");
    for case in EXPECTED_MAZE {
        let level = generate_maze_level(&mut archives, case.seed, 0, case.level)
            .unwrap_or_else(|err| {
                panic!(
                    "generate_maze_level({:#x}, seed={}) failed: {err}",
                    case.level, case.seed
                )
            });

        assert_eq!(
            level.origin, case.origin,
            "level {:#x} seed {}: origin mismatch",
            case.level, case.seed
        );
        assert_eq!(
            level.size, case.size,
            "level {:#x} seed {}: size mismatch",
            case.level, case.seed
        );
        assert_eq!(
            level.level_seed.words(), case.seed_words,
            "level {:#x} seed {}: final level_seed mismatch",
            case.level, case.seed
        );
        assert_eq!(
            level.warp_coords, case.warp_coords,
            "level {:#x} seed {}: warp_coords mismatch",
            case.level, case.seed
        );
        assert_eq!(
            level.rooms.len(),
            case.rooms.len(),
            "level {:#x} seed {}: room count mismatch",
            case.level, case.seed
        );

        for (idx, (got, exp)) in level.rooms.iter().zip(case.rooms.iter()).enumerate() {
            let ctx = format!(
                "level {:#x} seed {} room {idx}",
                case.level, case.seed
            );
            assert_eq!(got.origin, exp.origin, "{ctx}: origin");
            assert_eq!(got.size, exp.size, "{ctx}: size");
            assert_eq!(got.preset_def, exp.def, "{ctx}: preset_def");
            assert_eq!(got.file_slot, exp.file, "{ctx}: file_slot");
            assert_eq!(got.chunk, exp.chunk, "{ctx}: chunk");
            assert_eq!(got.flags, exp.flags, "{ctx}: flags");
            assert_eq!(got.dt1_mask, exp.dt1_mask, "{ctx}: dt1_mask");
            assert_eq!(got.initial_seed, exp.initial_seed, "{ctx}: initial_seed");
        }
    }
}

#[test]
fn maze_levels_realize_tiles_collision_and_populate_across_seeds() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping maze realization test: {TEST_DATA_ENV} not set");
        return;
    };

    let tables = PopulationTables::read(&mut archives).expect("read population tables");
    let start = PopulationStart {
        game_seed: Seed::from_words(0x1234_5678, 666),
        region_seed: 0x9abc_def0,
        control_draw: 0x1111_2222,
        guids: [1, 1, 1],
    };

    for &(level_id, name, has_waypoint) in &REPRESENTATIVE_MAZE_LEVELS {
        for map_seed in 0..4_u32 {
            let level = generate_maze_level(&mut archives, map_seed, 0, level_id)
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

            // Verify every room got tiles, collision, and a coord list.
            let mut total_floors = 0_usize;
            let mut total_walls = 0_usize;
            let mut walkable_cells = 0_usize;
            for (room_idx, room) in pop.stage.rooms.iter().enumerate() {
                total_floors += room.floors.len();
                total_walls += room.walls.len();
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
            assert!(total_walls > 0, "{name} seed {map_seed}: expected wall tiles");
            assert!(walkable_cells > 0, "{name} seed {map_seed}: expected walkable subtiles");

            // Check populated monsters, warps, and waypoints.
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

            assert!(
                monster_count > 0,
                "{name} ({level_id:#x}) seed {map_seed}: expected populated monsters"
            );
            assert!(
                warp_count > 0,
                "{name} ({level_id:#x}) seed {map_seed}: expected exit warp units"
            );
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
fn jail_pursuit_rechecks_y_at_the_west_limit_on_linked_terrain() {
    use crate::path::{
        COLLIDE_WALL, CollisionMap, DynamicPath, PLAYER_MOVE_MASK, PathEnv, PathTarget, RoomGrid,
        TargetRef, UnitKind, interact_size,
    };

    let Some(mut archives) = open_archives() else {
        eprintln!("skipping Jail pursuit test: {TEST_DATA_ENV} not set");
        return;
    };
    let level = generate_maze_level(&mut archives, 1, 0, 0x1d).unwrap();
    let mut stage = maze_tile_stage(&level, &mut archives).unwrap();
    for room in 0..stage.rooms.len() {
        stage.activate(room).unwrap();
    }
    let mut map = CollisionMap::default();
    for room in stage.rooms {
        map.add_room(RoomGrid {
            x0: room.origin[0] * 5,
            y0: room.origin[1] * 5,
            width: room.size[0] * 5,
            height: room.size[1] * 5,
            cells: room.active.expect("active Jail room").cells,
            town: false,
        });
        map.adjacent.push(room.near);
    }
    let from = map.room_at(17620, 5060).unwrap();
    let to = map.room_at(17560, 5120).unwrap();
    assert_ne!(from, to);
    for (a, b) in [(from, to), (to, from)] {
        assert!(map.adjacent[a].contains(&b));
        let grid = &map.rooms[a];
        assert_eq!((grid.width, grid.height), (60, 60));
        assert!(grid.cells.iter().any(|cell| cell & COLLIDE_WALL != 0));
    }

    // Intersect the starting room with the destination room translated back
    // by both offsets. Require a clear initial diagonal for the nearby pursuit.
    let clear = |room, x, y| {
        map.find_better_nearby_room(Some(from), x, y) == Some(room)
            && !map.block_player_type(Some(from), x, y, interact_size(2, false), PLAYER_MOVE_MASK)
    };
    let (x, y) = (5060..=5078)
        .flat_map(|y| (17660..=17679).map(move |x| (x, y)))
        .find(|&(x, y)| {
            (0..=4).all(|d| clear(from, x - d, y + d))
                && clear(to, x - 100, y + 100)
                && clear(to, x - 100, y + 101)
        })
        .expect("no clear Jail pursuit start with both linked destination footprints");
    let [x, y] = [x as u16, y as u16];
    let near = [x - 4, y + 4];
    let mut path = DynamicPath::new_player(x, y, Some(from), 2);
    path.set_target(Some(TargetRef { kind: UnitKind::Player, id: 2 }));
    path.add_unit_collision(&mut map);
    let target = PathTarget {
        kind: UnitKind::Player,
        pos: near,
        size_x: 2,
        door_orientation_1: None,
        room: Some(from),
        removable: None,
    };
    // Replay the same active pursuit so the first step cannot shift the origin.
    for (dy, accepted) in [(100, true), (101, false)] {
        let pos = [x - 100, y + dy];
        let mut follow = path.clone();
        let mut terrain = map.clone();
        let mut trial = PathEnv {
            map: &mut terrain,
            target: Some(target),
            owner_collision_removable: true,
            can_be_in_town: true,
            seed: None,
        };
        assert!(follow.calculate_path(&mut trial, false) > 0);
        assert_eq!(follow.saved_target, near);
        assert!(!follow.take_owner_update());
        trial.target = Some(PathTarget { pos, room: Some(to), ..target });
        let moving = follow.advance_unit_along_path(&mut trial, 0x400);
        assert!(follow.take_owner_update(), "no replan for {pos:?}");
        assert_eq!(moving, accepted, "from [{x}, {y}] to {pos:?}");
        assert_eq!(follow.saved_target, if accepted { pos } else { near });
    }
}

#[test]
fn tower_warp_wall_redirects_the_shared_border_chain() {
    let Some(mut archives) = open_archives() else {
        eprintln!("skipping tower warp test: {TEST_DATA_ENV} not set");
        return;
    };
    let level = generate_maze_level(&mut archives, 3, 0, 24).unwrap();
    let warp = level.rooms.iter().position(|r| r.preset_def == 144).expect("east-facing crypt exit");
    let [x, y] = level.rooms[warp].origin;
    let edge = x + level.rooms[warp].size[0];
    let east = level.rooms.iter().position(|r| r.origin == [edge, y]).unwrap();
    let mut stage = maze_tile_stage(&level, &mut archives).unwrap();
    let mut isolated = stage.clone();
    isolated.activate(east).unwrap();

    // Both walls exist in the exit room. The warp between them takes over the
    // next link, so only the later wall can be reused by the adjoining room.
    for _ in 0..2 {
        stage.activate(warp).unwrap();
        stage.activate(east).unwrap();
        let has_wall = |room: usize, dy| stage.rooms[room].walls.iter().any(|tile| tile.position == [edge, y + dy]);
        assert!(has_wall(warp, 2) && has_wall(warp, 6));
        assert!(has_wall(east, 2));
        assert!(!has_wall(east, 6));

        // Sharing four floors and the later wall saves five tile draws.
        let mut seed = stage.rooms[east].seed.clone();
        for _ in 0..5 {
            seed.draw();
        }
        assert_eq!(seed, isolated.rooms[east].seed);
        stage.free_room_ex(east);
        stage.free_room_ex(warp);
    }
}

/// In Tal Rasha's tombs (`0x42..=0x48`), the first room to load tiles on an
/// unscanned map selects conditional units for the whole map with its room seed.
/// Each room gets only the units within its bounds. Later rooms draw nothing.
#[test]
fn tomb_maps_decide_unscanned_preset_units_on_the_first_activated_room() {
    use crate::preset_resources::act1_town::moor_border::room_tiles::MoorTileStage;

    let Some(mut archives) = open_archives() else {
        eprintln!("skipping tomb preset test: {TEST_DATA_ENV} not set");
        return;
    };
    let mut maps = 0;
    let mut differing = 0;
    for level_id in 0x42..=0x48 {
        for map_seed in 0..4_u32 {
            let level = generate_maze_level(&mut archives, map_seed, 0, level_id).unwrap();
            let stage = maze_tile_stage(&level, &mut archives).unwrap();
            let deferred: Vec<usize> = (0..stage.rooms.len()).filter(|&r| stage.deferred_preset(r).is_some()).collect();
            for &room in &deferred {
                assert!(stage.rooms[room].preset_units.is_empty(), "{level_id:#x} seed {map_seed} room {room}: units before activation");
            }
            let mut keys: Vec<[usize; 2]> = deferred.iter().map(|&r| stage.deferred_preset(r).unwrap().map).collect();
            keys.dedup();
            for key in keys {
                let members: Vec<usize> = deferred.iter().copied().filter(|&r| stage.deferred_preset(r).unwrap().map == key).collect();
                if members.len() < 2 {
                    continue;
                }
                let world = |stage: &MoorTileStage| {
                    let mut units: Vec<[i32; 5]> = members
                        .iter()
                        .flat_map(|&r| {
                            let room = &stage.rooms[r];
                            room.preset_units
                                .iter()
                                .map(move |&[kind, class, mode, x, y]| [kind, class, mode, x + room.origin[0] * 5, y + room.origin[1] * 5])
                        })
                        .collect();
                    units.sort_unstable();
                    units
                };
                let decide = |first: usize| -> Vec<[i32; 5]> {
                    let mut stage = stage.clone();
                    let view = stage.deferred_preset(first).unwrap();
                    let mut seed = view.alloc_seed.clone();
                    let inside = |[x, y]: [i32; 2]| {
                        members.iter().any(|&r| {
                            let room = &stage.rooms[r];
                            (room.origin[0] * 5..(room.origin[0] + room.size[0]) * 5).contains(&x)
                                && (room.origin[1] * 5..(room.origin[1] + room.size[1]) * 5).contains(&y)
                        })
                    };
                    let mut expected: Vec<[i32; 5]> = view
                        .units
                        .iter()
                        .zip(&view.rules)
                        .filter(|(_, rule)| rule.is_none_or(|rule| rule.accepts_low(seed.draw())))
                        .map(|(unit, _)| {
                            let [x, y] = [view.map_subtile[0] + unit.position[0], view.map_subtile[1] + unit.position[1]];
                            [unit.kind, unit.class_id, unit.mode, x, y]
                        })
                        .filter(|&[_, _, _, x, y]| inside([x, y]))
                        .collect();
                    expected.sort_unstable();
                    stage.activate(first).unwrap();
                    for &r in &members {
                        assert!(stage.deferred_preset(r).is_none(), "{level_id:#x} seed {map_seed} room {r}: undecided");
                    }
                    let placed = world(&stage);
                    assert_eq!(placed, expected, "{level_id:#x} seed {map_seed}: units decided on room {first}");
                    let second = *members.iter().find(|&&r| r != first).unwrap();
                    stage.activate(second).unwrap();
                    assert_eq!(world(&stage), placed, "{level_id:#x} seed {map_seed}: the second room changed the units");
                    placed
                };
                let on_first = decide(members[0]);
                let on_last = decide(*members.last().unwrap());
                maps += 1;
                differing += usize::from(on_first != on_last);
            }
        }
    }
    eprintln!("{maps} multi-room unscanned tomb maps, {differing} decide differently on their last room");
    assert!(maps > 0, "no multi-room unscanned tomb map");
}
