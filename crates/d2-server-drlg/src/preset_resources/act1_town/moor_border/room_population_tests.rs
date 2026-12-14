//! Walk east across the Blood Moor in five batches, running one population pass with a single
//! client room after each batch. Activate two columns, two more, three more, the remaining rooms
//! and finally no new rooms. The second walk includes logical room 47.
//!
//! Each batch checks unit counts and digests, act order, collision and room seeds, game and control
//! streams, GUID counters, foreign probes, region counts, appearances and region seed.

use super::{
    fill_tests::{after_border_border, installed},
    room_population::{MONSTER, MoorPopulation, PopulationStart, PopulationTables, SpawnSource},
    room_tiles::MoorTileStage,
};
#[cfg(test)]
use crate::seed::Seed;

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn object_animation_lengths_use_fixed_point_in_every_mode() {
    let tables = PopulationTables::read(&mut installed()).unwrap();
    for (class, frames) in [
        (119, [1u32, 15, 8, 0, 0, 0, 0, 0]),
        (376, [22, 22, 22, 22, 22, 0, 0, 0]),
        (386, [1, 9, 1, 0, 0, 0, 0, 0]),
    ] {
        assert_eq!(tables.object(class).unwrap().frame_cnt, frames.map(|n| n << 8), "object {class}");
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn fire_rolls_animation_speed_only_when_switching_to_opened() {
    let (stage, tables) = stage();
    let at = stage.rooms[0].origin.map(|v| v * 5 + 3);
    let start = PopulationStart {
        game_seed: Seed::initial_default(),
        region_seed: 1,
        control_draw: 1,
        guids: [0; 3],
    };
    let mut game = MoorPopulation::new(stage, &tables, start).unwrap();
    game.activate(0).unwrap();
    for (class, mode) in [(160, 0), (161, 0), (162, 0), (161, 2), (245, 0)] {
        let index = game.create_live_object(class, at, 0, mode).unwrap();
        let unit = &game.units[index];
        let mut expected = unit.initial_seed.clone();
        if class != 245 && mode == 0 {
            expected.draw();
        }
        assert_eq!(unit.mode, if class == 245 { 0 } else { 2 });
        assert_eq!(unit.seed, expected, "fire {class} created in mode {mode}");
        assert_eq!(unit.object.as_ref().unwrap().events, [(0, 25)]);
    }
}

#[test]
fn only_maggot_lair_sparkly_chest_presets_take_an_extra_control_draw() {
    use super::room_population::{ControlStream, ObjectSpawn};

    for (level, lair) in [(0x1d, false), (0x3d, false), (0x3e, true), (0x3f, true), (0x40, true), (0x41, false)] {
        // A zero low word makes the high word the next draw.
        for roll in [150, 151] {
            let mut control = ControlStream::new(Seed::from_words(0, roll));
            let mut chest = ObjectSpawn::default();
            chest.finish_sparkly_chest_preset(level, &mut control);
            assert_eq!(chest.spark, u8::from(!lair || roll == 150), "level {level}, roll {roll}");
            assert_eq!(control.words(), if lair { (roll, 0) } else { (0, roll) }, "level {level}");
            assert!(chest.pre_operate_flag && chest.do_update);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn random_placement_rechecks_targetability_after_pre_operation() {
    const CASKET: i32 = 53;
    let (stage, tables) = stage();
    let room = stage.rooms.iter().position(|r| r.size == [8, 8]).unwrap();
    let start = PopulationStart {
        game_seed: Seed::initial_default(),
        region_seed: 1,
        control_draw: 32,
        guids: [0; 3],
    };
    let mut game = MoorPopulation::new(stage, &tables, start).unwrap();
    game.activate(room).unwrap();
    game.active_mut(room).unwrap().cells.fill(0);

    // At density 48 a 40 by 40 room gets two attempts. The pre-operation rolls
    // after each coordinate pair have remainders 0 and 5 modulo 14.
    game.populate_fn3(room, 48, CASKET, 100).unwrap();
    assert_eq!(game.units.len(), 2);

    // Direct creation keeps the initial targetability even when the casket opens.
    *game.control_seed() = Seed::from_words(0, 14);
    let at = game.stage.rooms[room].origin.map(|v| v * 5 + 8);
    let direct = game.create_live_object(CASKET, at, room, 0).unwrap();
    let state = |index: usize| {
        let unit = &game.units[index];
        let object = unit.object.as_ref().unwrap();
        (unit.mode, object.selectable, object.do_update)
    };
    assert_eq!(state(0), (2, 0, true));
    assert_eq!(state(1), (0, 1, false));
    assert_eq!(state(direct), (2, 1, true));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn living_ghost_blocks_the_next_spawn_until_handoff() {
    use crate::path::COLLIDE_UNIT_RELATED;

    let (stage, tables) = stage();
    let room = stage.rooms.iter().position(|r| r.size[0] >= 2 && r.size[1] >= 2).unwrap();
    let at = stage.rooms[room].origin.map(|v| v * 5 + 3);
    let width = (stage.rooms[room].size[0] * 5) as usize;
    let start = PopulationStart {
        game_seed: Seed::initial_default(),
        region_seed: 1,
        control_draw: 1,
        guids: [0; 3],
    };
    let mut game = MoorPopulation::new(stage, &tables, start).unwrap();
    game.activate(room).unwrap();
    game.active_mut(room).unwrap().cells.fill(0);

    let ghost = game.create_monster(room, None, at, 38, 1, -1, 0x40, None).unwrap().unwrap();
    let center = 3 * width + 3;
    assert_ne!(game.active(room).unwrap().cells[center] & COLLIDE_UNIT_RELATED, 0);
    assert_eq!(game.create_monster(room, None, at, 38, 1, -1, 1, None).unwrap(), None);
    game.remove_unit_collision(ghost);
    assert_eq!(game.active(room).unwrap().cells[center], 0);
    assert!(game.create_monster(room, None, at, 38, 1, -1, 1, None).unwrap().is_some());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn foul_crow_nest_checks_the_exit_cross_before_accepting_a_spawn() {
    let (stage, tables) = stage();
    let room = stage.rooms.iter().position(|r| r.size[0] >= 2 && r.size[1] >= 2).unwrap();
    let [x, y] = stage.rooms[room].origin.map(|v| v * 5 + 3);
    let width = (stage.rooms[room].size[0] * 5) as usize;
    let start = PopulationStart {
        game_seed: Seed::initial_default(),
        region_seed: 1,
        control_draw: 1,
        guids: [0; 3],
    };
    let mut game = MoorPopulation::new(stage, &tables, start).unwrap();
    game.activate(room).unwrap();
    game.active_mut(room).unwrap().cells.fill(0);

    // Both nest variants use the same exit. Block only the eastern arm of the cross
    // three subtiles south, leaving the nest itself clear.
    let exit_arm = 6 * width + 4;
    let game_seed = game.game_seed.words();
    for (class, obstruction) in [(206, 1), (207, 0x1000), (207, 0x400)] {
        game.active_mut(room).unwrap().cells[exit_arm] = obstruction;
        for flags in [1, 0x81, 0] {
            let mut expected = game.active(room).unwrap().seed.clone();
            for _ in 0..3 {
                expected.draw();
            }
            assert_eq!(game.create_monster(room, None, [x, y], class, 1, -1, flags, None).unwrap(), None);
            assert_eq!(game.active(room).unwrap().seed, expected);
        }

        // A diagonal obstruction lies outside the cross.
        game.active_mut(room).unwrap().cells.swap(exit_arm, exit_arm + width);
        assert!(game.create_monster(room, None, [x, y], class, 1, -1, 1, None).unwrap().is_some());
        game.active_mut(room).unwrap().cells[exit_arm + width] = 0;
    }
    assert_eq!(game.game_seed.words(), game_seed);
    assert!(game.units.is_empty());
}

/// Check the first Jail rooms before movement. The entry room has a door and
/// two monster groups. An extra barrel group would change the later unit IDs.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn jail_level_one_waypoint_population_before_first_walk() {
    use super::room_population::OBJECT;
    use crate::{
        data_source::DataSource,
        preset_resources::maze::{generate_maze_level, tile_stage::maze_tile_stage},
        seed::streams::{GameRng, HostClock},
    };

    let path = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut data = DataSource::open_legacy(&path, true).unwrap();
    let rng = GameRng::create(3, &mut HostClock);
    let maze = generate_maze_level(&mut data, rng.map_seed(), 0, 0x1d).unwrap();
    let stage = maze_tile_stage(&maze, &mut data).unwrap();
    let tables = PopulationTables::read(&mut data).unwrap();

    // One player with no carried items, then two town passes. Each unit takes
    // one game draw. The town presets here take no object-control draws.
    let mut game_seed = rng.game();
    let guids = [12, 22, 0];
    for _ in 0..1 + guids.iter().sum::<i32>() {
        game_seed.draw();
    }
    let start = PopulationStart {
        game_seed,
        region_seed: rng.monster_seed(),
        control_draw: rng.object_seed(),
        guids,
    };
    let mut game = MoorPopulation::new(stage, &tables, start).unwrap();
    game.set_init_seed_low(rng.map_seed());
    let (waypoint, _) = game.find_spawn_location(0).unwrap();
    game.waypoint_activations.push(([17766, 5401], waypoint));
    game.init_new_rooms().unwrap();

    // The destination is allocated first. Its near list then supplies the
    // neighbors in allocation order, with the newest room populated first.
    let near = game.stage.rooms[waypoint].near.clone();
    for &room in &near {
        game.activate(room).unwrap();
    }
    game.set_clients(&near);
    let origins: Vec<_> = game.act.iter().map(|&room| game.stage.rooms[room].origin.map(|v| v * 5)).collect();
    assert_eq!(origins, [[17800, 5300], [17740, 5300], [17740, 5360]]);
    for active in game.act.clone() {
        game.set_some_room_flags(active).unwrap();
    }
    let monsters: Vec<_> = game.units.iter()
        .filter(|u| u.kind == MONSTER)
        .map(|u| (u.guid, u.class, u.position))
        .collect();
    assert_eq!(
        monsters,
        [
            (13, 384, [17768, 5324]),
            (14, 384, [17767, 5327]),
            (15, 384, [17771, 5322]),
            (16, 22, [17772, 5308]),
            (17, 22, [17771, 5311]),
            (18, 22, [17775, 5307]),
            (19, 22, [17769, 5310]),
            (20, 22, [17775, 5311]),
        ]
    );
    let objects: Vec<_> = game.units.iter()
        .filter(|u| u.kind == OBJECT)
        .map(|u| (u.guid, u.class, u.position))
        .collect();
    assert_eq!(
        objects,
        [
            (23, 157, [17764, 5399]),
            (24, 14, [17830, 5325]),
            (25, 29, [17839, 5331]),
            (26, 263, [17809, 5338]),
            (27, 13, [17780, 5335]),
        ]
    );
}

fn fnv1a(words: &[u32]) -> u64 {
    words
        .iter()
        .flat_map(|word| word.to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

struct Batch {
    units: usize,
    digest: u64,
    act: u64,
    rooms: u64,
    game_seed: (u32, u32),
    control: (u32, u32),
    guids: [i32; 3],
    foreign: u32,
    region: [i32; 3],
    fields: u64,
    region_seed: (u32, u32),
}

const WALK_EAST_A: [Batch; 5] = [
    Batch { units: 27, digest: 0x695badad24b23578, act: 0x4655e5cc6a5c9c1f, rooms: 0xbaf73a64e9106521, game_seed: (0x28867f59, 0x3c90ee57), control: (0x423f6da1, 0x500b19e8), guids: [61, 24, 3], foreign: 0, region: [14, 8, 20], fields: 0x17a0b730bd9d01ce, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 15, digest: 0x0ca37df400249d26, act: 0x6d39372556de48dc, rooms: 0x42453db21b562e30, game_seed: (0x933f2757, 0x375d2bf0), control: (0x430fcf72, 0x03bc3655), guids: [71, 28, 4], foreign: 0, region: [29, 13, 30], fields: 0x17a0b730bd9d01ce, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 19, digest: 0x0a82cae3ca7bf28d, act: 0x72d1876cc9033df7, rooms: 0x76d2218f6c33d07d, game_seed: (0x4d118296, 0x00966c73), control: (0xd4632bc1, 0x228a3648), guids: [87, 31, 4], foreign: 1, region: [50, 18, 46], fields: 0x17a0b730bd9d01ce, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 33, digest: 0xffda0f1278a9b617, act: 0x98f3a83f2bcc35e9, rooms: 0xa236058d3f548b8c, game_seed: (0x03e6cfc8, 0x1cd44bb5), control: (0xf0fe587c, 0x5ad30af0), guids: [113, 38, 4], foreign: 1, region: [82, 27, 72], fields: 0x04a6e7e1c265228e, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 0, digest: 0xcbf29ce484222325, act: 0x98f3a83f2bcc35e9, rooms: 0xa236058d3f548b8c, game_seed: (0x03e6cfc8, 0x1cd44bb5), control: (0xf0fe587c, 0x5ad30af0), guids: [113, 38, 4], foreign: 1, region: [82, 27, 72], fields: 0x04a6e7e1c265228e, region_seed: (0xdd9c1247, 0x6a3736f6) },
];

const WALK_EAST_B: [Batch; 5] = [
    Batch { units: 43, digest: 0x5fb929b080cf0d66, act: 0x4655e5cc6a5c9c1f, rooms: 0x8db126b0feadf840, game_seed: (0x38bc4e24, 0x01e36c52), control: (0xb8bbbed0, 0x5694c12b), guids: [37, 6, 0], foreign: 0, region: [14, 10, 37], fields: 0x9e63beb9c5e189af, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 23, digest: 0x25257e45bf7cf3a0, act: 0x6d39372556de48dc, rooms: 0x556afa445a9e135c, game_seed: (0xd97ef161, 0x62373d45), control: (0x2bad68b0, 0x397009fd), guids: [55, 10, 1], foreign: 0, region: [29, 17, 55], fields: 0x9e63beb9c5e189af, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 16, digest: 0xd8d7a4fd8a44c7e3, act: 0x72d1876cc9033df7, rooms: 0x73616cb69581582c, game_seed: (0x89c546b7, 0x4530fa5b), control: (0x4a91bbe1, 0x5a1465dc), guids: [68, 13, 1], foreign: 0, region: [50, 22, 68], fields: 0x9e63beb9c5e189af, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 42, digest: 0xb8936254d00c6192, act: 0x98f3a83f2bcc35e9, rooms: 0x5a99ab7f18e77c2a, game_seed: (0xb1fc7996, 0x1bf4b63e), control: (0xd6d70d13, 0x64c77a04), guids: [103, 20, 1], foreign: 0, region: [82, 32, 103], fields: 0x4aea22449da90afb, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 0, digest: 0xcbf29ce484222325, act: 0x98f3a83f2bcc35e9, rooms: 0x5a99ab7f18e77c2a, game_seed: (0xb1fc7996, 0x1bf4b63e), control: (0xd6d70d13, 0x64c77a04), guids: [103, 20, 1], foreign: 0, region: [82, 32, 103], fields: 0x4aea22449da90afb, region_seed: (0x7a8dd408, 0x6231dd0e) },
];

/// Unit counts over the whole walk by (type, class).
const KINDS_A: &[((i32, i32), usize)] = &[((1, 5), 23), ((1, 19), 29), ((1, 63), 19), ((1, 266), 1), ((2, 2), 1), ((2, 37), 7), ((2, 54), 2), ((2, 56), 1), ((2, 81), 1), ((2, 83), 2), ((2, 84), 1), ((2, 103), 2), ((2, 140), 1), ((2, 174), 2), ((2, 175), 1), ((5, 2), 1)];
const KINDS_B: &[((i32, i32), usize)] = &[((1, 5), 17), ((1, 19), 57), ((1, 63), 28), ((1, 266), 1), ((2, 2), 1), ((2, 37), 7), ((2, 54), 2), ((2, 56), 1), ((2, 81), 1), ((2, 83), 2), ((2, 84), 1), ((2, 103), 1), ((2, 140), 1), ((2, 144), 1), ((2, 155), 1), ((2, 174), 1), ((5, 2), 1)];

/// Include room 47 in the fourth batch to exercise per-region spawning.
const WALK_EAST_A47: [Batch; 5] = [
    Batch { units: 27, digest: 0x695badad24b23578, act: 0x4655e5cc6a5c9c1f, rooms: 0xbaf73a64e9106521, game_seed: (0x28867f59, 0x3c90ee57), control: (0x423f6da1, 0x500b19e8), guids: [61, 24, 3], foreign: 0, region: [14, 8, 20], fields: 0x17a0b730bd9d01ce, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 15, digest: 0x0ca37df400249d26, act: 0x6d39372556de48dc, rooms: 0x42453db21b562e30, game_seed: (0x933f2757, 0x375d2bf0), control: (0x430fcf72, 0x03bc3655), guids: [71, 28, 4], foreign: 0, region: [29, 13, 30], fields: 0x17a0b730bd9d01ce, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 19, digest: 0x0a82cae3ca7bf28d, act: 0x72d1876cc9033df7, rooms: 0x76d2218f6c33d07d, game_seed: (0x4d118296, 0x00966c73), control: (0xd4632bc1, 0x228a3648), guids: [87, 31, 4], foreign: 1, region: [50, 18, 46], fields: 0x17a0b730bd9d01ce, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 33, digest: 0xc978f7015307695b, act: 0x49d4034290c3fcc6, rooms: 0x46c8b560403da124, game_seed: (0xd27d9d84, 0x0ad41232), control: (0x5ec56358, 0x1f987b5e), guids: [111, 40, 4], foreign: 1, region: [83, 27, 70], fields: 0x04a6e7e1c265228e, region_seed: (0xdd9c1247, 0x6a3736f6) },
    Batch { units: 0, digest: 0xcbf29ce484222325, act: 0x49d4034290c3fcc6, rooms: 0x46c8b560403da124, game_seed: (0xd27d9d84, 0x0ad41232), control: (0x5ec56358, 0x1f987b5e), guids: [111, 40, 4], foreign: 1, region: [83, 27, 70], fields: 0x04a6e7e1c265228e, region_seed: (0xdd9c1247, 0x6a3736f6) },
];
const KINDS_A47: &[((i32, i32), usize)] = &[((1, 5), 20), ((1, 19), 26), ((1, 63), 23), ((1, 266), 1), ((2, 2), 1), ((2, 37), 7), ((2, 54), 2), ((2, 56), 1), ((2, 81), 1), ((2, 83), 2), ((2, 84), 1), ((2, 103), 2), ((2, 140), 2), ((2, 174), 2), ((2, 175), 1), ((2, 241), 1), ((5, 2), 1)];
const WALK_EAST_B47: [Batch; 5] = [
    Batch { units: 43, digest: 0x5fb929b080cf0d66, act: 0x4655e5cc6a5c9c1f, rooms: 0x8db126b0feadf840, game_seed: (0x38bc4e24, 0x01e36c52), control: (0xb8bbbed0, 0x5694c12b), guids: [37, 6, 0], foreign: 0, region: [14, 10, 37], fields: 0x9e63beb9c5e189af, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 23, digest: 0x25257e45bf7cf3a0, act: 0x6d39372556de48dc, rooms: 0x556afa445a9e135c, game_seed: (0xd97ef161, 0x62373d45), control: (0x2bad68b0, 0x397009fd), guids: [55, 10, 1], foreign: 0, region: [29, 17, 55], fields: 0x9e63beb9c5e189af, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 16, digest: 0xd8d7a4fd8a44c7e3, act: 0x72d1876cc9033df7, rooms: 0x73616cb69581582c, game_seed: (0x89c546b7, 0x4530fa5b), control: (0x4a91bbe1, 0x5a1465dc), guids: [68, 13, 1], foreign: 0, region: [50, 22, 68], fields: 0x9e63beb9c5e189af, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 44, digest: 0x1f2105f59126262b, act: 0x49d4034290c3fcc6, rooms: 0x58a1f37e62dd87d0, game_seed: (0x9bbfb273, 0x4c4efc3b), control: (0x8863de37, 0x4e0cd027), guids: [103, 22, 1], foreign: 0, region: [83, 33, 103], fields: 0x4aea22449da90afb, region_seed: (0x7a8dd408, 0x6231dd0e) },
    Batch { units: 0, digest: 0xcbf29ce484222325, act: 0x49d4034290c3fcc6, rooms: 0x58a1f37e62dd87d0, game_seed: (0x9bbfb273, 0x4c4efc3b), control: (0x8863de37, 0x4e0cd027), guids: [103, 22, 1], foreign: 0, region: [83, 33, 103], fields: 0x4aea22449da90afb, region_seed: (0x7a8dd408, 0x6231dd0e) },
];
const KINDS_B47: &[((i32, i32), usize)] = &[((1, 5), 20), ((1, 19), 52), ((1, 63), 30), ((1, 266), 1), ((2, 2), 1), ((2, 37), 7), ((2, 54), 2), ((2, 56), 1), ((2, 81), 1), ((2, 83), 2), ((2, 84), 1), ((2, 103), 1), ((2, 140), 3), ((2, 155), 1), ((2, 174), 1), ((2, 241), 1), ((5, 2), 1)];

/// Room 47 after border linking. Entries store index, node flag and world tile rectangle. The 9x9
/// grid stores list slots.
const ROOM_47_ENTRIES: [(i32, bool, [i32; 4]); 6] = [
    (1, false, [995, 925, 997, 928]),
    (1, false, [997, 923, 1000, 928]),
    (3, false, [995, 923, 997, 925]),
    (1, false, [992, 923, 995, 928]),
    (1, false, [992, 920, 1000, 923]),
    (0, false, [0, 0, 0, 0]),
];
const ROOM_47_CELLS: [usize; 81] = [
    4, 4, 4, 4, 4, 4, 4, 4, 4,
    4, 4, 4, 4, 4, 4, 4, 4, 4,
    4, 4, 4, 4, 4, 4, 4, 4, 4,
    3, 3, 3, 2, 2, 1, 1, 1, 1,
    3, 3, 3, 2, 2, 1, 1, 1, 1,
    3, 3, 3, 0, 0, 1, 1, 1, 1,
    3, 3, 3, 0, 0, 1, 1, 1, 1,
    3, 3, 3, 0, 0, 1, 1, 1, 1,
    3, 3, 3, 0, 0, 1, 1, 1, 1,
];

pub fn stage() -> (MoorTileStage, PopulationTables) {
    let mut data = installed();
    let mut b = after_border_border(&mut data);
    b.link_outdoor_room_exits().unwrap();
    b.spawn_level_presets(&mut data).unwrap();
    let rooms = b.plan_rooms(&mut data).unwrap();
    let stage = b.room_tile_stage(&rooms, &mut data).unwrap();
    (stage, PopulationTables::read(&mut data).unwrap())
}

/// Room columns by origin x: (rooms, client room) per batch.
pub fn schedule(stage: &MoorTileStage) -> Vec<(Vec<usize>, usize)> {
    schedule_with(stage, false)
}

/// [`schedule`], with room 47 in the fourth batch when `logical`.
fn schedule_with(stage: &MoorTileStage, logical: bool) -> Vec<(Vec<usize>, usize)> {
    let mut xs: Vec<i32> = stage.rooms.iter().map(|room| room.origin[0]).collect();
    xs.sort_unstable();
    xs.dedup();
    let column = |range: std::ops::Range<usize>| -> Vec<usize> {
        xs[range]
            .iter()
            .flat_map(|&x| {
                stage
                    .rooms
                    .iter()
                    .enumerate()
                    .filter(move |(i, room)| room.origin[0] == x && (logical || *i != 47))
                    .map(|(i, _)| i)
            })
            .collect()
    };
    vec![
        (column(0..2), 69),
        (column(2..4), 69),
        (column(4..7), 33),
        (column(7..xs.len()), 40),
        (Vec::new(), 40),
    ]
}

fn run(name: &str, start: PopulationStart, expected: &[Batch; 5], kinds: &[((i32, i32), usize)], logical: bool) {
    let (stage, tables) = stage();
    let batches = schedule_with(&stage, logical);
    let mut game = MoorPopulation::new(stage, &tables, start).unwrap();
    for (k, ((rooms, client), want)) in batches.iter().zip(expected).enumerate() {
        let first = game.units.len();
        for &room in rooms {
            game.activate(room).unwrap();
        }
        game.set_clients(&[*client]);
        game.init_new_rooms().unwrap();
        let words: Vec<u32> = game.units[first..].iter().flat_map(|unit| unit.words()).collect();
        let act: Vec<u32> = game.act.iter().map(|&room| room as u32).collect();
        let mut rooms_words = Vec::new();
        for &room in &game.act {
            let active = game.stage.rooms[room].active.as_ref().unwrap();
            let cells: Vec<u32> = active.cells.iter().map(|&cell| u32::from(cell)).collect();
            let collision = fnv1a(&cells);
            let (lo, hi) = active.seed.words();
            rooms_words.extend([room as u32, lo, hi, (collision >> 32) as u32, collision as u32]);
        }
        let fields: Vec<u32> = game
            .wild[0].region
            .fields
            .iter()
            .flat_map(|field| {
                [field.class as u32, field.packs as u32]
                    .into_iter()
                    .chain(field.components.iter().flatten().map(|&v| v as u32))
            })
            .collect();
        let at = format!("{name} batch {k}");
        assert_eq!(game.units.len() - first, want.units, "{at} units");
        assert_eq!(fnv1a(&words), want.digest, "{at} unit digest");
        assert_eq!(fnv1a(&act), want.act, "{at} act list");
        assert_eq!(fnv1a(&rooms_words), want.rooms, "{at} room seeds and collision");
        assert_eq!(game.game_seed.words(), want.game_seed, "{at} game seed");
        assert_eq!(game.control.words(), want.control, "{at} object control seed");
        assert_eq!(game.guids, want.guids, "{at} GUIDs");
        assert_eq!(game.foreign_probes, want.foreign, "{at} foreign probes");
        let region = &game.wild[0].region;
        assert_eq!(
            [region.rooms_count, region.rooms_with_monsters, region.spawn_count],
            want.region,
            "{at} region counters"
        );
        assert_eq!(fnv1a(&fields), want.fields, "{at} region fields");
        assert_eq!(region.seed.words(), want.region_seed, "{at} region seed");
    }
    let mut observed: Vec<((i32, i32), usize)> = Vec::new();
    for unit in &game.units {
        match observed.iter_mut().find(|(key, _)| *key == (unit.kind, unit.class)) {
            Some((_, count)) => *count += 1,
            None => observed.push(((unit.kind, unit.class), 1)),
        }
    }
    observed.sort_unstable();
    assert_eq!(observed, kinds, "{name} unit kinds");
    // Flavie is the one preset monster.
    let presets: Vec<_> = game
        .units
        .iter()
        .filter(|unit| {
            unit.kind == MONSTER
                && unit.monster.as_ref().is_some_and(|m| m.source == SpawnSource::Preset)
        })
        .map(|unit| (unit.class, unit.room))
        .collect();
    assert_eq!(presets, vec![(0x10a, 23)], "{name} preset monsters");
    if logical {
        let coords = game.stage.coord_list(47).expect("room 47 coordinate list");
        let entries: Vec<_> = coords.entries().iter().map(|e| (e.index, e.node, e.rect)).collect();
        assert_eq!(entries, ROOM_47_ENTRIES, "{name} room 47 entries");
        let (cells, stride) = coords.cells().expect("a Logicals list");
        assert_eq!((cells, stride), (&ROOM_47_CELLS[..], 9), "{name} room 47 cells");
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blood_moor_population_follows_init_new_rooms() {
    run(
        "walk-east-a",
        PopulationStart {
            game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
            region_seed: 0x13579bdf,
            control_draw: 0x0badf00d,
            guids: [41, 17, 3],
        },
        &WALK_EAST_A,
        KINDS_A,
        false,
    );
    run(
        "walk-east-b",
        PopulationStart {
            game_seed: Seed::from_words(0x7f4a7c15, 0x1b873593),
            region_seed: 0x2468ace0,
            control_draw: 0x31415926,
            guids: [0, 0, 0],
        },
        &WALK_EAST_B,
        KINDS_B,
        false,
    );
}

/// Room 47 joins the fourth batch. Check its coordinate regions, density slots per region and spawn
/// position lookups.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blood_moor_population_spawns_the_logicals_room_per_region() {
    run(
        "walk-east-a47",
        PopulationStart {
            game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
            region_seed: 0x13579bdf,
            control_draw: 0x0badf00d,
            guids: [41, 17, 3],
        },
        &WALK_EAST_A47,
        KINDS_A47,
        true,
    );
    run(
        "walk-east-b47",
        PopulationStart {
            game_seed: Seed::from_words(0x7f4a7c15, 0x1b873593),
            region_seed: 0x2468ace0,
            control_draw: 0x31415926,
            guids: [0, 0, 0],
        },
        &WALK_EAST_B47,
        KINDS_B47,
        true,
    );
}
