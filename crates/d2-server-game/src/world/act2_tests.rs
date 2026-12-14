//! Act II room allocation, population and entry for Lut Gholein and the desert levels.

use std::collections::BTreeMap;

use super::{
    generated::{ACT2_MAZE_LEVELS, ACT2_WILD_LEVELS, LUT_GHOLEIN, World, WorldSource},
    object_ops::operate,
    tests::{GAME, installed, start},
};

/// For seeds 0..4, populate each room as it is allocated. Both town layouts must place waypoints in
/// Lut Gholein, the Dry Hills, the Far Oasis, the Lost City and the Canyon of the Magi.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn every_room_of_act2_populates_with_its_waypoints() {
    let mut data = installed();
    for seed in 0..4 {
        let (source, stage) = WorldSource::generate_act2(&mut data, seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(source.plains_error, None, "seed {seed}");
        let levels: Vec<i32> = source.wild_levels.iter().map(|level| level.id).collect();
        let expected: Vec<i32> = ACT2_WILD_LEVELS.into_iter().chain(ACT2_MAZE_LEVELS).collect();
        assert_eq!(levels, expected, "seed {seed}");
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        assert_eq!(world.town_level, LUT_GHOLEIN);
        let mut map = world.map.take().unwrap();
        let mut previous = None;
        let mut spawned = 0;
        for room in 0..world.rooms.len() {
            world.swap_active(&mut map, previous, Some(room)).unwrap_or_else(|e| panic!("seed {seed} room {room}: {e}"));
            spawned += world.init_new_rooms(&mut map).unwrap_or_else(|e| panic!("seed {seed} room {room}: {e}")).len();
            previous = Some(room);
        }
        let mut waypoints = BTreeMap::<i32, usize>::new();
        for object in &world.objects {
            if object.shape.operate == operate::WAYPOINT {
                *waypoints.entry(world.rooms[object.room].level).or_default() += 1;
            }
        }
        println!("seed {seed}: {} rooms, {spawned} monsters, {} objects, waypoints {waypoints:?}", world.rooms.len(), world.objects.len());
        assert!(spawned > 0, "seed {seed}");
        assert_eq!(
            waypoints,
            BTreeMap::from([
                (LUT_GHOLEIN, 1),
                (0x2a, 1),
                (0x2b, 1),
                (0x2c, 1),
                (0x2e, 1),
                (0x30, 1),
                (0x34, 1),
                (0x39, 1),
                (0x4a, 1),
            ]),
            "seed {seed}"
        );
    }
}

/// Warriv uses a town start. Waypoint trips enter the waypoint room with spawn type 0 in the Dry
/// Hills, Far Oasis and Lost City, or 0xd in the Canyon of the Magi.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act2_spawn_unit_reaches_the_town_and_the_waypoint_levels() {
    let mut data = installed();
    for seed in [0, 1] {
        let (source, stage) = WorldSource::generate_act2(&mut data, seed).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        for (level, masks) in [(LUT_GHOLEIN, 0), (0x2a, 0), (0x2b, 0), (0x2c, 0), (0x2e, 0xd)] {
            let (room, point) = world
                .init_level(&mut map, level, masks, 2)
                .unwrap_or_else(|e| panic!("seed {seed} level {level:#x}: {e}"))
                .unwrap_or_else(|| panic!("seed {seed} level {level:#x}: no spawn room"));
            assert_eq!(world.rooms[room].level, level, "seed {seed}");
            assert!(world.rooms[room].contains_subtile(point), "seed {seed} level {level:#x}");
            println!("seed {seed} level {level:#x}: room {room} at {point:?}");
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn canyon_monster_placement_checks_the_preset_entry_beyond_the_waypoint_radius() {
    use super::generated::COMMITTED_MAP_SEED;
    use crate::seed::Seed;

    const CANYON: i32 = 0x2e;
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let (waypoint, _) = world.init_level(&mut map, CANYON, 0xd, 2).unwrap().unwrap();
    let [x, y] = world.rooms[waypoint].origin;
    let (points, seed) = &source.level_spawn_points[&CANYON];
    assert!(points.contains(&[x + 6, y + 6, 11]));
    let room = world.rooms.iter().position(|r| r.level == CANYON && r.origin == [x + 8, y + 8]).unwrap();
    world.init_room_ex(&mut map, room).unwrap();

    // Both candidates clear the waypoint room center. Their squared distances from
    // the preset entry are 2440 and 4145, on opposite sides of the 3800 limit.
    let mut expected = seed.clone();
    for (high, allowed) in [(31, false), (36, true)] {
        assert_eq!(world.population.pack_room_for_test(room, Seed::from_words(0, high)).unwrap(), allowed);
        expected.draw();
        assert_eq!(world.population.level_spawn_seed(CANYON), &expected);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act2_indoor_portal_spawns_use_the_preset_and_only_draw_for_a_match() {
    use super::{free_coords, generated::COMMITTED_MAP_SEED, portal::PLAYER_SIZE};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    // The cellar and Duriel's Lair request type zero and fall back to the first marker.
    // The Sanctuary requests the marker's exact type, drawing even for a single match.
    for (level, spawn_type) in [(54, 0), (73, 0), (74, 11)] {
        let (points, seed) = &source.level_spawn_points[&level];
        let &[[x, y, 11]] = points.as_slice() else { panic!("level {level} markers: {points:?}") };
        let mut expected = seed.clone();
        if spawn_type == 11 {
            expected.draw();
        }
        let (room, at) = world.init_level(&mut map, level, spawn_type, PLAYER_SIZE).unwrap().unwrap();
        assert_eq!(world.rooms[room].level, level);
        assert!(world.rooms[room].contains_subtile(at));
        let mut landing = [x * 5 + 3, y * 5 + 3];
        let marker = world.rooms.iter().position(|r| r.level == level && r.contains_subtile(landing)).unwrap();
        free_coords::with_neighbour_rooms(&map, Some(marker), &mut landing, PLAYER_SIZE, 0x1c09, false).unwrap();
        assert_eq!(at, landing, "level {level}");
        assert_eq!(world.population.level_spawn_seed(level), &expected, "level {level}");
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn town_portal_draws_restart_only_after_the_town_level_retires() {
    use super::{free_coords, generated::COMMITTED_MAP_SEED, portal::PLAYER_SIZE};
    use crate::{egress::frame::Game, monster::live::Area};

    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (rules, classes) = world.roster_rules().unwrap();
    let mut area = Area::with_map(rules, classes, &Game::default(), &[], &[], world.region(), world.map.take().unwrap());
    let mut join = || {
        let (room, _) = world.init_level(area.map_mut(), LUT_GHOLEIN, 0, PLAYER_SIZE).unwrap().unwrap();
        world.swap_active(area.map_mut(), None, Some(room)).unwrap();
        room
    };
    let first = join();
    let second = join();
    let after_joins = world.town_level_seed.clone();
    let mut expected = source.town.plan.post_room_seed.clone();
    assert_ne!(after_joins, expected);

    // A client anywhere in the Rocky Waste still keeps the town level active.
    let waste = world.rooms.iter().position(|r| r.level == 41).unwrap();
    let sewers = world.rooms.iter().position(|r| r.level == 49).unwrap();
    world.swap_active(area.map_mut(), Some(first), Some(waste)).unwrap();
    world.swap_active(area.map_mut(), Some(second), Some(sewers)).unwrap();
    for frame in 1..=242 {
        world.cleanup_idle_rooms(&mut area, frame).unwrap();
    }
    assert_eq!(world.town_level_seed, after_joins);

    // A held room vetoes the first level sweep. Removing it allows retirement only
    // after ten further countdown ticks and the following sweep.
    world.swap_active(area.map_mut(), Some(waste), Some(sewers)).unwrap();
    world.init_room_ex(area.map_mut(), first).unwrap();
    world.portal_hold[first] = true;
    for frame in 243..=363 {
        world.cleanup_idle_rooms(&mut area, frame).unwrap();
    }
    assert!(world.activation.is_allocated(first));
    world.portal_hold[first] = false;
    for frame in 364..484 {
        world.cleanup_idle_rooms(&mut area, frame).unwrap();
    }
    assert!(!world.activation.is_allocated(first));
    assert_eq!(world.town_level_seed, after_joins);
    world.cleanup_idle_rooms(&mut area, 484).unwrap();
    assert_eq!(world.town_level_seed, expected);

    let markers: Vec<_> = world.town_spawn_points().iter().filter(|p| p.spawn_type == 11).map(|p| p.tile).collect();
    assert!(markers.len() > 1);
    for _ in 0..2 {
        let tile = markers[expected.draw_below(markers.len() as i32) as usize];
        let marker = world.town_room_of_tile(tile).unwrap();
        let mut landing = tile.map(|v| v * 5 + 3);
        let (_, at) = world.init_level(area.map_mut(), LUT_GHOLEIN, 11, 3).unwrap().unwrap();
        free_coords::with_neighbour_rooms(area.map(), Some(marker), &mut landing, 3, 0x1c09, false).unwrap();
        assert_eq!(at, landing);
        assert_eq!(world.town_level_seed, expected);
    }
}

/// On the committed map, arrival from the Rogue Encampment uses spawn type 0xd and searches Lut
/// Gholein with mask 0x1c89 and increment 5. The Dry Hills use type 0 and relocation mask 0x1c09.
/// Placement draws from the act seed after both tomb selections.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn the_act_tour_waypoint_arrivals_land_at_the_reference_positions() {
    use super::{free_coords, generated::COMMITTED_MAP_SEED, portal::PLAYER_SIZE};
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();

    let (room, mut town) = world.init_level(&mut map, LUT_GHOLEIN, 0xd, PLAYER_SIZE).unwrap().expect("a Lut Gholein spawn room");
    free_coords::with_increment(&map, Some(room), &mut town, PLAYER_SIZE, 0x1c89, 5).expect("free coordinates in Lut Gholein");

    let (room, mut dry_hills) = world.init_level(&mut map, 0x2a, 0, PLAYER_SIZE).unwrap().expect("a Dry Hills spawn room");
    free_coords::with_neighbour_rooms(&map, Some(room), &mut dry_hills, PLAYER_SIZE, 0x1c09, false)
        .expect("free coordinates in the Dry Hills");

    println!("Lut Gholein {town:?}, Dry Hills {dry_hills:?}");
    assert_eq!((town, dry_hills), ([5068, 5083], [4658, 4458]));
}

mod act_change {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;

    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

    use super::super::{
        generated::{COMMITTED_MAP_SEED, LUT_GHOLEIN, TOWN_LEVEL, World, WorldSource},
        host::{NextAct, PortalStep, WorldHost, serve_world_acts},
        object_ops::{enable_waypoint, new_waypoints, operate},
        tests::{GAME, Planner, WALKER_INTRO, installed, logon, path_to, plan, run_to, start, waypoints, world_client},
    };
    use crate::preset_resources::act1_town::moor_border::room_population::MONSTER;
    use crate::quest::{qs, real};

    const WARRIV_ACT1: i32 = 0x9b;
    const PLAYER_GUID: u32 = 1;
    /// High word of the initial game seed, sent as the object seed in 0x03.
    const INIT_SEED_HIGH: u32 = 0x0451_7a2c;
    /// The 0x03 commands the client sends per Act II walk (the route's legs, the last repeated).
    const LEGS: usize = 48;
    /// The waypoint trips after Lut Gholein: the Dry Hills, the Far Oasis, the Lost City and the
    /// Canyon of the Magi.
    const TRIPS: [i32; 4] = [0x2a, 0x2b, 0x2c, 0x2e];

    /// The planner's view of a room set: every room realized, no units.
    fn planner_of(world: &mut World<'_>, start: [i32; 2]) -> Planner {
        world.stamp_all_near = true;
        let mut map = world.map.take().unwrap();
        let mut previous = None;
        for room in 0..world.rooms.len() {
            world.swap_active(&mut map, previous, Some(room)).unwrap();
            previous = Some(room);
        }
        Planner {
            map,
            level_of: world.rooms.iter().map(|room| room.level).collect(),
            town_count: world.town_count,
            near: (0..world.rooms.len()).map(|room| world.near(room).to_vec()).collect(),
            start,
        }
    }

    /// Waypoint subtile and interaction bounds (x0, y0, x1, y1).
    #[derive(Clone, Copy, Debug)]
    struct Waypoint {
        level: i32,
        at: [i32; 2],
        area: [i32; 4],
    }

    /// Every room of a copy of the act populated: the waypoint of each level.
    fn act_waypoints(source: &WorldSource, stage: crate::preset_resources::act1_town::moor_border::room_tiles::MoorTileStage) -> Vec<Waypoint> {
        let mut world = World::new(source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        world.add_players(1);
        let mut old = None;
        for room in 0..world.rooms.len() {
            world.swap_active(&mut map, old, Some(room)).unwrap();
            old = Some(room);
            world.init_new_rooms(&mut map).unwrap();
        }
        world
            .objects
            .iter()
            .filter(|object| object.shape.operate == operate::WAYPOINT)
            .map(|object| {
                let [sx, sy] = object.shape.size;
                let [ox, oy] = [object.position[0] - sx / 2, object.position[1] - sy / 2];
                Waypoint { level: world.rooms[object.room].level, at: object.position, area: [ox - 1, oy - 1, ox + sx + 1, oy + sy + 1] }
            })
            .collect()
    }

    /// The route's 0x03 targets from `from` to the nearest reachable cell of the waypoint's box,
    /// padded to [`LEGS`] with the goal.
    fn route(planner: &Planner, from: [i32; 2], waypoint: &Waypoint) -> Vec<[i32; 2]> {
        let tree = planner.bfs(from);
        let [x0, y0, x1, y1] = waypoint.area;
        let goal = *tree
            .iter()
            .filter(|(at, _)| (x0..=x1).contains(&at[0]) && (y0..=y1).contains(&at[1]))
            .min_by_key(|&(at, &(_, depth))| (depth, *at))
            .unwrap_or_else(|| panic!("no reachable cell beside the waypoint of level {:#x} from {from:?}", waypoint.level))
            .0;
        let mut legs = waypoints(&path_to(&tree, goal));
        assert!(legs.len() <= LEGS, "{} legs to the waypoint of level {:#x}", legs.len(), waypoint.level);
        legs.resize(LEGS, goal);
        legs
    }

    /// The scripted client: the Act I script, the 0x38 to Warriv once it is assigned, then in
    /// Act II per trip the walk to the level's waypoint (from the position of its 0x15), the 0x13
    /// once the waypoint reached it and the 0x49 to the next level on its 0x63.
    fn act_client(mut wire: TcpStream, script: Vec<u8>, planner: Planner, waypoints: Vec<Waypoint>) -> Vec<u8> {
        wire.write_all(&script).unwrap();
        let mut received = Vec::new();
        let mut parsed = 2;
        let mut menu = false;
        let mut in_act2 = false;
        let mut leg = 0usize;
        let mut routed = false;
        let mut operated = false;
        let mut seen: HashMap<[i32; 2], u32> = HashMap::new();
        let levels: Vec<i32> = std::iter::once(LUT_GHOLEIN).chain(TRIPS).collect();
        let target = |leg: usize| *waypoints.iter().find(|w| w.level == levels[leg]).expect("a waypoint per level");
        let mut chunk = vec![0u8; 1 << 16];
        loop {
            let read = wire.read(&mut chunk).unwrap();
            if read == 0 {
                break;
            }
            received.extend_from_slice(&chunk[..read]);
            while received.len() > parsed {
                let size = match s2c_frame_len(&received[parsed..]) {
                    FrameLen::Complete(size) if parsed + size <= received.len() => size,
                    FrameLen::Complete(_) | FrameLen::Incomplete => break,
                    FrameLen::Unsupported => panic!("unframable server packet {:02x?}", &received[parsed..received.len().min(parsed + 16)]),
                };
                let packet = received[parsed..parsed + size].to_vec();
                parsed += size;
                let Ok(message) = ServerMessage::decode(&packet) else { continue };
                let mut operate_now = false;
                match message {
                    ServerMessage::AssignNpc(npc) if i32::from(npc.class_id) == WARRIV_ACT1 && !menu => {
                        menu = true;
                        let mut reply = vec![0x38];
                        reply.extend_from_slice(&0u32.to_le_bytes());
                        reply.extend_from_slice(&npc.unit_id.to_le_bytes());
                        reply.extend_from_slice(&0u32.to_le_bytes());
                        wire.write_all(&reply).unwrap();
                    }
                    ServerMessage::LoadAct(load) if load.act == 1 => in_act2 = true,
                    ServerMessage::Reassign(reassign)
                        if in_act2 && leg < levels.len() - 1 && !routed && reassign.unit_type == 0 && reassign.unit_id == PLAYER_GUID =>
                    {
                        routed = true;
                        let from = [i32::from(reassign.x), i32::from(reassign.y)];
                        let mut runs = Vec::new();
                        for point in route(&planner, from, &target(leg)) {
                            runs.extend(run_to(point[0] as u16, point[1] as u16));
                        }
                        wire.write_all(&runs).unwrap();
                        operate_now = true;
                    }
                    ServerMessage::WorldObject(object) if in_act2 && object.unit_type == 2 => {
                        seen.insert([i32::from(object.x), i32::from(object.y)], object.unit_id);
                        operate_now = true;
                    }
                    ServerMessage::WaypointMenu(_) if in_act2 && routed && operated => {
                        // Waypoint request (0x49) with waypoint GUID and destination level.
                        let guid = seen[&target(leg).at];
                        let mut reply = vec![0x49];
                        reply.extend_from_slice(&guid.to_le_bytes());
                        reply.extend_from_slice(&(levels[leg + 1] as u32).to_le_bytes());
                        wire.write_all(&reply).unwrap();
                        leg += 1;
                        routed = false;
                        operated = false;
                    }
                    _ => {}
                }
                if operate_now && routed && !operated && let Some(&guid) = seen.get(&target(leg).at) {
                    operated = true;
                    let mut reply = vec![0x13];
                    reply.extend_from_slice(&2u32.to_le_bytes());
                    reply.extend_from_slice(&guid.to_le_bytes());
                    wire.write_all(&reply).unwrap();
                }
            }
        }
        received
    }

    fn split(stream: &[u8]) -> Vec<(u8, Vec<u8>)> {
        let mut rest = &stream[2..];
        let mut out = Vec::new();
        while !rest.is_empty() {
            let FrameLen::Complete(size) = s2c_frame_len(rest) else { panic!("unsplittable server packet") };
            out.push((rest[0], rest[..size].to_vec()));
            rest = &rest[size..];
        }
        out
    }

    /// Over TCP, Warriv's menu (0x38) hides the old rooms and sends state 5, town entry (0x03),
    /// environment (0x53) and Lut Gholein reveals. State 4 follows once nearby rooms are active.
    /// The client then tours the four desert waypoints.
    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn warriv_takes_the_client_to_lut_gholein_and_the_act2_waypoints() {
        let act1_planner = plan();
        let mut data = installed();
        let (source, stage) = WorldSource::load(&mut data).unwrap();
        let (act2, act2_stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
        // Warriv's subtile in a populated copy of Act I.
        let warriv = {
            let (probe, _) = super::super::object_ops_tests::populated_world(&source, WorldSource::load(&mut data).unwrap().1);
            probe
                .population
                .units
                .iter()
                .find(|unit| unit.kind == MONSTER && unit.class == WARRIV_ACT1)
                .map(|unit| unit.position)
                .expect("Warriv in the Rogue Encampment population")
        };
        let act2_waypoints = act_waypoints(&act2, WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap().1);
        let mut act2_probe = World::new(&act2, WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap().1, start(), GAME).unwrap();
        let act2_planner = planner_of(&mut act2_probe, act2.start.subtile);
        drop(act2_probe);
        // The Act I walk: to the nearest reachable cell within 0x30 of Warriv on each axis.
        let tree = act1_planner.bfs(act1_planner.start);
        let near = |at: &[i32; 2]| (at[0] - warriv[0]).abs() <= 0x30 && (at[1] - warriv[1]).abs() <= 0x30;
        let goal = *tree.iter().filter(|(at, _)| near(at)).min_by_key(|&(at, &(_, depth))| (depth, *at)).expect("a cell near Warriv").0;
        let act1_walk = if goal == act1_planner.start { Vec::new() } else { waypoints(&path_to(&tree, goal)) };

        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        // Restore the destination waypoints as enabled.
        let mut words = new_waypoints();
        for level in TRIPS {
            enable_waypoint(&mut words, world.waypoint_id(level).expect("a waypoint id"));
        }
        world.set_waypoints(0, words);
        let mut walker = world_client(1, b"Walker", act1_planner.start, act1_walk.len(), WALKER_INTRO);
        // The quest record: SistersToTheSlaughter completed.
        let mut record = vec![0u16; 48];
        record[usize::from(real::ANDARIEL)] |= 1 << qs::COMPLETED;
        walker.client.quest_record = record;
        walker.portal = vec![PortalStep::Menu { class: WARRIV_ACT1 }];
        for _ in TRIPS {
            walker.portal.extend(std::iter::repeat_n(PortalStep::Run, LEGS));
            walker.portal.extend([PortalStep::Operate, PortalStep::Waypoint]);
        }
        let config = WorldHost { clients: vec![walker], frames: 3000, quests: None };
        let mut script = logon(b"Walker");
        for point in &act1_walk {
            script.extend(run_to(point[0] as u16, point[1] as u16));
        }
        let next = NextAct { source: &act2, stage: act2_stage, start: start(), init_seed: (COMMITTED_MAP_SEED, INIT_SEED_HIGH) };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (stream, report) = thread::scope(|scope| {
            let wire = TcpStream::connect(address).unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(900))).unwrap();
            let client = scope.spawn(move || act_client(wire, script, act2_planner, act2_waypoints));
            let report = serve_world_acts(&listener, &config, world, Some(next)).unwrap();
            (client.join().unwrap(), report)
        });
        let summary = format!("portal {:#?}\nact changes {:?}\nwalks {}", report.portal, report.act_changes, report.walks.len());
        // The menu warped the client once, into Lut Gholein.
        assert_eq!(report.portal[0].step, PortalStep::Menu { class: WARRIV_ACT1 }, "{summary}");
        assert!(report.portal[0].outcome.starts_with("Warriv: ClientWarpToAct to level 40 "), "{summary}");
        assert_eq!(report.act_changes.len(), 1, "{summary}");
        let warp = &report.act_changes[0];
        assert_eq!(report.rooms[warp.room].0, LUT_GHOLEIN, "{summary}");
        assert!(!warp.hidden.is_empty(), "{summary}");
        let reveal = &report.changes[warp.first_change];
        assert_eq!((reveal.old, reveal.new), (None, warp.room), "{summary}");
        // Each trip operated the level's waypoint and travelled to the next level.
        let travels: Vec<&str> = report.portal.iter().filter(|p| p.step == PortalStep::Waypoint).map(|p| p.outcome.as_str()).collect();
        assert_eq!(travels.len(), TRIPS.len(), "{summary}");
        for (outcome, level) in travels.iter().zip(TRIPS) {
            assert!(outcome.starts_with(&format!("to level {level} ")), "{summary}");
        }
        for change in &report.changes[warp.first_change..] {
            assert!(report.rooms[change.new].0 == LUT_GHOLEIN || TRIPS.contains(&report.rooms[change.new].0), "{summary}");
        }
        assert!(report.changes.iter().any(|c| c.level_entry.is_some_and(|(_, to)| to == 0x2e)), "{summary}");

        let ready = assert_act_load(&stream, &report, &summary, None);
        println!("{summary}\nWarriv at {warriv:?}, Act I walk {} legs; 0x04 {} packets after the 0x03", act1_walk.len(), ready);
    }

    /// Check the transition to Lut Gholein and return packets from act entry (0x03) through
    /// readiness (0x04). Room hides precede 0x05. The new environment (0x53) precedes reveals
    /// (0x07). Count hides back to the last reveal, state command or window packet so earlier
    /// walking updates are excluded.
    fn assert_act_load(stream: &[u8], report: &super::super::host::WorldReport, summary: &str, window: Option<u8>) -> usize {
        let warp = &report.act_changes[0];
        let packets = split(stream);
        let load = packets.iter().position(|(op, _)| *op == 0x03).expect("a 0x03 NEWACT");
        assert_eq!(packets[load - 1].1, vec![0x05], "the state command 5 precedes the 0x03");
        let Ok(ServerMessage::LoadAct(new_act)) = ServerMessage::decode(&packets[load].1) else { panic!("0x03 decodes") };
        assert_eq!((new_act.act, new_act.game_seed, new_act.town_area, new_act.object_seed), (1, COMMITTED_MAP_SEED, LUT_GHOLEIN as u16, INIT_SEED_HIGH));
        let Ok(ServerMessage::ActTimer(timer)) = ServerMessage::decode(&packets[load + 1].1) else { panic!("the 0x53 follows the 0x03") };
        let fresh = crate::act_environment::ActEnvironment::new().time_of_day();
        assert_eq!((timer.index, timer.ticks, timer.eclipse != 0), (fresh.cycle_index, fresh.ticks, fresh.eclipse));
        let hides = packets[..load - 1].iter().rev().take_while(|(op, _)| *op != 0x07 && *op != 0x04 && Some(*op) != window).filter(|(op, _)| *op == 0x08).count();
        assert_eq!(hides, warp.hidden.len(), "every old room's 0x08 precedes the state command");
        let Ok(ServerMessage::RoomAdd(first)) = ServerMessage::decode(&packets[load + 2].1) else { panic!("a room reveal follows the 0x53: {:02x?}", packets[load + 2].1) };
        assert_eq!(i32::from(first.area), LUT_GHOLEIN);
        let ready = packets[load..].iter().position(|(op, p)| *op == 0x04 && p.len() == 1).expect("the state command 4 after the act change");
        assert!(ready > 2);
        let in_town_rooms = packets[load..load + ready].iter().filter(|(op, _)| *op == 0x07).count();
        assert_eq!(in_town_rooms, report.changes[warp.first_change].revealed.len(), "{summary}");
        ready
    }

    /// Take the Rogue Encampment waypoint to Lut Gholein over TCP. Spawn type 0xd selects the
    /// destination room before the final position search.
    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn the_rogue_encampment_waypoint_takes_the_client_to_lut_gholein() {
        let planner = plan();
        let mut data = installed();
        let (source, stage) = WorldSource::load(&mut data).unwrap();
        let (act2, act2_stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
        let waypoint = *act_waypoints(&source, WorldSource::load(&mut data).unwrap().1)
            .iter()
            .find(|w| w.level == TOWN_LEVEL)
            .expect("the Rogue Encampment waypoint");
        let tree = planner.bfs(planner.start);
        let [x0, y0, x1, y1] = waypoint.area;
        let goal = *tree
            .iter()
            .filter(|(at, _)| (x0..=x1).contains(&at[0]) && (y0..=y1).contains(&at[1]))
            .min_by_key(|&(at, &(_, depth))| (depth, *at))
            .expect("a reachable cell beside the Rogue Encampment waypoint")
            .0;
        let legs = waypoints(&path_to(&tree, goal));
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut words = new_waypoints();
        enable_waypoint(&mut words, world.waypoint_id(LUT_GHOLEIN).expect("the Lut Gholein waypoint id"));
        world.set_waypoints(0, words);
        let mut walker = world_client(1, b"Walker", planner.start, legs.len(), WALKER_INTRO);
        walker.portal = vec![PortalStep::Operate, PortalStep::Waypoint];
        let config = WorldHost { clients: vec![walker], frames: 700 + 24 * legs.len() as u32, quests: None };
        let mut script = logon(b"Walker");
        for point in &legs {
            script.extend(run_to(point[0] as u16, point[1] as u16));
        }
        let next = NextAct { source: &act2, stage: act2_stage, start: start(), init_seed: (COMMITTED_MAP_SEED, INIT_SEED_HIGH) };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (stream, report) = thread::scope(|scope| {
            let mut wire = TcpStream::connect(address).unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(900))).unwrap();
            let client = scope.spawn(move || {
                wire.write_all(&script).unwrap();
                let (mut received, mut parsed, mut operated, mut took) = (Vec::new(), 2, None, false);
                let mut chunk = vec![0u8; 1 << 16];
                loop {
                    let read = wire.read(&mut chunk).unwrap();
                    if read == 0 {
                        break;
                    }
                    received.extend_from_slice(&chunk[..read]);
                    while received.len() > parsed {
                        let size = match s2c_frame_len(&received[parsed..]) {
                            FrameLen::Complete(size) if parsed + size <= received.len() => size,
                            FrameLen::Complete(_) | FrameLen::Incomplete => break,
                            FrameLen::Unsupported => panic!("unframable server packet"),
                        };
                        let packet = received[parsed..parsed + size].to_vec();
                        parsed += size;
                        match ServerMessage::decode(&packet) {
                            Ok(ServerMessage::WorldObject(object))
                                if object.unit_type == 2 && operated.is_none() && [i32::from(object.x), i32::from(object.y)] == waypoint.at =>
                            {
                                operated = Some(object.unit_id);
                                let mut reply = vec![0x13];
                                reply.extend_from_slice(&2u32.to_le_bytes());
                                reply.extend_from_slice(&object.unit_id.to_le_bytes());
                                wire.write_all(&reply).unwrap();
                            }
                            Ok(ServerMessage::WaypointMenu(_)) if !took => {
                                took = true;
                                let mut reply = vec![0x49];
                                reply.extend_from_slice(&operated.expect("the waypoint was operated").to_le_bytes());
                                reply.extend_from_slice(&(LUT_GHOLEIN as u32).to_le_bytes());
                                wire.write_all(&reply).unwrap();
                            }
                            _ => {}
                        }
                    }
                }
                received
            });
            let report = serve_world_acts(&listener, &config, world, Some(next)).unwrap();
            (client.join().unwrap(), report)
        });
        let summary = format!("portal {:#?}\nact changes {:?}", report.portal, report.act_changes);
        let travel = report.portal.iter().find(|p| p.step == PortalStep::Waypoint).expect("a waypoint step");
        assert!(travel.outcome.starts_with("ClientWarpToAct to level 40 "), "{summary}");
        assert!(travel.outcome.contains("; to level 40 "), "{summary}");
        assert_eq!(report.act_changes.len(), 1, "{summary}");
        let warp = &report.act_changes[0];
        assert_eq!(report.rooms[warp.room].0, LUT_GHOLEIN, "{summary}");
        assert!(!warp.hidden.is_empty(), "{summary}");
        let reveal = &report.changes[warp.first_change];
        assert_eq!((reveal.old, reveal.new), (None, warp.room), "{summary}");
        let ready = assert_act_load(&stream, &report, &summary, Some(0x63));
        println!("{summary}\nwaypoint walk {} legs; 0x04 {} packets after the 0x03", legs.len(), ready);
    }
}
