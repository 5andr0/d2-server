//! Check room updates and Baal's wave precache over TCP with four clients across three Act V
//! fixture rooms. Installed monster rows determine behavior. The hit log supplies damage for
//! expected life percentages.

use std::collections::BTreeMap;
use std::env;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use crate::data_source::DataSource;
use crate::egress::frame::{Client, PlayerListEntry, relation};
use crate::egress::host::HostClient;
use crate::egress::vitals::PlayerVitals;
use d2_gs::d2gs_messages::{ClientMessage, FrameLen, c2s, s2c_frame_len};

use super::ai_view::{LiveRoom, SpawnRow};
use super::combat::CombatRules;
use super::{Event, PlayerSpec, SpawnSpec};
use crate::item::ground::LootData;
use crate::item::tables::{CHARSTATS_MEMBER, SKILLS_MEMBER};
use crate::monster::components::MonsterRegion;
use crate::monster::encounter::{Command, EncounterHost, EncounterReport, serve_level_encounter};
use crate::monster::live::combat::tables::{self as ctables, MISSCODE_MEMBER, MISSILES_MEMBER, SKILLSCODE_MEMBER};
use crate::monster::monstats::{MONSTATS_MEMBER, MONSTATS2_MEMBER, MonStatsTable};
use crate::monster::states::DIFFICULTYLEVELS_MEMBER;
use crate::monster::tables::{ANIMDATA_MEMBER, AnimData, MonClassTable};
use crate::live_handoff::{ClassTables, LiveGame};
use crate::seed::Seed;

const SUPERUNIQUES_MEMBER: &str = r"data\global\excel\superuniques.bin";
const EXPANSION: LiveGame = LiveGame { difficulty: 0, expansion: true, multiplayer: true };
/// MonStats.AI ordinal for the throne controller.
const AI_BAAL_THRONE: i16 = 134;
const CLASS_ZOMBIE: i32 = 5;
/// The Throne of Destruction is level 131 in act index 4.
const LEVEL_THRONE: i32 = 131;
const ACT_V: u8 = 4;

/// Each room includes itself in its near list. R1 holds the throne, R2 connects the rooms and R3 is
/// outside R1's view.
const R1: u32 = 1;
const R2: u32 = 2;
const R3: u32 = 3;
const ROOMS: [(u32, [i32; 4], &[u32]); 3] = [(R1, [60, 60, 70, 80], &[R1, R2]), (R2, [130, 60, 70, 80], &[R1, R2, R3]), (R3, [200, 60, 100, 80], &[R2, R3])];

const THRONE_GUID: u32 = 0x20;
const ZOMBIE_GUID: u32 = 0x21;
const SPAWN_GUID: u32 = 0x40;
const SPAWN_FRAME: u32 = 10;
const FRAMES: u32 = 120;
/// Queue 0xAB on players 0 and 2 every frame with values outside the normal life range 0..=128.
const AB_C0: u8 = 0xC6;
const AB_C2: u8 = 0xC5;

/// Client 0 shares R1 with the throne. Hostile client 1 sees both ends from R2. Client 2 stands by
/// the zombie in R3. Client 3 stands in R1 but its client act remains Act I.
const SEATS: [(u32, (u32, u32), u32); 4] = [(1, (110, 100), R1), (2, (160, 100), R2), (3, (260, 100), R3), (4, (120, 104), R1)];

struct Installed {
    tables: ClassTables,
    monstats: Vec<u8>,
    monstats2: Vec<u8>,
    anim: Vec<u8>,
    superuniques: Vec<u8>,
    combat: CombatRules,
}

fn installed() -> Installed {
    let root = PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = DataSource::open_legacy(&root, true).unwrap();
    let mut read = |member: &str| archives.read(member).unwrap().unwrap_or_else(|| panic!("{member}")).bytes;
    let monstats = read(MONSTATS_MEMBER);
    let monstats2 = read(MONSTATS2_MEMBER);
    let anim = read(ANIMDATA_MEMBER);
    let superuniques = read(SUPERUNIQUES_MEMBER);
    let (charstats, difficulty, missiles) = (read(CHARSTATS_MEMBER), read(DIFFICULTYLEVELS_MEMBER), read(MISSILES_MEMBER));
    let (skills, skill_code, miss_code) = (read(SKILLS_MEMBER), read(SKILLSCODE_MEMBER), read(MISSCODE_MEMBER));
    let (states, levels) = (read(crate::item::tables::STATES_MEMBER), read(r"data\global\excel\levels.bin"));
    let tables = ClassTables::read(&mut archives).unwrap();
    let items = LootData::load(&mut archives).unwrap().tables;
    let parsed = AnimData::parse(&anim).unwrap();
    let mut combat = ctables::combat_rules(&charstats, &difficulty, &missiles, &skills, &skill_code, &miss_code, &items, &parsed, 0).unwrap();
    super::combat::skill_sor::load_tables(&mut combat.sorc, &states, &levels).unwrap();
    super::combat::skill_druid::load_tables(&mut combat.druid, &states, &monstats, &monstats2, &parsed).unwrap();
    super::combat::summon::load_tables(&mut combat.summon, &mut archives).unwrap();
    Installed { tables, monstats, monstats2, anim, superuniques, combat }
}

impl Installed {
    fn table(&self) -> MonStatsTable {
        MonStatsTable::parse(&self.monstats, &self.monstats2).unwrap()
    }

    fn spawn_rows(&self) -> BTreeMap<i32, SpawnRow> {
        let anim = AnimData::parse(&self.anim).unwrap();
        let classes = MonClassTable::parse(&self.monstats, &self.monstats2, &anim).unwrap();
        (0..self.table().len() as i32)
            .filter_map(|id| classes.class(id).map(|c| (id, SpawnRow { size_x: c.size_x, spawn_col: c.spawn_col.unwrap_or(0) })))
            .collect()
    }

    /// Find the first matching hcIdx and read its class. SuperUniques records follow the count with
    /// stride 0x34, class at 4 and hcIdx at 8.
    fn super_unique_class(&self, hc: i32) -> i32 {
        let su = &self.superuniques;
        let word = |at: usize| i32::from_le_bytes(su[at..at + 4].try_into().unwrap());
        let row = (0..word(0) as usize).find(|&i| word(4 + i * 0x34 + 8) == hc).expect("hcIdx row");
        word(4 + row * 0x34 + 4)
    }
}

fn seat(index: usize, peers: &[usize]) -> HostClient {
    let (guid, position, room) = SEATS[index];
    let unit = PlayerVitals {
        hitpoints: 0x400 << 8,
        max_life: 0x400 << 8,
        mana: 0x20 << 8,
        max_mana: 0x20 << 8,
        stamina: 0x80 << 8,
        max_stamina: 0x80 << 8,
        last_sent_hp_pct: 0x80,
        position,
        path_sp1: Some((0, 0)),
        ..PlayerVitals::default()
    };
    let client = Client {
        client_no: index as i32 + 1,
        guid,
        class: 4,
        char_name: format!("Dirty{index}").into_bytes(),
        account: b"qa-egress3".to_vec(),
        level: 1,
        party_id: 0xFFFF,
        near_rooms_active: true,
        unit: Some(unit),
        level_act: Some(ACT_V),
        act: (index == 3).then_some(0),
        player_list: peers
            .iter()
            .map(|&peer| PlayerListEntry { guid: SEATS[peer].0, relationship_flags: relation::HOSTILE, ..PlayerListEntry::default() })
            .collect(),
        ..Client::default()
    };
    let near = ROOMS.iter().find(|r| r.0 == room).unwrap().2.to_vec();
    HostClient { client, prime: None, join_frame: 0, room, adjacent_rooms: near }
}

fn player_spec(client: usize) -> PlayerSpec {
    // Fixture barbarian stats (class 4).
    PlayerSpec {
        client,
        strength: 30,
        dexterity: 20,
        armor_class: 10,
        tohit: 0,
        tohit_factor: 20,
        seed: (0x0BAD_F00D + client as u32, 666),
        vitality: 25,
        energy: 10,
        stats: &[],
    }
}

fn logon(index: usize) -> Vec<u8> {
    let mut out = ClientMessage::JoinGame(c2s::JoinGame {
        token: 0x1234,
        game_id: 1,
        class_id: 4,
        version: 0x0e,
        product_constant: 0xED5DCC50,
        join_constant: 0x91A519B6,
        locale: 0,
        client_name: format!("Dirty{index}").into_bytes(),
    })
    .encode();
    out.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
    out
}

/// Split a raw `af 00` stream using the server packet length table.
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

fn serve(data: &Installed) -> (Vec<Vec<Vec<u8>>>, EncounterReport) {
    let throne = *(0..data.table().len() as i32)
        .filter(|&c| data.table().ai(c).is_some_and(|row| row.ai == AI_BAAL_THRONE))
        .collect::<Vec<_>>()
        .first()
        .expect("a BaalThrone class");
    let mut commands = Vec::new();
    for frame in 1..FRAMES {
        // The fixture unit messages: 0xAB life updates in the players' queues every frame.
        commands.push((frame, Command::Queue { unit: 0, message: super::unit_queue::QueuedMsg::Health { unit_type: 0, guid: SEATS[0].0, hp128: AB_C0 } }));
        commands.push((frame, Command::Queue { unit: 2, message: super::unit_queue::QueuedMsg::Health { unit_type: 0, guid: SEATS[2].0, hp128: AB_C2 } }));
    }
    let spawn = SpawnSpec { guid: SPAWN_GUID, x: 266, y: 104, seed: (0x2468, 666), room: R3, class: Some(CLASS_ZOMBIE), creation_level: None };
    commands.push((SPAWN_FRAME, Command::Spawn { spawn }));
    let config = EncounterHost {
        clients: vec![seat(0, &[]), seat(1, &[0, 2]), seat(2, &[]), seat(3, &[])],
        players: (0..4).map(player_spec).collect(),
        spawns: vec![
            SpawnSpec { guid: THRONE_GUID, x: 100, y: 100, seed: (0x1000, 666), room: R1, class: Some(throne), creation_level: None },
            SpawnSpec { guid: ZOMBIE_GUID, x: 263, y: 100, seed: (0x1001, 666), room: R3, class: Some(CLASS_ZOMBIE), creation_level: None },
        ],
        rules: data.tables.rules(throne, EXPANSION).unwrap(),
        frames: FRAMES,
        huffman: false,
        commands,
        loot: None,
    };
    let classes = vec![data.tables.rules(CLASS_ZOMBIE, EXPANSION).unwrap()];
    let (table, rows, superuniques, combat) = (data.table(), data.spawn_rows(), data.superuniques.clone(), data.combat.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        serve_level_encounter(&listener, &config, classes, MonsterRegion::default(), move |area| {
            area.set_rooms(ROOMS.iter().map(|&(id, rect, near)| {
                (id, LiveRoom { rect, near: near.to_vec(), seed: Seed::from_words(0x5EED + id, 666), town: false, los_draw: false, level: LEVEL_THRONE, populated: true })
            }));
            area.set_monstats(table, rows);
            area.set_super_uniques(&superuniques);
            area.st.combat.rules = Some(combat);
        })
    });
    let mut wires = Vec::new();
    for index in 0..4 {
        let mut wire = TcpStream::connect(address).unwrap();
        wire.set_read_timeout(Some(Duration::from_secs(300))).unwrap();
        wire.write_all(&logon(index)).unwrap();
        wires.push(wire);
    }
    let readers: Vec<_> = wires
        .into_iter()
        .map(|mut wire| {
            thread::spawn(move || {
                let mut received = Vec::new();
                wire.read_to_end(&mut received).unwrap();
                received
            })
        })
        .collect();
    let streams = readers.into_iter().map(|reader| packets(&reader.join().unwrap())).collect();
    (streams, server.join().unwrap().unwrap())
}

fn unit_packet(opcode: u8, unit_type: u8, guid: u32, tail: &[u8]) -> Vec<u8> {
    let mut p = vec![opcode, unit_type];
    p.extend_from_slice(&guid.to_le_bytes());
    p.extend_from_slice(tail);
    p
}

fn count(stream: &[Vec<u8>], packet: &[u8]) -> usize {
    stream.iter().filter(|p| p.as_slice() == packet).count()
}

/// The monster GUID immediately follows opcode 0xAC.
fn adds(stream: &[Vec<u8>], guid: u32) -> usize {
    stream.iter().filter(|p| p[0] == 0xAC && p[1..5] == guid.to_le_bytes()).count()
}

/// Initial reveals follow room adjacency even for client 3, whose mismatched act suppresses
/// subsequent updates. The throne queues wave 0 (hcIdx 0x3D) before sound 0x10 for clients 0 and 1.
/// Only hostile client 1 gets queued 0xAB values, suppressed during a full life update. Room order
/// puts player 0 before player 2 and the zombie. Clients 1 and 2 see the new R3 monster exactly
/// once on its spawn frame.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dirty_room_updates_reach_same_room_adjacent_and_far_observers() {
    let data = installed();
    let class = data.super_unique_class(0x3D);
    let (streams, report) = serve(&data);
    let log = |index: usize| format!("{:#?}\n{:02x?}", report.events.iter().filter(|e| !matches!(e, Event::Mode { .. })).collect::<Vec<_>>(), streams[index]);

    // The throne thinks first at the reveal frame (1) + 2.
    let throne_id = 4;
    let thinks: Vec<u32> = report
        .events
        .iter()
        .filter_map(|e| match *e {
            Event::Think { frame, unit, function: "ThinkBaalThrone" } if unit == throne_id => Some(frame),
            _ => None,
        })
        .collect();
    assert_eq!(thinks.first(), Some(&3), "{}", log(0));

    let precache = |class: i32| {
        let mut p = vec![0xA4];
        p.extend_from_slice(&(class as i16).to_le_bytes());
        p
    };
    let mut wave = vec![precache(class)];
    match class {
        62 => wave.push(precache(23)),
        105 => wave.push(precache(381)),
        _ => {}
    }
    let sound = unit_packet(0x2C, 1, THRONE_GUID, &0x10u16.to_le_bytes());
    for (index, sees) in [(0, true), (1, true), (2, false), (3, false)] {
        let stream = &streams[index];
        let a4: Vec<Vec<u8>> = stream.iter().filter(|p| p[0] == 0xA4).cloned().collect();
        let want = if sees { wave.clone() } else { Vec::new() };
        assert_eq!(a4, want, "client {index}: one wave of 0xA4\n{}", log(index));
        assert_eq!(count(stream, &sound), usize::from(sees), "client {index}: the 0x2C\n{}", log(index));
        if sees {
            let last = stream.iter().rposition(|p| p[0] == 0xA4).unwrap();
            let at = stream.iter().position(|p| *p == sound).unwrap();
            assert!(at > last, "client {index}: the sound follows the queue\n{}", log(index));
        }
    }

    // Reveal inits ignore the send marker; the near lists decide.
    for (index, throne, zombie) in [(0, 1, 0), (1, 1, 1), (2, 0, 1), (3, 1, 0)] {
        assert_eq!(adds(&streams[index], THRONE_GUID), throne, "client {index}: throne 0xAC\n{}", log(index));
        assert_eq!(adds(&streams[index], ZOMBIE_GUID), zombie, "client {index}: zombie 0xAC\n{}", log(index));
    }
    // The in-frame spawn: one dirty-pass init where R3 is near.
    for (index, want) in [(0, 0), (1, 1), (2, 1), (3, 0)] {
        assert_eq!(adds(&streams[index], SPAWN_GUID), want, "client {index}: spawn 0xAC\n{}", log(index));
    }

    // The flagged player: c2's 0x0D/0x13 goes to c2 and c1 (R3 in their near lists).
    let c2 = SEATS[2].0;
    let flagged = |stream: &[Vec<u8>]| -> Vec<Vec<u8>> {
        stream.iter().filter(|p| p[0] == 0x0D && p[1] == 0 && p[2..6] == c2.to_le_bytes() && p[6] == 0x13).cloned().collect()
    };
    let own = flagged(&streams[2]);
    assert!(!own.is_empty(), "the zombie's hits flag c2\n{}", log(2));
    assert_eq!(flagged(&streams[1]), own, "c1 gets the same 0x0D\n{}", log(1));
    assert!(flagged(&streams[0]).is_empty() && flagged(&streams[3]).is_empty());
    // Each 0x0D carries the life percentage after a zombie hit.
    let max = 0x400 << 8;
    let mut hp = max;
    let mut after = Vec::new();
    for event in &report.events {
        if let Event::Hit { victim: 2, damage, hit_class, .. } = *event {
            hp -= damage;
            after.push(((hp >> 8) * 100 / (max >> 8), hit_class as u8));
        }
    }
    for packet in &own {
        assert_eq!(packet.len(), 13);
        assert_eq!(packet[7..11], [4, 1, 100, 0], "x 260, y 100 from the dynamic path");
        assert!(after.contains(&(i32::from(packet[12]), packet[11])), "{packet:02x?} against {after:?}");
    }

    // The 0xAB suppression: c1 gets c2's fixture 0xAB in every queued frame except the flagged ones.
    let ab = |guid: u32, value: u8| unit_packet(0xAB, 0, guid, &[value]);
    let queued = FRAMES as usize - 1;
    assert_eq!(count(&streams[1], &ab(c2, AB_C2)) + own.len(), queued, "{}", log(1));
    assert_eq!(count(&streams[1], &ab(SEATS[0].0, AB_C0)), queued, "{}", log(1));
    for index in [0, 2, 3] {
        assert_eq!(count(&streams[index], &ab(c2, AB_C2)) + count(&streams[index], &ab(SEATS[0].0, AB_C0)), 0, "client {index} may not attack\n{}", log(index));
    }

    // Room-major order at c1: c0 (R1), then c2 (R3, newer than the monsters), then the zombie.
    let stream = &streams[1];
    // The reveal init carries the zombie's first update; take a dirty one after the first room pass.
    let first_pass = stream.iter().position(|p| *p == ab(SEATS[0].0, AB_C0)).expect("c0's 0xAB at c1");
    let zombie_update = (first_pass..stream.len())
        .find(|&i| matches!(stream[i][0], 0x67..=0x6D) && stream[i][1..5] == ZOMBIE_GUID.to_le_bytes())
        .expect("a dirty zombie update at c1");
    let fixture: Vec<usize> = (first_pass..zombie_update)
        .filter(|&i| stream[i] == ab(c2, AB_C2) || stream[i] == ab(SEATS[0].0, AB_C0) || (stream[i][0] == 0x0D && stream[i][2..6] == c2.to_le_bytes()))
        .collect();
    let [.., before, last] = fixture[..] else { panic!("two player updates before the zombie's\n{}", log(1)) };
    assert_eq!(stream[before], ab(SEATS[0].0, AB_C0), "R1 first\n{}", log(1));
    assert!(stream[last][2..6] == c2.to_le_bytes(), "then R3's player before its monster\n{}", log(1));
}
