//! Act II and III side-dungeon routes on the committed map. Check the TCP walk from each waypoint
//! to the entrance and the stair round trip.

use std::collections::{HashMap, VecDeque};

use super::{
    generated::{World, WorldSource, COMMITTED_MAP_SEED},
    portal::PLAYER_SIZE,
    tests::{installed, start, GAME},
    warp_tile::{
        check_warp_distance, resolve_warp_destination, take_stairs, WarpInteract, WorldWarp,
    },
};
use std::io;

use crate::data_source::DataSource;

use crate::{
    path::CollisionMap, preset_resources::act1_town::moor_border::room_tiles::MoorTileStage,
};

type Generate = fn(&mut DataSource, u32) -> io::Result<(WorldSource, MoorTileStage)>;

include!("../../../../tests/support/live_world_side_route.rs");

/// Populate rooms in index order so the route planner can find their warps.
fn populate_level(world: &mut World<'_>, map: &mut CollisionMap, level: i32) -> io::Result<()> {
    world.stamp_all_near = true;
    let mut prev = None;
    for room in 0..world.rooms.len() {
        if world.rooms[room].level != level {
            continue;
        }
        world.swap_active(map, prev, Some(room))?;
        world.init_new_rooms(map)?;
        prev = Some(room);
    }
    Ok(())
}

fn warp_to(world: &World<'_>, src_level: i32, dst_level: i32) -> Option<WorldWarp> {
    world.warps.iter().copied().find(|w| {
        world.rooms[w.room].level == src_level
            && resolve_warp_destination(world, w.room, w.class)
                .is_some_and(|(r, _)| world.rooms[r].level == dst_level)
    })
}

/// Sample every eighth cell and the final cell of the shortest four-direction walk. Stop at the
/// first cell within immediate stair range.
fn route(map: &CollisionMap, from: [i32; 2], target: [i32; 2]) -> Option<Vec<[i32; 2]>> {
    // Check mask 0x1c09 under the player's cross-shaped footprint.
    let open = |x: i32, y: i32| {
        let r = map.room_at(x, y);
        r.is_some() && !map.block_player_type(r, x, y, 1, 0x1c09)
    };
    let mut parent: HashMap<[i32; 2], [i32; 2]> = HashMap::from([(from, from)]);
    let mut queue = VecDeque::from([from]);
    let mut goal = None;
    let mut best = i32::MAX;
    while let Some(at) = queue.pop_front() {
        best = best.min((at[0] - target[0]).abs().max((at[1] - target[1]).abs()));
        if matches!(check_warp_distance(at, target), WarpInteract::TakeStairs) {
            goal = Some(at);
            break;
        }
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let next = [at[0] + dx, at[1] + dy];
            if !parent.contains_key(&next) && open(next[0], next[1]) {
                parent.insert(next, at);
                queue.push_back(next);
            }
        }
    }
    let Some(mut cur) = goal else {
        println!(
            "  BFS from {from:?} reached {} cells, closest {best} from {target:?}; start open {}",
            parent.len(),
            open(from[0], from[1])
        );
        return None;
    };
    let mut path = vec![cur];
    while cur != from {
        cur = parent[&cur];
        path.push(cur);
    }
    path.reverse();
    Some(
        path.iter()
            .enumerate()
            .filter(|&(i, _)| i > 0 && (i % 8 == 0 || i + 1 == path.len()))
            .map(|(_, &p)| p)
            .collect(),
    )
}

/// Survey: the route length from each waypoint level's spawn to each side-dungeon entrance it
/// holds (printed with `--nocapture`), then the committed TCP routes: the waypoint route to the
/// entrance, the stair into the side dungeon, the landing beside its return warp, and the stair
/// back out.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act2_and_act3_side_dungeon_routes_are_open() {
    let mut data = installed();
    let acts: [(&str, Generate, &[(i32, &[i32])]); 2] = [
        (
            "Act II",
            WorldSource::generate_act2 as Generate,
            &[
                (0x2a, &[0x38]),
                (0x39, &[0x3c]),
                (0x2b, &[0x3e]),
                (0x2c, &[0x41]),
                (0x2e, &[0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48]),
            ],
        ),
        (
            "Act III",
            WorldSource::generate_act3,
            &[
                (0x4c, &[0x54, 0x55]),
                (0x4d, &[0x56]),
                (0x4e, &[0x58]),
                (0x50, &[0x5c, 0x5e, 0x5f]),
                (0x51, &[0x5d, 0x60, 0x61]),
            ],
        ),
    ];
    for (name, generate, survey) in acts {
        let (source, stage) = generate(&mut data, COMMITTED_MAP_SEED).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        for &(wp_level, entrances) in survey {
            let spawn = match populate_level(&mut world, &mut map, wp_level)
                .and_then(|()| world.init_level(&mut map, wp_level, 0, PLAYER_SIZE))
            {
                Ok(Some((_, spawn))) => spawn,
                Ok(None) => {
                    println!("{name} {wp_level:#x}: no spawn");
                    continue;
                }
                Err(error) => {
                    println!("{name} {wp_level:#x}: {error}");
                    continue;
                }
            };
            for &side in entrances {
                let Some(warp) = warp_to(&world, wp_level, side) else {
                    println!("{name} {wp_level:#x} -> {side:#x}: no entrance warp");
                    continue;
                };
                let legs = route(&map, spawn, warp.position);
                println!(
                    "{name} {wp_level:#x} spawn {spawn:?} -> {side:#x} warp {:?} class {}: {:?} legs",
                    warp.position,
                    warp.class,
                    legs.as_ref().map(Vec::len)
                );
            }
        }
    }

    let mut fails = Vec::new();
    for (generate, side) in [
        (WorldSource::generate_act2 as Generate, &ACT2_SIDE),
        (WorldSource::generate_act3, &ACT3_SIDE),
    ] {
        let (source, stage) = generate(&mut data, COMMITTED_MAP_SEED).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        populate_level(&mut world, &mut map, side.waypoint_level).unwrap();
        let (_, spawn) = world
            .init_level(&mut map, side.waypoint_level, 0, PLAYER_SIZE)
            .unwrap()
            .unwrap();
        let entrance =
            warp_to(&world, side.waypoint_level, side.side_level).expect("entrance warp");
        let planned = route(&map, spawn, entrance.position).expect("open route to the entrance");
        println!(
            "{:#x} -> {:#x}: spawn {spawn:?} warp {:?} class {} route {planned:?}",
            side.waypoint_level, side.side_level, entrance.position, entrance.class
        );

        let landing = take_stairs(&mut world, &mut map, entrance.guid, PLAYER_SIZE)
            .unwrap()
            .expect("entered the side dungeon");
        let back = world
            .warps
            .iter()
            .copied()
            .find(|w| {
                world.rooms[w.room].level == side.side_level
                    && w.class == landing.dest_warp_class
                    && resolve_warp_destination(&world, w.room, w.class)
                        .is_some_and(|(r, _)| world.rooms[r].level == side.waypoint_level)
            })
            .expect("the side dungeon's return warp");
        println!(
            "{:#x} landing {:?} walk {:?} return warp {:?} class {}",
            side.side_level, landing.point, landing.exit_walk, back.position, back.class
        );
        // Every mismatch of both acts collected before the assertion, so one run reports a changed layout.
        let label = format!("{:#x} -> {:#x}", side.waypoint_level, side.side_level);
        let mut check = |ok: bool, what: &str| {
            if !ok {
                fails.push(format!("{label}: {what}"));
            }
        };
        check(spawn == side.spawn, "waypoint spawn");
        check(
            (entrance.position, entrance.class) == (side.entrance, side.entrance_class),
            "entrance",
        );
        check(planned == side.route, "route");
        check(
            (landing.source_level, landing.dest_level) == (side.waypoint_level, side.side_level),
            "stair levels",
        );
        check(
            world.rooms[landing.room].level == side.side_level,
            "landing level",
        );
        check(
            (back.position, back.class) == (side.exit, side.exit_class),
            "return warp",
        );
        let left = take_stairs(&mut world, &mut map, back.guid, PLAYER_SIZE)
            .unwrap()
            .expect("left the side dungeon");
        check(left.dest_level == side.waypoint_level, "return level");
        check(
            world.rooms[left.room].contains_subtile(left.point),
            "return landing room",
        );
    }
    assert!(fails.is_empty(), "{fails:#?}");
}

/// The levels whose monsters the live-world TCP tours expect (Blood Moor, Jail Level 1, the Cow
/// Level, Crystalline Passage, Glacial Trail) hold monsters on the committed map for the game
/// streams of forced seeds 1 and 3, every room populated in index order from a fresh stream.
/// Which rooms near an arrival hold them follows the stream position at their population.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_toured_levels_hold_monsters_for_the_live_game_streams() {
    use crate::seed::streams::{CreationClock, GameRng};

    use crate::preset_resources::act1_town::moor_border::room_population::PopulationStart;

    /// A forced seed never reads the clock.
    struct Unread;
    impl CreationClock for Unread {
        fn performance_counter_low(&mut self) -> u32 {
            unreachable!()
        }
        fn time32(&mut self) -> u32 {
            unreachable!()
        }
        fn tick_count(&mut self) -> u32 {
            unreachable!()
        }
    }
    let mut data = installed();
    let cases: [(Generate, &[i32]); 2] = [(WorldSource::generate, &[2, 0x1d, 0x27]), (WorldSource::generate_act5, &[0x71, 0x73])];
    let mut empty = Vec::new();
    for (generate, levels) in cases {
        for game_seed in [1_u32, COMMITTED_MAP_SEED] {
            for &level in levels {
                let (source, stage) = generate(&mut data, COMMITTED_MAP_SEED).unwrap();
                let rng = GameRng::create(game_seed, &mut Unread);
                let start = PopulationStart { game_seed: rng.game(), region_seed: rng.monster_seed(), control_draw: rng.object_seed(), guids: [0; 3] };
                let mut world = World::new(&source, stage, start, GAME).unwrap();
                let mut map = world.map.take().unwrap();
                world.stamp_all_near = true;
                let mut prev = None;
                let (mut rooms, mut populated, mut monsters) = (0, 0, 0);
                for room in 0..world.rooms.len() {
                    if world.rooms[room].level != level {
                        continue;
                    }
                    rooms += 1;
                    world.swap_active(&mut map, prev, Some(room)).unwrap();
                    let spawned = world.init_new_rooms(&mut map).unwrap().len();
                    populated += usize::from(spawned > 0);
                    monsters += spawned;
                    prev = Some(room);
                }
                println!("game seed {game_seed}, level {level:#x}: {monsters} monsters in {populated} of {rooms} rooms");
                if monsters == 0 {
                    empty.push((game_seed, level));
                }
            }
        }
    }
    assert!(empty.is_empty(), "levels without monsters (game seed, level): {empty:x?}");
}
