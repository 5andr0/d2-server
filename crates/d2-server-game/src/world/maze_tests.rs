//! Act I and Act II DRLG Type-1 indoor maze levels wired into `World` / `WorldSource`:
//! - Act I: Den of Evil (`0x08`), Jail Level 1 (`0x1d`), Catacombs Level 2 (`0x23`);
//! - Act II: Sewers Level 2 (`0x30`), Palace Cellar Level 1 (`0x34`), Halls of the Dead Level 2 (`0x39`).

use std::collections::BTreeMap;

use super::{
    generated::{ACT1_MAZE_LEVELS, World, WorldSource},
    object_ops::operate,
    tests::{GAME, installed, start},
};

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act1_and_act2_maze_levels_populate_and_spawn_unit_reaches_every_waypoint() {
    let mut data = installed();

    for seed in [0_u32, 3_u32] {
        // Act I: verify Den of Evil (0x08), Jail Level 1 (0x1d), Catacombs Level 2 (0x23).
        let (source, stage) = WorldSource::generate(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act I seed {seed}: {e}"));
        assert_eq!(source.plains_error, None, "Act I seed {seed}");
        let ids: Vec<i32> = source.wild_levels.iter().map(|l| l.id).collect();
        for level in ACT1_MAZE_LEVELS {
            assert!(ids.contains(&level), "Act I seed {seed} missing maze level {level:#x}");
        }
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut previous = None;
        let mut maze_monsters = BTreeMap::<i32, usize>::new();
        for room in 0..world.rooms.len() {
            let lvl = world.rooms[room].level;
            if !ACT1_MAZE_LEVELS.contains(&lvl) {
                continue;
            }
            world
                .swap_active(&mut map, previous, Some(room))
                .unwrap_or_else(|e| panic!("Act I seed {seed} room {room} ({lvl:#x}): {e}"));
            let spawned = world
                .init_new_rooms(&mut map)
                .unwrap_or_else(|e| panic!("Act I seed {seed} room {room} ({lvl:#x}): {e}"));
            *maze_monsters.entry(lvl).or_default() += spawned.len();
            previous = Some(room);
        }
        let mut waypoints = BTreeMap::<i32, usize>::new();
        for object in &world.objects {
            let lvl = world.rooms[object.room].level;
            if ACT1_MAZE_LEVELS.contains(&lvl) && object.shape.operate == operate::WAYPOINT {
                *waypoints.entry(lvl).or_default() += 1;
            }
        }
        for level in ACT1_MAZE_LEVELS {
            // Unpopulated connector/entrance levels (0x14 Forgotten Tower, 0x1a Monastery Gate,
            // 0x20 Inner Cloister) and tiny 6-room Tower Cellar 1-4 floors (0x15..=0x18) can
            // legitimately spawn 0 random packs on a single Normal seed.
            if matches!(level, 0x14 | 0x15 | 0x16 | 0x17 | 0x18 | 0x1a | 0x20) {
                continue;
            }
            assert!(
                maze_monsters.get(&level).copied().unwrap_or(0) > 0,
                "Act I seed {seed} maze level {level:#x}: expected monsters"
            );
        }
        assert_eq!(
            waypoints,
            BTreeMap::from([(0x1b, 1), (0x1d, 1), (0x20, 1), (0x23, 1)]),
            "Act I seed {seed} maze waypoints"
        );
        // Enter indoor and preset waypoints using spawn type 0 or 0xd from LevelDefs.Position.
        for level in [0x1b_i32, 0x1d_i32, 0x20_i32, 0x23_i32] {
            let masks = if source.level_positions.get(level as usize).copied().unwrap_or(0) != 0 {
                0xd
            } else {
                0
            };
            let (room, point) = world
                .init_level(&mut map, level, masks, 2)
                .unwrap_or_else(|e| panic!("Act I seed {seed} init_level({level:#x}): {e}"))
                .unwrap_or_else(|| panic!("Act I seed {seed} init_level({level:#x}): no spawn room"));
            assert_eq!(world.rooms[room].level, level);
            assert!(world.rooms[room].contains_subtile(point));
        }

        // Act II: verify Sewers 2 (0x30), Palace Cellar 1 (0x34), Halls of the Dead 2 (0x39).
        let (source2, stage2) = WorldSource::generate_act2(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act II seed {seed}: {e}"));
        assert_eq!(source2.plains_error, None, "Act II seed {seed}");
        let mut world2 = World::new(&source2, stage2, start(), GAME).unwrap();
        let mut map2 = world2.map.take().unwrap();
        for level in [0x30_i32, 0x34_i32, 0x39_i32, 0x4a_i32] {
            let masks = if source2.level_positions.get(level as usize).copied().unwrap_or(0) != 0 {
                0xd
            } else {
                0
            };
            let (room, point) = world2
                .init_level(&mut map2, level, masks, 2)
                .unwrap_or_else(|e| panic!("Act II seed {seed} init_level({level:#x}): {e}"))
                .unwrap_or_else(|| panic!("Act II seed {seed} init_level({level:#x}): no spawn room"));
            assert_eq!(world2.rooms[room].level, level);
            assert!(world2.rooms[room].contains_subtile(point));
        }
    }
}
