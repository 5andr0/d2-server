//! Act III room population and travel through Meshif and cross-act waypoints over TCP.

use std::collections::BTreeMap;

use super::{
    generated::{ACT3_MAZE_LEVELS, ACT3_WILD_LEVELS, KURAST_DOCKTOWN, World, WorldSource},
    object_ops::operate,
    tests::{GAME, installed, start},
};

/// Populate each room as allocated for seeds 0..4. Kurast Docks and outdoor levels 0x4c..=0x53 each
/// have one waypoint except Kurast Causeway (0x52), which has none.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn every_room_of_act3_populates_with_its_waypoints() {
    let mut data = installed();
    for seed in 0..4 {
        let (source, stage) = WorldSource::generate_act3(&mut data, seed).unwrap_or_else(|e| panic!("seed {seed}: {e}"));
        assert_eq!(source.plains_error, None, "seed {seed}");
        let levels: Vec<i32> = source.wild_levels.iter().map(|level| level.id).collect();
        let expected: Vec<i32> = ACT3_WILD_LEVELS.into_iter().chain(ACT3_MAZE_LEVELS).collect();
        assert_eq!(levels, expected, "seed {seed}");
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        assert_eq!(world.town_level, KURAST_DOCKTOWN);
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
        println!(
            "seed {seed}: {} rooms, {spawned} monsters, {} objects, {} unported inits, waypoints {waypoints:?}",
            world.rooms.len(),
            world.objects.len(),
            world.population.unported.len(),
        );
        assert!(spawned > 0, "seed {seed}");
        assert_eq!(
            waypoints,
            BTreeMap::from([
                (KURAST_DOCKTOWN, 1),
                (0x4c, 1),
                (0x4d, 1),
                (0x4e, 1),
                (0x4f, 1),
                (0x50, 1),
                (0x51, 1),
                (0x53, 1),
                (0x65, 1),
            ]),
            "seed {seed}"
        );
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn durance_monster_placement_and_travel_share_the_preset_entry() {
    const DURANCE: i32 = 0x66;
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, super::generated::COMMITTED_MAP_SEED).unwrap();
    let (points, seed) = &source.level_spawn_points[&DURANCE];
    let &[[x, y, 11]] = points.as_slice() else { panic!("Durance entry markers: {points:?}") };
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let room = world.rooms.iter().position(|r| r.level == DURANCE && r.contains_subtile([x * 5, y * 5])).unwrap();
    world.init_room_ex(&mut map, room).unwrap();
    map.rooms[room].cells.fill(0);

    // The entire entry room is close to the marker but outside the stairs' exclusion
    // radius. Each attempt draws two coordinates and one marker, then skips the probe.
    let mut room_seed = world.population.active(room).unwrap().seed.clone();
    let mut level_seed = seed.clone();
    for _ in 0..20 {
        room_seed.draw();
        room_seed.draw();
        level_seed.draw();
    }
    let (leader, spawns) = world.spawn_room_unique_pack(&mut map, room, 216).unwrap();
    assert!(leader.is_none() && spawns.is_empty());
    assert_eq!(world.population.active(room).unwrap().seed, room_seed);
    assert_eq!(world.population.level_spawn_seed(DURANCE), &level_seed);

    assert_eq!(world.act_spawn_room(&mut map, DURANCE, 11).unwrap(), room);
    level_seed.draw();
    assert_eq!(world.population.level_spawn_seed(DURANCE), &level_seed);
}

/// Compare arrivals at Kurast Docks via Meshif and waypoint (0xd), then check the outdoor waypoint
/// levels with position 0.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn act3_spawn_unit_reaches_the_town_and_the_waypoint_levels() {
    let mut data = installed();
    for seed in [0, 1] {
        let (source, stage) = WorldSource::generate_act3(&mut data, seed).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        for (level, masks) in [
            (KURAST_DOCKTOWN, 0),
            (KURAST_DOCKTOWN, 0xd),
            (0x4c, 0),
            (0x4d, 0),
            (0x4e, 0),
            (0x4f, 0),
            (0x50, 0),
            (0x51, 0),
            (0x53, 0),
        ] {
            let (room, point) = world
                .init_level(&mut map, level, masks, 2)
                .unwrap_or_else(|e| panic!("seed {seed} level {level:#x} mask {masks:#x}: {e}"))
                .unwrap_or_else(|| panic!("seed {seed} level {level:#x}: no spawn room"));
            assert_eq!(world.rooms[room].level, level, "seed {seed}");
            assert!(world.rooms[room].contains_subtile(point), "seed {seed} level {level:#x}");
            println!("seed {seed} level {level:#x} mask {masks:#x}: room {room} at {point:?}");
        }
    }
}

mod act_change {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::Duration;

    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};

    use super::super::{
        generated::{COMMITTED_MAP_SEED, KURAST_DOCKTOWN, LUT_GHOLEIN, TOWN_LEVEL, World, WorldSource},
        host::{NextAct, PortalStep, WorldHost, serve_world_multi_acts},
        object_ops::{enable_waypoint, new_waypoints, operate},
        tests::{GAME, Planner, WALKER_INTRO, installed, logon, path_to, plan, run_to, start, waypoints, world_client},
    };
    use crate::preset_resources::act1_town::moor_border::room_population::MONSTER;
    use crate::quest::{qs, real};

    const MESHIF_ACT2: i32 = 0xd2;
    const PLAYER_GUID: u32 = 1;
    const INIT_SEED_HIGH: u32 = 0x0451_7a2c;
    const LEGS: usize = 64;
    /// All seven generated Act III outdoor waypoint destinations.
    const TRIPS: [i32; 7] = [0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x53];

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

    #[derive(Clone, Copy, Debug)]
    struct Waypoint {
        level: i32,
        at: [i32; 2],
        area: [i32; 4],
    }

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

    /// Meshif's menu in Lut Gholein (`0xd2` -> Kurast Docks `0x4b`) followed by touring all seven
    /// generated Act III outdoor waypoints (`0x4c..=0x51`, `0x53`) over TCP.
    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn meshif_takes_the_client_to_kurast_docks_and_the_act3_waypoints() {
        let mut data = installed();
        let (act2, act2_stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
        let (act3, act3_stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
        // Find the Lut Gholein start and Meshif's subtile.
        let (act2_start, meshif, act2_planner) = {
            let mut probe = World::new(&act2, WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap().1, start(), GAME).unwrap();
            let mut map = probe.map.take().unwrap();
            let (_, start_pt) = probe.init_level(&mut map, LUT_GHOLEIN, 0, 2).unwrap().unwrap();
            probe.map = Some(map);
            let planner = planner_of(&mut probe, start_pt);
            let mut pop = World::new(&act2, WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap().1, start(), GAME).unwrap();
            let mut map2 = pop.map.take().unwrap();
            let mut prev = None;
            for r in 0..pop.town_count {
                pop.swap_active(&mut map2, prev, Some(r)).unwrap();
                pop.init_new_rooms(&mut map2).unwrap();
                prev = Some(r);
            }
            let pos = pop
                .population
                .units
                .iter()
                .find(|u| u.kind == MONSTER && u.class == MESHIF_ACT2)
                .map(|u| u.position)
                .expect("Meshif in Lut Gholein population");
            (start_pt, pos, planner)
        };
        let act3_waypoints = act_waypoints(&act3, WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap().1);
        let mut act3_probe = World::new(&act3, WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap().1, start(), GAME).unwrap();
        let act3_planner = planner_of(&mut act3_probe, act3.start.subtile);
        drop(act3_probe);

        let tree = act2_planner.bfs(act2_start);
        let goal = *tree
            .keys()
            .min_by_key(|at| (at[0] - meshif[0]).pow(2) + (at[1] - meshif[1]).pow(2))
            .expect("a cell near Meshif");
        let act2_walk = if goal == act2_start { Vec::new() } else { waypoints(&path_to(&tree, goal)) };

        let mut world = World::new(&act2, act2_stage, start(), GAME).unwrap();
        let mut words = new_waypoints();
        for level in TRIPS {
            enable_waypoint(&mut words, world.waypoint_id(level).expect("Act III waypoint id"));
        }
        world.set_waypoints(0, words);
        let mut walker = world_client(1, b"Walker", act2_start, act2_walk.len(), WALKER_INTRO);
        let mut record = vec![0u16; 48];
        record[usize::from(real::TOMBS)] |= 1 << qs::COMPLETED;
        walker.client.quest_record = record;
        walker.portal = vec![PortalStep::Menu { class: MESHIF_ACT2 }];
        for _ in TRIPS {
            walker.portal.extend(std::iter::repeat_n(PortalStep::Run, LEGS));
            walker.portal.extend([PortalStep::Operate, PortalStep::Waypoint]);
        }
        let config = WorldHost { clients: vec![walker], frames: 5000, quests: None };
        let mut script = logon(b"Walker");
        for point in &act2_walk {
            script.extend(run_to(point[0] as u16, point[1] as u16));
        }
        let next = NextAct { source: &act3, stage: act3_stage, start: start(), init_seed: (COMMITTED_MAP_SEED, INIT_SEED_HIGH) };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (stream, report) = thread::scope(|scope| {
            let wire = TcpStream::connect(address).unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(900))).unwrap();
            let client = scope.spawn(move || {
                let mut wire = wire;
                wire.write_all(&script).unwrap();
                let mut received = Vec::new();
                let mut parsed = 2;
                let mut menu = false;
                let mut in_act3 = false;
                let mut leg = 0usize;
                let mut routed = false;
                let mut operated = false;
                let mut seen: HashMap<[i32; 2], u32> = HashMap::new();
                let levels: Vec<i32> = std::iter::once(KURAST_DOCKTOWN).chain(TRIPS).collect();
                let target = |leg: usize| *act3_waypoints.iter().find(|w| w.level == levels[leg]).expect("a waypoint per level");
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
                        let Ok(message) = ServerMessage::decode(&packet) else { continue };
                        let mut operate_now = false;
                        match message {
                            ServerMessage::AssignNpc(npc) if i32::from(npc.class_id) == MESHIF_ACT2 && !menu => {
                                menu = true;
                                let mut reply = vec![0x38];
                                reply.extend_from_slice(&0u32.to_le_bytes());
                                reply.extend_from_slice(&npc.unit_id.to_le_bytes());
                                reply.extend_from_slice(&0u32.to_le_bytes());
                                wire.write_all(&reply).unwrap();
                            }
                            ServerMessage::LoadAct(load) if load.act == 2 => in_act3 = true,
                            ServerMessage::Reassign(reassign)
                                if in_act3 && leg < levels.len() - 1 && !routed && reassign.unit_type == 0 && reassign.unit_id == PLAYER_GUID =>
                            {
                                routed = true;
                                let from = [i32::from(reassign.x), i32::from(reassign.y)];
                                let mut runs = Vec::new();
                                for point in route(&act3_planner, from, &target(leg)) {
                                    runs.extend(run_to(point[0] as u16, point[1] as u16));
                                }
                                wire.write_all(&runs).unwrap();
                                operate_now = true;
                            }
                            ServerMessage::WorldObject(object) if in_act3 && object.unit_type == 2 => {
                                seen.insert([i32::from(object.x), i32::from(object.y)], object.unit_id);
                                operate_now = true;
                            }
                            ServerMessage::WaypointMenu(_) if in_act3 && routed && operated => {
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
            });
            let report = serve_world_multi_acts(&listener, &config, world, vec![next]).unwrap();
            (client.join().unwrap(), report)
        });
        let summary = format!("portal {:#?}\nact changes {:?}", report.portal, report.act_changes);
        assert_eq!(report.portal[0].step, PortalStep::Menu { class: MESHIF_ACT2 }, "{summary}");
        assert!(report.portal[0].outcome.starts_with("Meshif: ClientWarpToAct to level 75 "), "{summary}");
        assert_eq!(report.act_changes.len(), 1, "{summary}");
        let travels: Vec<&str> = report.portal.iter().filter(|p| p.step == PortalStep::Waypoint).map(|p| p.outcome.as_str()).collect();
        assert_eq!(travels.len(), TRIPS.len(), "{summary}");
        for (outcome, level) in travels.iter().zip(TRIPS) {
            assert!(outcome.starts_with(&format!("to level {level} ")), "{summary}");
        }
        let packets = split(&stream);
        let load = packets.iter().position(|(op, _)| *op == 0x03).expect("0x03 NEWACT");
        assert_eq!(packets[load - 1].1, vec![0x05]);
        let Ok(ServerMessage::LoadAct(new_act)) = ServerMessage::decode(&packets[load].1) else { panic!("0x03 decodes") };
        assert_eq!((new_act.act, new_act.game_seed, new_act.town_area, new_act.object_seed), (2, COMMITTED_MAP_SEED, KURAST_DOCKTOWN as u16, INIT_SEED_HIGH));
    }

    /// Cross-act `0x49` waypoint round-trip across Acts I -> III -> II -> I over TCP (`WorldHost`).
    #[test]
    #[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
    fn cross_act_waypoints_travel_between_acts_1_2_and_3() {
        let act1_planner = plan();
        let mut data = installed();
        let (act1, act1_stage) = WorldSource::load(&mut data).unwrap();
        let (act2, act2_stage) = WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap();
        let (act3, act3_stage) = WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap();
        let (_, act1_return_stage) = WorldSource::load(&mut data).unwrap();

        let act1_wp = *act_waypoints(&act1, WorldSource::load(&mut data).unwrap().1)
            .iter()
            .find(|w| w.level == TOWN_LEVEL)
            .expect("Rogue Encampment wp");
        let act3_wp = *act_waypoints(&act3, WorldSource::generate_act3(&mut data, COMMITTED_MAP_SEED).unwrap().1)
            .iter()
            .find(|w| w.level == KURAST_DOCKTOWN)
            .expect("Kurast Docks wp");
        let act2_wp = *act_waypoints(&act2, WorldSource::generate_act2(&mut data, COMMITTED_MAP_SEED).unwrap().1)
            .iter()
            .find(|w| w.level == LUT_GHOLEIN)
            .expect("Lut Gholein wp");

        let tree = act1_planner.bfs(act1_planner.start);
        let [x0, y0, x1, y1] = act1_wp.area;
        let goal = *tree
            .iter()
            .filter(|(at, _)| (x0..=x1).contains(&at[0]) && (y0..=y1).contains(&at[1]))
            .min_by_key(|&(at, &(_, depth))| (depth, *at))
            .expect("cell beside Act I wp")
            .0;
        let act1_legs = waypoints(&path_to(&tree, goal));

        let mut world = World::new(&act1, act1_stage, start(), GAME).unwrap();
        let mut words = new_waypoints();
        for level in [TOWN_LEVEL, LUT_GHOLEIN, KURAST_DOCKTOWN] {
            enable_waypoint(&mut words, world.waypoint_id(level).unwrap());
        }
        world.set_waypoints(0, words);
        let mut walker = world_client(1, b"Walker", act1_planner.start, act1_legs.len(), WALKER_INTRO);
        // Three cross-act waypoint trips: Act I -> Act III (0x4b) -> Act II (0x28) -> Act I (0x01).
        walker.portal = vec![
            PortalStep::Operate,
            PortalStep::Waypoint,
            PortalStep::Operate,
            PortalStep::Waypoint,
            PortalStep::Operate,
            PortalStep::Waypoint,
        ];
        let config = WorldHost { clients: vec![walker], frames: 1800, quests: None };
        let mut script = logon(b"Walker");
        for point in &act1_legs {
            script.extend(run_to(point[0] as u16, point[1] as u16));
        }
        let nexts = vec![
            NextAct { source: &act3, stage: act3_stage, start: start(), init_seed: (COMMITTED_MAP_SEED, INIT_SEED_HIGH) },
            NextAct { source: &act2, stage: act2_stage, start: start(), init_seed: (COMMITTED_MAP_SEED, INIT_SEED_HIGH) },
            NextAct { source: &act1, stage: act1_return_stage, start: start(), init_seed: (COMMITTED_MAP_SEED, INIT_SEED_HIGH) },
        ];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let wps = [act1_wp.at, act3_wp.at, act2_wp.at];
        let dests = [KURAST_DOCKTOWN, LUT_GHOLEIN, TOWN_LEVEL];
        let (stream, report) = thread::scope(|scope| {
            let wire = TcpStream::connect(address).unwrap();
            wire.set_read_timeout(Some(Duration::from_secs(900))).unwrap();
            let client = scope.spawn(move || {
                let mut wire = wire;
                wire.write_all(&script).unwrap();
                let mut received = Vec::new();
                let mut parsed = 2;
                let mut leg = 0usize;
                let mut operated = false;
                let mut seen: HashMap<[i32; 2], u32> = HashMap::new();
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
                        let Ok(message) = ServerMessage::decode(&packet) else { continue };
                        match message {
                            ServerMessage::WorldObject(object) if object.unit_type == 2 => {
                                seen.insert([i32::from(object.x), i32::from(object.y)], object.unit_id);
                            }
                            ServerMessage::LoadAct(_) => {
                                seen.clear();
                            }
                            ServerMessage::WaypointMenu(_) if leg < dests.len() && operated => {
                                let guid = seen[&wps[leg]];
                                let mut reply = vec![0x49];
                                reply.extend_from_slice(&guid.to_le_bytes());
                                reply.extend_from_slice(&(dests[leg] as u32).to_le_bytes());
                                wire.write_all(&reply).unwrap();
                                leg += 1;
                                operated = false;
                            }
                            _ => {}
                        }
                        if leg < dests.len() && !operated && let Some(&guid) = seen.get(&wps[leg]) {
                            operated = true;
                            let mut reply = vec![0x13];
                            reply.extend_from_slice(&2u32.to_le_bytes());
                            reply.extend_from_slice(&guid.to_le_bytes());
                            wire.write_all(&reply).unwrap();
                        }
                    }
                }
                received
            });
            let report = serve_world_multi_acts(&listener, &config, world, nexts).unwrap();
            (client.join().unwrap(), report)
        });
        assert_eq!(report.act_changes.len(), 3, "{:#?}", report.portal);
        let loads: Vec<(u8, u16)> = split(&stream)
            .into_iter()
            .filter_map(|(_, p)| match ServerMessage::decode(&p) {
                Ok(ServerMessage::LoadAct(a)) => Some((a.act, a.town_area)),
                _ => None,
            })
            .collect();
        assert_eq!(loads, vec![(2, KURAST_DOCKTOWN as u16), (1, LUT_GHOLEIN as u16), (0, TOWN_LEVEL as u16)]);
    }
}

/// On seed 53 the Flayer Jungle portal shrine at [4486, 3949] borders a wall. Offset the operator's
/// free 3×3 cell by (5, 5). A candidate needs a clear path to that target. From [4481, 3963] the
/// target is open. From [4483, 3953] it lies inside the wall at [4488, 3958], so every candidate
/// fails.
#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn portal_shrine_target_inside_a_wall_spawns_no_portal() {
    use super::{free_coords, portal::TOWN_PORTAL};
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act3(&mut data, 53).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let mut previous = None;
    for room in 0..world.rooms.len() {
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        previous = Some(room);
    }
    let mut outcomes = Vec::new();
    for from in [[4481, 3963], [4483, 3953]] {
        let room = world.room_at(from).expect("a room");
        assert_eq!(world.rooms[room].level, 0x4e);
        world.swap_active(&mut map, previous, Some(room)).unwrap();
        world.init_new_rooms(&mut map).unwrap();
        previous = Some(room);
        let mut pt = from;
        assert!(free_coords::with_neighbour_rooms(&map, Some(room), &mut pt, 3, 0x1c09, false).is_some(), "{from:?}");
        assert_eq!(pt, from, "the operator's cell is free");
        let at = [pt[0] + 5, pt[1] + 5];
        let mut spawns = Vec::new();
        let portals = world.spawn_portal(&mut map, room, at, KURAST_DOCKTOWN, TOWN_PORTAL, &mut spawns).unwrap();
        outcomes.push((at, portals.and_then(|(field, _)| world.object(field)).map(|o| o.position)));
    }
    println!("{outcomes:?}");
    assert_eq!(outcomes[0].0, [4486, 3968]);
    assert!(outcomes[0].1.is_some(), "open ground: the portal spawns");
    assert_eq!(outcomes[1], ([4488, 3958], None), "a target inside the wall: no portal");
}
