//! Stair and cave round trips through type-5 warp tiles and arrivals at all 27 waypoints across
//! Acts I–III.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use d2_gs::d2gs_messages::ServerMessage;

use crate::path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK};

use super::{
    generated::{COMMITTED_MAP_SEED, KURAST_DOCKTOWN, LUT_GHOLEIN, TOWN_LEVEL, World, WorldSource},
    object_ops::operate,
    portal::PLAYER_SIZE,
    tests::{GAME, installed, start},
    warp_tile::{
        UNIT_WARP, WARP_ADJACENT_DIST, WARP_INTERACT_MAX_DIST, WarpInteract, WorldWarp,
        check_warp_distance, resolve_warp_destination, take_stairs,
    },
};

#[test]
fn warp_distance_and_assign_warp_packet_follow_1_14d_rules() {
    // Account for the player's size of 2 and the warp's size of 0 when checking interaction
    // distance.
    assert_eq!(check_warp_distance([100, 100], [100, 100]), WarpInteract::TakeStairs);
    assert_eq!(check_warp_distance([100, 100], [103, 100]), WarpInteract::TakeStairs);
    assert_eq!(
        check_warp_distance([100, 100], [100 + WARP_ADJACENT_DIST + 6, 100]),
        WarpInteract::Walk { target: [100 + WARP_ADJACENT_DIST + 6, 100] }
    );
    assert_eq!(
        check_warp_distance([100, 100], [100 + WARP_INTERACT_MAX_DIST + 10, 100]),
        WarpInteract::TooFar
    );

    let warp = WorldWarp { guid: 0x0102_0304, room: 7, class: 4, position: [7520, 5140], room_link: 0 };
    let init = warp.init_packet();
    assert_eq!(init.len(), 11, "0x09 AssignWarp width is 11 bytes");
    match ServerMessage::decode(&init).expect("decode 0x09") {
        ServerMessage::AssignWarp(msg) => {
            assert_eq!(msg.unit_type, UNIT_WARP);
            assert_eq!(msg.unit_id, 0x0102_0304);
            assert_eq!(msg.class_id, 4);
            assert_eq!((msg.x, msg.y), (7520, 5140));
        }
        other => panic!("expected AssignWarp, got {other:?}"),
    }
    let rem = WorldWarp::remove_packet(0x0102_0304);
    assert_eq!(rem.len(), 6);
    assert_eq!(rem[0], 0x0A);
    assert_eq!(rem[1], UNIT_WARP);
}

/// Populate the level to create its warp tiles, then find one leading to `dest_level`.
fn find_warp_to(world: &mut World<'_>, map: &mut crate::path::CollisionMap, src_level: i32, dst_level: i32) -> WorldWarp {
    let mut prev = None;
    for room in 0..world.rooms.len() {
        if world.rooms[room].level != src_level {
            continue;
        }
        world.swap_active(map, prev, Some(room)).unwrap_or_else(|e| panic!("swap {src_level:#x} room {room}: {e}"));
        world.init_new_rooms(map).unwrap_or_else(|e| panic!("populate {src_level:#x} room {room}: {e}"));
        prev = Some(room);
    }
    world
        .warps
        .iter()
        .copied()
        .find(|w| {
            world.rooms[w.room].level == src_level
                && resolve_warp_destination(world, w.room, w.class)
                    .is_some_and(|(dst_room, _)| world.rooms[dst_room].level == dst_level)
        })
        .unwrap_or_else(|| panic!("no UNIT_WARP from level {src_level:#x} to {dst_level:#x}"))
}

fn verify_warp_round_trip(
    world: &mut World<'_>,
    map: &mut crate::path::CollisionMap,
    src_level: i32,
    dst_level: i32,
    label: &str,
) {
    let forward_warp = find_warp_to(world, map, src_level, dst_level);
    let landing = take_stairs(world, map, forward_warp.guid, PLAYER_SIZE)
        .unwrap_or_else(|e| panic!("{label} forward take_stairs: {e}"))
        .unwrap_or_else(|| panic!("{label}: forward take_stairs returned None"));
    assert_eq!(landing.source_level, src_level, "{label}: source_level");
    assert_eq!(landing.dest_level, dst_level, "{label}: dest_level");
    assert_eq!(world.rooms[landing.room].level, dst_level, "{label}: landing room level");
    assert!(world.rooms[landing.room].contains_subtile(landing.point), "{label}: landing inside room");

    // Take the matching reverse warp back to `src_level`.
    let back_warp = world
        .warps
        .iter()
        .copied()
        .find(|w| {
            world.rooms[w.room].level == dst_level
                && w.class == landing.dest_warp_class
                && resolve_warp_destination(world, w.room, w.class)
                    .is_some_and(|(r, _)| world.rooms[r].level == src_level)
        })
        .unwrap_or_else(|| panic!("{label}: missing reverse warp class {} in {dst_level:#x}", landing.dest_warp_class));
    let returned = take_stairs(world, map, back_warp.guid, PLAYER_SIZE)
        .unwrap_or_else(|e| panic!("{label} return take_stairs: {e}"))
        .unwrap_or_else(|| panic!("{label}: return take_stairs returned None"));
    assert_eq!(returned.dest_level, src_level, "{label}: return dest_level");
    assert_eq!(world.rooms[returned.room].level, src_level, "{label}: return room level");
    assert!(world.rooms[returned.room].contains_subtile(returned.point), "{label}: return inside room");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn warp_tile_stairs_transitions_across_acts_1_2_and_3() {
    let mut data = installed();

    // Act I: Blood Moor <-> Den of Evil, Jail 1 <-> 2 <-> 3 <-> Inner Cloister, Catacombs 1 <-> 2 <-> 3 <-> 4.
    let (src1, stg1) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    assert_eq!(src1.plains_error, None);
    let mut w1 = World::new(&src1, stg1, start(), GAME).unwrap();
    let mut m1 = w1.map.take().unwrap();
    for (a, b, label) in [
        (0x02, 0x08, "Blood Moor <-> Den of Evil"),
        (0x1c, 0x1d, "Barracks <-> Jail 1"),
        (0x1d, 0x1e, "Jail 1 <-> Jail 2"),
        (0x1e, 0x1f, "Jail 2 <-> Jail 3"),
        (0x1f, 0x20, "Jail 3 <-> Inner Cloister"),
        (0x21, 0x22, "Cathedral <-> Catacombs 1"),
        (0x22, 0x23, "Catacombs 1 <-> Catacombs 2"),
        (0x23, 0x24, "Catacombs 2 <-> Catacombs 3"),
        (0x24, 0x25, "Catacombs 3 <-> Catacombs 4"),
    ] {
        verify_warp_round_trip(&mut w1, &mut m1, a, b, label);
    }

    // Act II: Sewers 1 <-> 2 <-> 3, Palace Cellar 1 <-> 2 <-> 3, Halls 1 <-> 2 <-> 3.
    let (src2, stg2) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
    assert_eq!(src2.plains_error, None);
    let mut w2 = World::new(&src2, stg2, start(), GAME).unwrap();
    let mut m2 = w2.map.take().unwrap();
    for (a, b, label) in [
        (0x2f, 0x30, "Sewers 1 <-> Sewers 2"),
        (0x30, 0x31, "Sewers 2 <-> Sewers 3"),
        (0x34, 0x35, "Palace Cellar 1 <-> 2"),
        (0x35, 0x36, "Palace Cellar 2 <-> 3"),
        (0x38, 0x39, "Halls 1 <-> Halls 2"),
        (0x39, 0x3c, "Halls 2 <-> Halls 3"),
    ] {
        verify_warp_round_trip(&mut w2, &mut m2, a, b, label);
    }

    // Act III: Durance of Hate 1 <-> 2 <-> 3.
    let (src3, stg3) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    assert_eq!(src3.plains_error, None);
    let mut w3 = World::new(&src3, stg3, start(), GAME).unwrap();
    let mut m3 = w3.map.take().unwrap();
    for (a, b, label) in [
        (0x64, 0x65, "Durance 1 <-> Durance 2"),
        (0x65, 0x66, "Durance 2 <-> Durance 3"),
    ] {
        verify_warp_round_trip(&mut w3, &mut m3, a, b, label);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn all_27_waypoints_across_acts_1_2_and_3_populate_and_spawn_unit_reaches_each() {
    let mut data = installed();

    let act1_wps = [TOWN_LEVEL, 0x03, 0x04, 0x05, 0x06, 0x1b, 0x1d, 0x20, 0x23];
    let act2_wps = [LUT_GHOLEIN, 0x2a, 0x2b, 0x2c, 0x2e, 0x30, 0x34, 0x39, 0x4a];
    let act3_wps = [KURAST_DOCKTOWN, 0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x53, 0x65];

    for seed in [0_u32, COMMITTED_MAP_SEED] {
        // Act I: all 9 waypoints.
        let (s1, st1) = WorldSource::generate(&mut data, seed).unwrap();
        assert_eq!(s1.plains_error, None, "Act I seed {seed}");
        let mut w1 = World::new(&s1, st1, start(), GAME).unwrap();
        let mut m1 = w1.map.take().unwrap();
        let mut prev = None;
        for room in 0..w1.rooms.len() {
            w1.swap_active(&mut m1, prev, Some(room)).unwrap();
            w1.init_new_rooms(&mut m1).unwrap();
            prev = Some(room);
        }
        let mut wp1 = BTreeMap::<i32, usize>::new();
        for o in &w1.objects {
            if o.shape.operate == operate::WAYPOINT {
                *wp1.entry(w1.rooms[o.room].level).or_default() += 1;
            }
        }
        assert_eq!(wp1, act1_wps.into_iter().map(|l| (l, 1)).collect(), "Act I seed {seed} all 9 WPs");
        for lvl in act1_wps {
            let masks = if lvl == TOWN_LEVEL || s1.level_positions.get(lvl as usize).copied().unwrap_or(0) != 0 { 0xd } else { 0 };
            let (room, pt) = w1.init_level(&mut m1, lvl, masks, PLAYER_SIZE).unwrap().unwrap();
            assert_eq!(w1.rooms[room].level, lvl);
            assert!(w1.rooms[room].contains_subtile(pt));
        }

        // Act II: all 9 waypoints (including Arcane Sanctuary 0x4a).
        let (s2, st2) = WorldSource::generate_act2(&mut data, seed).unwrap();
        assert_eq!(s2.plains_error, None, "Act II seed {seed}");
        let mut w2 = World::new(&s2, st2, start(), GAME).unwrap();
        let mut m2 = w2.map.take().unwrap();
        for lvl in act2_wps {
            let masks = if lvl == LUT_GHOLEIN || s2.level_positions.get(lvl as usize).copied().unwrap_or(0) != 0 { 0xd } else { 0 };
            let (room, pt) = w2.init_level(&mut m2, lvl, masks, PLAYER_SIZE).unwrap().unwrap();
            assert_eq!(w2.rooms[room].level, lvl);
            assert!(w2.rooms[room].contains_subtile(pt));
        }

        // Act III: all 9 waypoints (including Durance of Hate Level 2 0x65).
        let (s3, st3) = WorldSource::generate_act3(&mut data, seed).unwrap();
        assert_eq!(s3.plains_error, None, "Act III seed {seed}");
        let mut w3 = World::new(&s3, st3, start(), GAME).unwrap();
        let mut m3 = w3.map.take().unwrap();
        for lvl in act3_wps {
            let masks = if lvl == KURAST_DOCKTOWN || s3.level_positions.get(lvl as usize).copied().unwrap_or(0) != 0 { 0xd } else { 0 };
            let (room, pt) = w3.init_level(&mut m3, lvl, masks, PLAYER_SIZE).unwrap().unwrap();
            assert_eq!(w3.rooms[room].level, lvl);
            assert!(w3.rooms[room].contains_subtile(pt));
        }
    }
}

include!("../../../../tests/support/den_tour_route.rs");

/// The Den of Evil level.
const DEN_OF_EVIL: i32 = 0x08;
/// Cells between two points of the tour.
const DEN_TOUR_STEP: usize = 8;

/// The TCP/IP quest test clears the Den of Evil along a fixed tour
/// (`tests/support/den_tour_route.rs`): from the arrival over the Blood Moor stairs through every
/// room of the level, over cells a player stands on. This re-plans it on the committed layout so
/// a layout change shows up here, with the new constants, instead of as a stuck walker over TCP.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_den_tour_reaches_every_room_of_the_den_over_open_cells() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    world.stamp_all_near = true;
    let mut map = world.map.take().unwrap();
    let warp = find_warp_to(&mut world, &mut map, 0x02, DEN_OF_EVIL);
    let landing = take_stairs(&mut world, &mut map, warp.guid, PLAYER_SIZE).unwrap().unwrap();
    assert_eq!(landing.dest_level, DEN_OF_EVIL);
    let den: Vec<usize> = (0..world.rooms.len()).filter(|&room| world.rooms[room].level == DEN_OF_EVIL).collect();
    let mut previous = Some(landing.room);
    for &room in &den {
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        previous = Some(room);
    }
    let in_den = |x: i32, y: i32| map.room_at(x, y).is_some_and(|room| world.rooms[room].level == DEN_OF_EVIL);
    // A cell the player's footprint stands on.
    let open = |x: i32, y: i32| {
        let room = map.room_at(x, y);
        room.is_some_and(|room| world.rooms[room].level == DEN_OF_EVIL)
            && !map.block_player_type(room, x, y, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
    };
    let paths_from = |from: [i32; 2]| {
        let mut tree: HashMap<[i32; 2], ([i32; 2], u32)> = HashMap::from([(from, (from, 0))]);
        let mut queue = VecDeque::from([from]);
        while let Some(at) = queue.pop_front() {
            let depth = tree[&at].1;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let next = [at[0] + dx, at[1] + dy];
                if !tree.contains_key(&next) && open(next[0], next[1]) {
                    tree.insert(next, (at, depth + 1));
                    queue.push_back(next);
                }
            }
        }
        tree
    };
    let arrival = landing.point;
    assert!(in_den(arrival[0], arrival[1]), "arrival {arrival:?} outside the Den");
    // The tour starts at the open cell nearest the arrival.
    let first = (-4..=4)
        .flat_map(|dy| (-4..=4).map(move |dx| [arrival[0] + dx, arrival[1] + dy]))
        .filter(|&[x, y]| open(x, y))
        .min_by_key(|&at| ((at[0] - arrival[0]).pow(2) + (at[1] - arrival[1]).pow(2), at))
        .expect("an open cell beside the arrival");
    let reachable = paths_from(first);
    // The reachable cell nearest each room's centre.
    let mut targets: BTreeMap<usize, [i32; 2]> = BTreeMap::new();
    for &room in &den {
        let entry = &world.rooms[room];
        let centre = [(entry.origin[0] * 2 + entry.size[0]) * 5 / 2, (entry.origin[1] * 2 + entry.size[1]) * 5 / 2];
        let best = reachable
            .keys()
            .filter(|&&[x, y]| map.room_at(x, y) == Some(room))
            .min_by_key(|&&at| ((at[0] - centre[0]).pow(2) + (at[1] - centre[1]).pow(2), at));
        if let Some(&best) = best {
            targets.insert(room, best);
        }
    }
    let unreachable: Vec<usize> = den.iter().copied().filter(|room| !targets.contains_key(room)).collect();
    let mut visited: BTreeSet<usize> = BTreeSet::new();
    let mut here = first;
    let mut cells = vec![first];
    while visited.len() < targets.len() {
        let tree = paths_from(here);
        let (&room, &goal) = targets
            .iter()
            .filter(|(room, _)| !visited.contains(room))
            .min_by_key(|&(room, at)| (tree.get(at).map_or(u32::MAX, |&(_, depth)| depth), *room))
            .unwrap();
        let mut path = vec![goal];
        while let Some(&(parent, depth)) = tree.get(path.last().unwrap()) {
            if depth == 0 {
                break;
            }
            path.push(parent);
        }
        path.pop();
        path.reverse();
        for &[x, y] in &path {
            if let Some(passed) = map.room_at(x, y) {
                visited.insert(passed);
            }
        }
        visited.insert(room);
        cells.extend(path);
        here = goal;
    }
    let mut points: Vec<[i32; 2]> = cells.iter().copied().step_by(DEN_TOUR_STEP).collect();
    if points.last() != cells.last() {
        points.push(*cells.last().unwrap());
    }
    let tour: Vec<[u16; 2]> = points.iter().map(|at| at.map(|v| v as u16)).collect();
    let rows: Vec<String> = tour.iter().map(|[x, y]| format!("[{x}, {y}]")).collect();
    let expected = format!(
        "DEN_ARRIVAL = {:?}; DEN_TOUR = &[{}]; ({} rooms, {} reachable, unreachable {unreachable:?})",
        arrival.map(|v| v as u16),
        rows.join(", "),
        den.len(),
        targets.len()
    );
    assert_eq!(DEN_ARRIVAL, arrival.map(|v| v as u16), "{expected}");
    assert_eq!(DEN_TOUR, tour.as_slice(), "{expected}");
}
