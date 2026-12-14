//! A TCP client walks from town into the Blood Moor and back while a second client observes. Plan
//! the route on a separate copy with all rooms allocated. The live world reveals new neighbors in
//! order before hiding old ones. Unit initialization follows 0x07 and removals precede 0x08. Town
//! introductions precede the first reveal on return.
//!
//! Both clients reach state 4 after the first frame populates nearby rooms. Only observers receive
//! ordinary run and stop packets. Check portal flags as levels change and verify that retired
//! monsters return with their saved GUIDs. Idle rooms above activation depth 1 retire after more
//! than ten samples taken every twelfth frame.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use crate::data_source::DataSource;
use crate::egress::{frame::Client, vitals::PlayerVitals};
use d2_gs::{d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c_frame_len}, monsters::{self, MonsterPacket}, skill_casts::CastPacket};

use super::{
    generated::{MOOR_LEVEL, MOOR_LOGICAL_ROOM, TOWN_LEVEL, World, WorldSource},
    host::{WorldClient, WorldHost, WorldReport, serve_world},
};
use crate::{
    monster::live::PlayerSpec,
    path::{CollisionMap, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    live_handoff::LiveGame,
    preset_resources::act1_town::moor_border::room_population::PopulationStart,
    seed::Seed,
};

const HP0: i32 = 0x400 << 8;
/// The walker's saved intro bank: Kashya (bit 2) and Akara (bit 1) were introduced.
pub(super) const WALKER_INTRO: u8 = 1 << 2 | 1 << 1;
pub(super) const GAME: LiveGame = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
/// Starting state for Blood Moor population.
pub(super) fn start() -> PopulationStart {
    PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    }
}

pub(super) fn installed() -> DataSource {
    let path = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    DataSource::open_legacy(&path, false).unwrap()
}

pub(super) fn logon(name: &[u8]) -> Vec<u8> {
    let mut out = ClientMessage::JoinGame(c2s::JoinGame {
        token: 0x1234,
        game_id: 1,
        class_id: 4,
        version: 0x0e,
        product_constant: 0xED5DCC50,
        join_constant: 0x91A519B6,
        locale: 0,
        client_name: name.to_vec(),
    })
    .encode();
    out.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    out
}

pub(super) fn run_to(x: u16, y: u16) -> Vec<u8> {
    let mut packet = vec![0x03];
    packet.extend_from_slice(&x.to_le_bytes());
    packet.extend_from_slice(&y.to_le_bytes());
    packet
}

pub(super) fn world_client(no: i32, name: &[u8], start: [i32; 2], walks: usize, saved_intro: u8) -> WorldClient {
    let unit = PlayerVitals {
        hitpoints: HP0,
        max_life: HP0,
        mana: 0x20 << 8,
        max_mana: 0x20 << 8,
        stamina: 0x80 << 8,
        max_stamina: 0x80 << 8,
        last_sent_hp_pct: 0x80,
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    };
    let client = Client {
        client_no: no,
        guid: no as u32,
        class: 4,
        char_name: name.to_vec(),
        account: b"qa-world6".to_vec(),
        level: 1,
        party_id: 0xFFFF,
        unit: Some(unit),
        ..Client::default()
    };
    let player = PlayerSpec {
        client: (no - 1) as usize,
        strength: 30,
        dexterity: 20,
        armor_class: 10,
        tohit: 0,
        tohit_factor: 20,
        seed: (0x0BAD_F00D, 666 + no as u32),
        vitality: 25,
        energy: 10,
        stats: &[],
    };
    WorldClient { client, player, start, walks, saved_intro, portal: Vec::new() }
}

pub(super) fn packets(stream: &[u8]) -> Vec<Vec<u8>> {
    assert_eq!(&stream[..2], &[0xAF, 0x00], "raw handshake");
    let mut rest = &stream[2..];
    let mut out = Vec::new();
    while !rest.is_empty() {
        let FrameLen::Complete(size) = s2c_frame_len(rest) else {
            panic!("unsplittable server packet {:02x?}", &rest[..rest.len().min(16)])
        };
        out.push(rest[..size].to_vec());
        rest = &rest[size..];
    }
    out
}

/// The route planner's view: every room of a second generation realized.
pub(super) struct Planner {
    pub(super) map: CollisionMap,
    pub(super) level_of: Vec<i32>,
    pub(super) town_count: usize,
    pub(super) near: Vec<Vec<usize>>,
    pub(super) start: [i32; 2],
}

pub(super) fn plan() -> Planner {
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let town_start = source.start.subtile;
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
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
        start: town_start,
    }
}

impl Planner {
    pub(super) fn open(&self, x: i32, y: i32) -> bool {
        (-1..=1).all(|dy| {
            (-1..=1).all(|dx| {
                let (cx, cy) = (x + dx, y + dy);
                let room = self.map.room_at(cx, cy);
                room.is_some() && !self.map.block_player_type(room, cx, cy, PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
            })
        })
    }

    pub(super) fn level(&self, [x, y]: [i32; 2]) -> Option<i32> {
        self.map.room_at(x, y).map(|room| self.level_of[room])
    }

    /// Breadth-first distances and parents over open cells from `from`.
    pub(super) fn bfs(&self, from: [i32; 2]) -> HashMap<[i32; 2], ([i32; 2], u32)> {
        let mut seen = HashMap::from([(from, (from, 0))]);
        let mut queue = VecDeque::from([from]);
        while let Some(at) = queue.pop_front() {
            let depth = seen[&at].1;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let next = [at[0] + dx, at[1] + dy];
                if !seen.contains_key(&next) && self.open(next[0], next[1]) {
                    seen.insert(next, (at, depth + 1));
                    queue.push_back(next);
                }
            }
        }
        seen
    }
}

pub(super) fn path_to(tree: &HashMap<[i32; 2], ([i32; 2], u32)>, goal: [i32; 2]) -> Vec<[i32; 2]> {
    let mut path = vec![goal];
    while let Some(&(parent, depth)) = tree.get(path.last().unwrap()) {
        if depth == 0 {
            break;
        }
        path.push(parent);
    }
    path.reverse();
    path
}

/// Every 8th cell after the first, and the last.
pub(super) fn waypoints(path: &[[i32; 2]]) -> Vec<[i32; 2]> {
    let mut points: Vec<[i32; 2]> = path.iter().copied().skip(8).step_by(8).collect();
    if points.last() != path.last() {
        points.push(*path.last().unwrap());
    }
    points
}

#[derive(Clone, Debug, PartialEq)]
enum Ev {
    Add(usize),
    Remove(usize),
    Ready,
    Npc(Vec<u16>),
    Assign(u32),
    Move(u32),
    RemoveUnit(u8, u32),
    Pos([i32; 2]),
    /// Player unit packets: 0x59, 0x20, 0xAA, 0x0F, 0x0D, 0x76.
    PlayerInit(u32, [i32; 2]),
    PlayerStat(u32),
    PlayerStates(u32),
    PlayerMove(u32, [i32; 2]),
    PlayerStop(u32, [i32; 2]),
    PlayerHover(u32),
    /// 0x51.
    Object(u32),
}

/// Reads `width` bits starting at bit `offset`, least significant bit first.
fn lsb_bits(bytes: &[u8], offset: usize, width: usize) -> u32 {
    (0..width).map(|bit| u32::from((bytes[(offset + bit) / 8] >> ((offset + bit) % 8)) & 1) << bit).sum()
}

fn events(stream: &[u8], rooms: &[(i32, [i32; 2], [i32; 2])]) -> Vec<Ev> {
    let key = |level: u8, x: u16, y: u16| {
        rooms
            .iter()
            .position(|&(l, origin, _)| l == i32::from(level) && origin == [i32::from(x), i32::from(y)])
            .unwrap_or_else(|| panic!("map packet for an unknown room {level} {x} {y}"))
    };
    let mut out = Vec::new();
    for packet in packets(stream) {
        match packet[0] {
            0x67..=0x6D | 0xAB | 0xAC => {
                let Ok(Some((decoded, _))) = monsters::decode(&packet) else { continue };
                if !decoded.is_monster() {
                    continue;
                }
                match decoded {
                    MonsterPacket::Assign(assign) => out.push(Ev::Assign(assign.id.0)),
                    MonsterPacket::Move { .. } | MonsterPacket::MoveToTarget { .. } => out.push(Ev::Move(decoded.unit_id().0)),
                    _ => {}
                }
            }
            0x04 if packet.len() == 1 => out.push(Ev::Ready),
            0xAA if packet[1] == 0 => out.push(Ev::PlayerStates(u32::from_le_bytes(packet[2..6].try_into().unwrap()))),
            0x76 if packet[1] == 0 => out.push(Ev::PlayerHover(u32::from_le_bytes(packet[2..6].try_into().unwrap()))),
            // Vitals use the large (0x18), medium (0x95) or small (0x96) layout.
            0x18 | 0x95 | 0x96 => {
                let x_bit = match (packet[0], packet.len()) {
                    (0x18, 15) => 67,
                    (0x95, 13) => 53,
                    (0x96, 9) => 23,
                    _ => continue,
                };
                out.push(Ev::Pos([lsb_bits(&packet, x_bit, 16) as i32, lsb_bits(&packet, x_bit + 16, 16) as i32]));
            }
            _ => match ServerMessage::decode(&packet) {
                Ok(ServerMessage::RoomAdd(room)) => out.push(Ev::Add(key(room.area, room.x, room.y))),
                Ok(ServerMessage::RoomRemove(room)) => out.push(Ev::Remove(key(room.area, room.x, room.y))),
                Ok(ServerMessage::ActNpcFlags(flags)) => out.push(Ev::Npc(flags.flags)),
                Ok(ServerMessage::RemoveUnit(unit)) => out.push(Ev::RemoveUnit(unit.unit_type, unit.unit_id)),
                Ok(ServerMessage::WorldObject(object)) => out.push(Ev::Object(object.unit_id)),
                Ok(ServerMessage::CreatePlayer(player)) => {
                    out.push(Ev::PlayerInit(player.unit_id, [i32::from(player.x), i32::from(player.y)]))
                }
                Ok(ServerMessage::UnitStat(stat)) => out.push(Ev::PlayerStat(stat.unit_id)),
                Ok(ServerMessage::PlayerMove(m)) if m.unit_type == 0 => out.push(Ev::PlayerMove(m.unit_id, [i32::from(m.x), i32::from(m.y)])),
                Ok(ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id, x, y, .. })) => {
                    out.push(Ev::PlayerStop(unit_id, [i32::from(x), i32::from(y)]))
                }
                _ => {}
            },
        }
    }
    out
}

pub(super) fn serve(config: WorldHost, scripts: Vec<Vec<u8>>, world: World<'_>) -> (Vec<Vec<u8>>, WorldReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::scope(|scope| {
        let readers: Vec<_> = scripts
            .into_iter()
            .map(|script| {
                let mut wire = TcpStream::connect(address).unwrap();
                wire.set_read_timeout(Some(Duration::from_secs(600))).unwrap();
                wire.write_all(&script).unwrap();
                scope.spawn(move || {
                    let mut received = Vec::new();
                    wire.read_to_end(&mut received).unwrap();
                    received
                })
            })
            .collect();
        let report = serve_world(&listener, &config, world).unwrap();
        (readers.into_iter().map(|reader| reader.join().unwrap()).collect(), report)
    })
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_player_walks_from_the_rogue_encampment_into_the_populated_blood_moor() {
    // The route: town start -> 200 cells into the Blood Moor -> back along the same cells to 30
    // cells into town. The rooms behind the walker idle long enough to be freed, and the way
    // back allocates them again.
    let planner = plan();
    let tree = planner.bfs(planner.start);
    let first_moor_depth = tree
        .iter()
        .filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL))
        .map(|(_, &(_, depth))| depth)
        .min()
        .expect("the Blood Moor is reachable from the town start");
    let goal = *tree
        .iter()
        .filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL))
        .min_by_key(|&(at, &(_, depth))| ((depth as i64 - i64::from(first_moor_depth) - 200).abs(), *at))
        .unwrap()
        .0;
    let outward = path_to(&tree, goal);
    let entry = outward.iter().position(|&at| planner.level(at) == Some(MOOR_LEVEL)).unwrap();
    let back_to = entry.saturating_sub(30);
    let mut homeward: Vec<[i32; 2]> = outward[back_to..].to_vec();
    homeward.reverse();
    let mut points = waypoints(&outward);
    points.extend(waypoints(&homeward));
    assert_eq!(planner.level(*points.last().unwrap()), Some(TOWN_LEVEL));

    // The idle observer: a reachable Blood Moor cell 8..16 cells off the route near 40 cells
    // into the Blood Moor, in a room not near the refused room.
    let refused = planner.town_count + MOOR_LOGICAL_ROOM;
    let route: BTreeSet<[i32; 2]> = outward.iter().copied().collect();
    let anchor = outward[(entry + 40).min(outward.len() - 1)];
    let idle = *tree
        .keys()
        .filter(|at| {
            let off = (at[0] - anchor[0]).abs().max((at[1] - anchor[1]).abs());
            (8..=16).contains(&off)
                && route.iter().all(|r| (r[0] - at[0]).abs().max((r[1] - at[1]).abs()) >= 6)
                && planner.map.room_at(at[0], at[1]).is_some_and(|room| planner.level_of[room] == MOOR_LEVEL && !planner.near[room].contains(&refused))
        })
        .min_by_key(|at| ((at[0] - anchor[0]).abs().max((at[1] - anchor[1]).abs()), **at))
        .expect("an observer cell beside the route");
    let route_cells = outward.len() + homeward.len();

    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    let portal_bit = |level: i32| source.portal_levels.iter().position(|&id| id == level).map_or(0, |index| 1u32 << index);
    let world = World::new(&source, stage, start(), GAME).unwrap();
    let walker = world_client(1, b"Walker", planner.start, points.len(), WALKER_INTRO);
    let observer = world_client(2, b"Idle", idle, 0, 0);
    let config = WorldHost { clients: vec![walker, observer], frames: 200 + 3 * route_cells as u32, quests: None };
    let mut script = logon(b"Walker");
    for point in &points {
        script.extend(run_to(point[0] as u16, point[1] as u16));
    }
    let (streams, report) = serve(config, vec![script, logon(b"Idle")], world);
    let walker_events = events(&streams[0], &report.rooms);
    let idle_events = events(&streams[1], &report.rooms);
    let found = report.walks.iter().filter(|walk| walk.3).count();
    let summary = format!(
        "{} frames, {} walks ({found} found), {} changes, {} spawned, {} allocated, in game {:?}",
        report.frames,
        report.walks.len(),
        report.changes.len(),
        report.spawned.len(),
        report.allocation.len(),
        report.in_game
    );
    eprintln!("{summary}");
    eprintln!("unported cross-level tile links: {:?}", report.seam_links);
    eprintln!("cross-level UpdateTileType: {:?}", report.seam_merges);
    eprintln!("walks interrupted by a hit: {:?}", report.interrupted);

    // Both clients reach state 4 on the first frame.
    assert_eq!(report.in_game, vec![Some(1), Some(1)], "{summary}");
    // Only retired rooms can be allocated again. The refused room stays unallocated.
    for room in report.allocation.iter().collect::<BTreeSet<_>>() {
        let allocs = report.allocation.iter().filter(|&&r| r == *room).count();
        let frees = report.freed.iter().filter(|&&(_, r)| r == *room).count();
        assert!(allocs == frees || allocs == frees + 1, "room {room}: {allocs} allocations, {frees} frees");
    }
    assert!(!report.allocation.contains(&refused));
    eprintln!(
        "freed {:?}\nsaved {} of {} units, restored {:?}",
        report.freed,
        report.unit_disposals.iter().filter(|d| d.2).count(),
        report.unit_disposals.len(),
        report.restored
    );
    // Freed rooms were idle: no client was in them (their 0x08 preceded the free).
    for &(_, room) in &report.freed {
        assert!(report.rooms[room].0 == MOOR_LEVEL || report.rooms[room].0 == TOWN_LEVEL);
    }
    // The way back walks into freed Blood Moor rooms: their saved monsters come back with their
    // GUIDs, each after its save.
    let reallocated: BTreeSet<usize> = report
        .freed
        .iter()
        .map(|&(_, room)| room)
        .filter(|&room| report.allocation.iter().filter(|&&r| r == room).count() >= 2)
        .collect();
    assert!(!reallocated.is_empty(), "the walk back reaches a freed room\n{summary}");
    assert!(!report.restored.is_empty(), "monsters restored in a reallocated room\n{summary}");
    for &(frame, guid, room) in &report.restored {
        assert!(
            report.unit_disposals.iter().any(|&(at, g, saved)| saved && g == guid && at < frame),
            "restored monster {guid} in room {room} was saved before frame {frame}"
        );
        assert!(!report.spawned.iter().any(|&(at, g, _)| g == guid && at > frame), "no new monster takes a restored GUID");
    }
    // The walker meets a restored monster again: 0xAC, 0x0A when its room was hidden, 0xAC.
    assert!(
        report.restored.iter().any(|&(_, guid, _)| walker_events.iter().filter(|ev| **ev == Ev::Assign(guid)).count() >= 2),
        "the walker receives a restored monster's 0xAC again
{summary}"
    );
    // Players start with the Act I town flag and gain flags for each level entered.
    assert_eq!(report.portal_flags[0], portal_bit(TOWN_LEVEL) | portal_bit(MOOR_LEVEL), "walker portal flags");
    assert_eq!(report.portal_flags[1], portal_bit(TOWN_LEVEL) | portal_bit(MOOR_LEVEL), "observer portal flags");

    // Derive each client's map packets from its logical neighbor lists.
    let near = |room: usize| report.near[room].iter().copied().filter(|&r| r != refused).collect::<Vec<_>>();
    for (client, stream_events) in [(0, &walker_events), (1, &idle_events)] {
        let mut expected = Vec::new();
        for change in report.changes.iter().filter(|change| change.client == client) {
            let new = near(change.new);
            let old = change.old.map(near).unwrap_or_default();
            let adds: Vec<usize> = new.iter().copied().filter(|room| !old.contains(room)).collect();
            let removes: Vec<usize> = old.iter().copied().filter(|room| !new.contains(room)).collect();
            assert_eq!((&change.revealed, &change.hidden), (&adds, &removes), "client {client} change {change:?}");
            expected.extend(adds.into_iter().map(Ev::Add));
            expected.extend(removes.into_iter().map(Ev::Remove));
        }
        let got: Vec<Ev> = stream_events.iter().filter(|ev| matches!(ev, Ev::Add(_) | Ev::Remove(_))).cloned().collect();
        assert_eq!(got, expected, "client {client} map packets\n{summary}");
    }

    // The walker crossed into the Blood Moor and back.
    let walker_changes: Vec<_> = report.changes.iter().filter(|change| change.client == 0).collect();
    let entries: Vec<(i32, i32)> = walker_changes.iter().filter_map(|change| change.level_entry).collect();
    assert_eq!(entries, vec![(TOWN_LEVEL, MOOR_LEVEL), (MOOR_LEVEL, TOWN_LEVEL)], "{summary}");
    // Entering the Rogue Encampment: the Act I intro flags in the writer's order, right before
    // that change's first 0x07; leaving it: none.
    let npc: Vec<usize> = walker_events.iter().enumerate().filter(|(_, ev)| matches!(ev, Ev::Npc(_))).map(|(i, _)| i).collect();
    assert_eq!(npc.len(), 1, "one 0x91");
    let Ev::Npc(flags) = &walker_events[npc[0]] else { unreachable!() };
    let mut want = vec![0x94, 0x93];
    want.resize(flags.len().max(2), 0xffff);
    assert_eq!(flags, &want);
    let back = walker_changes.iter().find(|change| change.level_entry == Some((MOOR_LEVEL, TOWN_LEVEL))).unwrap();
    let first_add = back.revealed.first().copied().map(Ev::Add);
    if let Some(first_add) = first_add {
        assert_eq!(walker_events.get(npc[0] + 1), Some(&first_add), "0x91 precedes the town 0x07s");
    }

    // Monster rooms over the run (spawn rooms and every room a monster stood in).
    let mut monster_rooms: HashMap<u32, BTreeSet<usize>> = HashMap::new();
    for &(_, guid, room) in &report.spawned {
        monster_rooms.entry(guid).or_default().insert(room as usize);
    }
    for frame in &report.monsters {
        for &(guid, room, _) in frame {
            if let Some(room) = room {
                monster_rooms.entry(guid).or_default().insert(room as usize);
            }
        }
    }
    for (client, stream_events) in [(0, &walker_events), (1, &idle_events)] {
        let mut revealed = BTreeSet::new();
        let mut known = BTreeSet::new();
        let (mut assigns, mut moves) = (0, 0);
        for ev in stream_events.iter() {
            match ev {
                Ev::Add(room) => assert!(revealed.insert(*room), "client {client} room {room} revealed twice"),
                Ev::Remove(room) => assert!(revealed.remove(room), "client {client} hid unrevealed room {room}"),
                Ev::Assign(guid) => {
                    let rooms = monster_rooms.get(guid).unwrap_or_else(|| panic!("0xAC of unknown monster {guid}"));
                    assert!(rooms.iter().any(|room| revealed.contains(room)), "client {client}: 0xAC of {guid} outside its rooms");
                    let level = report.rooms[*rooms.iter().next().unwrap()].0;
                    assert!(level == MOOR_LEVEL || level == TOWN_LEVEL);
                    assert!(rooms.iter().all(|&room| report.rooms[room].0 == level), "monster {guid} stays on one level");
                    assert!(known.insert(*guid), "client {client}: monster {guid} assigned twice without a removal");
                    assigns += 1;
                }
                Ev::RemoveUnit(1, guid) => assert!(known.remove(guid), "client {client}: 0x0A of unknown monster {guid}"),
                Ev::Move(guid) => {
                    assert!(known.contains(guid), "client {client}: move of unassigned monster {guid}");
                    moves += 1;
                }
                _ => {}
            }
        }
        eprintln!("client {client}: {assigns} monsters revealed, {moves} moves");
        assert!(assigns > 0 && moves > 0, "client {client} meets the population\n{summary}");
    }
    // Objects restored on the return walk keep their saved positions and receive new GUIDs.
    eprintln!(
        "objects: {} disposed ({} saved), {} restored",
        report.object_disposals.len(),
        report.object_disposals.iter().filter(|d| d.4).count(),
        report.object_restores.len()
    );
    assert!(report.object_disposals.iter().any(|d| d.4), "a freed room saves an object
{summary}");
    assert!(!report.object_restores.is_empty(), "a reallocated room restores its objects
{summary}");
    for &(guid, room, class, at) in &report.object_restores {
        assert!(
            report.object_disposals.iter().any(|&(_, old, c, p, saved)| saved && c == class && p == at && old != guid),
            "restored object {guid} (class {class} at {at:?}, room {room}) matches a saved record"
        );
    }
    // Each client sees an object once per reveal (0x51) and loses it with its room (0x0A).
    for (client, stream_events) in [(0, &walker_events), (1, &idle_events)] {
        let mut known = BTreeSet::new();
        for ev in stream_events.iter() {
            match ev {
                Ev::Object(guid) => assert!(known.insert(*guid), "client {client}: object {guid} sent twice"),
                Ev::RemoveUnit(2, guid) => assert!(known.remove(guid), "client {client}: 0x0A of unknown object {guid}"),
                _ => {}
            }
        }
    }
    assert!(
        report.object_restores.iter().any(|r| walker_events.contains(&Ev::Object(r.0))),
        "the walker receives a restored object's 0x51
{summary}"
    );

    // The live AI's room table is the act room list with the world's room seeds and the
    // allocated part of each logical near list.
    let mut ai_rooms: Vec<usize> = report.ai_rooms.iter().map(|r| r.0 as usize).collect();
    let mut act: Vec<usize> = report.act_seeds.iter().map(|r| r.0).collect();
    ai_rooms.sort_unstable();
    act.sort_unstable();
    assert_eq!(ai_rooms, act, "AI room table");
    for (room, town, near, seed) in &report.ai_rooms {
        let room = *room as usize;
        assert_eq!(*town, report.rooms[room].0 == TOWN_LEVEL);
        assert!(near.iter().all(|&n| report.near[room].contains(&(n as usize)) && act.contains(&(n as usize))));
        assert_eq!(Some(seed), report.act_seeds.iter().find(|r| r.0 == room).map(|r| &r.1), "room {room} seed");
    }
    // Town NPCs spawn on frame one because both levels share the act population list.
    assert!(
        report.spawned.iter().any(|&(frame, _, room)| frame == 1 && report.rooms[room as usize].0 == TOWN_LEVEL),
        "town preset NPCs
{summary}"
    );
    // Leaving the Blood Moor removed every monster the walker knew.
    let removed = walker_events.iter().filter(|ev| matches!(ev, Ev::RemoveUnit(1, _))).count();
    let assigned = walker_events.iter().filter(|ev| matches!(ev, Ev::Assign(_))).count();
    assert!(removed > 0 && removed <= assigned);

    // The idle client receives 0x04 after all first-frame monster assignments in nearby rooms.
    let idle_room = report.changes.iter().find(|change| change.client == 1).unwrap().new;
    let ready_at = idle_events.iter().position(|ev| *ev == Ev::Ready).expect("idle 0x04");
    let first_frame: BTreeSet<u32> = report
        .spawned
        .iter()
        .filter(|&&(frame, _, room)| frame == 1 && near(idle_room).contains(&(room as usize)))
        .map(|&(_, guid, _)| guid)
        .collect();
    assert!(!first_frame.is_empty(), "the idle client's rooms hold monsters");
    for guid in &first_frame {
        let at = idle_events.iter().position(|ev| *ev == Ev::Assign(*guid)).unwrap_or_else(|| panic!("0xAC of {guid}"));
        assert!(at < ready_at, "0xAC of {guid} before the idle 0x04");
    }

    // No position jumps: the walker's frame positions, its 0x95 positions and every monster.
    for pair in report.positions.windows(2) {
        let [a, b] = [pair[0][0], pair[1][0]];
        assert!((a[0] - b[0]).abs() <= 2 && (a[1] - b[1]).abs() <= 2, "walker jump {a:?} -> {b:?}");
    }
    let vitals: Vec<[i32; 2]> =
        walker_events.iter().filter_map(|ev| if let Ev::Pos(p) = ev { Some(*p) } else { None }).filter(|p| *p != [0, 0]).collect();
    // Recheck vitals every 20 room ticks. Unchanged values require more than three skips and a
    // two-subtile move before sending. Each reported position must match a server position.
    assert!(!vitals.is_empty());
    let trajectory: BTreeSet<[i32; 2]> = report.positions.iter().map(|frame| frame[0]).collect();
    for at in &vitals {
        assert!(trajectory.contains(at), "vitals position {at:?} off the walker's path");
    }
    let mut last: HashMap<u32, (i32, i32)> = HashMap::new();
    for frame in &report.monsters {
        // A freed monster no longer exists; its restore is a new unit with the saved GUID.
        last.retain(|guid, _| frame.iter().any(|&(g, _, _)| g == *guid));
        for &(guid, _, pos) in frame {
            if let Some(prev) = last.insert(guid, pos) {
                assert!((prev.0 - pos.0).abs() <= 2 && (prev.1 - pos.1).abs() <= 2, "monster {guid} jump {prev:?} -> {pos:?}");
            }
        }
    }

    // The players see each other: the init packets on reveal, the mode messages of the other
    // player only, 0x0A on hide, and positions the unit held.
    let trajectories: Vec<BTreeSet<[i32; 2]>> = (0..2).map(|c| report.positions.iter().map(|frame| frame[c]).collect()).collect();
    // A hit can send the victim its own stop packet (0x0D). The walker never attacks, so the total
    // hit count bounds these packets.
    let hits = report.events.iter().filter(|ev| matches!(ev, crate::monster::live::Event::Hit { .. })).count();
    for (client, stream_events) in [(0usize, &walker_events), (1, &idle_events)] {
        let own = client as u32 + 1;
        let other = 2 - client as u32;
        let mut own_hits = 0;
        for ev in stream_events.iter() {
            match ev {
                Ev::PlayerStop(guid, _) if *guid == own => {
                    own_hits += 1;
                    assert!(own_hits <= hits, "client {client} receives its own unit's {ev:?} beyond the {hits} hits");
                }
                Ev::PlayerInit(guid, _) | Ev::PlayerMove(guid, _) | Ev::PlayerStop(guid, _) | Ev::PlayerStates(guid) => {
                    assert_ne!(*guid, own, "client {client} receives its own unit's {ev:?}")
                }
                _ => {}
            }
        }
        let mut known = false;
        let mut inits = 0;
        let (mut moves, mut stops) = (0, 0);
        for (at, ev) in stream_events.iter().enumerate() {
            match *ev {
                Ev::PlayerInit(guid, pos) if guid == other => {
                    assert!(!known, "client {client}: player {other} initialized twice");
                    known = true;
                    inits += 1;
                    assert!(trajectories[other as usize - 1].contains(&pos), "client {client}: 0x59 at {pos:?} off the path");
                    let tail: Vec<&Ev> = stream_events[at + 1..].iter().take(8).collect();
                    assert!(tail[..5].iter().all(|ev| **ev == Ev::PlayerStat(other)), "client {client}: five 0x20 after 0x59: {tail:?}");
                    assert_eq!(*tail[5], Ev::PlayerStates(other), "client {client}: 0xAA after the 0x20s");
                    assert!(matches!(*tail[6], Ev::PlayerMove(g, _) | Ev::PlayerStop(g, _) if g == other), "client {client}: mode message {tail:?}");
                    assert_eq!(*tail[7], Ev::PlayerHover(other), "client {client}: 0x76 last");
                }
                Ev::RemoveUnit(0, guid) if guid == other => {
                    assert!(known, "client {client}: 0x0A of unknown player {other}");
                    known = false;
                }
                Ev::PlayerMove(guid, pos) | Ev::PlayerStop(guid, pos) if guid == other => {
                    assert!(known, "client {client}: mode message of unknown player {other}");
                    assert!(trajectories[other as usize - 1].contains(&pos), "client {client}: {ev:?} off the path");
                    if matches!(ev, Ev::PlayerMove(..)) { moves += 1 } else { stops += 1 }
                }
                _ => {}
            }
        }
        eprintln!("client {client}: player {other} initialized {inits} times, {moves} moves, {stops} stops");
        assert!(inits > 0, "client {client} sees player {other}\n{summary}");
    }
    // The observer saw the walker run and stop.
    let observer_moves = idle_events.iter().filter(|ev| matches!(ev, Ev::PlayerMove(1, _))).count();
    assert!(observer_moves > 0, "the observer receives the walker's 0x0F");
    // The walker ends in town.
    let end = report.positions.last().unwrap()[0];
    assert_eq!(planner.level(end), Some(TOWN_LEVEL), "walker ends at {end:?}");
}

fn fnv1a(words: &[u32]) -> u64 {
    words.iter().flat_map(|word| word.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

/// Snapshot population state, room geometry, neighbors, seeds, collision and town presets in map
/// order before the pass.
fn pass_input(world: &World<'_>, source: &WorldSource) -> String {
    let pop = &world.population;
    let seed = |s: &Seed| format!("[{},{}]", s.words().0, s.words().1);
    let list = |v: &[usize]| v.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
    let mut rooms = Vec::new();
    for (index, room) in world.rooms.iter().enumerate() {
        let active = pop.active(index).filter(|_| pop.act.contains(&index)).map_or("null".to_string(), |a| {
            format!("{{\"seed\":{},\"cells\":[{}]}}", seed(&a.seed), a.cells.iter().map(u16::to_string).collect::<Vec<_>>().join(","))
        });
        rooms.push(format!(
            "{{\"level\":{},\"origin\":[{},{}],\"size\":[{},{}],\"flags\":{},\"near\":[{}],\"populated\":{},\"near_init\":{},\"tile_data\":{},\"clients\":{},\"tile_units\":{:?},\"active\":{active}}}",
            room.level,
            room.origin[0],
            room.origin[1],
            room.size[0],
            room.size[1],
            room.flags,
            list(world.near(index)),
            pop.populated[index],
            world.activation.near_initialized(index),
            world.activation.has_tile_data(index),
            world.clients[index],
            pop.tile_units(index)
        ));
    }
    let presets: Vec<String> = source
        .town
        .plan
        .preset_units
        .as_ref()
        .unwrap()
        .iter()
        .map(|unit| {
            let kind = match unit.kind {
                crate::preset_resources::act1_town::rooms::PresetUnitKind::Monster => 1,
                crate::preset_resources::act1_town::rooms::PresetUnitKind::Object => 2,
            };
            format!("[{kind},{},{},{},{},{}]", unit.class_id, unit.mode, unit.position[0], unit.position[1], unit.flags)
        })
        .collect();
    format!(
        "{{\"town_count\":{},\"game_seed\":{},\"control\":{},\"guids\":[{},{},{}],\"act\":[{}],\"rooms\":[{}],\"town_presets\":[{}]}}",
        world.town_count,
        seed(&pop.game_seed.read()),
        seed(&pop.control.read()),
        pop.guids[0],
        pop.guids[1],
        pop.guids[2],
        list(&pop.act),
        rooms.join(","),
        presets.join(",")
    )
}

/// The digest words of a pass: the new units' words, the act list, the room seeds after the
/// pass, the game and control seeds and the GUID counters.
fn pass_digest(world: &World<'_>, first_unit: usize) -> (usize, u64, u64, u64, [u32; 7]) {
    let pop = &world.population;
    let units: Vec<u32> = pop.units[first_unit..].iter().flat_map(|unit| unit.words()).collect();
    let act: Vec<u32> = pop.act.iter().map(|&room| room as u32).collect();
    let seeds: Vec<u32> = pop
        .act
        .iter()
        .flat_map(|&room| {
            let (lo, hi) = pop.active(room).unwrap().seed.words();
            [room as u32, lo, hi]
        })
        .collect();
    let (g0, g1) = pop.game_seed.words();
    let (c0, c1) = pop.control.words();
    let state = [g0, g1, c0, c1, pop.guids[0] as u32, pop.guids[1] as u32, pop.guids[2] as u32];
    (pop.units.len() - first_unit, fnv1a(&units), fnv1a(&act), fnv1a(&seeds), state)
}

/// Each pass records the unit count, unit, act list and room seed digests, final seeds and GUID
/// counters. Draw each room seed once after building its tiles at allocation.
const EXPECTED_PASSES: [(usize, u64, u64, u64, [u32; 7]); 3] = [
    (27, 0x7a38_2198_4bdd_98ea, 0x418b_4e77_67c5_f815, 0x9707_3f81_2d32_11b8, [0xcbd8_7570, 0x11e5_cc8b, 0x3c8a_7a3b, 0x60b3_c8eb, 0x32, 0x23, 3]),
    // Populate the newly allocated Den entrance with its exit warp first. Warp tiles and town
    // border links set flag 0x800000, suppressing object and monster density rolls.
    (4, 0xdfaf_12c4_2e65_1c52, 0x7282_deeb_59c8_42d4, 0xe165_416b_d05a_126c, [0xcbe7_3a16, 0x52f0_35d6, 0x3c8a_7a3b, 0x60b3_c8eb, 0x32, 0x26, 4]),
    // Population clears the dirty flag, so the third frame skips the pass.
    (0, 0xcbf2_9ce4_8422_2325, 0x7282_deeb_59c8_42d4, 0xe165_416b_d05a_126c, [0xcbe7_3a16, 0x52f0_35d6, 0x3c8a_7a3b, 0x60b3_c8eb, 0x32, 0x26, 4]),
];

/// Town NPCs and objects interleave with Blood Moor population in act list order. Town draws
/// therefore affect wilderness GUIDs and unit seeds. Check each pass after activation has
/// established neighbor lists, tile data and collision.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn the_town_and_blood_moor_populate_in_one_act_list() {
    let mut archives = installed();
    let (source, stage) = WorldSource::load(&mut archives).unwrap();
    let town_start = source.start.subtile;
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let mut map = world.map.take().unwrap();
    let refused = world.town_count + MOOR_LOGICAL_ROOM;
    let start_room = world.room_at(town_start).unwrap();
    // The observer: the first Blood Moor room whose near rooms hold neither the refused room
    // nor a room of another level (town or Cold Plains); the second pass moves the walker to the first town room beside the
    // Blood Moor.
    let observer = (world.town_count..world.rooms.len())
        .find(|&room| {
            room != refused
                && world.near(room).iter().all(|&near| near != refused && world.rooms[near].level == MOOR_LEVEL)
        })
        .unwrap();
    let seam = (0..world.town_count).find(|&room| world.near(room).iter().any(|&near| near >= world.town_count)).unwrap();
    assert!(!world.near(seam).contains(&refused));
    let dump = std::env::var_os("RR_WORLD8_PASS_DUMP").map(PathBuf::from);
    let mut got = Vec::new();
    // The third pass populates the Den entrance allocated during the second.
    let passes: [&[(Option<usize>, usize)]; 3] = [&[(None, start_room), (None, observer)], &[(Some(start_room), seam)], &[]];
    for (pass, moves) in passes.iter().enumerate() {
        for &(old, new) in moves.iter() {
            world.swap_active(&mut map, old, Some(new)).unwrap();
            if let Some(old) = old {
                world.clients[old] -= 1;
            }
            world.clients[new] += 1;
        }
        // World::init_new_rooms copies the area's cells into the stage first; this test has no
        // live area, so the stage cells are the map's.
        for room in 0..world.rooms.len() {
            if world.activation.is_allocated(room)
                && let Some(active) = world.population.active_mut(room)
            {
                active.cells.clone_from(&map.rooms[room].cells);
            }
        }
        if let Some(dir) = &dump {
            std::fs::write(dir.join(format!("pass{pass}.json")), pass_input(&world, &source)).unwrap();
        }
        let first = world.population.units.len();
        world.init_new_rooms(&mut map).unwrap();
        let kinds: Vec<_> = world.population.units[first..].iter().map(|u| (u.kind, u.class, u.room, u.guid)).collect();
        eprintln!("pass {pass} kinds {kinds:?}");
        got.push(pass_digest(&world, first));
    }
    for (pass, digest) in got.iter().enumerate() {
        eprintln!("pass {pass}: {digest:x?}");
    }
    let towns = world.population.units.iter().filter(|unit| unit.room < world.town_count).count();
    assert!(towns > 0, "town preset units");
    // Offset DS1 path points by the map's subtile origin before assigning them to town NPCs. Every
    // point must lie in a Rogue Encampment room.
    let npc_paths: Vec<_> = world
        .population
        .units
        .iter()
        .filter(|u| u.room < world.town_count)
        .filter_map(|u| Some((u.class, u.position, u.monster.as_ref()?.map_ai.clone()?)))
        .collect();
    for (class, position, path) in &npc_paths {
        eprintln!("town NPC class {class} at {position:?}: {} map AI points", path.len());
        for &(_, x, y) in path {
            assert!(world.room_at([x, y]).is_some_and(|room| room < world.town_count), "class {class}: map AI point ({x}, {y}) outside the town");
        }
    }
    assert!(!npc_paths.is_empty(), "town NPCs with DS1 map AI");
    assert_eq!(got, EXPECTED_PASSES);
    // Check Cain's start marker, 13 town rooms and seven spawns. Preset chickens are excluded as
    // critters. The Rogue is the only counted class, with three packs.
    assert_eq!(world.population.cain_start, Some((20, [4484, 4641])));
    let region = &world.population.town_region;
    assert_eq!((region.rooms_count, region.spawn_count), (13, 7));
    assert_eq!(region.fields.iter().map(|f| (f.class, f.packs)).collect::<Vec<_>>(), vec![(152, 3)]);
    restore_fallbacks(&mut world, &source, observer, dump.as_deref());
}

/// Restore saved monsters after three population passes. Walls block the near corner in one room
/// and every cell in the observer's room. Check radius, random-position and spiral fallbacks, dead
/// collision and the region's adjusted spawn count.
fn restore_fallbacks(world: &mut World<'_>, source: &WorldSource, observer: usize, dump: Option<&std::path::Path>) {
    use crate::preset_resources::act1_town::moor_border::room_population::InactiveSpawn;
    let town = world.town_count;
    let pop = &mut world.population;
    let class = pop.units.iter().find(|u| u.room >= town && u.monster.is_some()).map(|u| u.class).unwrap();
    let second = pop
        .act
        .iter()
        .copied()
        .find(|&room| room >= town && room != observer && pop.populated[room])
        .unwrap();
    let centre = |room: usize| {
        let r = &world.rooms[room];
        [(r.origin[0] + r.size[0] / 2) * 5, (r.origin[1] + r.size[1] / 2) * 5]
    };
    let co = centre(observer);
    let origin2 = [world.rooms[second].origin[0] * 5, world.rooms[second].origin[1] * 5];
    let width2 = (world.rooms[second].size[0] * 5) as usize;
    let far2 = [origin2[0] + width2 as i32 - 4, origin2[1] + world.rooms[second].size[1] * 5 - 4];
    // The alive record sits near the room's first corner: its radius-5 rings stay inside the
    // walled box, the rest of the room is open for the random position.
    let c2 = [origin2[0] + 3, origin2[1] + 3];
    let cells = &mut pop.active_mut(second).unwrap().cells;
    for (i, cell) in cells.iter_mut().enumerate() {
        let (x, y) = (origin2[0] + (i % width2) as i32, origin2[1] + (i / width2) as i32);
        if (x - c2[0]).abs() <= 16 && (y - c2[1]).abs() <= 16 {
            *cell |= 1;
        }
    }
    pop.active_mut(observer).unwrap().cells.iter_mut().for_each(|cell| *cell |= 1);
    let dead_at = far2;
    let records = [(second, [c2, dead_at]), (observer, [co, co])];
    let mut guid = 1000;
    let mut list = Vec::new();
    for (room, positions) in records {
        let count = if room == second { 2 } else { 1 };
        for (k, &position) in positions.iter().take(count).enumerate() {
            let dead = room == second && k == 1;
            let type_flags = 0x200 | if dead { 4 } else { 0 };
            pop.inactive[room].push(InactiveSpawn { class, position, guid, dead, type_flags, umods: [0; 9], name_seed: 0, boss_no: 0, deleted: false, record: list.len() });
            list.push(format!("[{room},{class},{},{},{guid},{}]", position[0], position[1], u8::from(dead)));
            guid += 1;
        }
    }
    if let Some(dir) = dump {
        std::fs::write(dir.join("restore.json"), pass_input(world, source)).unwrap();
        std::fs::write(dir.join("records.json"), format!("[{}]", list.join(","))).unwrap();
    }
    let first = world.population.units.len();
    let spawns = world.population.wild[0].region.spawn_count;
    world.population.room_init(second).unwrap();
    world.population.room_init(observer).unwrap();
    let pop = &world.population;
    let units: Vec<u32> = pop.units[first..].iter().flat_map(|unit| unit.words()).collect();
    let mut seeds = Vec::new();
    let mut cells = Vec::new();
    for &room in &pop.act {
        let active = pop.active(room).unwrap();
        let (lo, hi) = active.seed.words();
        seeds.extend([room as u32, lo, hi]);
        cells.push(room as u32);
        cells.extend(active.cells.iter().map(|&c| u32::from(c)));
    }
    let got = (
        pop.units.len() - first,
        fnv1a(&units),
        fnv1a(&seeds),
        fnv1a(&cells),
        pop.wild[0].region.spawn_count - spawns,
        &pop.restored.iter().map(|&(unit, record)| (pop.units[unit].room, pop.units[unit].guid, record)).collect::<Vec<_>>()[..],
    );
    eprintln!("restore: {got:x?}");
    assert_eq!(got, EXPECTED_RESTORE);
}

/// Check restored units, seed and collision digests, spawn count change and room, GUID and record
/// per unit. The dead monster uses a random position. A spiral places the observer's monster next
/// door. Cross-level collision prevents the other living monster from returning, reducing the
/// region count by one.
const EXPECTED_RESTORE: (usize, u64, u64, u64, i32, &[(usize, i32, usize)]) = (
    2,
    // Exclude density draws at the Den entrance and town border. Use room seeds drawn after tile
    // construction.
    0x247e_7d0b_1987_7220,
    0xcaa8_a681_4a8d_bcb7,
    // Town grids include only previously allocated neighbors. Cross-level tiles also contribute
    // collision. A shared edge belongs to the first allocated room until the neighbor exists, so
    // allocation order affects the stamped cells.
    0xe966_23de_5319_3f99,
    -1,
    &[(46, 1001, 1), (49, 1002, 2)],
);

/// A hit that starts GetHit interrupts Run without an arrival message. The next 0x03 must wait for
/// recovery. Search for a route where a melee hit interrupts a leg and the walker still finishes
/// within two subtiles of the goal. Monsters can occupy the goal cell.
///
/// Only the general AI function logs `Event::Think`. When no target lies within the AI radius
/// (default 0x23), wandering schedules a retry 10 to 0x19 frames later without logging that event.
/// Losing the last nearby client cancels the timer.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_monster_hit_interrupts_the_moving_walker() {
    use crate::monster::live::Event;
    let planner = plan();
    let tree = planner.bfs(planner.start);
    let first_moor_depth = tree.iter().filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL)).map(|(_, &(_, d))| d).min().unwrap();
    let mut data = installed();
    let (source, stage) = WorldSource::load(&mut data).unwrap();
    // The route turns about 140 path steps past the level entry; the first turn (140, then
    // 10-step offsets from 80 to 280; at each depth the westmost, eastmost, northmost and
    // southmost cell) whose first hit on the walker lands while it runs and starts GetHit is
    // checked, so the test follows the Blood Moor population instead of one fixed route.
    let mut checked = Vec::new();
    let turns = [140i64, 150, 160, 170, 180, 190, 200, 210, 220, 230, 240, 250, 260, 270, 280, 130, 120, 110, 100, 90, 80]
        .into_iter()
        .flat_map(|turn| (0..4).map(move |tie| (turn, tie)));
    let (outward, points, streams, report, hit, attacker, damage) = turns
        .into_iter()
        .find_map(|(turn, tie)| {
            let goal = *tree
                .iter()
                .filter(|(at, _)| planner.level(**at) == Some(MOOR_LEVEL))
                .min_by_key(|&(at, &(_, depth))| {
                    let key = match tie {
                        0 => *at,
                        1 => [-at[0], -at[1]],
                        2 => [at[1], at[0]],
                        _ => [-at[1], -at[0]],
                    };
                    ((depth as i64 - i64::from(first_moor_depth) - turn).abs(), key)
                })
                .unwrap()
                .0;
            let outward = path_to(&tree, goal);
            let entry = outward.iter().position(|&at| planner.level(at) == Some(MOOR_LEVEL)).unwrap();
            let back: Vec<[i32; 2]> = outward[entry..].iter().rev().copied().collect();
            let mut points = waypoints(&outward);
            points.extend(waypoints(&back));
            points.extend(waypoints(&outward[entry..]));
            // Then it shuttles over the route's last 12 cells, so the monsters the walk drew in
            // reach it while it runs.
            let shuttle = outward[outward.len().saturating_sub(13)];
            for _ in 0..25 {
                points.push(shuttle);
                points.push(goal);
            }
            let world = World::new(&source, stage.clone(), start(), GAME).unwrap();
            let mut walker = world_client(1, b"Walker", planner.start, points.len(), WALKER_INTRO);
            let unit = walker.client.unit.as_mut().unwrap();
            unit.hitpoints = 16 << 8;
            unit.max_life = 16 << 8;
            let config = WorldHost { clients: vec![walker], frames: 3600, quests: None };
            let mut script = logon(b"Walker");
            for point in &points {
                script.extend(run_to(point[0] as u16, point[1] as u16));
            }
            let (streams, report) = serve(config, vec![script], world);
            // The first hit on the walker (unit 0) that starts GetHit lands while it runs.
            let first = report.events.iter().find_map(|ev| match *ev {
                Event::Hit { frame, attacker, victim: 0, result, damage, .. }
                    if result & 4 != 0
                        && report.events.iter().any(|ev| matches!(*ev, Event::Mode { frame: f, unit: 0, mode: 4 } if f == frame)) =>
                {
                    Some((frame, attacker, damage))
                }
                _ => None,
            });
            // ... and the walker finishes the route within the frames: every walk read, ending at
            // the goal (a monster may stand on the goal cell itself).
            let end = report.positions.last().map(|at| at[0]);
            let near = |a: [i32; 2], b: [i32; 2]| (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) <= 2;
            let finished = report.walks.len() == points.len() && end.is_some_and(|at| near(at, goal));
            let Some((hit, attacker, damage)) = first else {
                checked.push((turn, tie, goal, first, end, false, false));
                return None;
            };
            let at_hit = report.positions[hit as usize - 1][0];
            let running = hit > 2 && at_hit != report.positions[hit as usize - 3][0];
            // ... mid-leg: the current 0x03 target is more than two subtiles ahead.
            let target = report.walks.iter().filter(|walk| walk.0 <= hit).last().map(|walk| walk.2);
            let mid_leg = target.is_some_and(|[x, y]| (at_hit[0] - i32::from(x)).abs().max((at_hit[1] - i32::from(y)).abs()) > 2);
            checked.push((turn, tie, goal, first, end, running, mid_leg));
            (running && mid_leg && finished).then_some((outward, points, streams, report, hit, attacker, damage))
        })
        .unwrap_or_else(|| panic!("a monster hits the running walker on one of the routes (turn, tie, goal, first GetHit hit, end, running, mid-leg): {checked:?}"));
    let _ = (attacker, damage);
    let at = |frame: u32| report.positions[frame as usize - 1][0];
    // A run advances one subtile every second frame here; the movement of the hit frame runs
    // before its timers.
    assert_ne!(at(hit), at(hit - 2), "the walker runs when the hit lands");
    assert!(
        report.events.iter().any(|ev| matches!(*ev, Event::Mode { frame, unit: 0, mode: 4 } if frame == hit)),
        "GetHit starts with the hit"
    );
    assert_eq!(report.interrupted.first(), Some(&(hit + 1, 0)), "the next frame's movement finds GetHit");
    // GetHit ends in Neutral; the next 0x03 is read after that, and the walker stands still in
    // between.
    let neutral = report
        .events
        .iter()
        .find_map(|ev| match *ev {
            Event::Mode { frame, unit: 0, mode } if frame > hit && mode != 4 => Some((frame, mode)),
            _ => None,
        })
        .expect("GetHit ends");
    assert_eq!(neutral.1, 1, "GetHit returns to Neutral");
    let next_walk = report.walks.iter().find(|walk| walk.0 > hit).expect("the walk goes on after the hit");
    assert!(next_walk.0 >= neutral.0, "0x03 read at {} before GetHit ended at {}", next_walk.0, neutral.0);
    for frame in hit..next_walk.0 {
        assert_eq!(at(frame), at(hit), "the walker stands while hit (frame {frame})");
    }
    // The route still completes and nothing jumps.
    assert_eq!(report.walks.len(), points.len());
    assert!(report.walks.iter().all(|walk| walk.3), "every walk found a path");
    let [end, goal] = [report.positions.last().unwrap()[0], *outward.last().unwrap()];
    assert!((end[0] - goal[0]).abs().max((end[1] - goal[1]).abs()) <= 2, "the walker ends at {end:?}, goal {goal:?}");
    for pair in report.positions.windows(2) {
        let [a, b] = [pair[0][0], pair[1][0]];
        assert!((a[0] - b[0]).abs() <= 2 && (a[1] - b[1]).abs() <= 2, "walker jump {a:?} -> {b:?}");
    }
    let mut last: HashMap<u32, (i32, i32)> = HashMap::new();
    for frame in &report.monsters {
        last.retain(|guid, _| frame.iter().any(|&(g, _, _)| g == *guid));
        for &(guid, _, pos) in frame {
            if let Some(prev) = last.insert(guid, pos) {
                assert!((prev.0 - pos.0).abs() <= 2 && (prev.1 - pos.1).abs() <= 2, "monster {guid} jump {prev:?} -> {pos:?}");
            }
        }
    }
    // The monsters keep acting after the hit: mode changes and moves on the wire.
    assert!(report.events.iter().any(|ev| matches!(*ev, Event::Mode { frame, unit, .. } if frame > hit + 25 && unit != 0)));
    let events = events(&streams[0], &report.rooms);
    assert!(events.iter().filter(|ev| matches!(ev, Ev::Move(_))).count() > 10);
}

/// Populate the generated Act I levels one room at a time across map seeds. Check that the first
/// five wilderness levels have no unsupported cases and that ownership survives transfer to the
/// live area. A SetBoss leader owns itself and lists its minions, each of which points back to the
/// leader.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn every_generated_act_one_level_populates_with_its_minion_links() {
    use super::generated::WILD_LEVELS;
    let mut archives = installed();
    let mut fails = Vec::new();
    for map_seed in [3u32, 0, 1, 2, 4, 5, 6, 7] {
        let (source, stage) = WorldSource::generate(&mut archives, map_seed).unwrap();
        let levels: Vec<i32> = source.wild_levels.iter().map(|level| level.id).collect();
        for id in WILD_LEVELS {
            if !levels.contains(&id) {
                fails.push(format!("seed {map_seed}: level {id} not generated: {:?}", source.plains_error));
            }
        }
        let mut world = World::new(&source, stage, start(), GAME).unwrap();
        let mut map = world.map.take().unwrap();
        let mut counts: std::collections::BTreeMap<i32, [usize; 4]> = std::collections::BTreeMap::new();
        let mut leaders: HashMap<u32, (u32, bool)> = HashMap::new();
        let mut old = None;
        let order: Vec<usize> = (world.town_count..world.rooms.len()).collect();
        for room in order {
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
            if let Err(error) = world.init_new_rooms(&mut map) {
                fails.push(format!("seed {map_seed}: room {room} (level {}): {error}", world.rooms[room].level));
                break;
            }
            for t in std::mem::take(&mut world.spawn_traits) {
                let unit = world.population.units.iter().find(|u| u.guid as u32 == t.guid).unwrap();
                let level = world.rooms[unit.room].level;
                let c = counts.entry(level).or_default();
                c[0] += 1;
                c[1] += usize::from(t.monster_type & 4 != 0);
                c[2] += usize::from(t.monster_type & 8 != 0);
                if let Some((owner, param, _)) = t.owner {
                    if owner == t.guid {
                        if !param || t.listed_by.is_some() {
                            fails.push(format!("seed {map_seed}: leader {:#x} {t:?}", t.guid));
                        }
                        leaders.insert(owner, (t.guid, true));
                    } else {
                        c[3] += 1;
                        if param || t.listed_by != Some(owner) || !leaders.contains_key(&owner) {
                            fails.push(format!("seed {map_seed}: minion {:#x} {t:?} before or without its leader", t.guid));
                        }
                    }
                } else if t.listed_by.is_some() {
                    fails.push(format!("seed {map_seed}: listed without an owner {t:?}"));
                }
            }
        }
        for id in std::iter::once(MOOR_LEVEL).chain(WILD_LEVELS) {
            let c = counts.get(&id).copied().unwrap_or_default();
            eprintln!("seed {map_seed} level {id}: monsters {} champions {} uniques {} linked minions {}", c[0], c[1], c[2], c[3]);
            if levels.contains(&id) && c[0] == 0 {
                fails.push(format!("seed {map_seed}: level {id} without monsters"));
            }
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
