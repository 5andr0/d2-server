//! The act room set for map seeds other than the committed fixture (`WorldSource::generate`).

use std::collections::BTreeMap;

use super::{
    generated::{MOOR_LEVEL, World, WorldSource},
    portal::PLAYER_SIZE,
    tests::{GAME, installed, start},
};

/// Allocate each room in turn and populate it before the next allocation.
fn walk_every_room(map_seed: u32) -> std::io::Result<usize> {
    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, map_seed)?;
    let mut world = World::new(&source, stage, start(), GAME)?;
    let mut map = world.map.take().unwrap();
    let mut previous = None;
    let mut spawned = 0;
    for room in 0..world.rooms.len() {
        world.swap_active(&mut map, previous, Some(room))?;
        spawned += world.init_new_rooms(&mut map)?.len();
        previous = Some(room);
    }
    Ok(spawned)
}

/// Tally refusals from [`walk_every_room`] over the requested seed range.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn probe_seeded_worlds() {
    let Ok(range) = std::env::var("RR_WORLD9_WORLD") else { return };
    let (first, last) = range.split_once("..").unwrap();
    let mut tally = BTreeMap::<String, Vec<u32>>::new();
    for seed in first.parse::<u32>().unwrap()..last.parse::<u32>().unwrap() {
        let key = match walk_every_room(seed) {
            Ok(_) => "ok".to_owned(),
            Err(e) => e.to_string(),
        };
        tally.entry(key).or_default().push(seed);
    }
    for (k, v) in &tally {
        eprintln!("{k}: {} {:?}", v.len(), &v[..v.len().min(16)]);
    }
}

/// Where the cold start room applies (no Blood Moor room can reach the marker's neighborhood),
/// the scratch act of both levels selects the same start.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_scratch_act_start_equals_the_cold_start_where_both_apply() {
    let mut data = installed();
    let mut compared = 0;
    for seed in [3, 5, 6, 7, 12, 15] {
        let (source, _) = WorldSource::generate(&mut data, seed).unwrap();
        let (_, scratch) = WorldSource::generate(&mut data, seed).unwrap();
        assert_eq!(source.act_start(scratch).unwrap(), source.start, "seed {seed}");
        compared += 1;
    }
    assert_eq!(compared, 6);
}

/// Map seeds of all four town directions, including seeds whose rooms roll a wandering monster
/// (4 and 10) and a Well (2, 4, 8), allocate and populate every room, the Logicals rooms included.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn every_room_of_the_first_twelve_map_seeds_populates() {
    for seed in 0..12 {
        walk_every_room(seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
    }
}

/// On map seed 3, town entry allocates nine rooms. Each room stitches tiles against earlier rooms
/// before drawing its seed. A missing west edge consumes an extra tile draw. Check the seeds newest
/// first with high word 666.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_encampment_start_rooms_draw_their_seeds_at_allocation() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, 3).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    // Place the player in town before the client enters the room.
    let town = world.town_level;
    let (owner, _) = world.init_level(&mut map, town, 0, PLAYER_SIZE).unwrap().unwrap();
    assert_eq!(owner, source.town.marker.room_index);
    world.swap_active(&mut map, None, Some(owner)).unwrap();
    let seeds: Vec<([i32; 2], (u32, u32))> = world
        .population
        .act
        .iter()
        .map(|&room| (world.rooms[room].origin, world.population.active(room).unwrap().seed.words()))
        .collect();
    let expected: Vec<([i32; 2], (u32, u32))> = [
        ([896, 928], 0x7e2f_d7fa),
        ([888, 928], 0x4c44_aa3f),
        ([896, 920], 0xcdad_37d7),
        ([880, 928], 0x4771_f91b),
        ([896, 912], 0xcc78_281e),
        ([888, 912], 0xd80a_135b),
        ([880, 920], 0x759e_85bb),
        ([880, 912], 0x5a51_a9d9),
        ([888, 920], 0x0bb1_cddc),
    ]
    .into_iter()
    .map(|(origin, low)| (origin, (low, 666)))
    .collect();
    assert_eq!(seeds, expected);
}

/// Retirement drops the tiles. Rebuilding from the same initial seed with neighbors in place must
/// reproduce the same room seed on all four allocations of Blood Moor room (984, 928) on map seed
/// 3.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_reallocated_room_builds_its_tiles_again_and_rolls_the_same_seed() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, 3).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let room = world.rooms.iter().position(|r| r.level == MOOR_LEVEL && r.origin == [984, 928]).expect("Blood Moor room 984,928");
    let moor = room - world.town_count;
    let mut seen = Vec::new();
    for visit in 0..4u32 {
        if visit > 0 {
            world.remove_room_from_act(&mut map, room, 1000 + visit);
            assert!(world.population.active(room).is_none());
            assert!(world.population.stage.linked_positions(moor).is_empty(), "a freed room keeps no tiles");
        }
        world.swap_active(&mut map, None, Some(room)).unwrap();
        let seed = world.population.active(room).expect("allocated").seed.words();
        let tiles = (world.population.stage.linked_positions(moor), world.population.stage.collision_tiles(moor));
        seen.push((seed, tiles));
        world.swap_active(&mut map, Some(room), None).unwrap();
    }
    for (visit, (seed, tiles)) in seen.iter().enumerate() {
        assert_eq!(*seed, (0x9121_6932, 666), "allocation {visit}");
        assert!(*tiles == seen[0].1, "allocation {visit} builds other tiles");
    }
}
