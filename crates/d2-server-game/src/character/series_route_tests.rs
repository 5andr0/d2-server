//! Check the fixed routes used by `tests/support/realm_live_world_series.rs` against the Act I
//! layout. Populate town objects so the campfire and waypoint block their cells. Report
//! replacement constants for `tests/support/series_town_route.rs` if paths change. Fixed routes
//! keep the client script independent of sidesteps after a stall.

use std::collections::{HashMap, VecDeque};

use crate::data_source::DataSource;

use crate::{
    path::{CollisionMap, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    live_handoff::LiveGame,
    preset_resources::act1_town::moor_border::room_population::PopulationStart,
    seed::Seed,
    world::{
        generated::{MOOR_LEVEL, TOWN_LEVEL, World, WorldSource},
        warp_tile::{WarpInteract, check_warp_distance},
    },
};

include!("../../../../tests/support/live_world_route.rs");
include!("../../../../tests/support/series_town_route.rs");

type Tree = HashMap<[i32; 2], ([i32; 2], u32)>;

/// Breadth-first parents and depths over the cells whose 3x3 small-unit footprint is open.
fn bfs(open: &dyn Fn([i32; 2]) -> bool, from: [i32; 2]) -> Tree {
    let mut tree = Tree::from([(from, (from, 0))]);
    let mut queue = VecDeque::from([from]);
    while let Some(at) = queue.pop_front() {
        let depth = tree[&at].1;
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let next = [at[0] + dx, at[1] + dy];
            if !tree.contains_key(&next) && open(next) {
                tree.insert(next, (at, depth + 1));
                queue.push_back(next);
            }
        }
    }
    tree
}

/// Every 8th cell of the shortest walk from the tree's root to `goal`, and `goal`.
fn route(tree: &Tree, goal: [i32; 2]) -> Vec<[u16; 2]> {
    let mut path = vec![goal];
    while let Some(&(parent, depth)) = tree.get(path.last().unwrap()) {
        if depth == 0 {
            break;
        }
        path.push(parent);
    }
    path.reverse();
    let mut points: Vec<[i32; 2]> = path.iter().copied().skip(8).step_by(8).collect();
    if points.last() != Some(&goal) {
        points.push(goal);
    }
    points.iter().map(|at| at.map(|v| v as u16)).collect()
}

/// The reachable cell nearest `target` (max-norm), the shallowest of equals.
fn nearest(tree: &Tree, target: [i32; 2], accept: impl Fn([i32; 2]) -> bool) -> [i32; 2] {
    *tree
        .iter()
        .filter(|(at, _)| accept(**at))
        .min_by_key(|&(at, &(_, depth))| ((at[0] - target[0]).abs().max((at[1] - target[1]).abs()), depth, *at))
        .expect("a reachable cell")
        .0
}

fn rows(route: &[[u16; 2]]) -> String {
    route.iter().map(|[x, y]| format!("[{x}, {y}]")).collect::<Vec<_>>().join(", ")
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_series_routes_follow_open_cells_to_the_town_waypoint_and_the_den() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut archives = DataSource::open_legacy(std::path::Path::new(&data), true).unwrap();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let start = PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    };
    let mut world = World::new(&source, stage, start, LiveGame { difficulty: 0, expansion: true, multiplayer: true }).unwrap();
    world.stamp_all_near = true;
    let mut map: CollisionMap = world.map.take().unwrap();
    world.add_players(1);
    // The encampment's rooms first, each populated (its preset objects block cells); then every
    // other room realized without population, so wandering monsters do not shape the routes.
    let mut order: Vec<usize> = (0..world.rooms.len()).filter(|&room| world.rooms[room].level == TOWN_LEVEL).collect();
    let towns = order.len();
    order.extend((0..world.rooms.len()).filter(|&room| world.rooms[room].level != TOWN_LEVEL));
    let mut previous = None;
    for (index, &room) in order.iter().enumerate() {
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        if let Some(old) = previous {
            world.clients[old] -= 1;
        }
        world.clients[room] += 1;
        previous = Some(room);
        if index < towns {
            world.init_new_rooms(&mut map).unwrap();
        }
        if index + 1 == towns {
            // Populate the Den entrance explicitly to keep the route stable. It occupies the first
            // Blood Moor room with a warp visibility bit. Rooms bordering town suppress monsters
            // (flag 0x800000), so their spawns cannot trigger the warp check.
            let moor = world.population.wild.iter().position(|level| level.id == MOOR_LEVEL).unwrap();
            let (den_room, _) = world.population.spawn_room(moor).unwrap();
            world.init_room_ex(&mut map, den_room).unwrap();
            world.set_some_room_flags(&mut map, den_room).unwrap();
        }
    }
    let town_objects = world.objects.iter().filter(|object| world.rooms[object.room].level == TOWN_LEVEL).count();
    assert!(town_objects > 0, "the encampment's preset objects are populated");
    let open = |[x, y]: [i32; 2]| {
        (-1..=1).all(|dy| {
            (-1..=1).all(|dx| {
                let room = map.room_at(x + dx, y + dy);
                room.is_some() && !map.block_player_type(room, x + dx, y + dy, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
            })
        })
    };
    let town_start = LIVE_TOWN_START.map(i32::from);
    let arrival = SERIES_PORTAL_ARRIVAL.map(i32::from);
    let waypoint_cell = SERIES_WAYPOINT_CELL.map(i32::from);
    assert!(open(town_start), "the JoinAct cell {town_start:?} is open");
    assert!(open(arrival), "the Town Portal arrival {arrival:?} is open");
    let from_start = bfs(&open, town_start);
    let from_arrival = bfs(&open, arrival);
    let goal = nearest(&from_start, waypoint_cell, |_| true);
    assert!(from_arrival.contains_key(&goal), "the waypoint cell {goal:?} is reachable from the arrival");

    // The Blood Moor's only warp leads to the Den of Evil. Stop at the nearest reachable cell
    // within immediate stair range (distance at most 4).
    let level_of: Vec<i32> = world.rooms.iter().map(|room| room.level).collect();
    let den: Vec<[i32; 2]> = world.warps.iter().filter(|warp| level_of[warp.room] == MOOR_LEVEL).map(|warp| warp.position).collect();
    assert_eq!(den.len(), 1, "one Blood Moor warp: {den:?}");
    let den = den[0];
    let den_goal = nearest(&from_start, den, |at| check_warp_distance(at, den) == WarpInteract::TakeStairs);

    let start_route = route(&from_start, goal);
    let arrival_route = route(&from_arrival, goal);
    let den_route = route(&from_start, den_goal);
    let expected = format!(
        "SERIES_WAYPOINT_GOAL = {:?}; SERIES_DEN_WARP = {:?}; SERIES_START_TO_WAYPOINT = &[{}]; SERIES_ARRIVAL_TO_WAYPOINT = &[{}]; SERIES_START_TO_DEN = &[{}];",
        goal.map(|v| v as u16),
        den.map(|v| v as u16),
        rows(&start_route),
        rows(&arrival_route),
        rows(&den_route)
    );
    assert_eq!(SERIES_WAYPOINT_GOAL, goal.map(|v| v as u16), "{expected}");
    assert_eq!(SERIES_DEN_WARP, den.map(|v| v as u16), "{expected}");
    assert_eq!(SERIES_START_TO_WAYPOINT, start_route.as_slice(), "{expected}");
    assert_eq!(SERIES_ARRIVAL_TO_WAYPOINT, arrival_route.as_slice(), "{expected}");
    assert_eq!(SERIES_START_TO_DEN, den_route.as_slice(), "{expected}");
}
