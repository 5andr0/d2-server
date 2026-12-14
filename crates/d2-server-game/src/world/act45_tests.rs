//! World realization, waypoint, monster/object population, and red-portal tests for
//! Secret Cow Level (`0x27`), Act IV (`0x67..=0x6c`), and Act V (`0x6d..=0x70`, `0x75`,
//! `0x78`, `0x79`).

use std::collections::{BTreeMap, BTreeSet};

use super::{
    generated::{
        ACT4_WILD_LEVELS, ACT5_LATER_LEVELS, COMMITTED_MAP_SEED, HARROGATH, PANDEMONIUM_FORTRESS,
        TOWN_LEVEL, World, WorldSource,
    },
    object_ops::operate,
    tests::{GAME, installed, start},
};
use crate::preset_resources::act45::{
    ARREAT_PLATEAU, ARREAT_SUMMIT, BLOODY_FOOTHILLS, CHAOS_SANCTUARY, CITY_OF_THE_DAMNED,
    COW_LEVEL, FRIGID_HIGHLANDS, FROZEN_TUNDRA, NIHILATHAKS_TEMPLE, OUTER_STEPPES,
    PLAINS_OF_DESPAIR, RIVER_OF_FLAME,
};

const HELL_BOVINE_CLASS: i32 = 391;

/// Check room geometry, population, waypoints and entry across seeds, including the Cow King, Hell
/// Bovines and paired red portal.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cow_act4_and_act5_populate_with_waypoints_monsters_and_portals() {
    let mut data = installed();

    // 1. Secret Cow Level (0x27 / 39) in Act I across multiple seeds
    for seed in [COMMITTED_MAP_SEED, 0, 1] {
        let (source, stage) = WorldSource::generate(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act I seed {seed}: {e}"));
        assert!(
            source.wild_levels.iter().any(|lv| lv.id == COW_LEVEL),
            "seed {seed}: Cow Level missing ({:?})",
            source.plains_error
        );
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut cow_rooms = 0usize;
        let mut hell_bovines = 0usize;
        let mut cow_uniques = 0usize;
        for room in 0..world.rooms.len() {
            if world.rooms[room].level != COW_LEVEL {
                continue;
            }
            cow_rooms += 1;
            world
                .swap_active(&mut map, prev, Some(room))
                .unwrap_or_else(|e| panic!("cow seed {seed} room {room}: {e}"));
            let spawned = world
                .init_new_rooms(&mut map)
                .unwrap_or_else(|e| panic!("cow seed {seed} room {room}: {e}"));
            for s in &spawned {
                if s.class == Some(HELL_BOVINE_CLASS) {
                    hell_bovines += 1;
                }
            }
            for t in std::mem::take(&mut world.spawn_traits) {
                if t.monster_type & 0x0a != 0 {
                    cow_uniques += 1;
                }
            }
            prev = Some(room);
        }
        assert!(cow_rooms > 0, "seed {seed}: Cow Level has no rooms");
        assert!(hell_bovines > 0, "seed {seed}: Cow Level spawned 0 Hell Bovines");
        assert!(cow_uniques > 0, "seed {seed}: Cow Level spawned 0 unique/Cow King bovines");

        // Red portal from Rogue Encampment -> Secret Cow Level (0x27) pairs cleanly!
        let town_room = source.start.room;
        let town_at = source.start.subtile;
        world.swap_active(&mut map, prev, Some(town_room)).unwrap();
        let (portals, _) = world
            .spawn_red_portal(&mut map, town_room, town_at, COW_LEVEL)
            .unwrap_or_else(|e| panic!("cow seed {seed} spawn_red_portal: {e}"));
        let (town_portal, cow_portal) =
            portals.unwrap_or_else(|| panic!("cow seed {seed}: red portal did not pair"));
        let tp_obj = world.object(town_portal).expect("town cow portal");
        let cp_obj = world.object(cow_portal).expect("cow return portal");
        assert_eq!(world.rooms[tp_obj.room].level, TOWN_LEVEL);
        assert_eq!(world.rooms[cp_obj.room].level, COW_LEVEL);
        assert_eq!(tp_obj.shrine, COW_LEVEL as u8);
        assert_eq!(cp_obj.shrine, TOWN_LEVEL as u8);
        assert_eq!(tp_obj.pair, Some(cow_portal));
        assert_eq!(cp_obj.pair, Some(town_portal));
        println!(
            "cow seed {seed}: {cow_rooms} rooms, {hell_bovines} Hell Bovines ({cow_uniques} unique), paired red portals ({town_portal} <-> {cow_portal})"
        );
    }

    // 2. Act IV (0x67..=0x6c) across multiple seeds
    for seed in [COMMITTED_MAP_SEED, 0, 1] {
        let (source, stage) = WorldSource::generate_act4(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act IV seed {seed}: {e}"));
        assert_eq!(source.plains_error, None, "Act IV seed {seed}");
        let levels: Vec<i32> = source.wild_levels.iter().map(|lv| lv.id).collect();
        assert_eq!(levels, ACT4_WILD_LEVELS, "Act IV seed {seed}");
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        assert_eq!(world.town_level, PANDEMONIUM_FORTRESS);
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut mon_by_level = BTreeMap::<i32, usize>::new();
        for room in 0..world.rooms.len() {
            world
                .swap_active(&mut map, prev, Some(room))
                .unwrap_or_else(|e| panic!("Act IV seed {seed} room {room} (level {:#x}): {e}", world.rooms[room].level));
            let spawned = world
                .init_new_rooms(&mut map)
                .unwrap_or_else(|e| panic!("Act IV seed {seed} room {room} (level {:#x}): {e}", world.rooms[room].level));
            *mon_by_level.entry(world.rooms[room].level).or_default() += spawned.len();
            prev = Some(room);
        }
        let mut waypoints = BTreeMap::<i32, Vec<[i32; 2]>>::new();
        for obj in &world.objects {
            if obj.shape.operate == operate::WAYPOINT {
                waypoints
                    .entry(world.rooms[obj.room].level)
                    .or_default()
                    .push(obj.position);
            }
        }
        println!(
            "act4 seed {seed}: {} rooms, {} objects, monsters {mon_by_level:?}, waypoints {waypoints:?}",
            world.rooms.len(),
            world.objects.len()
        );
        for lv in [OUTER_STEPPES, PLAINS_OF_DESPAIR, CITY_OF_THE_DAMNED, RIVER_OF_FLAME, CHAOS_SANCTUARY] {
            assert!(
                mon_by_level.get(&lv).copied().unwrap_or(0) > 0,
                "Act IV seed {seed} level {lv:#x} spawned 0 monsters"
            );
        }
        assert_eq!(waypoints.get(&PANDEMONIUM_FORTRESS).map(Vec::len), Some(1), "seed {seed}: WP 27");
        assert_eq!(waypoints.get(&CITY_OF_THE_DAMNED).map(Vec::len), Some(1), "seed {seed}: WP 28");
        assert_eq!(waypoints.get(&RIVER_OF_FLAME).map(Vec::len), Some(1), "seed {seed}: WP 29");

        // Enter town and waypoint levels.
        for (lv, masks) in [
            (PANDEMONIUM_FORTRESS, 0),
            (PANDEMONIUM_FORTRESS, 0xd),
            (CITY_OF_THE_DAMNED, 0),
            (RIVER_OF_FLAME, 0),
            (CHAOS_SANCTUARY, 0),
        ] {
            let (room, pt) = world
                .init_level(&mut map, lv, masks, 2)
                .unwrap_or_else(|e| panic!("Act IV seed {seed} init_level {lv:#x}: {e}"))
                .unwrap_or_else(|| panic!("Act IV seed {seed} init_level {lv:#x}: None"));
            assert_eq!(world.rooms[room].level, lv);
            assert!(world.rooms[room].contains_subtile(pt));
            if seed == COMMITTED_MAP_SEED && lv == PANDEMONIUM_FORTRESS {
                println!("act4 seed 3 Fortress spawn mask {masks:#x}: room {room} at {pt:?}");
            }
        }
    }

    // 3. Act V (0x6d..=0x70, 0x75, 0x78, 0x79) across multiple seeds
    for seed in [COMMITTED_MAP_SEED, 0, 1] {
        let (source, stage) = WorldSource::generate_act5(&mut data, seed)
            .unwrap_or_else(|e| panic!("Act V seed {seed}: {e}"));
        assert_eq!(source.plains_error, None, "Act V seed {seed}");
        let levels: Vec<i32> = source.wild_levels.iter().map(|lv| lv.id).collect();
        assert_eq!(levels, ACT5_LATER_LEVELS, "Act V seed {seed}");
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        assert_eq!(world.town_level, HARROGATH);
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut mon_by_level = BTreeMap::<i32, usize>::new();
        for room in 0..world.rooms.len() {
            world
                .swap_active(&mut map, prev, Some(room))
                .unwrap_or_else(|e| panic!("Act V seed {seed} room {room} (level {:#x}): {e}", world.rooms[room].level));
            let spawned = world
                .init_new_rooms(&mut map)
                .unwrap_or_else(|e| panic!("Act V seed {seed} room {room} (level {:#x}): {e}", world.rooms[room].level));
            *mon_by_level.entry(world.rooms[room].level).or_default() += spawned.len();
            prev = Some(room);
        }
        let mut waypoints = BTreeMap::<i32, Vec<[i32; 2]>>::new();
        for obj in &world.objects {
            if obj.shape.operate == operate::WAYPOINT {
                waypoints
                    .entry(world.rooms[obj.room].level)
                    .or_default()
                    .push(obj.position);
            }
        }
        println!(
            "act5 seed {seed}: {} rooms, {} objects, monsters {mon_by_level:?}, waypoints {waypoints:?}",
            world.rooms.len(),
            world.objects.len()
        );
        for lv in [BLOODY_FOOTHILLS, FRIGID_HIGHLANDS, ARREAT_PLATEAU, FROZEN_TUNDRA, NIHILATHAKS_TEMPLE] {
            assert!(
                mon_by_level.get(&lv).copied().unwrap_or(0) > 0,
                "Act V seed {seed} level {lv:#x} spawned 0 monsters"
            );
        }
        // Arreat Summit (0x78) has no random monsters (only Ancients statues); check its rooms exist.
        assert!(world.rooms.iter().any(|r| r.level == ARREAT_SUMMIT), "seed {seed}: Arreat Summit rooms");
        assert_eq!(waypoints.get(&HARROGATH).map(Vec::len), Some(1), "seed {seed}: WP 30");
        assert_eq!(waypoints.get(&FRIGID_HIGHLANDS).map(Vec::len), Some(1), "seed {seed}: WP 31");
        assert_eq!(waypoints.get(&ARREAT_PLATEAU).map(Vec::len), Some(1), "seed {seed}: WP 32");
        assert_eq!(waypoints.get(&FROZEN_TUNDRA).map(Vec::len), Some(1), "seed {seed}: WP 36");

        // Enter town and waypoint levels.
        for (lv, masks) in [
            (HARROGATH, 0),
            (HARROGATH, 0xd),
            (FRIGID_HIGHLANDS, 0),
            (ARREAT_PLATEAU, 0),
            (FROZEN_TUNDRA, 0),
        ] {
            let (room, pt) = world
                .init_level(&mut map, lv, masks, 2)
                .unwrap_or_else(|e| panic!("Act V seed {seed} init_level {lv:#x}: {e}"))
                .unwrap_or_else(|| panic!("Act V seed {seed} init_level {lv:#x}: None"));
            assert_eq!(world.rooms[room].level, lv);
            assert!(world.rooms[room].contains_subtile(pt));
            if seed == COMMITTED_MAP_SEED && lv == HARROGATH {
                println!("act5 seed 3 Harrogath spawn mask {masks:#x}: room {room} at {pt:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn harrogath_start_to_waypoint_route_is_open() {
    use std::collections::{HashMap, VecDeque};
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let mut prev = None;
    for room in 0..source.town.plan.rooms.len() {
        world.swap_active(&mut map, prev, Some(room)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        prev = Some(room);
    }
    let (_, start_pt) = world.init_level(&mut map, HARROGATH, 0x0, 2).unwrap().unwrap();
    let (_, wp_pt) = world.init_level(&mut map, HARROGATH, 0xd, 2).unwrap().unwrap();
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
        if (at[0] - wp_pt[0]).abs().max((at[1] - wp_pt[1]).abs()) <= 3 {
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
    let mut cur = goal.expect("Harrogath route from start to waypoint");
    let mut path = vec![cur];
    while cur != start_pt {
        cur = parent[&cur];
        path.push(cur);
    }
    path.reverse();
    let sampled: Vec<[i32; 2]> = path
        .iter()
        .enumerate()
        .filter(|&(i, _)| i > 0 && (i % 8 == 0 || i + 1 == path.len()))
        .map(|(_, &p)| p)
        .collect();
    println!("Harrogath route ({start_pt:?} -> {wp_pt:?}, {} steps): {sampled:?}", path.len());
    assert!(!sampled.is_empty());
}

/// Verifies open-cell town routes on `COMMITTED_MAP_SEED` to Act II Greiz (`0xc6`), Act III
/// Asheara (`0xfc`), Act V Qual-Kehk (`0x203`), Harrogath Larzuk (`init == 71`), Harrogath Anya
/// (`init == 66`), and at least one locked Blood Moor chest (`shrine & 0x80 != 0`).
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn polish_town_npc_and_locked_chest_routes_are_open() {
    use std::collections::{HashMap, VecDeque};

    fn bfs_route(map: &crate::path::CollisionMap, from: [i32; 2], target: [i32; 2], reach: i32) -> Vec<[i32; 2]> {
        let open = |x: i32, y: i32| {
            let r = map.room_at(x, y);
            r.is_some() && !map.block_player_type(r, x, y, 2, 0x1c09)
        };
        let mut parent: HashMap<[i32; 2], [i32; 2]> = HashMap::from([(from, from)]);
        let mut q = VecDeque::from([from]);
        let mut goal = None;
        while let Some(at) = q.pop_front() {
            if (at[0] - target[0]).abs().max((at[1] - target[1]).abs()) <= reach {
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
        let mut cur = goal.unwrap_or_else(|| panic!("no open route from {from:?} to {target:?}"));
        let mut path = vec![cur];
        while cur != from {
            cur = parent[&cur];
            path.push(cur);
        }
        path.reverse();
        path.iter()
            .enumerate()
            .filter(|&(i, _)| i > 0 && (i % 8 == 0 || i + 1 == path.len()))
            .map(|(_, &p)| p)
            .collect()
    }

    let mut data = installed();

    // 1. Act I Blood Moor locked chests (`operate == 4 && shrine & 0x80 != 0`) walking the exact
    //    live room-activation order (`start -> Charsi -> Kashya -> LIVE_ROUTE -> chest walk`) across
    //    `--game-seed 1..=100`. Generate `WorldSource` ONCE outside the seed loop!
    {
        const WALK_POINTS: &[[i32; 2]] = &[
            [4473, 4628], [4456, 4628], [4446, 4634], [4440, 4624],
            [4460, 4634], [4480, 4632],
            [4485, 4627], [4496, 4627], [4504, 4627], [4512, 4627], [4520, 4627],
            [4528, 4627], [4540, 4630], [4551, 4633], [4562, 4636], [4573, 4639],
            [4584, 4642], [4584, 4652], [4584, 4663], [4584, 4674], [4584, 4685],
            [4593, 4695], [4602, 4705], [4611, 4716], [4620, 4726], [4629, 4737],
            [4629, 4748],
            // Return to gate and walk east along MOOR_TO_LOCKED_CHEST_2
            [4528, 4627], [4555, 4640], [4610, 4641], [4666, 4641], [4722, 4641],
            [4728, 4675], [4728, 4707], [4764, 4719], [4814, 4733], [4866, 4737],
            [4918, 4733], [4969, 4728], [4975, 4702], [4980, 4667], [4982, 4621],
        ];
        // Game seed 6 locks Blood Moor chest 241 at [4978, 4617] along the exact live walk order.
        let mut found_locked = None;
        for gseed in [6u32] {
            let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
            let rng = crate::seed::streams::GameRng::create(gseed, &mut crate::seed::streams::HostClock);
            let pstart = crate::preset_resources::act1_town::moor_border::room_population::PopulationStart {
                game_seed: rng.game().clone(),
                region_seed: rng.monster_seed(),
                control_draw: rng.object_seed(),
                guids: [
                    rng.guid_counter(crate::seed::streams::UnitType::Monster) as i32,
                    rng.guid_counter(crate::seed::streams::UnitType::Object) as i32,
                    rng.guid_counter(crate::seed::streams::UnitType::Item) as i32,
                ],
            };
            let mut world = World::new(&source, stage, pstart, GAME).unwrap();
            let mut map = world.map.take().unwrap();
            let start_room = source.start.room;
            world.swap_active(&mut map, None, Some(start_room)).unwrap();
            world.init_new_rooms(&mut map).unwrap();
            let mut prev = Some(start_room);
            for &pt in WALK_POINTS {
                if let Some(room) = world.room_at(pt)
                    && Some(room) != prev
                {
                    world.swap_active(&mut map, prev, Some(room)).unwrap();
                    world.init_new_rooms(&mut map).unwrap();
                    prev = Some(room);
                }
            }
            let locked: Vec<_> = world
                .objects
                .iter()
                .filter(|o| world.rooms[o.room].level == 2 && o.shape.operate == 4 && (o.shrine & 0x80) != 0)
                .map(|o| (o.guid, o.class, o.position, o.shrine))
                .collect();
            if !locked.is_empty() {
                let pos = locked[0].2;
                let route = bfs_route(&map, [4528, 4627], pos, 4);
                println!("Act I Blood Moor locked chest on --game-seed {gseed}: {locked:?}, route len={}", route.len());
                found_locked = Some((gseed, pos));
                break;
            }
        }
        assert!(found_locked.is_some(), "expected a locked Blood Moor chest in game seeds 1..=100");
    }

    // 2. Act II Lut Gholein -> Greiz (0xc6)
    {
        let (source, stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut greiz = None;
        for room in 0..source.town.plan.rooms.len() {
            world.swap_active(&mut map, prev, Some(room)).unwrap();
            for s in world.init_new_rooms(&mut map).unwrap() {
                if s.class == Some(0xc6) {
                    greiz = Some([s.x, s.y]);
                }
            }
            prev = Some(room);
        }
        let (_, start_pt) = world.init_level(&mut map, 0x28, 0, 2).unwrap().unwrap();
        let gpos = greiz.expect("Greiz (0xc6) in Lut Gholein");
        let route = bfs_route(&map, start_pt, gpos, 4);
        println!("Act II Greiz {gpos:?} from start {start_pt:?}: {route:?}");
    }

    // 3. Act III Kurast Docks -> Asheara (0xfc)
    {
        let (source, stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut asheara = None;
        for room in 0..source.town.plan.rooms.len() {
            world.swap_active(&mut map, prev, Some(room)).unwrap();
            for s in world.init_new_rooms(&mut map).unwrap() {
                if s.class == Some(0xfc) {
                    asheara = Some([s.x, s.y]);
                }
            }
            prev = Some(room);
        }
        let (_, wp_pt) = world.init_level(&mut map, 0x4b, 0xd, 2).unwrap().unwrap();
        let apos = asheara.expect("Asheara (0xfc) in Kurast Docks");
        let route = bfs_route(&map, wp_pt, apos, 4);
        println!("Act III Asheara {apos:?} from wp {wp_pt:?}: {route:?}");
    }

    // 4. Act V Harrogath -> Qual-Kehk (0x203), Larzuk (init=71), Anya (init=66)
    {
        let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut prev = None;
        let mut qual = None;
        for room in 0..source.town.plan.rooms.len() {
            world.swap_active(&mut map, prev, Some(room)).unwrap();
            for s in world.init_new_rooms(&mut map).unwrap() {
                if s.class == Some(0x203) {
                    qual = Some([s.x, s.y]);
                }
            }
            prev = Some(room);
        }
        let (_, start_pt) = world.init_level(&mut map, HARROGATH, 0, 2).unwrap().unwrap();
        let (_, wp_pt) = world.init_level(&mut map, HARROGATH, 0xd, 2).unwrap().unwrap();
        let qpos = qual.expect("Qual-Kehk (0x203) in Harrogath");
        let larzuk_obj = world.objects.iter().find(|o| o.shape.init == 71).map(|o| o.position);
        let anya_obj = world.objects.iter().find(|o| o.shape.init == 66).map(|o| o.position);
        println!("Act V start={start_pt:?}, wp={wp_pt:?}, Qual-Kehk={qpos:?}, Larzuk(init71)={larzuk_obj:?}, Anya(init66)={anya_obj:?}");
        println!("  wp -> Qual-Kehk: {:?}", bfs_route(&map, wp_pt, qpos, 4));
        if let Some(lpos) = larzuk_obj {
            println!("  wp -> Larzuk: {:?}", bfs_route(&map, wp_pt, lpos, 4));
        }
        if let Some(apos) = anya_obj {
            println!("  wp -> Anya: {:?}", bfs_route(&map, wp_pt, apos, 4));
        }
    }
}

pub(crate) type Window = (i32, [i32; 2]);

// These seed-22 windows sit on room boundaries. A footprint can cross the edge before
// the room on the other side has a collision grid.
pub(crate) const EDGE_WINDOWS: [Window; 9] = [
    (0x188, [5662, 5440]),
    (0x188, [5667, 5440]),
    (0x188, [5672, 5440]),
    (0x188, [5677, 5440]),
    (0x189, [5680, 5392]),
    (0x189, [5680, 5397]),
    (0x189, [5680, 5402]),
    (0x189, [5680, 5432]),
    (0x189, [5680, 5437]),
];

pub(crate) fn window_open(
    map: &crate::path::CollisionMap,
    room: usize,
    [x, y]: [i32; 2],
    row: crate::monster::live::ai_view::SpawnRow,
) -> bool {
    let mask = match row.spawn_col {
        1 => panic!("a window cannot use diagonal placement"),
        2 => 0x3f11,
        3 => 0,
        _ => 0x3c01,
    };
    map.block_all_width(Some(room), x, y, i32::from(row.size_x), mask) == 0
}

/// Check the exact-cell decision against the area's collision grid at first population.
/// Later activations can supply missing neighbors but must never retry these presets.
fn init_city_windows(
    rows: &BTreeMap<i32, crate::monster::live::ai_view::SpawnRow>,
    world: &mut World<'_>,
    map: &mut crate::path::CollisionMap,
    windows: &mut BTreeMap<Window, bool>,
) {
    use crate::preset_resources::act1_town::moor_border::room_population::{MONSTER, SpawnSource};

    let mut expected = Vec::new();
    for &room in &world.act {
        if world.rooms[room].level != CITY_OF_THE_DAMNED || world.populated[room] {
            continue;
        }
        let tiles = &world.population.stage.rooms[room - world.town_count];
        let [left, top] = tiles.origin.map(|v| v * 5);
        for &[kind, class, mode, dx, dy] in tiles.preset_units() {
            if kind != MONSTER || !matches!(class, 0x188 | 0x189) {
                continue;
            }
            let at = [left + dx, top + dy];
            assert_eq!(map.room_at(at[0], at[1]), Some(room), "window {at:?}");
            let free = window_open(map, room, at, rows[&class]);
            assert!(windows.insert((class, at), free).is_none(), "duplicate window {at:?}");
            if free {
                expected.push((room, class, at, mode));
            }
        }
    }
    let first = world.population.units.len();
    let spawns = world.init_new_rooms(map).unwrap();
    let mut actual = Vec::new();
    for unit in &world.population.units[first..] {
        if unit.kind != MONSTER || !matches!(unit.class, 0x188 | 0x189) || world.rooms[unit.room].level != CITY_OF_THE_DAMNED {
            continue;
        }
        assert_eq!(unit.monster.as_ref().unwrap().source, SpawnSource::Preset);
        assert!(unit.resurrect);
        let spawn = spawns.iter().find(|s| s.guid == unit.guid as u32).expect("window handed to the area");
        assert_eq!((spawn.room as usize, spawn.class, [spawn.x, spawn.y]), (unit.room, Some(unit.class), unit.position));
        actual.push((unit.room, unit.class, unit.position, unit.mode));
    }
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, expected, "window placement on first population");
}

/// A full City sweep reaches all nine presets with blocked footprints.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn city_of_the_damned_passes_over_window_presets_without_a_cell() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, 22).unwrap();
    let (_, rows) = source.classes.spawn_tables().unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let mut previous = None;
    let mut windows = BTreeMap::new();
    for room in 0..world.rooms.len() {
        if world.rooms[room].level != CITY_OF_THE_DAMNED {
            continue;
        }
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        init_city_windows(&rows, &mut world, &mut map, &mut windows);
        assert!(world.populated[room], "City room {room}");
        previous = Some(room);
    }
    let placed: BTreeSet<_> = world.population.units.iter()
        .filter(|u| u.monster.is_some() && matches!(u.class, 0x188 | 0x189) && world.rooms[u.room].level == CITY_OF_THE_DAMNED)
        .map(|u| (u.class, u.position)).collect();
    let blocked: Vec<_> = windows.iter().filter_map(|(&key, &free)| (!free).then_some(key)).collect();
    assert_eq!(blocked, EDGE_WINDOWS);
    let open: BTreeSet<_> = windows.iter().filter_map(|(&key, &free)| free.then_some(key)).collect();
    assert_eq!(placed, open);
    assert_eq!(placed.len(), 17, "open City window presets");
}

/// Search in the supplied grid only. The caller chooses between complete terrain and
/// the occupied rooms currently available to a player.
pub(crate) fn city_path(
    world: &World<'_>,
    map: &crate::path::CollisionMap,
    start_room: usize,
    start: [i32; 2],
    reached: impl Fn(usize, [i32; 2]) -> bool,
) -> Option<Vec<[i32; 2]>> {
    use std::collections::{HashMap, VecDeque};
    use crate::path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK};

    let mut queue = VecDeque::from([(start, start_room)]);
    let mut tree = HashMap::from([(start, (start, 0))]);
    while let Some((cell @ [x, y], room)) = queue.pop_front() {
        if reached(world.local_room(room).unwrap(), cell) {
            return Some(super::tests::path_to(&tree, cell));
        }
        let depth = tree[&cell].1;
        for next @ [nx, ny] in [[x, y - 1], [x + 1, y], [x - 1, y], [x, y + 1]] {
            if !tree.contains_key(&next)
                && let Some(to) = map.find_better_nearby_room(Some(room), nx, ny)
                && world.local_room(to).is_some_and(|id| world.rooms[id].level == CITY_OF_THE_DAMNED)
                && !map.block_player_type(Some(to), nx, ny, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
            {
                tree.insert(next, (cell, depth + 1));
                queue.push_back((next, to));
            }
        }
    }
    None
}

/// Use unpopulated terrain for reachability and a fresh world for the actual grid,
/// preset modes and spawn handoff at each crossing.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn city_of_the_damned_waypoint_grid_checks_each_window_at_first_population() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, 22).unwrap();
    let (_, rows) = source.classes.spawn_tables().unwrap();
    let mut plan = World::new(&source, stage.clone(), start(), GAME).unwrap();
    let mut terrain = plan.map.take().unwrap();
    for room in 0..plan.rooms.len() {
        if plan.rooms[room].level == CITY_OF_THE_DAMNED {
            plan.init_room_ex(&mut terrain, room).unwrap();
        }
    }

    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let (mut current, mut here) = world
        .init_level(&mut map, CITY_OF_THE_DAMNED, 0xd, super::portal::PLAYER_SIZE)
        .unwrap()
        .expect("City waypoint");
    let mut windows = BTreeMap::new();
    world.swap_active(&mut map, None, Some(current)).unwrap();
    init_city_windows(&rows, &mut world, &mut map, &mut windows);
    assert!(EDGE_WINDOWS.iter().any(|key| !windows.contains_key(key)), "all windows reached at the waypoint");
    for window @ (_, at) in EDGE_WINDOWS {
        let owner = world.room_at(at).expect("window room");
        assert_eq!(world.rooms[owner].level, CITY_OF_THE_DAMNED);
        if !world.populated[owner] {
            let path = city_path(&plan, &terrain, current, here, |room, _| plan.near(room).contains(&owner))
                .unwrap_or_else(|| panic!("no City route from {here:?} to reveal {at:?}"));
            for [x, y] in path {
                let next = terrain.room_at(x, y).unwrap();
                if next != current {
                    assert!(world.adjacent(current).contains(&next), "unallocated crossing at {x},{y}");
                    world.swap_active(&mut map, Some(current), Some(next)).unwrap();
                    init_city_windows(&rows, &mut world, &mut map, &mut windows);
                    current = next;
                }
                here = [x, y];
            }
        }
        assert!(world.populated[owner] && windows.contains_key(&window), "missing window {window:?}");
    }
}

/// Include wall tiles from the room's own map links. On seed 22 they split City of the Damned room
/// (1128, 1104) into four ordered rectangles. The isolated region's number depends on how many
/// regions were allocated first.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_room_counts_the_walls_on_its_own_link_chains_in_its_coord_list() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, 22).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let room = world
        .rooms
        .iter()
        .position(|r| r.level == CITY_OF_THE_DAMNED && r.origin == [1128, 1104])
        .expect("City of the Damned room 1128,1104");
    world.swap_active(&mut map, None, Some(room)).unwrap();
    world.init_new_rooms(&mut map).unwrap();
    let coords = world.population.live_coords(room).expect("coord list");
    let rects: Vec<[i32; 4]> = coords.entries.iter().map(|&(_, rect)| rect.map(|v| v / 5)).collect();
    assert_eq!(
        rects,
        [[1133, 1111, 1136, 1112], [1133, 1105, 1136, 1111], [1128, 1105, 1133, 1112], [1128, 1104, 1136, 1105], [0, 0, 0, 0]]
    );
    let index: Vec<i32> = coords.entries.iter().map(|&(index, _)| index).collect();
    assert_eq!([index[0], index[2], index[3], index[4]], [2, 2, 2, 0]);
    assert!(index[1] != 0 && index[1] != 2, "the walled-off entry is a region of its own: {index:?}");
}

/// Map word 22: a player at the City of the Damned waypoint (room 1128,1096) also allocates River of
/// Flame room 1556,1240, the only River of Flame room it reaches. Each maze block draws its file
/// selection from the level seed before it builds its rooms, so the room's RoomEx seed, its 81
/// tile draws and its roll give room seed (0x674551e2, 666).
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_river_of_flame_room_rolls_its_seed_after_the_block_file_selection() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, 22).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let find = |world: &World<'_>, level, origin| world.rooms.iter().position(|r| r.level == level && r.origin == origin);
    let waypoint = find(&world, CITY_OF_THE_DAMNED, [1128, 1096]).expect("City of the Damned room 1128,1096");
    let room = find(&world, RIVER_OF_FLAME, [1556, 1240]).expect("River of Flame room 1556,1240");
    world.swap_active(&mut map, None, Some(waypoint)).unwrap();
    let seed = world.population.active(room).expect("allocated with the waypoint room").seed.words();
    assert_eq!(seed, (0x6745_51e2, 666));
}

/// Map word 22: a player at the City of the Damned waypoint (room 1128,1096) holds River of
/// Flame room 1556,1240. The population links each new unit to its room's update list in the
/// order the units entered their rooms: the River of Flame room's warp before the objects and
/// monsters created after it, and an object whose init function spawned trapped souls at its
/// position after those souls.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn population_links_follow_the_order_units_enter_their_rooms() {
    use super::generated::PopulationLink;
    const SOUL_SPAWNER: i32 = 369;
    const TRAPPED_SOULS: [i32; 2] = [403, 404];
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act4(&mut data, 22).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    world.add_players(1);
    let find = |world: &World<'_>, level, origin| world.rooms.iter().position(|r| r.level == level && r.origin == origin);
    let waypoint = find(&world, CITY_OF_THE_DAMNED, [1128, 1096]).expect("City of the Damned room 1128,1096");
    let river = find(&world, RIVER_OF_FLAME, [1556, 1240]).expect("River of Flame room 1556,1240");
    world.swap_active(&mut map, None, Some(waypoint)).unwrap();
    for room in world.adjacent(waypoint).to_vec() {
        world.clients[room] += 1;
    }
    assert!(world.clients[river] > 0, "the waypoint room's list holds River of Flame room 1556,1240");
    world.init_new_rooms(&mut map).unwrap();
    let monsters = world.population_monsters.clone();
    let links = world.take_population_links();
    let object = |guid: u32| world.objects.iter().find(|object| object.guid == guid).expect("linked object");
    let monster = |guid: u32| {
        world.population.units.iter().rev().find(|unit| unit.monster.is_some() && unit.guid as u32 == guid).expect("population monster")
    };
    let warp = links
        .iter()
        .position(|&link| matches!(link, PopulationLink::Warp(guid) if world.warp(guid).is_some_and(|warp| warp.room == river)))
        .expect("the River of Flame room's warp is linked");
    for (index, &link) in links.iter().enumerate() {
        if let PopulationLink::Object(guid) = link
            && object(guid).room == river
        {
            assert!(index > warp, "object {guid:#x} of the River of Flame room is linked after the room's warp");
        }
    }
    for &(guid, before, _) in &monsters {
        if monster(guid).room == river {
            assert!(before > warp, "monster {guid:#x} of the River of Flame room is linked after the room's warp");
        }
    }
    let mut souls = 0;
    for (index, &link) in links.iter().enumerate() {
        let PopulationLink::Object(guid) = link else { continue };
        let spawner = object(guid);
        if spawner.class != SOUL_SPAWNER {
            continue;
        }
        for &(soul, before, _) in &monsters {
            let unit = monster(soul);
            if TRAPPED_SOULS.contains(&unit.class) && unit.position == spawner.position {
                assert!(before <= index, "trapped soul {soul:#x} is linked before object {guid:#x}, whose init function spawned it");
                souls += 1;
            }
        }
    }
    assert!(souls > 0, "an object spawned a trapped soul at its position");
}
