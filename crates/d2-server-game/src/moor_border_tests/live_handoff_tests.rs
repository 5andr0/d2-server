//! An idle TCP client joins the populated Blood Moor after all five eastward batches of case A. It
//! sees monsters in its room and neighboring rooms move on their own. The client decoder checks
//! each 0xAC for class, position, full life (0x80) and an optional appearance block.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use crate::egress::{frame::Client, host::HostClient, vitals::PlayerVitals};
use d2_gs::{d2gs_messages::{ClientMessage, FrameLen, c2s, s2c_frame_len}, monsters::{self, MonsterPacket}};

use crate::live_handoff::{LiveGame, hand_off};
use crate::preset_resources::act1_town::moor_border::{
    fill_tests::installed,
    room_population::{Components, MONSTER, MoorPopulation, PopulationStart},
    room_population_tests::{schedule, stage},
};
use crate::monster::{
    encounter::{EncounterHost, EncounterReport, serve_level_encounter},
    live::{
        Area, Event, PlayerSpec,
        ai_view::{LiveRoom, SpawnRow},
    },
    monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER, MonStatsTable},
    tables::{ANIMDATA_MEMBER, AnimData, MonClassTable},
};
use crate::seed::Seed;

const PLAYER_GUID: u32 = 1;
const HP0: i32 = 0x400 << 8;
/// Flavie (0x10a) is the only preset NPC without a think function. The live hooks report
/// unsupported branches separately.
const UNPORTED_HOOKS: [&str; 4] = [
    "Create::FindDiagonalNonCollisionCoords",
    "SpawnFindRandomPositionForMonster coord list / warp check",
    "ObjectsMode::InteractWithObject",
    "MonsterTransformMonsterClass without the class rules",
];
const LEVELS_MEMBER: &str = r"data\global\excel\levels.bin";
/// Levels.txt: a count, then 0x220-byte records; MonSpcWalk at 0x2F.
const LEVELS_RECORD: usize = 0x220;
const LEVELS_MON_SPC_WALK: usize = 0x2F;
const BLOOD_MOOR: usize = 2;
const CLASS_FLAVIE: i32 = 0x10a;

fn logon() -> Vec<u8> {
    let mut out = ClientMessage::JoinGame(c2s::JoinGame {
        token: 0x1234,
        game_id: 1,
        class_id: 4,
        version: 0x0e,
        product_constant: 0xED5DCC50,
        join_constant: 0x91A519B6,
        locale: 0,
        client_name: b"Moor".to_vec(),
    })
    .encode();
    out.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    out
}

fn host_client(position: (i32, i32), room: u32, near: Vec<u32>) -> HostClient {
    let unit = PlayerVitals {
        hitpoints: HP0,
        max_life: HP0,
        mana: 0x20 << 8,
        max_mana: 0x20 << 8,
        stamina: 0x80 << 8,
        max_stamina: 0x80 << 8,
        experience: 0,
        hpregen: 0,
        last_sent_hp_pct: 0x80,
        position: (position.0 as u32, position.1 as u32),
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    };
    let client = Client {
        client_no: 1,
        guid: PLAYER_GUID,
        class: 4,
        char_name: b"Moor".to_vec(),
        account: b"qa-world5".to_vec(),
        level: 1,
        party_id: 0xFFFF,
        near_rooms_active: true,
        unit: Some(unit),
        ..Client::default()
    };
    HostClient { client, prime: None, join_frame: 0, room, adjacent_rooms: near }
}

fn packets(stream: &[u8]) -> Vec<Vec<u8>> {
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

struct Counts(Vec<(u16, [u8; 16])>);

impl monsters::AssignTables for Counts {
    fn comp_info(&self, class: monsters::MonsterClassId, component: usize) -> Option<u32> {
        self.0.iter().find(|(c, _)| *c == class.0).map(|(_, counts)| u32::from(counts[component]))
    }
    fn stat_send_bits(&self, _stat: u16) -> Option<(u8, u8)> {
        None
    }
}

/// The whole walk-east population of case a.
fn populated(tables: &crate::preset_resources::act1_town::moor_border::room_population::PopulationTables, stage: crate::preset_resources::act1_town::moor_border::room_tiles::MoorTileStage) -> MoorPopulation<'_> {
    let start = PopulationStart {
        game_seed: Seed::from_words(0x2a6f1d35, 0x5e3b9c41),
        region_seed: 0x13579bdf,
        control_draw: 0x0badf00d,
        guids: [41, 17, 3],
    };
    let batches = schedule(&stage);
    let mut game = MoorPopulation::new(stage, tables, start).unwrap();
    for (rooms, client) in batches {
        for room in rooms {
            game.activate(room).unwrap();
        }
        game.set_clients(&[client]);
        game.init_new_rooms().unwrap();
    }
    game
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn idle_client_in_the_blood_moor_receives_its_monsters_and_their_ai() {
    let (stage, tables) = stage();
    let population = populated(&tables, stage);
    let mut data = installed();
    let game = LiveGame { difficulty: 0, expansion: false, multiplayer: true };
    let handoff = hand_off(&population, &mut data, game).unwrap();
    let spawns = handoff.spawns.clone();

    // The client stands in the room of the first Fallen leader, three subtiles clear of every
    // monster.
    let fallen = spawns.iter().find(|s| s.class == Some(19)).expect("a Fallen in the Blood Moor");
    let room = fallen.room as usize;
    let near: Vec<u32> = population.stage.rooms[room].near.iter().map(|&r| r as u32).collect();
    let r = &population.stage.rooms[room];
    let position = (0..r.size[0] * 5)
        .flat_map(|dx| (0..r.size[1] * 5).map(move |dy| (r.origin[0] * 5 + dx, r.origin[1] * 5 + dy)))
        .filter(|&(x, y)| spawns.iter().all(|s| (s.x - x).abs() > 3 || (s.y - y).abs() > 3))
        .min_by_key(|&(x, y)| (x - fallen.x).abs() + (y - fallen.y).abs())
        .expect("a free subtile");

    let expected: BTreeSet<u32> = spawns.iter().filter(|s| near.contains(&s.room)).map(|s| s.guid).collect();
    assert!(!expected.is_empty());

    let mut counts = vec![(handoff.rules.class.id as u16, handoff.rules.class.components.counts)];
    counts.extend(handoff.classes.iter().map(|rules| (rules.class.id as u16, rules.class.components.counts)));
    let player = PlayerSpec {
        client: 0,
        strength: 30,
        dexterity: 20,
        armor_class: 10,
        tohit: 0,
        tohit_factor: 20,
        seed: (0x0BAD_F00D, 666),
        vitality: 25,
        energy: 10,
        stats: &[],
    };
    let config = EncounterHost {
        clients: vec![host_client(position, room as u32, near.clone())],
        players: vec![player],
        spawns: spawns.clone(),
        rules: handoff.rules,
        frames: 400,
        huffman: false,
        commands: Vec::new(),
        loot: None,
    };
    let (stream, report) = serve(config, handoff.classes, handoff.region, logon());
    let all = packets(&stream);
    let decoded: Vec<MonsterPacket> = all
        .iter()
        .filter(|packet| matches!(packet[0], 0x67..=0x6D | 0xAB | 0xAC))
        .map(|packet| monsters::decode(packet).unwrap().unwrap().0)
        .filter(MonsterPacket::is_monster)
        .collect();
    let log = format!("player at {position:?} room {room} near {near:?}\n{:#?}", report.events);

    // Every monster of the near rooms is revealed once, no other.
    let assigns: Vec<_> = decoded.iter().filter_map(|p| if let MonsterPacket::Assign(a) = p { Some(a) } else { None }).collect();
    let revealed: Vec<u32> = assigns.iter().map(|a| a.id.0).collect();
    assert_eq!(revealed.iter().copied().collect::<BTreeSet<_>>(), expected, "{log}");
    assert_eq!(revealed.len(), expected.len(), "one 0xAC per monster");

    // Each 0xAC carries the population's class, position, full life and components.
    let tables = Counts(counts);
    for assign in &assigns {
        let unit = population.units.iter().find(|u| u.kind == MONSTER && u.guid as u32 == assign.id.0).unwrap();
        let spawn = unit.monster.as_ref().unwrap();
        let want = match spawn.components {
            Components::Rolled(values) => values.map(|v| v as u8),
            Components::Pack(index) => {
                let field = population.wild[0].region.fields.iter().find(|f| f.class == unit.class).unwrap();
                field.components[index as usize].map(|v| v as u8)
            }
        };
        assert_eq!(
            (i32::from(assign.class.0), i32::from(assign.position.x), i32::from(assign.position.y), assign.life.0),
            (unit.class, unit.position[0], unit.position[1], 0x80),
            "0xAC of {}",
            assign.id.0
        );
        // Include the appearance block only if at least one component is nonzero.
        let want = want.iter().any(|&c| c != 0).then_some(want);
        let bits = assign.decode_bits(Some(&tables));
        assert_eq!(bits.components, want, "components of {} (class {})", assign.id.0, unit.class);
    }

    // The client sends nothing after joining: the revealed monsters move on their own.
    let moves = decoded
        .iter()
        .filter(|p| matches!(p, MonsterPacket::Move { .. } | MonsterPacket::MoveToTarget { .. }))
        .filter(|p| expected.contains(&p.unit_id().0))
        .count();
    assert!(moves > 0, "autonomous AI output\n{log}");
    let unported = report.events.iter().filter(|e| matches!(e, Event::Unported { .. })).count();
    eprintln!(
        "room {room} near {near:?}: {} monsters, {} revealed, {moves} moves, {} monster packets, {unported} unported",
        spawns.len(),
        expected.len(),
        decoded.len()
    );
    // Monsters outside the near rooms never think (no AI timer until a reveal).
    assert!(decoded.iter().all(|p| expected.contains(&p.unit_id().0)), "{log}");
    // Only the classes without a ported think function report it.
    for event in &report.events {
        if let Event::Unported { unit, what, .. } = event {
            let class = spawns[*unit as usize - 1].class.unwrap();
            assert!(UNPORTED_HOOKS.contains(what), "unported {what} for class {class}\n{log}");
        }
    }
}

/// The live AI hooks with the level's rooms (seed, rectangle, near list), the whole MonStats
/// table and Levels.txt MonSpcWalk installed: an idle client in the Blood Moor room whose near
/// rooms hold the most AI kinds sees several think functions act on their own (`AiView`).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn idle_client_sees_several_think_functions_through_the_live_hooks() {
    let (stage, tables) = stage();
    let population = populated(&tables, stage);
    let mut data = installed();
    let game = LiveGame { difficulty: 0, expansion: false, multiplayer: true };
    let handoff = hand_off(&population, &mut data, game).unwrap();
    let spawns = handoff.spawns.clone();
    let bytes = |data: &mut crate::preset_resources::DataSource, name: &str| crate::preset_resources::read_table(data, name).unwrap().bytes;
    let monstats = bytes(&mut data, MONSTATS_MEMBER);
    let monstats2 = bytes(&mut data, MONSTATS2_MEMBER);
    let anim = AnimData::parse(&bytes(&mut data, ANIMDATA_MEMBER)).unwrap();
    let levels = bytes(&mut data, LEVELS_MEMBER);
    let spc_walk = levels[4 + BLOOD_MOOR * LEVELS_RECORD + LEVELS_MON_SPC_WALK];
    let table = MonStatsTable::parse(&monstats, &monstats2).unwrap();
    let ai_of = |class: i32| table.ai(class).map_or(-1, |row| row.ai);

    // The room whose near set holds the most MonStats.AI kinds (Flavie's room on a tie).
    let kinds = |room: usize| -> BTreeSet<i16> {
        let near = &population.stage.rooms[room].near;
        spawns.iter().filter(|s| near.contains(&(s.room as usize))).map(|s| ai_of(s.class.unwrap())).collect()
    };
    let flavie = spawns.iter().find(|s| s.class == Some(CLASS_FLAVIE)).map(|s| s.room as usize);
    let room = spawns
        .iter()
        .map(|s| s.room as usize)
        .max_by_key(|&r| (kinds(r).len(), Some(r) == flavie))
        .expect("a populated room");
    // Keep three subtiles clear of monsters. Within the default AI radius (0x23), maximize the
    // number of distinct AI kinds, then minimize distance to the monsters' center, excluding
    // Flavie. This puts the player in range for basic targeting.
    let candidates: Vec<usize> = population.stage.rooms[room].near.clone();
    let group: Vec<_> = spawns.iter().filter(|s| candidates.contains(&(s.room as usize)) && s.class != Some(CLASS_FLAVIE)).collect();
    let (cx, cy) = (group.iter().map(|s| s.x).sum::<i32>() / group.len() as i32, group.iter().map(|s| s.y).sum::<i32>() / group.len() as i32);
    let stage_rooms = &population.stage.rooms;
    let (position, room) = candidates
        .iter()
        .flat_map(|&n| {
            let r = &stage_rooms[n];
            (0..r.size[0] * 5).flat_map(move |dx| (0..r.size[1] * 5).map(move |dy| ((r.origin[0] * 5 + dx, r.origin[1] * 5 + dy), n)))
        })
        .filter(|&((x, y), _)| spawns.iter().all(|s| (s.x - x).abs() > 3 || (s.y - y).abs() > 3))
        .min_by_key(|&((x, y), _)| {
            let reached: BTreeSet<i16> =
                group.iter().filter(|s| (s.x - x).pow(2) + (s.y - y).pow(2) < 30 * 30).map(|s| ai_of(s.class.unwrap())).collect();
            (std::cmp::Reverse(reached.len()), (x - cx).abs() + (y - cy).abs())
        })
        .expect("a free subtile");
    let near: Vec<u32> = population.stage.rooms[room].near.iter().map(|&r| r as u32).collect();
    let expected: BTreeSet<u32> = spawns.iter().filter(|s| near.contains(&s.room)).map(|s| s.guid).collect();
    let near_kinds = kinds(room);
    assert!(near_kinds.len() >= 3, "AI kinds near room {room}: {near_kinds:?}");

    let rooms: Vec<(u32, LiveRoom)> = population
        .stage
        .rooms
        .iter()
        .enumerate()
        .filter_map(|(i, room)| {
            let active = room.active.as_ref()?;
            let rect = [room.origin[0] * 5, room.origin[1] * 5, room.size[0] * 5, room.size[1] * 5];
            let near = room.near.iter().map(|&n| n as u32).collect();
            Some((i as u32, LiveRoom { rect, near, seed: active.seed.clone(), town: false, los_draw: room.flags & 0x80000 != 0, level: BLOOD_MOOR as i32, populated: true }))
        })
        .collect();
    let classes = MonClassTable::parse(&monstats, &monstats2, &anim).unwrap();
    let spawn_rows: BTreeMap<i32, SpawnRow> = (0..table.len() as i32)
        .filter_map(|id| classes.class(id).map(|c| (id, SpawnRow { size_x: c.size_x, spawn_col: c.spawn_col.unwrap_or(0) })))
        .collect();
    let live_table = MonStatsTable::parse(&monstats, &monstats2).unwrap();
    let setup = move |area: &mut Area| {
        area.set_rooms(rooms);
        area.set_monstats(live_table, spawn_rows);
        area.set_mon_spc_walk(BLOOD_MOOR as i32, spc_walk);
    };

    let player = PlayerSpec {
        client: 0,
        strength: 30,
        dexterity: 20,
        armor_class: 10,
        tohit: 0,
        tohit_factor: 20,
        seed: (0x0BAD_F00D, 666),
        vitality: 25,
        energy: 10,
        stats: &[],
    };
    let config = EncounterHost {
        clients: vec![host_client(position, room as u32, near.clone())],
        players: vec![player],
        spawns: spawns.clone(),
        rules: handoff.rules,
        frames: 600,
        huffman: false,
        commands: Vec::new(),
        loot: None,
    };
    let (stream, report) = serve_with(config, handoff.classes, handoff.region, logon(), setup);
    let all = packets(&stream);
    let decoded: Vec<MonsterPacket> = all
        .iter()
        .filter(|packet| matches!(packet[0], 0x67..=0x6D | 0xAB | 0xAC))
        .map(|packet| monsters::decode(packet).unwrap().unwrap().0)
        .filter(MonsterPacket::is_monster)
        .collect();
    let near_spawns: Vec<(i32, u32, i32, i32)> = spawns.iter().filter(|s| near.contains(&s.room)).map(|s| (s.class.unwrap(), s.room, s.x, s.y)).collect();
    let log = format!("player at {position:?} room {room} near {near:?}\nnear spawns {near_spawns:?}\n{:#?}", report.events);
    let class_of = |unit: u32| spawns[unit as usize - 1].class.unwrap();
    let guid_of = |unit: u32| spawns[unit as usize - 1].guid;

    // These think functions ran for revealed monsters.
    let mut functions: BTreeMap<&str, BTreeSet<i32>> = BTreeMap::new();
    for event in &report.events {
        if let Event::Think { unit, function, .. } = *event {
            assert!(expected.contains(&guid_of(unit)), "only revealed monsters think\n{log}");
            functions.entry(function).or_default().insert(class_of(unit));
        }
    }
    assert!(functions.len() >= 3, "think functions {functions:?}\n{log}");
    if flavie.is_some_and(|f| near.contains(&(f as u32))) {
        assert!(functions.contains_key("ThinkNavi"), "Flavie thinks\n{log}");
    }
    // Their output reaches the idle client: moves of monsters of at least two think functions.
    let moving: BTreeSet<i16> = decoded
        .iter()
        .filter(|p| matches!(p, MonsterPacket::Move { .. } | MonsterPacket::MoveToTarget { .. }))
        .filter_map(|p| spawns.iter().find(|s| s.guid == p.unit_id().0))
        .map(|s| ai_of(s.class.unwrap()))
        .collect();
    assert!(moving.len() >= 2, "AI kinds that moved {moving:?} of {near_kinds:?}\n{log}");
    for event in &report.events {
        if let Event::Unported { unit, what, .. } = event {
            assert!(UNPORTED_HOOKS.contains(what), "unported {what} for class {}\n{log}", class_of(*unit));
        }
    }
    eprintln!("room {room}: think functions {functions:?}, moving AI kinds {moving:?}, MonSpcWalk {spc_walk}");
}

fn serve(
    config: EncounterHost,
    classes: Vec<crate::monster::live::Rules>,
    region: crate::monster::components::MonsterRegion,
    script: Vec<u8>,
) -> (Vec<u8>, EncounterReport) {
    serve_with(config, classes, region, script, |_| {})
}

fn serve_with(
    config: EncounterHost,
    classes: Vec<crate::monster::live::Rules>,
    region: crate::monster::components::MonsterRegion,
    script: Vec<u8>,
    setup: impl FnOnce(&mut Area) + Send + 'static,
) -> (Vec<u8>, EncounterReport) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || serve_level_encounter(&listener, &config, classes, region, setup));
    let mut wire = TcpStream::connect(address).unwrap();
    wire.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    wire.write_all(&script).unwrap();
    let mut received = Vec::new();
    wire.read_to_end(&mut received).unwrap();
    let report = server.join().unwrap().unwrap();
    (received, report)
}
