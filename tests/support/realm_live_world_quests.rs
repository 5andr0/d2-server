//! Resume saved quests and travel through Acts I–III with an observer.
//! A refresh (0x40) returns the quest record, optional special data and log.
//! Check Jerhyn's placement, the Tainted Sun eclipse and Hratli's arrival
//! position as the traveller enters each area.

use super::*;

const QUESTOR: CharacterFixture = CharacterFixture {
    name: "QuestActor",
    ..PRIMARY_CHARACTER
};
/// Normal quest record offset (after "Woo!", version and size) and quest word indices.
const QUEST_RECORD: usize = 345;
const QUEST_DEN: usize = 1;
const QUEST_CAIN: usize = 4;
const QUEST_ANDARIEL: usize = 6;
const QUEST_TAINTED_SUN: usize = 11;
const QUEST_TOMBS: usize = 14;
const QUEST_TEMPLE: usize = 21;
/// Internal quest IDs carried in `0x5D` (`QuestItemState`).
const INT_CAIN: u8 = 4;
const INT_TAINTED_SUN: u8 = 10;
/// Waypoint section ("WS" at 633) and Normal difficulty bit bytes (643..657).
const WAYPOINT_NORMAL_BITS: usize = 643;
/// Monster classes expected on the wire.
const WARRIV_ACT1: u16 = 0x9b;
const MESHIF_ACT2: u16 = 0xd2;
const HRATLI_CLASS: u16 = 0xfd;

const LUT_GHOLEIN: u8 = 0x28;
const DRY_HILLS: u8 = 0x2a;
const KURAST_DOCKTOWN: u8 = 0x4b;
const TRAVINCAL: u8 = 0x53;

const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const QUEST_BUDGET: u32 = 300;

/// Verified open-cell route from Lut Gholein's start (`[5153, 5203]`) to Lut Gholein's waypoint
/// (`[5069, 5084]`) on `COMMITTED_MAP_SEED`.
const LUT_GHOLEIN_WAYPOINT_ROUTE: &[[u16; 2]] = &[
    [5145, 5203], [5145, 5195], [5139, 5193], [5131, 5193], [5123, 5193], [5115, 5193],
    [5110, 5190], [5102, 5190], [5094, 5190], [5090, 5186], [5090, 5178], [5090, 5170],
    [5090, 5162], [5090, 5154], [5090, 5146], [5090, 5138], [5087, 5133], [5084, 5128],
    [5084, 5120], [5084, 5112], [5084, 5104], [5081, 5099], [5074, 5098], [5071, 5093],
    [5071, 5086],
];
/// Verified open-cell route from Lut Gholein's waypoint back to start (`[5153, 5203]`) and up to
/// Meshif (`[5204, 5072]`) on `COMMITTED_MAP_SEED`.
const LUT_GHOLEIN_WP_TO_MESHIF_ROUTE: &[[u16; 2]] = &[
    [5071, 5093], [5074, 5098], [5081, 5099], [5084, 5104], [5084, 5112], [5084, 5120],
    [5084, 5128], [5087, 5133], [5090, 5138], [5090, 5146], [5090, 5154], [5090, 5162],
    [5090, 5170], [5090, 5178], [5090, 5186], [5094, 5190], [5102, 5190], [5110, 5190],
    [5115, 5193], [5123, 5193], [5131, 5193], [5139, 5193], [5145, 5195], [5145, 5203],
    [5153, 5203], [5161, 5203], [5164, 5198], [5167, 5193], [5167, 5185], [5168, 5178],
    [5175, 5177], [5175, 5169], [5175, 5161], [5175, 5153], [5175, 5145], [5175, 5137],
    [5175, 5129], [5175, 5121], [5175, 5113], [5175, 5105], [5175, 5097], [5175, 5089],
    [5175, 5081], [5180, 5074], [5188, 5072], [5196, 5072], [5204, 5072],
];
/// Verified open-cell route from Kurast Docks' start (`[5118, 5168]`) to Kurast Docks' waypoint
/// (`[5159, 5049]`) on `COMMITTED_MAP_SEED`.
const KURAST_DOCKS_WAYPOINT_ROUTE: &[[u16; 2]] = &[
    [5126, 5168], [5133, 5167], [5133, 5159], [5133, 5151], [5133, 5143], [5133, 5135],
    [5133, 5127], [5133, 5119], [5133, 5111], [5135, 5105], [5137, 5099], [5144, 5098],
    [5152, 5098], [5153, 5091], [5158, 5088], [5158, 5080], [5158, 5072], [5158, 5064],
    [5158, 5056], [5158, 5051],
];

fn waypoint_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let mut wp_ids = BTreeMap::new();
    for level in [LUT_GHOLEIN, DRY_HILLS, KURAST_DOCKTOWN, TRAVINCAL] {
        wp_ids.insert(level, levels_bytes[4 + usize::from(level) * 0x220 + 0xe4]);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    for class in 0..obj_count {
        if objects_bytes[4 + class * 0x1c0 + 0x1b3] == 23 {
            wp_classes.insert(class as u16);
        }
    }
    (wp_ids, wp_classes)
}

fn logged_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let before = seat.position();
    loop {
        let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        log.push(frame.clone());
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    if seat.position() == before {
        seat.idle += 1;
    }
}

fn logged_pair_exchange(a: &mut Seat, a_log: &mut Vec<Vec<u8>>, b: &mut Seat, b_log: &mut Vec<Vec<u8>>) {
    a.ping_sent = Instant::now();
    b.ping_sent = Instant::now();
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    for (seat, log) in [(a, a_log), (b, b_log)] {
        let before = seat.position();
        loop {
            let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
            log.push(frame.clone());
            if seat.handle(&frame) {
                break;
            }
        }
        seat.exchanges += 1;
        if seat.position() == before {
            seat.idle += 1;
        }
    }
}

fn npc_command(opcode: u8, guid: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

fn reach_npc(seat: &mut Seat, log: &mut Vec<Vec<u8>>, class: u16, known: &BTreeSet<u32>) -> u32 {
    for _ in 0..QUEST_BUDGET {
        let npc = seat
            .monsters
            .iter()
            .find(|(guid, m)| m.class == class && m.alive && !known.contains(guid))
            .map(|(&guid, m)| (guid, m.at));
        if let Some((guid, at)) = npc
            && seat.approach(at, 3)
        {
            return guid;
        }
        logged_exchange(seat, log);
    }
    panic!(
        "NPC {class:#x} not reached: {:?}: {}",
        seat.monsters.values().map(|m| (m.class, m.at)).collect::<Vec<_>>(),
        seat.summary()
    );
}

fn talk(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc: u32) {
    let infos = seat.npc_infos.len();
    for attempt in 0..QUEST_BUDGET {
        if seat.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == npc) {
            seat.send(&npc_command(0x2F, npc));
            logged_exchange(seat, log);
            return;
        }
        if attempt % 12 == 0 {
            if let Some(at) = seat.monsters.get(&npc).map(|m| m.at) {
                seat.approach(at, 3);
            }
            seat.send(&npc_command(0x13, npc));
        }
        logged_exchange(seat, log);
    }
    panic!("no 0x27 from {npc}: {}", seat.summary());
}

fn wait_for_act_warp(seat: &mut Seat, log: &mut Vec<Vec<u8>>, from: usize) -> (usize, usize) {
    seat.objects.clear();
    // Act III MPQ generation can exceed 30s when sibling builds run concurrently.
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut loaded = None;
    for _ in 0..QUEST_BUDGET {
        logged_exchange(seat, log);
        let load = log[from..].iter().position(|f| f[0] == 0x03).map(|at| from + at);
        if let Some(load) = load
            && let Some(ready) = log[load..].iter().position(|f| f.as_slice() == [0x04])
        {
            loaded = Some((load, load + ready));
            break;
        }
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let Some(pair) = loaded else {
        let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
        panic!("no 0x03 and 0x04 after act warp: {ops:02x?}: {}", seat.summary());
    };
    pair
}

fn walk_route_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, route: &[[u16; 2]]) {
    for (idx, &leg) in route.iter().enumerate() {
        let target = cell(leg);
        let tol = if idx + 1 == route.len() { 2 } else { 4 };
        let mut reached = false;
        for _ in 0..QUEST_BUDGET {
            if seat.approach(target, tol) {
                reached = true;
                break;
            }
            logged_exchange(seat, log);
        }
        assert!(reached, "solo route leg {idx} {target:?} not reached: {}", seat.summary());
    }
}

fn walk_route_pair(
    actor: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    route: &[[u16; 2]],
) {
    let mut next = [0_usize; 2];
    let mut spent = [0_u32; 2];
    while next.iter().any(|&i| i < route.len()) {
        for (idx, seat) in [&mut *actor, &mut *observer].into_iter().enumerate() {
            if next[idx] >= route.len() {
                continue;
            }
            if idx == 1 && next[1] + 2 > next[0] && next[0] < route.len() {
                continue;
            }
            let target = cell(route[next[idx]]);
            let tol = if next[idx] + 1 == route.len() { 2 } else { 4 };
            spent[idx] += 1;
            if seat.approach(target, tol) {
                next[idx] += 1;
                spent[idx] = 0;
            }
            assert!(spent[idx] < QUEST_BUDGET, "route leg {} {target:?} not reached: {}", next[idx], seat.summary());
        }
        logged_pair_exchange(actor, a_log, observer, o_log);
    }
}

fn open_waypoint_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> u32 {
    let from = log.len();
    for attempt in 0..QUEST_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            return u32::from_le_bytes(menu[1..5].try_into().unwrap());
        }
        let pos = seat.position().expect("placed");
        let wp = seat
            .objects
            .iter()
            .filter(|(_, (class, _))| wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = wp {
            if seat.approach(at, 4) && attempt % 10 == 0 {
                let mut interact = vec![0x13];
                interact.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
                interact.extend_from_slice(&guid.to_le_bytes());
                seat.send(&interact);
            }
        }
        logged_pair_exchange(seat, log, observer, o_log);
    }
    panic!("no 0x63 waypoint menu: objects {:?}, {}", seat.objects, seat.summary());
}

fn take_waypoint_to(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) {
    let guid_self = seat.guid.expect("actor guid");
    for _retry in 0..16 {
        let wp_guid = open_waypoint_pair(seat, log, observer, o_log, wp_classes);
        let from = log.len();
        let sounds_before = seat.sounds.len();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        seat.send(&cmd);
        let mut refused = false;
        for _ in 0..QUEST_BUDGET {
            logged_pair_exchange(seat, log, observer, o_log);
            if seat.sounds[sounds_before..].iter().any(|&s| s == (guid_self, SOUND_WAYPOINT_REFUSED)) {
                refused = true;
                break;
            }
            let has_area = log[from..].iter().any(|f| {
                matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == dest)
            });
            let has_reassign = log[from..].iter().any(|f| {
                matches!(
                    ServerMessage::decode(f),
                    Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid_self && r.reassign == 1
                )
            });
            if has_area && has_reassign {
                return;
            }
        }
        if refused {
            for _ in 0..30 {
                logged_pair_exchange(seat, log, observer, o_log);
            }
            continue;
        }
        let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
        panic!("0x49 to level {dest:#x} did not arrive: ops {ops:02x?}: {}", seat.summary());
    }
    panic!("0x49 to level {dest:#x} kept hitting hostile delay: {}", seat.summary());
}

fn open_waypoint_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> u32 {
    let from = log.len();
    for attempt in 0..QUEST_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            return u32::from_le_bytes(menu[1..5].try_into().unwrap());
        }
        let pos = seat.position().expect("placed");
        let wp = seat
            .objects
            .iter()
            .filter(|(_, (class, _))| wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = wp {
            if seat.approach(at, 4) && attempt % 10 == 0 {
                let mut interact = vec![0x13];
                interact.extend_from_slice(&UNIT_OBJECT.to_le_bytes());
                interact.extend_from_slice(&guid.to_le_bytes());
                seat.send(&interact);
            }
        }
        logged_exchange(seat, log);
    }
    panic!("no solo 0x63 waypoint menu: objects {:?}, {}", seat.objects, seat.summary());
}

fn take_waypoint_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) {
    let guid_self = seat.guid.expect("actor guid");
    for _retry in 0..16 {
        let wp_guid = open_waypoint_solo(seat, log, wp_classes);
        let from = log.len();
        let sounds_before = seat.sounds.len();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        seat.send(&cmd);
        let mut refused = false;
        for _ in 0..QUEST_BUDGET {
            logged_exchange(seat, log);
            if seat.sounds[sounds_before..].iter().any(|&s| s == (guid_self, SOUND_WAYPOINT_REFUSED)) {
                refused = true;
                break;
            }
            let has_area = log[from..].iter().any(|f| {
                matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == dest)
            });
            let has_reassign = log[from..].iter().any(|f| {
                matches!(
                    ServerMessage::decode(f),
                    Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid_self && r.reassign == 1
                )
            });
            if has_area && has_reassign {
                return;
            }
        }
        if refused {
            for _ in 0..30 {
                logged_exchange(seat, log);
            }
            continue;
        }
        let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
        panic!("solo 0x49 to level {dest:#x} did not arrive: ops {ops:02x?}: {}", seat.summary());
    }
    panic!("solo 0x49 to level {dest:#x} kept hitting hostile delay: {}", seat.summary());
}

fn decode_quest_logs(frames: &[Vec<u8>]) -> Vec<Vec<u8>> {
    frames
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::QuestLog(l)) => Some(l.quests),
            _ => None,
        })
        .collect()
}

fn decode_quest_states(frames: &[Vec<u8>]) -> Vec<(u8, u8, u8)> {
    frames
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::QuestItemState(m)) => Some((m.quest, m.flags, m.state)),
            _ => None,
        })
        .collect()
}

fn act_timer(frame: &[u8]) -> Option<(i32, i32, u8)> {
    match ServerMessage::decode(frame) {
        Ok(ServerMessage::ActTimer(t)) => Some((t.index, t.ticks, t.eclipse)),
        _ => None,
    }
}

fn quest_save(tables: &ItemSaveTables, wp_ids: &BTreeMap<u8, u8>) -> Vec<u8> {
    let mut bytes = live_save(QUESTOR, ALPHA_STATS, &[], tables);
    // Normal quest progress starts the Den at state 2 and arms Tainted Sun.
    // Completed Andariel and Seven Tombs quests enable travel with Warriv and
    // Meshif. Leaving Kurast Docks advances Blackened Temple from state 3 to
    // state 5 and sets bit 3.
    for (word, bit) in [
        (QUEST_DEN, 2u8),
        (QUEST_ANDARIEL, 0),
        (QUEST_TAINTED_SUN, 2),
        (QUEST_TOMBS, 0),
        (QUEST_TEMPLE, 2),
    ] {
        let at = QUEST_RECORD + word * 2;
        let mut val = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        val |= 1u16 << bit;
        bytes[at..at + 2].copy_from_slice(&val.to_le_bytes());
    }
    for &id in wp_ids.values() {
        bytes[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut bytes);
    bytes
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_quests_progression_and_act_inits_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = waypoint_tables(data_path);

    let dir = tempfile::tempdir().unwrap();
    let actor_path = dir.path().join("QuestActor.d2s");
    let peer_path = dir.path().join("LiveBeta.d2s");
    fs::write(&actor_path, quest_save(&tables, &wp_ids)).unwrap();
    // The observer joins Lut Gholein based on the saved act.
    let mut observer_save = live_save(BETA, ALPHA_STATS, &[], &tables);
    observer_save[0xa8] = 0x80 | 1;
    finalize_character_save(&mut observer_save);
    fs::write(&peer_path, observer_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&actor_path)
        .arg("--peer-save")
        .arg(&peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, addr) = Host::spawn(command);

    let mut actor = Seat::new(QUESTOR.name, ready_saved_character(addr, false, false, QUESTOR));
    send_join_act(&mut actor.wire);
    until_ready(&mut [&mut actor]);
    let mut actor_log = Vec::new();
    let mut obs_log = Vec::new();

    // Phase 1 requests the quest record and log in the Rogue Encampment.
    let log_before = actor_log.len();
    actor.send(&[0x40]);
    for _ in 0..8 {
        logged_exchange(&mut actor, &mut actor_log);
    }
    let act1_logs = decode_quest_logs(&actor_log[log_before..]);
    assert!(!act1_logs.is_empty(), "client command 0x40 must return 0x52 QuestLog");
    let first_log = &act1_logs[0];
    assert_eq!(first_log.len(), 41);
    assert_ne!(first_log[QUEST_DEN], 0, "non-fresh A1Q1 Den must be visible in 0x52 QuestLog");
    assert_ne!(first_log[QUEST_TAINTED_SUN], 0, "non-fresh A2Q3 Tainted Sun must be visible in 0x52 QuestLog");
    assert!(
        actor_log[log_before..].iter().any(|f| f.first() == Some(&0x28)),
        "client command 0x40 must send 0x28 QuestInfo before 0x52"
    );

    // Warriv's trip to Lut Gholein loads Act II with the saved eclipse already running.
    let act1_known = BTreeSet::new();
    let warriv = reach_npc(&mut actor, &mut actor_log, WARRIV_ACT1, &act1_known);
    talk(&mut actor, &mut actor_log, warriv);
    let act1_units: BTreeSet<u32> = actor.monsters.keys().copied().collect();
    let warp_before = actor_log.len();
    choose_npc_travel(&mut actor, warriv, LUT_GHOLEIN);
    let (load_a2, _) = wait_for_act_warp(&mut actor, &mut actor_log, warp_before);
    match ServerMessage::decode(&actor_log[load_a2]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => panic!("Warriv 0x03 mismatch: {other:?}"),
    }
    assert_eq!(act_timer(&actor_log[load_a2 + 1]), Some((0, 1200, 1)));
    actor.send(&[0x48]);
    logged_exchange(&mut actor, &mut actor_log);
    let act1_to_2_states = decode_quest_states(&actor_log[warp_before..]);
    assert!(
        act1_to_2_states.iter().any(|&(q, _, s)| q == INT_CAIN && s == 0x0c),
        "entering Lut Gholein must broadcast 0x5D(A1Q4=4, state=0x0c); got {act1_to_2_states:?}"
    );

    // The observer joins the running eclipse. A trip to Dry Hills and back must
    // leave the clock running without another quest-start notification.
    let mut observer = Seat::new(BETA.name, ready_saved_character(addr, false, false, BETA));
    send_join_act(&mut observer.wire);
    for _ in 0..QUEST_BUDGET {
        logged_pair_exchange(&mut actor, &mut actor_log, &mut observer, &mut obs_log);
        if observer.ready && observer.position().is_some() {
            break;
        }
    }
    assert!(observer.ready, "observer did not reach 0x04 in Lut Gholein");
    let joined = obs_log.iter().find_map(|frame| act_timer(frame));
    assert!(matches!(joined, Some((_, _, 1))), "observer must load the eclipsed act, got {joined:?}");
    walk_route_pair(&mut actor, &mut actor_log, &mut observer, &mut obs_log, LUT_GHOLEIN_WAYPOINT_ROUTE);
    take_waypoint_to(&mut actor, &mut actor_log, &mut observer, &mut obs_log, &wp_classes, DRY_HILLS);
    take_waypoint_to(&mut actor, &mut actor_log, &mut observer, &mut obs_log, &wp_classes, LUT_GHOLEIN);
    for (name, log) in [("actor", &actor_log[load_a2..]), ("observer", &obs_log[..])] {
        assert!(log.iter().filter_map(|frame| act_timer(frame)).all(|(_, _, eclipse)| eclipse == 1), "{name} lost the eclipse");
        let states = decode_quest_states(log);
        assert!(
            !states.iter().any(|&(q, f, _)| q == INT_TAINTED_SUN && f == 0x10),
            "a restored eclipse must not announce a new quest to the {name}: {states:?}"
        );
    }

    // Observer leaves so actor can sail to Kurast Docks; walk from waypoint to Meshif.
    observer.assert_no_jumps("quests observer");
    leave(&mut observer);
    for _ in 0..8 {
        logged_exchange(&mut actor, &mut actor_log);
    }
    walk_route_solo(&mut actor, &mut actor_log, LUT_GHOLEIN_WP_TO_MESHIF_ROUTE);

    // Phase 3 checks Hratli at Kurast Docks and the Blackened Temple record
    // and log after leaving town for Travincal.
    let meshif = reach_npc(&mut actor, &mut actor_log, MESHIF_ACT2, &act1_units);
    talk(&mut actor, &mut actor_log, meshif);
    let act2_units: BTreeSet<u32> = actor.monsters.keys().copied().collect();
    let sail_before = actor_log.len();
    choose_npc_travel(&mut actor, meshif, KURAST_DOCKTOWN);
    let (load_a3, _) = wait_for_act_warp(&mut actor, &mut actor_log, sail_before);
    match ServerMessage::decode(&actor_log[load_a3]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 2 && act.town_area == u16::from(KURAST_DOCKTOWN) => {}
        other => panic!("Meshif 0x03 mismatch: {other:?}"),
    }
    actor.send(&[0x48]);
    logged_exchange(&mut actor, &mut actor_log);
    // Hratli (0xfd) stands at the Kurast Docks entrance.
    // Allow a few exchanges after 0x04 for the entry rooms' 0xAC monster packets to arrive.
    let mut saw_hratli = false;
    for _ in 0..24 {
        if actor
            .monsters
            .iter()
            .any(|(g, m)| !act2_units.contains(g) && m.class == HRATLI_CLASS)
        {
            saw_hratli = true;
            break;
        }
        logged_exchange(&mut actor, &mut actor_log);
    }
    assert!(
        saw_hratli,
        "Kurast Docks InitFn49 must spawn Hratli (0xfd) visible over TCP; saw classes {:?}",
        actor
            .monsters
            .iter()
            .filter(|(g, _)| !act2_units.contains(g))
            .map(|(_, m)| m.class)
            .collect::<BTreeSet<_>>()
    );

    walk_route_solo(&mut actor, &mut actor_log, KURAST_DOCKS_WAYPOINT_ROUTE);

    // Leaving Kurast Docks (0x4b -> 0x53 Travincal) with non-fresh A3Q5 (state=3, STEP2) triggers
    // The level change advances Blackened Temple to state 5 and sets bit 3 in 0x28.
    take_waypoint_solo(&mut actor, &mut actor_log, &wp_classes, TRAVINCAL);

    let trav_log_from = actor_log.len();
    actor.send(&[0x40]);
    for _ in 0..8 {
        logged_exchange(&mut actor, &mut actor_log);
    }
    let trav_logs = decode_quest_logs(&actor_log[trav_log_from..]);
    assert!(!trav_logs.is_empty(), "client command 0x40 in Travincal must return 0x52 QuestLog");
    assert_ne!(trav_logs[0][QUEST_CAIN], 0, "A1Q4 Cain force-start must remain visible in 0x52 QuestLog");
    assert_ne!(trav_logs[0][QUEST_TAINTED_SUN], 0, "A2Q3 Tainted Sun state must remain visible in 0x52 QuestLog");
    assert_ne!(trav_logs[0][QUEST_TEMPLE], 0, "non-fresh A3Q5 Blackened Temple must remain visible in 0x52 QuestLog");
    let trav_info = actor_log[trav_log_from..]
        .iter()
        .find(|f| f.len() == 103 && f[0] == 0x28 && f[1] == 6)
        .expect("client command 0x40 in Travincal must send 0x28 type 6 QuestInfo");
    let cain_word = u16::from_le_bytes([trav_info[7 + QUEST_CAIN * 2], trav_info[7 + QUEST_CAIN * 2 + 1]]);
    let temple_word = u16::from_le_bytes([trav_info[7 + QUEST_TEMPLE * 2], trav_info[7 + QUEST_TEMPLE * 2 + 1]]);
    assert_ne!(
        cain_word & (1 << 14),
        0,
        "A1Q4 ForceStartQuest must persist CANNOT_COMPLETE (bit 14 = 0x4000) in 0x28 QuestInfo; got {cain_word:#06x}"
    );
    assert_ne!(
        temple_word & (1 << 2),
        0,
        "non-fresh A3Q5 STEP2 (bit 2) must persist in 0x28 QuestInfo; got {temple_word:#06x}"
    );

    actor.assert_no_jumps("quests actor");

    leave(&mut actor);
    stop(server, "quests live world");
}
