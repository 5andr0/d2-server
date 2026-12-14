//! Quest restrictions on stairs to Duriel's Lair, Durance 1, Ancients' Way, Worldstone Keep 1 and
//! the Worldstone Chamber. Also check Act V stair round trips, all 39 waypoints and the staff
//! tomb's effect on false tomb portals.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::{
    preset_resources::maze::act2_tomb_levels,
    quest::{Quests, int},
};

use super::{
    generated::{
        ACT5_MAZE_LEVELS, COMMITTED_MAP_SEED, HARROGATH, KURAST_DOCKTOWN, LUT_GHOLEIN,
        PANDEMONIUM_FORTRESS, TOWN_LEVEL, World, WorldSource,
    },
    object_ops::operate,
    portal::PLAYER_SIZE,
    tests::{GAME, installed, start},
    warp_tile::{
        StairsOutcome, WorldWarp, is_special_level_gate, resolve_warp_destination,
        stairs_quest_gate_blocked, take_stairs, take_stairs_with_quests,
    },
};

fn test_quests(expansion: bool) -> Quests {
    Quests::new(0x1234_5678, expansion, 0)
}

#[test]
fn stairs_quest_gate_blocks_and_allows_by_quest_state() {
    let mut q = test_quests(true);

    // 1. Duriel's Lair (0x49): blocked while A2Q6 is introduced and portal not created.
    assert!(is_special_level_gate(0x49));
    let tombs = q.find(int::TOMBS).expect("A2Q6 TOMBS quest");
    q.list[tombs].not_intro = true;
    q.list[tombs].sp.a2q6.portal_created = false;
    assert!(stairs_quest_gate_blocked(&q, Some(0x42), 0x42, 0x49), "Duriel's Lair must block before orifice opens");
    q.list[tombs].sp.a2q6.portal_created = true;
    assert!(!stairs_quest_gate_blocked(&q, Some(0x42), 0x42, 0x49), "Duriel's Lair must allow once portal created");

    // 2. Durance of Hate Level 1 (0x64): blocked from Travincal (0x53) while orb is intact,
    //    allowed once orb is smashed (jerhyn_ai_active), and always allowed from Durance 2 (0x65).
    assert!(is_special_level_gate(0x64));
    let temple = q.find(int::TEMPLE).expect("A3Q5 TEMPLE quest");
    q.list[temple].sp.a3q5.jerhyn_ai_active = false;
    assert!(stairs_quest_gate_blocked(&q, Some(0x53), 0x53, 0x64), "Travincal -> Durance 1 must block while orb intact");
    assert!(!stairs_quest_gate_blocked(&q, Some(0x65), 0x65, 0x64), "Durance 2 -> Durance 1 must always be allowed");
    q.list[temple].sp.a3q5.jerhyn_ai_active = true;
    assert!(!stairs_quest_gate_blocked(&q, Some(0x53), 0x53, 0x64), "Travincal -> Durance 1 must allow after orb smashed");

    // 3. Ancients' Way (0x76) & Worldstone Keep Level 1 (0x80) from Arreat Summit (0x78):
    //    blocked while Rite of Passage is active and Ancients undefeated; allowed from other
    //    sources or after Ancients are defeated.
    assert!(is_special_level_gate(0x76));
    assert!(is_special_level_gate(0x80));
    let rite = q.find(int::RITE).expect("A5Q5 RITE quest");
    q.list[rite].not_intro = true;
    q.list[rite].sp.a5q5.ancients_defeated = false;
    assert!(stairs_quest_gate_blocked(&q, Some(0x78), 0x78, 0x80), "Summit -> WSK 1 must block before Ancients");
    assert!(stairs_quest_gate_blocked(&q, Some(0x78), 0x78, 0x76), "Summit -> Ancients' Way must block before Ancients");
    assert!(!stairs_quest_gate_blocked(&q, Some(0x75), 0x75, 0x76), "Frozen Tundra -> Ancients' Way is ungated");
    assert!(!stairs_quest_gate_blocked(&q, Some(0x81), 0x81, 0x80), "WSK 2 -> WSK 1 is ungated");
    q.list[rite].sp.a5q5.ancients_defeated = true;
    assert!(!stairs_quest_gate_blocked(&q, Some(0x78), 0x78, 0x80), "Summit -> WSK 1 must allow after Ancients");
    assert!(!stairs_quest_gate_blocked(&q, Some(0x78), 0x78, 0x76), "Summit -> Ancients' Way must allow after Ancients");

    // 4. Worldstone Chamber (0x84): blocked while Baal is alive (!accepted), allowed once open.
    assert!(is_special_level_gate(0x84));
    let eve = q.find(int::EVE).expect("A5Q6 EVE quest");
    q.list[eve].sp.a5q6.accepted = false;
    assert!(stairs_quest_gate_blocked(&q, Some(0x83), 0x83, 0x84), "Throne -> Chamber must block while Baal alive");
    q.list[eve].sp.a5q6.accepted = true;
    assert!(!stairs_quest_gate_blocked(&q, Some(0x83), 0x83, 0x84), "Throne -> Chamber must allow once open");

    // 5. Ungated stairs never trigger special level checks.
    assert!(!is_special_level_gate(0x82));
    assert!(!is_special_level_gate(0x83));
    assert!(!stairs_quest_gate_blocked(&q, Some(0x81), 0x81, 0x82));
    assert!(!stairs_quest_gate_blocked(&q, Some(0x82), 0x82, 0x83));
}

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
fn take_stairs_with_quests_enforces_durance_and_worldstone_gates() {
    let mut data = installed();
    let mut q = test_quests(true);

    // Act III: Travincal (0x53) -> Durance Level 1 (0x64) gated by A3Q5 orb; Durance 2 (0x65) -> 1 ungated.
    let (src3, stg3) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut w3 = World::new(&src3, stg3, start(), GAME).unwrap();
    let mut m3 = w3.map.take().unwrap();
    let trav_warp = find_warp_to(&mut w3, &mut m3, 0x53, 0x64);
    let temple = q.find(int::TEMPLE).unwrap();
    q.list[temple].sp.a3q5.jerhyn_ai_active = false;
    match take_stairs_with_quests(&mut w3, &mut m3, trav_warp.guid, PLAYER_SIZE, Some(&q), Some(0x53)).unwrap() {
        StairsOutcome::Blocked { .. } => {}
        other => panic!("expected Blocked for Travincal -> Durance 1 with intact orb, got {other:?}"),
    }
    let d2_warp = find_warp_to(&mut w3, &mut m3, 0x65, 0x64);
    match take_stairs_with_quests(&mut w3, &mut m3, d2_warp.guid, PLAYER_SIZE, Some(&q), Some(0x65)).unwrap() {
        StairsOutcome::Landed(landing) => assert_eq!(landing.dest_level, 0x64),
        other => panic!("expected Landed for Durance 2 -> Durance 1 even with intact orb, got {other:?}"),
    }
    q.list[temple].sp.a3q5.jerhyn_ai_active = true;
    match take_stairs_with_quests(&mut w3, &mut m3, trav_warp.guid, PLAYER_SIZE, Some(&q), Some(0x53)).unwrap() {
        StairsOutcome::Landed(landing) => assert_eq!(landing.dest_level, 0x64),
        other => panic!("expected Landed for Travincal -> Durance 1 after orb smashed, got {other:?}"),
    }

    // Act V: Arreat Summit (0x78) -> Worldstone Keep 1 (0x80) & Ancients' Way (0x76) gated by A5Q5.
    let (src5, stg5) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut w5 = World::new(&src5, stg5, start(), GAME).unwrap();
    let mut m5 = w5.map.take().unwrap();
    let summit_to_wsk = find_warp_to(&mut w5, &mut m5, 0x78, 0x80);
    let summit_to_aw = find_warp_to(&mut w5, &mut m5, 0x78, 0x76);
    let rite = q.find(int::RITE).unwrap();
    q.list[rite].not_intro = true;
    q.list[rite].sp.a5q5.ancients_defeated = false;
    match take_stairs_with_quests(&mut w5, &mut m5, summit_to_wsk.guid, PLAYER_SIZE, Some(&q), Some(0x78)).unwrap() {
        StairsOutcome::Blocked { .. } => {}
        other => panic!("expected Blocked for Summit -> WSK 1 before Ancients, got {other:?}"),
    }
    match take_stairs_with_quests(&mut w5, &mut m5, summit_to_aw.guid, PLAYER_SIZE, Some(&q), Some(0x78)).unwrap() {
        StairsOutcome::Blocked { .. } => {}
        other => panic!("expected Blocked for Summit -> Ancients' Way before Ancients, got {other:?}"),
    }
    q.list[rite].sp.a5q5.ancients_defeated = true;
    match take_stairs_with_quests(&mut w5, &mut m5, summit_to_wsk.guid, PLAYER_SIZE, Some(&q), Some(0x78)).unwrap() {
        StairsOutcome::Landed(landing) => assert_eq!(landing.dest_level, 0x80),
        other => panic!("expected Landed for Summit -> WSK 1 after Ancients, got {other:?}"),
    }
    match take_stairs_with_quests(&mut w5, &mut m5, summit_to_aw.guid, PLAYER_SIZE, Some(&q), Some(0x78)).unwrap() {
        StairsOutcome::Landed(landing) => assert_eq!(landing.dest_level, 0x76),
        other => panic!("expected Landed for Summit -> Ancients' Way after Ancients, got {other:?}"),
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn all_39_waypoints_and_act5_multi_floor_stairs_work() {
    let mut data = installed();

    // Across seeds 0..4, all nine Act V waypoints (30..=38) must spawn and accept arrivals.
    let act5_wps = [HARROGATH, 0x6f, 0x70, 0x71, 0x73, 0x75, 0x76, 0x7b, 0x81];
    for seed in 0..4_u32 {
        let (src5, stg5) = WorldSource::generate_act5(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act V seed {seed}: {e}"));
        assert_eq!(src5.plains_error, None, "Act V seed {seed}");
        let ids: BTreeSet<i32> = src5.wild_levels.iter().map(|l| l.id).collect();
        for lv in ACT5_MAZE_LEVELS {
            assert!(ids.contains(&lv), "Act V seed {seed} missing indoor level {lv:#x}");
        }
        let mut w5 = World::new(&src5, stg5, start(), GAME).unwrap();
        let mut m5 = w5.map.take().unwrap();
        let mut prev = None;
        for room in 0..w5.rooms.len() {
            w5.swap_active(&mut m5, prev, Some(room)).unwrap_or_else(|e| {
                panic!("Act V seed {seed} room {room} ({:#x}): {e}", w5.rooms[room].level)
            });
            w5.init_new_rooms(&mut m5).unwrap_or_else(|e| {
                panic!("Act V seed {seed} room {room} ({:#x}): {e}", w5.rooms[room].level)
            });
            prev = Some(room);
        }
        let mut wps = BTreeMap::<i32, usize>::new();
        for o in &w5.objects {
            if o.shape.operate == operate::WAYPOINT {
                *wps.entry(w5.rooms[o.room].level).or_default() += 1;
            }
        }
        assert_eq!(
            wps,
            act5_wps.into_iter().map(|l| (l, 1)).collect(),
            "Act V seed {seed}: expected all 9 Act V waypoints"
        );
        for lv in act5_wps {
            let masks = if lv == HARROGATH || src5.level_positions.get(lv as usize).copied().unwrap_or(0) != 0 {
                0xd
            } else {
                0
            };
            let (room, pt) = w5
                .init_level(&mut m5, lv, masks, PLAYER_SIZE)
                .unwrap_or_else(|e| panic!("Act V seed {seed} init_level {lv:#x}: {e}"))
                .unwrap_or_else(|| panic!("Act V seed {seed} init_level {lv:#x}: None"));
            assert_eq!(w5.rooms[room].level, lv);
            assert!(w5.rooms[room].contains_subtile(pt));
        }

        // Check round trips between Act V floors on the committed map seed.
        if seed == COMMITTED_MAP_SEED {
            for (a, b, label) in [
                (0x70, 0x71, "Arreat Plateau <-> Crystalline Passage"),
                (0x71, 0x72, "Crystalline Passage <-> Frozen River"),
                (0x71, 0x73, "Crystalline Passage <-> Glacial Trail"),
                (0x73, 0x74, "Glacial Trail <-> Drifter Cavern"),
                (0x73, 0x75, "Glacial Trail <-> Frozen Tundra"),
                (0x75, 0x76, "Frozen Tundra <-> Ancients' Way"),
                (0x76, 0x77, "Ancients' Way <-> Icy Cellar"),
                (0x76, 0x78, "Ancients' Way <-> Arreat Summit"),
                (0x78, 0x80, "Arreat Summit <-> Worldstone Keep 1"),
                (0x79, 0x7a, "Nihlathak's Temple <-> Halls of Anguish"),
                (0x7a, 0x7b, "Halls of Anguish <-> Halls of Pain"),
                (0x7b, 0x7c, "Halls of Pain <-> Halls of Vaught"),
                (0x80, 0x81, "Worldstone Keep 1 <-> Worldstone Keep 2"),
                (0x81, 0x82, "Worldstone Keep 2 <-> Worldstone Keep 3"),
                (0x82, 0x83, "Worldstone Keep 3 <-> Throne of Destruction"),
            ] {
                verify_warp_round_trip(&mut w5, &mut m5, a, b, label);
            }
        }
    }

    // 2. Verify total 39/39 waypoints across Acts I-V on COMMITTED_MAP_SEED (9+9+9+3+9 = 39).
    let act1_wps = [TOWN_LEVEL, 0x03, 0x04, 0x05, 0x06, 0x1b, 0x1d, 0x20, 0x23];
    let act2_wps = [LUT_GHOLEIN, 0x2a, 0x2b, 0x2c, 0x2e, 0x30, 0x34, 0x39, 0x4a];
    let act3_wps = [KURAST_DOCKTOWN, 0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x53, 0x65];
    let act4_wps = [PANDEMONIUM_FORTRESS, 0x6a, 0x6b];
    let mut reached = BTreeSet::new();
    for (gen_act, wps, town) in [
        (WorldSource::generate as fn(&mut _, u32) -> _, act1_wps.as_slice(), TOWN_LEVEL),
        (WorldSource::generate_act2, act2_wps.as_slice(), LUT_GHOLEIN),
        (WorldSource::generate_act3, act3_wps.as_slice(), KURAST_DOCKTOWN),
        (WorldSource::generate_act4, act4_wps.as_slice(), PANDEMONIUM_FORTRESS),
        (WorldSource::generate_act5, act5_wps.as_slice(), HARROGATH),
    ] {
        let (src, stg) = gen_act(&mut data, COMMITTED_MAP_SEED).unwrap();
        assert_eq!(src.plains_error, None);
        let mut w = World::new(&src, stg, start(), GAME).unwrap();
        let mut m = w.map.take().unwrap();
        for &lv in wps {
            let masks = if lv == town || src.level_positions.get(lv as usize).copied().unwrap_or(0) != 0 {
                0xd
            } else {
                0
            };
            let (room, pt) = w.init_level(&mut m, lv, masks, PLAYER_SIZE).unwrap().unwrap();
            assert_eq!(w.rooms[room].level, lv);
            assert!(w.rooms[room].contains_subtile(pt));
            let wp_id = src.waypoint_ids[lv as usize];
            assert_ne!(wp_id, 0xff, "level {lv:#x} must have a waypoint id");
            reached.insert(wp_id);
        }
    }
    assert_eq!(reached.len(), 39, "expected all 39 waypoints (0..=38), got {reached:?}");
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act2_staff_tomb_level_wires_arcane_sanctuary_false_tomb_portals() {
    let mut data = installed();
    const TOMB_PORTAL_CLASSES: [i32; 7] = [0x139, 0x138, 0x134, 0x136, 0x137, 0x135, 0x133];

    for seed in 0..4_u32 {
        let (expected_staff, _) = act2_tomb_levels(seed);
        assert!((0x42..=0x48).contains(&expected_staff));
        let (src2, stg2) = WorldSource::generate_act2(&mut data, seed).unwrap();
        assert_eq!(src2.staff_tomb_level, expected_staff, "seed {seed}: WorldSource.staff_tomb_level");
        let mut w2 = World::new(&src2, stg2, start(), GAME).unwrap();
        assert_eq!(w2.population.staff_tomb_level, expected_staff, "seed {seed}: MoorPopulation.staff_tomb_level");
        let mut m2 = w2.map.take().unwrap();
        let mut prev = None;
        for room in 0..w2.rooms.len() {
            if w2.rooms[room].level != 0x4a {
                continue;
            }
            w2.swap_active(&mut m2, prev, Some(room)).unwrap();
            w2.init_new_rooms(&mut m2).unwrap();
            prev = Some(room);
        }
        let spawned_portals: BTreeSet<i32> = w2
            .objects
            .iter()
            .filter(|o| w2.rooms[o.room].level == 0x4a && TOMB_PORTAL_CLASSES.contains(&o.class))
            .map(|o| o.class)
            .collect();
        let skipped = TOMB_PORTAL_CLASSES[(expected_staff - 0x42) as usize];
        let expected_set: BTreeSet<i32> = TOMB_PORTAL_CLASSES
            .into_iter()
            .filter(|&c| c != skipped)
            .collect();
        assert_eq!(
            spawned_portals, expected_set,
            "seed {seed} (staff_tomb={expected_staff:#x}): Arcane Sanctuary decoy portals must skip {skipped:#x}"
        );
    }
}

/// Computes open-cell BFS routes inside Worldstone Keep 2 (`0x81` WP -> `0x82` warp) and
/// Worldstone Keep 3 (`0x82` landing -> `0x83` warp) on `COMMITTED_MAP_SEED` for the TCP test.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn worldstone_keep_routes_are_open() {
    let mut data = installed();
    let (src5, stg5) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut w5 = World::new(&src5, stg5, start(), GAME).unwrap();
    let mut m5 = w5.map.take().unwrap();
    let mut prev = None;
    for room in 0..w5.rooms.len() {
        if !matches!(w5.rooms[room].level, 0x81 | 0x82 | 0x83) {
            continue;
        }
        w5.swap_active(&mut m5, prev, Some(room)).unwrap();
        w5.init_new_rooms(&mut m5).unwrap();
        prev = Some(room);
    }

    let bfs = |map: &crate::path::CollisionMap, start_pt: [i32; 2], target_pt: [i32; 2], stop_dist: i32| -> Vec<[i32; 2]> {
        let open = |x: i32, y: i32| {
            (-1..=1).all(|dy| {
                (-1..=1).all(|dx| {
                    let r = map.room_at(x + dx, y + dy);
                    r.is_some() && !map.block_player_type(r, x + dx, y + dy, 1, 0x1c09)
                })
            })
        };
        let mut parent: HashMap<[i32; 2], [i32; 2]> = HashMap::from([(start_pt, start_pt)]);
        let mut q = VecDeque::from([start_pt]);
        let mut goal = None;
        while let Some(at) = q.pop_front() {
            if (at[0] - target_pt[0]).abs().max((at[1] - target_pt[1]).abs()) <= stop_dist {
                goal = Some(at);
                break;
            }
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let next = [at[0] + dx, at[1] + dy];
                if !parent.contains_key(&next) && open(next[0], next[1]) {
                    parent.insert(next, at);
                    q.push_back(next);
                }
            }
        }
        let mut cur = goal.unwrap_or_else(|| panic!("no BFS route from {start_pt:?} to {target_pt:?}"));
        let mut path = vec![cur];
        while cur != start_pt {
            cur = parent[&cur];
            path.push(cur);
        }
        path.reverse();
        path.iter()
            .enumerate()
            .filter(|&(i, _)| i > 0 && (i % 8 == 0 || i + 1 == path.len()))
            .map(|(_, &p)| p)
            .collect()
    };

    // From the Keep 2 waypoint to the stairs down.
    let (_, wsk2_wp_pt) = w5.init_level(&mut m5, 0x81, 0, PLAYER_SIZE).unwrap().unwrap();
    let wsk2_down = find_warp_to(&mut w5, &mut m5, 0x81, 0x82);
    let r1 = bfs(&m5, wsk2_wp_pt, wsk2_down.position, 4);
    println!("WSK2 ({wsk2_wp_pt:?} -> {:?} class {}): {:?}", wsk2_down.position, wsk2_down.class, r1);
    assert!(!r1.is_empty());

    // From the Keep 3 landing after the exit walk to the Throne stairs.
    let landing3 = take_stairs(&mut w5, &mut m5, wsk2_down.guid, PLAYER_SIZE).unwrap().unwrap();
    let wsk3_start = [landing3.point[0] + landing3.exit_walk[0], landing3.point[1] + landing3.exit_walk[1]];
    let wsk3_down = find_warp_to(&mut w5, &mut m5, 0x82, 0x83);
    let r2 = bfs(&m5, wsk3_start, wsk3_down.position, 4);
    println!("WSK3 ({wsk3_start:?} -> {:?} class {}): {:?}", wsk3_down.position, wsk3_down.class, r2);
    assert!(!r2.is_empty());
}
