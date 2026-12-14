//! Travel with Warriv to Lut Gholein, then with Meshif to Kurast Docks after
//! The Seven Tombs. Both towns must retain their waypoint bits (9 and 18) on disk.
//!
//! An observer stays at the docks while the traveller visits all seven outdoor
//! waypoints. The observer sees departure and return without leaving town.
//! Meshif's Sail West option takes the traveller back to Lut Gholein for the cross-act
//! waypoint trip to the Rogue Encampment.

use super::*;

const TRAVELLER: CharacterFixture = CharacterFixture {
    name: "Act3Traveller",
    ..PRIMARY_CHARACTER
};
/// Normal quest record offset (after "Woo!", version and size) and quest word indices
/// (bit 0 marks completion).
const QUEST_RECORD: usize = 345;
const QUEST_ANDARIEL: usize = 6;
const QUEST_TOMBS: usize = 14;
/// Waypoint section ("WS" at 633) and Normal difficulty record (`0x0102` at 641, followed by
/// 14 bit bytes at 643..657).
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;
/// MonStats rows: Warriv (`0x9b`) and Meshif (`0xd2` Act II, `0x108` Act III).
const WARRIV_ACT1: u16 = 0x9b;
const MESHIF_ACT2: u16 = 0xd2;
const MESHIF_ACT3: u16 = 0x108;
const ROGUE_ENCAMPMENT: u8 = 0x01;
const LUT_GHOLEIN: u8 = 0x28;
const KURAST_DOCKTOWN: u8 = 0x4b;
/// Generated Act III outdoor waypoint levels: Spider Forest, Great Marsh, Flayer Jungle,
/// Lower Kurast, Kurast Bazaar, Upper Kurast, Travincal.
const ACT3_TRIPS: [u8; 7] = [0x4c, 0x4d, 0x4e, 0x4f, 0x50, 0x51, 0x53];
/// Refusing waypoint travel during the hostility delay plays sound 0x13.
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const ACT_BUDGET: u32 = 300;
/// Open-cell route from Lut Gholein's start (`[5153, 5203]`) up the main street past the
/// dockside guard (`[5186, 5072]`) to Meshif (`[5213, 5078]` / `[5209, 5062]`) on
/// `COMMITTED_MAP_SEED`.
const LUT_GHOLEIN_MESHIF_ROUTE: &[[u16; 2]] = &[
    [5161, 5203], [5164, 5198], [5167, 5193], [5167, 5185], [5168, 5178], [5175, 5177],
    [5175, 5169], [5175, 5161], [5175, 5153], [5175, 5145], [5175, 5137], [5175, 5129],
    [5175, 5121], [5175, 5113], [5175, 5105], [5175, 5097], [5175, 5089], [5175, 5081],
    [5180, 5074], [5188, 5072], [5196, 5072], [5204, 5072],
];
/// Open-cell route from Kurast Docks' start (`[5118, 5168]`) to Kurast Docks' waypoint
/// (`[5159, 5049]`) on `COMMITTED_MAP_SEED`.
const KURAST_DOCKS_WAYPOINT_ROUTE: &[[u16; 2]] = &[
    [5126, 5168], [5133, 5167], [5133, 5159], [5133, 5151], [5133, 5143], [5133, 5135],
    [5133, 5127], [5133, 5119], [5133, 5111], [5135, 5105], [5137, 5099], [5144, 5098],
    [5152, 5098], [5153, 5091], [5158, 5088], [5158, 5080], [5158, 5072], [5158, 5064],
    [5158, 5056], [5158, 5051],
];
/// Open-cell route from Kurast Docks' waypoint (`[5158, 5051]`) back to Kurast Docks' start
/// (`[5118, 5168]`) beside Meshif3 (`[5111, 5165]`) on `COMMITTED_MAP_SEED`.
const KURAST_DOCKS_WP_TO_MESHIF_ROUTE: &[[u16; 2]] = &[
    [5158, 5056], [5158, 5064], [5158, 5072], [5158, 5080], [5158, 5088], [5153, 5091],
    [5152, 5098], [5144, 5098], [5137, 5099], [5135, 5105], [5133, 5111], [5133, 5119],
    [5133, 5127], [5133, 5135], [5133, 5143], [5133, 5151], [5133, 5159], [5133, 5167],
    [5126, 5168], [5118, 5168],
];

/// Read `levels.bin` (`Waypoint` column at `0xe4`, stride `0x220`) and `objects.bin` (`OperateFn`
/// at `0x1b3 == 23`, stride `0x1c0`) from the installed archives.
fn act3_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, LUT_GHOLEIN, KURAST_DOCKTOWN].into_iter().chain(ACT3_TRIPS) {
        assert!(usize::from(level) < level_count, "levels.bin missing level {level:#x}");
        let id = levels_bytes[4 + usize::from(level) * 0x220 + 0xe4];
        assert_ne!(id, 0xff, "level {level:#x} has no waypoint in levels.bin");
        wp_ids.insert(level, id);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_classes = BTreeSet::new();
    for class in 0..obj_count {
        if objects_bytes[4 + class * 0x1c0 + 0x1b3] == 23 {
            wp_classes.insert(class as u16);
        }
    }
    assert!(!wp_classes.is_empty(), "objects.bin has no waypoint classes");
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

fn talk(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc: u32) {
    let infos = seat.npc_infos.len();
    for attempt in 0..ACT_BUDGET {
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

fn reach_npc(seat: &mut Seat, log: &mut Vec<Vec<u8>>, class: u16, known: &BTreeSet<u32>) -> u32 {
    for _ in 0..ACT_BUDGET {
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
    panic!("NPC {class:#x} not reached: {:?}: {}", seat.monsters.values().map(|m| (m.class, m.at)).collect::<Vec<_>>(), seat.summary());
}

fn walk_route_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, route: &[[u16; 2]]) {
    for (idx, &leg) in route.iter().enumerate() {
        let target = cell(leg);
        let tol = if idx + 1 == route.len() { 2 } else { 4 };
        let mut reached = false;
        for _ in 0..ACT_BUDGET {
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
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    route: &[[u16; 2]],
) {
    let mut next = [0_usize; 2];
    let mut spent = [0_u32; 2];
    while next.iter().any(|&i| i < route.len()) {
        for (idx, seat) in [&mut *traveller, &mut *observer].into_iter().enumerate() {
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
            assert!(spent[idx] < ACT_BUDGET, "route leg {} {target:?} not reached: {}", next[idx], seat.summary());
        }
        logged_pair_exchange(traveller, t_log, observer, o_log);
    }
}

fn wait_for_act_warp(seat: &mut Seat, log: &mut Vec<Vec<u8>>, from: usize) -> (usize, usize) {
    // Discard prior-act object records before reading the new act's 0x51 packets.
    seat.objects.clear();
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut loaded = None;
    for _ in 0..ACT_BUDGET {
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

fn open_waypoint_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..ACT_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            let guid = u32::from_le_bytes(menu[1..5].try_into().unwrap());
            return (guid, menu.clone());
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

fn open_waypoint_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_classes: &BTreeSet<u16>) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..ACT_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            let guid = u32::from_le_bytes(menu[1..5].try_into().unwrap());
            return (guid, menu.clone());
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

fn take_waypoint_to(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> Vec<u8> {
    let guid_self = seat.guid.expect("traveller guid");
    for _retry in 0..16 {
        let (wp_guid, menu) = open_waypoint_pair(seat, log, observer, o_log, wp_classes);
        let from = log.len();
        let sounds_before = seat.sounds.len();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        seat.send(&cmd);
        let mut refused = false;
        for _ in 0..ACT_BUDGET {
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
                return menu;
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

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu.len() == 21 && menu[0] == 0x63 && menu[5..7] == [0x02, 0x01] && (menu[7 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

fn save_has_waypoint(save: &[u8], id: u8) -> bool {
    &save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2] == b"WS"
        && &save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2] == &[0x02, 0x01]
        && (save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_meshif_takes_the_player_to_kurast_docks() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = act3_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("Act3Traveller.d2s");
    let peer_path = dir.path().join("LiveBeta.d2s");
    let mut save = live_save(TRAVELLER, ALPHA_STATS, &[], &tables);
    save[QUEST_RECORD + 2 * QUEST_ANDARIEL] |= 1;
    save[QUEST_RECORD + 2 * QUEST_TOMBS] |= 1;
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    // Pre-enable the seven Act III outdoor waypoints in the save, leaving Lut Gholein (wp 9)
    // and Kurast Docks (wp 18) unset so Warriv and Meshif enable them and leave-save writes them.
    for level in ACT3_TRIPS {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    assert!(!save_has_waypoint(&save, wp_ids[&LUT_GHOLEIN]));
    assert!(!save_has_waypoint(&save, wp_ids[&KURAST_DOCKTOWN]));
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    // The observer joins Kurast Docks based on the saved act.
    let mut observer_save = live_save(BETA, ALPHA_STATS, &[], &tables);
    observer_save[0xa8] = 0x80 | 2;
    finalize_character_save(&mut observer_save);
    fs::write(&peer_path, observer_save).unwrap();

    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&save_path)
        .arg("--peer-save")
        .arg(&peer_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped());
    let (server, address) = Host::spawn(command);
    let mut seat = Seat::new(TRAVELLER.name, ready_saved_character(address, false, false, TRAVELLER));
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    let traveller_guid = seat.guid.expect("traveller guid");
    let mut log = Vec::new();
    let mut fails = Vec::new();

    // 1. Act I -> Act II via Warriv (0x9b).
    let act1_known = BTreeSet::new();
    let warriv = reach_npc(&mut seat, &mut log, WARRIV_ACT1, &act1_known);
    talk(&mut seat, &mut log, warriv);
    let act1_units: BTreeSet<u32> = seat.monsters.keys().copied().collect();
    let from = log.len();
    choose_npc_travel(&mut seat, warriv, LUT_GHOLEIN);
    let (load_a2, _) = wait_for_act_warp(&mut seat, &mut log, from);
    match ServerMessage::decode(&log[load_a2]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => fails.push(format!("Warriv 0x03: {other:?}")),
    }
    seat.send(&[0x48]);
    logged_exchange(&mut seat, &mut log);

    // 2. Act II -> Act III via Meshif (0xd2): walk to the dock, talk, menu 0.
    walk_route_solo(&mut seat, &mut log, LUT_GHOLEIN_MESHIF_ROUTE);
    let meshif = reach_npc(&mut seat, &mut log, MESHIF_ACT2, &act1_units);
    talk(&mut seat, &mut log, meshif);
    let act2_units: BTreeSet<u32> = seat.monsters.keys().copied().collect();
    let from = log.len();
    choose_npc_travel(&mut seat, meshif, KURAST_DOCKTOWN);
    let (load, ready) = wait_for_act_warp(&mut seat, &mut log, from);
    let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();

    // Act transition order is 0x08s, 0x05, 0x03(2, 0x4b), 0x53, 0x07(0x4b), 0x15, 0x04.
    if log[load - 1] != [0x05] {
        fails.push(format!("SendStateCommand(5) does not precede Meshif 0x03: {ops:02x?}"));
    }
    if !log[from..load - 1].iter().any(|f| f[0] == 0x08) {
        fails.push(format!("no 0x08 of old rooms before Meshif state command: {ops:02x?}"));
    }
    match ServerMessage::decode(&log[load]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 2 && act.town_area == u16::from(KURAST_DOCKTOWN) => {}
        other => fails.push(format!("Meshif 0x03: {other:?}")),
    }
    if log[load + 1][0] != 0x53 {
        fails.push(format!("0x53 does not follow Meshif 0x03: {ops:02x?}"));
    }
    let reveals: Vec<u8> = log[load..ready]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::RoomAdd(room)) => Some(room.area),
            _ => None,
        })
        .collect();
    if reveals.first() != Some(&KURAST_DOCKTOWN) || log[load + 2][0] != 0x07 {
        fails.push(format!("first reveal after Meshif 0x53: {reveals:02x?}: {ops:02x?}"));
    }
    let warped = log[load..].iter().any(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::Reassign(r)) => r.unit_type == 0 && Some(r.unit_id) == seat.guid && r.reassign == 1,
        _ => false,
    });
    if !warped {
        fails.push(format!("no own 0x15 reassign=1 after Meshif 0x03: {ops:02x?}"));
    }
    eprintln!("act3 travel: {} packets from Meshif menu to 0x04, reveals {reveals:02x?}", ready - from);
    seat.send(&[0x48]);
    logged_exchange(&mut seat, &mut log);

    // 3. Kurast Docks is live: Meshif3 (0x108) answers 0x13 -> 0x27 -> 0x2F -> 0x30.
    let meshif3 = reach_npc(&mut seat, &mut log, MESHIF_ACT3, &act2_units);
    talk(&mut seat, &mut log, meshif3);
    seat.send(&npc_command(0x30, meshif3));
    logged_exchange(&mut seat, &mut log);

    // 4. Observing client joins Kurast Docks; both walk to Kurast Docks' waypoint.
    let mut observer = Seat::new(BETA.name, ready_saved_character(address, false, false, BETA));
    send_join_act(&mut observer.wire);
    let mut obs_log = Vec::new();
    for _ in 0..ACT_BUDGET {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        if observer.ready && observer.position().is_some() {
            break;
        }
    }
    let observer_guid = observer.guid.expect("observer guid");
    if !observer.ready || observer.position().is_none() {
        fails.push(format!("observer did not reach 0x04 in Kurast Docks: {}", observer.summary()));
    }
    let obs_load = obs_log.iter().find_map(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::LoadAct(act)) => Some((act.act, act.town_area)),
        _ => None,
    });
    if obs_load != Some((2, u16::from(KURAST_DOCKTOWN))) {
        fails.push(format!("observer 0x03 in Kurast Docks: {obs_load:?}"));
    }
    if !observer.areas.contains(&KURAST_DOCKTOWN) {
        fails.push(format!("observer areas missing Kurast Docks: {:?}", observer.areas));
    }
    walk_route_pair(&mut seat, &mut log, &mut observer, &mut obs_log, KURAST_DOCKS_WAYPOINT_ROUTE);
    if !observer.others_created.contains(&traveller_guid) && !observer.others_moved.contains(&traveller_guid) {
        fails.push(format!("observer did not see traveller {traveller_guid} in Kurast Docks: {}", observer.summary()));
    }

    // 5. Batched Act III waypoint tour beside idle observer in Kurast Docks:
    //    0x4b -> 0x4c -> 0x4d -> 0x4e -> 0x4f -> 0x50 -> 0x51 -> 0x53 -> 0x4b.
    let removed_before = observer.players_removed.len();
    let town_menu = take_waypoint_to(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, ACT3_TRIPS[0]);
    for level in [ROGUE_ENCAMPMENT, LUT_GHOLEIN, KURAST_DOCKTOWN].into_iter().chain(ACT3_TRIPS) {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&town_menu, id) {
            fails.push(format!("0x63 waypoint menu missing level {level:#x} (wp {id}): {town_menu:02x?}"));
        }
    }
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.players_removed[removed_before..].contains(&traveller_guid) {
        fails.push(format!("observer did not receive 0x0A when traveller left Kurast Docks: {:?}", &observer.players_removed[removed_before..]));
    }
    for &dest in &ACT3_TRIPS[1..] {
        take_waypoint_to(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, dest);
    }
    let creates_before = observer.player_creates.len();
    take_waypoint_to(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, KURAST_DOCKTOWN);
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.player_creates[creates_before..].contains(&traveller_guid) {
        fails.push(format!("observer did not receive 0x59 when traveller returned to Kurast Docks: {:?}", &observer.player_creates[creates_before..]));
    }
    if observer.areas != BTreeSet::from([KURAST_DOCKTOWN]) {
        fails.push(format!("idle observer areas drifted beyond Kurast Docks: {:?}", observer.areas));
    }
    observer.assert_no_jumps("act3");
    eprintln!("act3 travel: completed Act III waypoint tour {ACT3_TRIPS:02x?} with idle observer in Kurast Docks");

    // 6. Observer leaves so solo reverse act travel can run.
    let obs_removed_before = seat.players_removed.len();
    leave(&mut observer);
    for _ in 0..40 {
        logged_exchange(&mut seat, &mut log);
        if seat.players_removed[obs_removed_before..].contains(&observer_guid) {
            break;
        }
    }

    // 7. Cross-act waypoints: Kurast Docks (0x4b) -> Rogue Encampment (0x01) -> Kurast Docks (0x4b).
    let (kd_wp_guid, _) = open_waypoint_solo(&mut seat, &mut log, &wp_classes);
    let from = log.len();
    let mut take = vec![0x49];
    take.extend_from_slice(&kd_wp_guid.to_le_bytes());
    take.extend_from_slice(&u32::from(ROGUE_ENCAMPMENT).to_le_bytes());
    seat.send(&take);
    let (load_back_a1, _) = wait_for_act_warp(&mut seat, &mut log, from);
    match ServerMessage::decode(&log[load_back_a1]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 0 && act.town_area == u16::from(ROGUE_ENCAMPMENT) => {}
        other => fails.push(format!("cross-act waypoint 0x03 to Rogue Encampment: {other:?}")),
    }
    let (re_wp_guid, _) = open_waypoint_solo(&mut seat, &mut log, &wp_classes);
    let before_kd_return: BTreeSet<u32> = seat.monsters.keys().copied().collect();
    let from = log.len();
    let mut take = vec![0x49];
    take.extend_from_slice(&re_wp_guid.to_le_bytes());
    take.extend_from_slice(&u32::from(KURAST_DOCKTOWN).to_le_bytes());
    seat.send(&take);
    let (load_back_a3, _) = wait_for_act_warp(&mut seat, &mut log, from);
    match ServerMessage::decode(&log[load_back_a3]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 2 && act.town_area == u16::from(KURAST_DOCKTOWN) => {}
        other => fails.push(format!("cross-act waypoint 0x03 back to Kurast Docks: {other:?}")),
    }

    // 8. Reverse NPC travel: walk from Kurast Docks' waypoint to Meshif3 (0x108, mode 5) -> Lut Gholein (0x28).
    walk_route_solo(&mut seat, &mut log, KURAST_DOCKS_WP_TO_MESHIF_ROUTE);
    let meshif3_back = reach_npc(&mut seat, &mut log, MESHIF_ACT3, &before_kd_return);
    talk(&mut seat, &mut log, meshif3_back);
    let from = log.len();
    choose_npc_travel(&mut seat, meshif3_back, LUT_GHOLEIN);
    let (load_back_a2, _) = wait_for_act_warp(&mut seat, &mut log, from);
    match ServerMessage::decode(&log[load_back_a2]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => fails.push(format!("Meshif3 reverse 0x03: {other:?}")),
    }
    seat.assert_no_jumps("act3");

    // 9. Departure writes the updated waypoint bits (Lut Gholein WP 9 + Kurast Docks WP 18) to disk.
    leave(&mut seat);
    stop(server, "act3 travel");
    let saved = fs::read(&save_path).expect("read persisted Act3Traveller.d2s");
    if !save_has_waypoint(&saved, wp_ids[&LUT_GHOLEIN]) {
        fails.push(format!("persisted save missing Lut Gholein wp {}", wp_ids[&LUT_GHOLEIN]));
    }
    if !save_has_waypoint(&saved, wp_ids[&KURAST_DOCKTOWN]) {
        fails.push(format!("persisted save missing Kurast Docks wp {}", wp_ids[&KURAST_DOCKTOWN]));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}
