//! The red portal the Cairn Stones' missile opens (at the missile's cell as it is, linked to
//! Tristram), and the routes of the TCP/IP Tristram rescue test (`tests/support/tristram_route.rs`)
//! planned on the committed Act I layout: a layout change shows up here, with the new file,
//! instead of as a stuck walker over TCP.

use std::collections::{HashMap, VecDeque};

use crate::path::{CollisionMap, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK};

use super::{
    generated::{COMMITTED_MAP_SEED, World, WorldSource},
    object_ops::operate,
    portal::RED_PORTAL,
    tests::{GAME, installed, start},
};

const STONY_FIELD: i32 = 0x04;
const TRISTRAM: i32 = 0x26;
/// The five Cairn Stones and the one the missile starts beside.
const CAIRN_STONES: std::ops::RangeInclusive<i32> = 0x11..=0x15;
const LAST_STONE: i32 = 0x15;
const GIBBET: i32 = 0x1A;
/// Cells between two points of a route.
const ROUTE_STEP: usize = 8;

type Tree = HashMap<[i32; 2], ([i32; 2], u32)>;

/// A cell of `level` the player's footprint stands on.
fn open(world: &World<'_>, map: &CollisionMap, level: i32, [x, y]: [i32; 2]) -> bool {
    let room = map.room_at(x, y);
    room.is_some_and(|room| world.rooms[room].level == level) && !map.block_player_type(room, x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
}

/// The open cells reachable from `from`, breadth first: each cell's parent and depth.
fn paths_from(world: &World<'_>, map: &CollisionMap, level: i32, from: [i32; 2]) -> Tree {
    let mut tree: Tree = HashMap::from([(from, (from, 0))]);
    let mut queue = VecDeque::from([from]);
    while let Some(at) = queue.pop_front() {
        let depth = tree[&at].1;
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let next = [at[0] + dx, at[1] + dy];
            if !tree.contains_key(&next) && open(world, map, level, next) {
                tree.insert(next, (at, depth + 1));
                queue.push_back(next);
            }
        }
    }
    tree
}

fn gap(a: [i32; 2], b: [i32; 2]) -> i32 {
    (a[0] - b[0]).pow(2) + (a[1] - b[1]).pow(2)
}

/// The open cell nearest `at`.
fn open_near(world: &World<'_>, map: &CollisionMap, level: i32, at: [i32; 2]) -> [i32; 2] {
    (-8..=8)
        .flat_map(|dy| (-8..=8).map(move |dx| [at[0] + dx, at[1] + dy]))
        .filter(|&cell| open(world, map, level, cell))
        .min_by_key(|&cell| (gap(cell, at), cell))
        .unwrap_or_else(|| panic!("no open cell near {at:?} in level {level}"))
}

/// From the open cell nearest `from` to the reachable cell nearest `to`, a point every
/// `ROUTE_STEP` cells and the last cell.
fn route(world: &World<'_>, map: &CollisionMap, level: i32, from: [i32; 2], to: [i32; 2]) -> Vec<[i32; 2]> {
    let first = open_near(world, map, level, from);
    let tree = paths_from(world, map, level, first);
    let goal = *tree.keys().min_by_key(|&&cell| (gap(cell, to), cell)).unwrap();
    let mut cells = vec![goal];
    while let Some(&(parent, depth)) = tree.get(cells.last().unwrap()) {
        if depth == 0 {
            break;
        }
        cells.push(parent);
    }
    cells.reverse();
    let mut points: Vec<[i32; 2]> = cells.iter().copied().step_by(ROUTE_STEP).collect();
    if points.last() != cells.last() {
        points.push(goal);
    }
    points
}

fn point(at: [i32; 2]) -> String {
    format!("[{}, {}]", at[0], at[1])
}

fn rows(points: &[[i32; 2]]) -> String {
    points.chunks(6).map(|row| format!("    {},\n", row.iter().map(|&at| point(at)).collect::<Vec<_>>().join(", "))).collect()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn tristram_monster_placement_checks_the_preset_entry_on_every_attempt() {
    use crate::seed::Seed;

    let mut data = installed();
    let levels = data.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let offset = 4 + TRISTRAM as usize * 0x220 + 0xc;
    let warp_dist = i32::from_le_bytes(levels[offset..offset + 4].try_into().unwrap());
    let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let (points, level_seed) = &source.level_spawn_points[&TRISTRAM];
    let matching: Vec<_> = points.iter().filter(|point| point[2] == 11).collect();
    let &[tx, ty, _] = matching.first().copied().unwrap_or(&points[0]);
    let entry = [tx * 5, ty * 5];
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let room = world.rooms.iter().position(|r| r.level == TRISTRAM && r.contains_subtile([entry[0], entry[1] - 1])).unwrap();
    world.init_room_ex(&mut map, room).unwrap();
    map.rooms[room].cells.fill(0);

    // All twenty candidates in the room north of the entry are too close. Each
    // rejection precedes the collision probe, so only the two coordinate draws run.
    let mut expected_room = Seed::from_initial(COMMITTED_MAP_SEED);
    world.population.active_mut(room).unwrap().seed = expected_room.clone();
    let mut expected_level = level_seed.clone();
    let game = world.population.game_seed.words();
    let r = world.rooms[room];
    for _ in 0..20 {
        let at = [0, 1].map(|i| r.origin[i] * 5 + 1 + expected_room.draw_below(r.size[i] * 5 - 1) as i32);
        assert!(gap(at, entry) < warp_dist);
        expected_level.draw_below(matching.len() as i32);
    }
    assert!(world.spawn_group_for_test(&mut map, room, 170).unwrap().is_empty());
    assert_eq!(world.population.active(room).unwrap().seed, expected_room);
    assert_eq!(world.population.game_seed.words(), game);
    assert_eq!(world.population.level_spawn_seed(TRISTRAM), &expected_level);

    // Travel resumes the same level stream and finds the room the probes initialized.
    let marker_room = world.rooms.iter().position(|r| r.level == TRISTRAM && r.contains_subtile(entry)).unwrap();
    assert!(world.activation.is_allocated(marker_room));
    assert_eq!(world.act_spawn_room(&mut map, TRISTRAM, 11).unwrap(), marker_room);
    expected_level.draw_below(matching.len() as i32);
    assert_eq!(world.population.level_spawn_seed(TRISTRAM), &expected_level);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_cairn_stones_portal_links_tristram_and_the_routes_reach_the_stones_and_the_gibbet() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.stamp_all_near = true;
    let mut map = world.map.take().unwrap();
    let rooms: Vec<usize> = (0..world.rooms.len()).filter(|&room| matches!(world.rooms[room].level, STONY_FIELD | TRISTRAM)).collect();
    let mut previous = None;
    for &room in &rooms {
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        previous = Some(room);
    }
    let in_level = |level: i32, class: &dyn Fn(&super::portal::WorldObject) -> bool| -> Vec<(i32, [i32; 2])> {
        world.objects.iter().filter(|o| world.rooms[o.room].level == level && class(o)).map(|o| (o.class, o.position)).collect()
    };
    let mut stones = in_level(STONY_FIELD, &|o| CAIRN_STONES.contains(&o.class));
    stones.sort();
    assert_eq!(stones.iter().map(|&(class, _)| class).collect::<Vec<_>>(), CAIRN_STONES.collect::<Vec<_>>(), "the Cairn Stones");
    let waypoint = in_level(STONY_FIELD, &|o| o.shape.operate == operate::WAYPOINT);
    assert_eq!(waypoint.len(), 1, "the Stony Field waypoint");
    let gibbet = in_level(TRISTRAM, &|o| o.class == GIBBET);
    assert_eq!(gibbet.len(), 1, "Cain's gibbet");

    // The missile starts 6 cells east and 3 north of the last stone; its portal stands on that
    // cell, in the missile's room, and pairs with a portal in Tristram.
    let last = stones.iter().find(|&&(class, _)| class == LAST_STONE).unwrap().1;
    let at = [last[0] + 6, last[1] - 3];
    let room = map.room_at(at[0], at[1]).expect("the missile's room");
    let mut spawns = Vec::new();
    let (portal, pair) = world
        .spawn_portal_from(&mut map, room, at, TRISTRAM, RED_PORTAL, false, &mut spawns)
        .unwrap()
        .expect("the Tristram portal");
    let field = world.object(portal).unwrap().clone();
    assert_eq!((field.class, field.position, field.room, field.shrine, field.pair), (RED_PORTAL, at, room, TRISTRAM as u8, Some(pair)));
    assert_eq!(world.rooms[field.room].level, STONY_FIELD);
    let far = world.object(pair).unwrap().clone();
    assert_eq!((far.class, far.shrine, far.pair), (RED_PORTAL, STONY_FIELD as u8, Some(portal)));
    assert_eq!(world.rooms[far.room].level, TRISTRAM);

    let middle = [
        stones.iter().map(|&(_, at)| at[0]).sum::<i32>() / 5,
        stones.iter().map(|&(_, at)| at[1]).sum::<i32>() / 5,
    ];
    let stony_route = route(&world, &map, STONY_FIELD, waypoint[0].1, middle);
    let tristram_route = route(&world, &map, TRISTRAM, far.position, gibbet[0].1);
    let expected = format!(
        "// The routes of the TCP/IP Tristram rescue test (`realm_live_world_tcpip_quests.rs`), planned on
// the committed Act I layout by `world::tristram_route_tests`, which fails with the new file when
// the layout changes. Included with `include!` by the TCP/IP test.

/// From the Stony Field waypoint to the middle of the Cairn Stones over open cells, a point
/// every {ROUTE_STEP} cells.
#[allow(dead_code)]
const STONY_ROUTE: &[[i32; 2]] = &[
{}];
/// The Tristram end of the red portal the stones open.
#[allow(dead_code)]
const TRISTRAM_PORTAL: [i32; 2] = {};
/// From the Tristram portal to Cain's gibbet over open cells, a point every {ROUTE_STEP} cells.
#[allow(dead_code)]
const TRISTRAM_ROUTE: &[[i32; 2]] = &[
{}];
/// Cain's gibbet.
#[allow(dead_code)]
const GIBBET_AT: [i32; 2] = {};
",
        rows(&stony_route),
        point(far.position),
        rows(&tristram_route),
        point(gibbet[0].1)
    );
    assert!(expected == include_str!("../../../../tests/support/tristram_route.rs"), "tests/support/tristram_route.rs:\n{expected}");
}
