//! Check champion, unique and minion traits and chest trap spawns with installed data.

use std::sync::OnceLock;

use super::{
    generated::{MOOR_LOGICAL_ROOM, World, WorldSource},
    tests::{GAME, installed, start},
};
use crate::monster::live::MonsterTraits;

/// One world-populated monster with traits: its level, class and position.
#[derive(Clone, Debug)]
pub(crate) struct Populated {
    pub(crate) level: i32,
    pub(crate) class: i32,
    pub(crate) at: [i32; 2],
    pub(crate) traits: MonsterTraits,
}

/// Populate every generated Act I room on seed 3 by walking one client between rooms. Collect the
/// traits passed to the live area.
pub(crate) fn populated() -> &'static [Populated] {
    static ALL: OnceLock<Vec<Populated>> = OnceLock::new();
    ALL.get_or_init(|| populate_seed(3))
}

/// [`populated`] for another map seed.
pub(crate) fn populate_seed(map_seed: u32) -> Vec<Populated> {
    {
        let mut archives = installed();
        let (source, stage) = WorldSource::generate(&mut archives, map_seed).unwrap();
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut out = Vec::new();
        let mut old = None;
        for room in world.town_count..world.rooms.len() {
            world.swap_active(&mut map, old, Some(room)).unwrap();
            if let Some(old) = old {
                world.clients[old] -= 1;
            }
            world.clients[room] += 1;
            old = Some(room);
            for r in 0..world.rooms.len() {
                if world.activation.is_allocated(r)
                    && let Some(active) = world.population.active_mut(r)
                {
                    active.cells.clone_from(&map.rooms[r].cells);
                }
            }
            world.init_new_rooms(&mut map).unwrap();
            for traits in std::mem::take(&mut world.spawn_traits) {
                let unit = world.population.units.iter().find(|u| u.guid as u32 == traits.guid).unwrap();
                out.push(Populated { level: world.rooms[unit.room].level, class: unit.class, at: unit.position, traits });
            }
        }
        out
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dump_populated_bosses() {
    for p in populated().iter().filter(|p| !p.traits.umods.is_empty() || p.traits.monster_type & 0x10 != 0) {
        println!("level {} class {} at {:?} {:?}", p.level, p.class, p.at, p.traits);
    }
}

// ---- TCP: a trapped chest in the Blood Moor ----

/// Chest operations 3 and 4 and container operation 14. Sparkly chests carry the trap byte.
fn chest_operate(operate: u8) -> bool {
    matches!(operate, 3 | 4 | 14)
}

/// The walker's reader. Random object placement follows the room activation order, so the live
/// chest's position is only known from its 0x51: on the first object 0x51 for which `approach`
/// yields a route, it sends that route's runs and then one 0x13 on the object.
fn chest_client(mut wire: std::net::TcpStream, script: Vec<u8>, approach: &(dyn Fn(u16, [i32; 2]) -> Option<Vec<[i32; 2]>> + Sync)) -> Vec<u8> {
    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};
    use std::io::{Read, Write};
    wire.write_all(&script).unwrap();
    let mut received = Vec::new();
    let mut parsed = 2;
    let mut operated = false;
    let mut chunk = vec![0u8; 1 << 16];
    loop {
        // A read error (the server stopped answering) ends the stream so the test can report it.
        let Ok(read) = wire.read(&mut chunk) else { break };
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
            if !operated
                && let Ok(ServerMessage::WorldObject(object)) = ServerMessage::decode(&packet)
                && object.unit_type == 2
                && let Some(route) = approach(object.object, [i32::from(object.x), i32::from(object.y)])
            {
                operated = true;
                let mut reply = Vec::new();
                for point in route {
                    reply.extend(super::tests::run_to(point[0] as u16, point[1] as u16));
                }
                reply.push(0x13);
                reply.extend_from_slice(&2u32.to_le_bytes());
                reply.extend_from_slice(&object.unit_id.to_le_bytes());
                wire.write_all(&reply).unwrap();
            }
        }
    }
    received
}

/// The object 0x51 packets of a stream as (guid, class, position).
fn wire_objects(stream: &[u8]) -> Vec<(u32, u16, [i32; 2])> {
    use d2_gs::d2gs_messages::{FrameLen, ServerMessage, s2c_frame_len};
    let mut rest = &stream[2.min(stream.len())..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else { break };
        if size > rest.len() {
            break;
        }
        if let Ok(ServerMessage::WorldObject(object)) = ServerMessage::decode(&rest[..size])
            && object.unit_type == 2
        {
            out.push((object.unit_id, object.object, [i32::from(object.x), i32::from(object.y)]));
        }
        rest = &rest[size..];
    }
    out
}

/// The 0xAC packets of a stream.
pub(crate) fn assigns(stream: &[u8]) -> Vec<d2_gs::monsters::MonsterAssign> {
    use d2_gs::d2gs_messages::{FrameLen, s2c_frame_len};
    use d2_gs::monsters::{self, MonsterPacket};
    let mut rest = &stream[2.min(stream.len())..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else { break };
        if rest[0] == 0xAC
            && let Ok(Some((MonsterPacket::Assign(assign), _))) = monsters::decode(&rest[..size])
        {
            out.push(assign);
        }
        rest = &rest[size..];
    }
    out
}

/// Trap rolls follow room activation order. A control roll modulo 100 below monster level / 8 + 5
/// selects type 1 through 8, otherwise 0. Read the actual byte from the report. Type 0 schedules
/// nothing. Other types dispatch event 4 after 0x23 frames.
///
/// In the Blood Moor, types 1–4 and 6 spawn class 0x146 in Neutral. Types 5 and 7 create sparkly
/// chests 0xa2 and 0xa0. Types 8 and 9 spawn one or two trap monsters in Skill1. Neither the walker
/// nor the observer should see a spawn before the event frame.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_trapped_blood_moor_chest_spawns_its_monsters_over_tcp() {
    use super::host::{PortalStep, WorldHost};
    use super::object_ops_tests::populated_world;
    use super::generated::MOOR_LEVEL as MOOR_LEVEL_ID;
    use super::tests::{WALKER_INTRO, logon, path_to, plan, run_to, waypoints, world_client};
    use crate::monster::tables::{ANIMDATA_MEMBER, AnimData, MonClassTable};

    let planner = plan();
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let tree = planner.bfs(planner.start);
    let refused = planner.town_count + MOOR_LOGICAL_ROOM;
    let (mut probe, _) = populated_world(&source, WorldSource::load(&mut data).unwrap().1);
    let trap_class = probe.trap_monster_class(MOOR_LEVEL_ID).expect("the Blood Moor's trap monster");
    assert_ne!(trap_class, 0xea, "the Blood Moor arms its traps");
    // Choose a reachable chest with operation 3 or 14 as the route goal. Operation 4 chests depend
    // on live activation order, so accept any nearby chest on approach.
    let mut best: Option<(u32, [i32; 2], super::portal::WorldObject)> = None;
    for object in probe.objects.iter().filter(|o| matches!(o.shape.operate, 3 | 14) && probe.rooms[o.room].level == MOOR_LEVEL_ID && !planner.near[o.room].contains(&refused)) {
        let [sx, sy] = object.shape.size;
        let [ox, oy] = [object.position[0] - sx / 2, object.position[1] - sy / 2];
        let goal = tree
            .iter()
            .filter(|(at, _)| (ox - 1..=ox + sx + 1).contains(&at[0]) && (oy - 1..=oy + sy + 1).contains(&at[1]))
            .min_by_key(|&(at, &(_, depth))| (depth, *at));
        if let Some((&at, &(_, depth))) = goal
            && best.as_ref().is_none_or(|b| depth < b.0)
        {
            best = Some((depth, at, object.clone()));
        }
    }
    let (_, goal, chest) = best.expect("a reachable Blood Moor chest");
    // Chest footprints by class, for the live chest's interact box.
    let sizes: std::collections::BTreeMap<u16, [i32; 2]> = probe
        .objects
        .iter()
        .filter(|o| chest_operate(o.shape.operate))
        .map(|o| (o.class as u16, o.shape.size))
        .collect();
    drop(probe);
    // The walker runs to the probe chest's goal; the live chest (a chest class within 40 cells of
    // that goal) is approached in APPROACH runs along the walkable tree from the goal.
    const APPROACH: usize = 4;
    let from_goal = planner.bfs(goal);
    let approach = |class: u16, at: [i32; 2]| -> Option<Vec<[i32; 2]>> {
        let [sx, sy] = *sizes.get(&class)?;
        if (at[0] - goal[0]).abs().max((at[1] - goal[1]).abs()) > 40 {
            return None;
        }
        let [ox, oy] = [at[0] - sx / 2, at[1] - sy / 2];
        let (&cell, _) = from_goal
            .iter()
            .filter(|(c, _)| (ox - 1..=ox + sx + 1).contains(&c[0]) && (oy - 1..=oy + sy + 1).contains(&c[1]))
            .min_by_key(|&(c, &(_, depth))| (depth, *c))?;
        let path = path_to(&from_goal, cell);
        // Evenly spaced cells along the path (the start cell is the goal itself).
        let points: Vec<[i32; 2]> = (1..=APPROACH).map(|i| path[(path.len() - 1) * i / APPROACH]).collect();
        eprintln!("live chest class {class} at {at:?}: approach {points:?} (path {})", path.len());
        Some(points)
    };
    let route = path_to(&tree, goal);
    let points = waypoints(&route);
    let idle = *tree
        .keys()
        .filter(|at| {
            let off = (at[0] - chest.position[0]).abs().max((at[1] - chest.position[1]).abs());
            (6..=12).contains(&off)
                && route.iter().all(|r| (r[0] - at[0]).abs().max((r[1] - at[1]).abs()) >= 3)
                && planner.map.room_at(at[0], at[1]).is_some_and(|room| planner.level_of[room] == MOOR_LEVEL_ID && !planner.near[room].contains(&refused))
        })
        .min_by_key(|at| ((at[0] - chest.position[0]).abs().max((at[1] - chest.position[1]).abs()), **at))
        .expect("an observer cell near the chest");

    let world = World::new(&source, stage, start(), GAME).unwrap();
    let mut walker = world_client(1, b"Walker", planner.start, points.len() + APPROACH, WALKER_INTRO);
    walker.portal = vec![PortalStep::Operate];
    let observer = world_client(2, b"Idle", idle, 0, 0);
    let config = WorldHost { clients: vec![walker, observer], frames: 600 + 3 * route.len() as u32, quests: None };
    let mut script = logon(b"Walker");
    for point in &points {
        script.extend(run_to(point[0] as u16, point[1] as u16));
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (streams, report) = std::thread::scope(|scope| {
        use std::io::{Read, Write};
        let wire = std::net::TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(std::time::Duration::from_secs(120))).unwrap();
        let approach = &approach;
        let walker = scope.spawn(move || chest_client(wire, script, approach));
        let mut idle_wire = std::net::TcpStream::connect(address).unwrap();
        idle_wire.set_read_timeout(Some(std::time::Duration::from_secs(120))).unwrap();
        idle_wire.write_all(&logon(b"Idle")).unwrap();
        let idle = scope.spawn(move || {
            let mut received = Vec::new();
            let _ = idle_wire.read_to_end(&mut received);
            received
        });
        let report = super::host::serve_world(&listener, &config, world);
        ([walker.join().unwrap(), idle.join().unwrap()], report)
    });
    let report = report.unwrap_or_else(|error| {
        let near: Vec<_> = wire_objects(&streams[0])
            .into_iter()
            .filter(|o| (o.2[0] - chest.position[0]).abs().max((o.2[1] - chest.position[1]).abs()) <= 40)
            .collect();
        panic!("serve_world: {error}
probe chest {} class {} at {:?}, goal {goal:?}; walker 0x51 within 40 cells: {near:?}", chest.guid, chest.class, chest.position)
    });
    let summary = format!("chest {} class {} at {:?}, goal {goal:?}, idle {idle:?}, portal {:#?}, walks {}/{}", chest.guid, chest.class, chest.position, report.portal, report.walks.iter().filter(|w| w.3).count(), report.walks.len());
    eprintln!("{summary}");
    // Every chest-like 0x51 the walker saw within 16 cells of the probe's chest.
    let seen_objects: Vec<_> = wire_objects(&streams[0])
        .into_iter()
        .filter(|o| (o.2[0] - chest.position[0]).abs().max((o.2[1] - chest.position[1]).abs()) <= 16)
        .collect();
    eprintln!("walker 0x51 near the probe chest (guid, class, at): {seen_objects:?}");
    assert_eq!(report.portal.len(), 1, "{summary}
{seen_objects:?}");
    let operated = &report.portal[0];
    assert!(operated.outcome.contains("result true"), "{summary}");
    // The operated chest's position on the wire.
    let chest_at = seen_objects.iter().find(|o| operated.objects.contains(&o.0)).map_or(chest.position, |o| o.2);

    // The monsters that first appear after the operate within 8 cells of the chest.
    let mut seen = std::collections::BTreeSet::new();
    let mut new = Vec::new();
    for (frame, monsters) in report.monsters.iter().enumerate() {
        for &(guid, _, pos) in monsters {
            if seen.insert(guid) && frame as u32 > operated.frame {
                let near = (pos.0 - chest_at[0]).abs().max((pos.1 - chest_at[1]).abs()) <= 8;
                new.push((frame as u32, guid, pos, near));
            }
        }
    }
    let trapped: Vec<_> = new.iter().filter(|n| n.3).copied().collect();
    eprintln!("new monsters after the operate: {new:?}");
    let byte: u8 = operated.outcome.rsplit("chest byte ").next().and_then(|b| b.trim().parse().ok()).expect("the chest byte in the operate outcome");
    let chest_type = byte & 0x7f;
    // The walker has no key. A locked chest returns before scheduling a callback.
    let locked = byte & 0x80 != 0;
    let callback = if locked { 0 } else { chest_callback(chest_type, MOOR_LEVEL_ID) };
    eprintln!("live chest byte {byte:#x}: type {chest_type}, locked {locked}, callback {callback}");
    let mut fails = Vec::new();
    // The report frame index lags the game frame by at most one.
    if let Some(early) = trapped.iter().find(|t| t.0 + 1 < operated.frame + 0x23) {
        fails.push(format!("monster at the chest before the event frame {}: {early:?}", operated.frame + 0x23));
    }
    // New objects at the chest on the walker's stream (companion chests).
    let companions: Vec<_> = wire_objects(&streams[0])
        .into_iter()
        .filter(|o| o.2 == chest_at || o.2 == [chest_at[0] + 1, chest_at[1]])
        .filter(|o| (o.1 == 0xa2 || o.1 == 0xa0) && !operated.objects.contains(&o.0))
        .collect();
    let root = std::path::PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").unwrap());
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap().bytes;
    let anim = AnimData::parse(&read(ANIMDATA_MEMBER)).unwrap();
    let classes = MonClassTable::parse(&read(crate::monster::monstats::MONSTATS_MEMBER), &read(crate::monster::monstats::MONSTATS2_MEMBER), &anim).unwrap();
    // (class or base, mode) every monster at the chest must have, and how many may appear.
    let want: Option<(i32, bool, u8, std::ops::RangeInclusive<usize>)> = match callback {
        0 => None,
        5 | 7 => None,
        8 | 9 => Some((trap_class, true, 8, 1..=2)),
        c => Some((siege_class(c).unwrap(), false, 1, 1..=1)),
    };
    match (&want, callback) {
        (None, 5 | 7) => {
            if !companions.iter().any(|o| o.1 == 0xa2 && o.2 == chest_at) || !trapped.is_empty() {
                fails.push(format!("type {chest_type}: companion chests {companions:?}, monsters {trapped:?}"));
            }
        }
        (None, _) => {
            if !trapped.is_empty() || !companions.is_empty() {
                fails.push(format!("type 0: monsters {trapped:?}, companion chests {companions:?}"));
            }
        }
        (Some((_, _, _, count)), _) => {
            if !count.contains(&trapped.len()) {
                fails.push(format!("type {chest_type}: {} monsters at the chest, want {count:?}: {new:?}", trapped.len()));
            }
        }
    }
    if let Some((class, by_base, mode, _)) = want {
        for (stream, who) in streams.iter().zip(["walker", "observer"]) {
            let assigns = assigns(stream);
            for &(_, guid, _, _) in &trapped {
                let Some(a) = assigns.iter().find(|a| a.id.0 == guid) else {
                    fails.push(format!("{who}: no 0xAC for chest monster {guid}"));
                    continue;
                };
                let got = if by_base { classes.class(i32::from(a.class.0)).map(|c| c.base_id) } else { Some(i32::from(a.class.0)) };
                if a.mode() != mode || got != Some(class) {
                    fails.push(format!("{who}: chest monster {guid} class {} ({got:?}) mode {}, want {class:#x} mode {mode}", a.class.0, a.mode()));
                }
            }
        }
    }
    assert!(fails.is_empty(), "{}
{summary}", fails.join("
"));
}

// ---- CPU: the chest types of the real trap roll ----

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn companion_chests_assign_once_in_room_order_to_both_viewers() {
    use crate::egress::frame::{self, Client, Game, PlayerParts};
    use d2_gs::d2gs_messages::ServerMessage;

    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let (mut world, mut map) = super::object_ops_tests::populated_world(&source, stage);
    let room = world.clients.iter().position(|&n| n > 0).unwrap();
    let global = world.global_room(room) as u32;
    let [x, y] = world.rooms[room].origin.map(|tile| tile * 5 + 2);
    let guid = world.create_object(&mut map, 397, [x, y], room, 0).unwrap();
    world.object_mut(guid).unwrap().shrine = 5;
    world.object_events.clear();
    world.set_object_event(guid, crate::object_timers::slot::CHEST_TYPE, world.frame + 1);
    world.dispatch_object_events(&mut map, world.frame + 1).unwrap();

    let mut game = Game::default();
    game.clients = (1..=2).map(|guid| Client { guid, room: Some(global), ..Client::default() }).collect();
    super::host::flush_object_updates(&mut world, &mut game);
    assert!(world.take_object_updates().is_empty());
    for recipient in 0..2 {
        for link in frame::room_links(&game, global) {
            frame::dispatch_room_link(&mut game, recipient, link, &PlayerParts::default());
        }
        let bytes = game.clients[recipient].queue.chain().concat();
        let mut packets = bytes.as_slice();
        for (class, cx) in [(0xa0, x + 1), (0xa2, x)] {
            let d2_gs::d2gs_messages::FrameLen::Complete(size) = d2_gs::d2gs_messages::s2c_frame_len(packets) else {
                panic!("missing companion chest");
            };
            let ServerMessage::WorldObject(object) = ServerMessage::decode(&packets[..size]).unwrap() else {
                panic!("expected an object assignment");
            };
            assert_eq!((object.object, object.x, object.y, object.object_param), (class, cx as u16, y as u16, 1));
            packets = &packets[size..];
        }
        assert!(packets.is_empty());
    }
}

/// Redirect types 1 and 4 below level 0x28 to callback 2. The same applies to type 3 except in
/// Tower Cellar 5, and to type 8 from level 0x4b onward.
fn chest_callback(chest: u8, level: i32) -> u8 {
    match chest {
        8 if level >= 0x4b => 2,
        3 if level < 0x28 && level != 25 => 2,
        1 | 4 if level < 0x28 => 2,
        other => other,
    }
}

/// Callbacks 1, 2/6, 3 and 4 spawn classes 0x14a, 0x146, 0x149 and 0x171. Callbacks 5 and 7 spawn
/// chests, 8 and 9 random monsters.
fn siege_class(callback: u8) -> Option<i32> {
    match callback {
        1 => Some(0x14a),
        2 | 6 => Some(0x146),
        3 => Some(0x149),
        4 => Some(0x171),
        _ => None,
    }
}

/// What one chest-type event created: the trap-spawn monsters (guid, class, position) and the
/// new objects (class, position, sparkly flag).
#[derive(Debug, Default)]
struct ChestResult {
    monsters: Vec<(u32, i32, [i32; 2])>,
    objects: Vec<(i32, [i32; 2], u8)>,
}

/// Activate the chest room and run event 4 at its deadline. Direct cases bypass the interaction
/// that normally schedules it.
fn run_chest(world: &mut World<'_>, map: &mut crate::path::CollisionMap, guid: u32, direct: bool) -> ChestResult {
    use super::object_ops::OperateContext;
    let room = world.objects.iter().find(|o| o.guid == guid).unwrap().room;
    let old = (0..world.rooms.len()).find(|&r| world.clients[r] > 0);
    if old != Some(room) {
        world.swap_active(map, old, Some(room)).unwrap();
        if let Some(old) = old {
            world.clients[old] -= 1;
        }
        world.clients[room] += 1;
        world.init_new_rooms(map).unwrap();
        world.trap_spawns.clear();
        world.spawn_traits.clear();
    }
    let before: Vec<u32> = world.objects.iter().map(|o| o.guid).collect();
    let frame = world.frame;
    if direct {
        world.set_object_event(guid, crate::object_timers::slot::CHEST_TYPE, frame + 0x23);
    } else {
        let mut keys = || true;
        let mut heal = |_| true;
        let mut context = OperateContext {
            client: 0,
            player_guid: 1,
            player_class: 0,
            hand_item: false,
            trade_busy: false,
            in_town: false,
            tick: 0,
            has_gem: false,
            consume_key: &mut keys,
            apply_well_healing: &mut heal,
        };
        world.operate_object(map, guid, &mut context).unwrap();
    }
    world.dispatch_object_events(map, frame + 0x23).unwrap();
    let mut result = ChestResult::default();
    for spawn in std::mem::take(&mut world.trap_spawns) {
        result.monsters.push((spawn.guid, spawn.class.unwrap_or(-1), [spawn.x, spawn.y]));
    }
    world.spawn_traits.clear();
    for object in world.objects.iter().filter(|o| !before.contains(&o.guid)) {
        result.objects.push((object.class, object.position, object.spark));
    }
    result
}

/// Walk seeds from zero up to [`MAX_SEEDS`] until all callbacks are covered. Use each chest's
/// rolled byte. Callbacks 2 and 6 spawn class 0x146. Callbacks 5 and 7 create sparkly chests 0xa2
/// and, if space permits one subtile right, 0xa0. Callback 8 creates one or two monsters within
/// three subtiles unless the trap class is 0xea.
///
/// Raise the room level for callbacks unavailable in Act I. Dispatch depends only on the room's
/// level ID.
const MAX_SEEDS: u32 = 400;

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trapped_chests_follow_the_chest_type_callbacks() {
    use super::object_ops_tests::populated_world;
    let mut fails = Vec::new();
    let mut seen: std::collections::BTreeMap<u8, usize> = std::collections::BTreeMap::new();
    let mut synthetic_done = false;
    let mut data = installed();
    let mut all_chests = 0;
    let done = |seen: &std::collections::BTreeMap<u8, usize>| [2u8, 8].iter().all(|c| seen.contains_key(c)) && (seen.contains_key(&5) || seen.contains_key(&7));
    for map_seed in 0..MAX_SEEDS {
        if done(&seen) && synthetic_done {
            break;
        }
        let (source, stage) = WorldSource::generate(&mut data, map_seed).unwrap();
        let (mut world, mut map) = populated_world(&source, stage);
        all_chests += world.objects.iter().filter(|o| chest_operate(o.shape.operate)).count();
        let chests: Vec<(u32, u8, i32)> = world
            .objects
            .iter()
            .filter(|o| chest_operate(o.shape.operate) && o.shrine & 0x7f != 0 && o.mode == 0)
            .map(|o| (o.guid, o.shrine & 0x7f, world.rooms[o.room].level))
            .collect();
        eprintln!("map seed {map_seed}: trapped chests (guid, type, level) {chests:?}");
        for &(guid, chest, level) in &chests {
            let at = world.objects.iter().find(|o| o.guid == guid).unwrap().position;
            let callback = chest_callback(chest, level);
            let result = run_chest(&mut world, &mut map, guid, false);
            *seen.entry(callback).or_default() += 1;
            let tag = format!("seed {map_seed} chest {guid} type {chest} level {level} at {at:?}: {result:?}");
            match callback {
                5 | 7 => {
                    let room = world.objects.iter().find(|o| o.guid == guid).unwrap().room;
                    let r = &world.rooms[room];
                    let right = (r.origin[0] * 5..(r.origin[0] + r.size[0]) * 5).contains(&(at[0] + 1));
                    let mut want = vec![(0xa2, at, 2)];
                    if right {
                        want.push((0xa0, [at[0] + 1, at[1]], 2));
                    }
                    if result.objects != want || !result.monsters.is_empty() {
                        fails.push(format!("{tag}: want objects {want:?}"));
                    }
                }
                8 | 9 => {
                    let trap = world.trap_monster_class(level).unwrap();
                    let near = result.monsters.iter().all(|m| (m.2[0] - at[0]).abs().max((m.2[1] - at[1]).abs()) <= 3);
                    let ok = if trap == 0xea { result.monsters.is_empty() } else { (1..=2).contains(&result.monsters.len()) && near };
                    if !ok || !result.objects.is_empty() {
                        fails.push(format!("{tag}: trap class {trap:#x}"));
                    }
                }
                c => {
                    let want = siege_class(c).unwrap();
                    if result.monsters.first().map(|m| m.1) != Some(want) || !result.objects.is_empty() {
                        fails.push(format!("{tag}: want siege class {want:#x} first"));
                    }
                }
            }
        }
        let first_chest = world.objects.iter().find(|o| chest_operate(o.shape.operate) && o.mode == 0).map(|o| o.guid);
        if !synthetic_done && let Some(guid) = first_chest {
            synthetic_done = true;
            // Raised levels: types 1, 3, 4 and 8 at level 0x4b take callbacks 1, 3, 4 and 2.
            let room = world.objects.iter().find(|o| o.guid == guid).unwrap().room;
            let level = world.rooms[room].level;
            for (chest, raised) in [(1u8, 0x4b), (3, 0x4b), (4, 0x4b), (8, 0x4b), (3, 25)] {
                world.object_mut(guid).unwrap().shrine = chest;
                world.rooms[room].level = raised;
                let result = run_chest(&mut world, &mut map, guid, true);
                world.rooms[room].level = level;
                let want = siege_class(chest_callback(chest, raised));
                if result.monsters.first().map(|m| m.1) != want {
                    fails.push(format!("raised level {raised:#x} type {chest}: {result:?}, want {want:?}"));
                }
            }
        }
    }
    eprintln!("callbacks seen (callback -> chests): {seen:?} over {all_chests} chests");
    // The half-open range 1..9 excludes type 9 from chest rolls.
    for callback in [2u8, 5, 7, 8] {
        if !seen.contains_key(&callback) && !(matches!(callback, 5 | 7) && (seen.contains_key(&5) || seen.contains_key(&7))) {
            fails.push(format!("no trapped chest took callback {callback}"));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}


