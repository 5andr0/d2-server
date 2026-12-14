//! After Sisters to the Slaughter, Warriv takes the traveller to Lut Gholein
//! and enables its waypoint. The act transition hides old rooms (0x08), sends
//! state 5, act and environment (0x03, 0x53), reveals new rooms (0x07) and
//! teleports the player (0x15). Nearby rooms must be active before 0x04.
//!
//! The traveller visits Dry Hills, Far Oasis, Lost City and Canyon of the Magi.
//! An observer in Lut Gholein sees departure (0x0A) and return (0x59).

use super::*;

const TRAVELLER: CharacterFixture = CharacterFixture {
    name: "ActTraveller",
    ..PRIMARY_CHARACTER
};
/// The save's normal quest record (after "Woo!", version and size) and the word of Sisters to
/// the Slaughter (bit 0: Completed).
const QUEST_RECORD: usize = 345;
const QUEST_ANDARIEL: usize = 6;
/// The save's waypoint section ("WS" at 633) and the Normal difficulty record (0x0102 at 641,
/// followed by 14 bit bytes at 643..657).
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;
/// MonStats rows: Warriv in Act I and in Act II.
const WARRIV_ACT1: u16 = 0x9b;
const WARRIV_ACT2: u16 = 0xaf;
const LUT_GHOLEIN: u8 = 0x28;
/// Generated Act II outdoor waypoint levels: Dry Hills, Far Oasis, Lost City, Canyon of the Magi.
const ACT2_TRIPS: [u8; 4] = [0x2a, 0x2b, 0x2c, 0x2e];
/// Refusing waypoint travel during the hostility delay plays sound 0x13.
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const ACT_BUDGET: u32 = 300;
/// Open-cell route from Lut Gholein's start (`[5153, 5203]`) to Lut Gholein's waypoint
/// (`[5069, 5084]`) on `COMMITTED_MAP_SEED` (checked by `live_world_act::tests`).
const LUT_GHOLEIN_WAYPOINT_ROUTE: &[[u16; 2]] = &[
    [5145, 5203], [5145, 5195], [5139, 5193], [5131, 5193], [5123, 5193], [5115, 5193],
    [5110, 5190], [5102, 5190], [5094, 5190], [5090, 5186], [5090, 5178], [5090, 5170],
    [5090, 5162], [5090, 5154], [5090, 5146], [5090, 5138], [5087, 5133], [5084, 5128],
    [5084, 5120], [5084, 5112], [5084, 5104], [5081, 5099], [5074, 5098], [5071, 5093],
    [5071, 5086],
];

/// Read `levels.bin` (`Waypoint` column at 0xe4, stride 0x220) and `objects.bin` (`OperateFn` at
/// 0x1b3 == 23, stride 0x1c0) from the installed archives.
fn act2_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in std::iter::once(LUT_GHOLEIN).chain(ACT2_TRIPS) {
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

/// One exchange of a single seat, keeping every frame it read.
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

/// One exchange of two seats in the same frame, keeping every frame each read.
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

/// Repeat 0x13 until the NPC sends 0x27, then respond with 0x2F.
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

/// The NPC of `class` the client was told about, reached within five subtiles.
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

/// Walk both seats along `route` together (trailing seat starts 2 legs behind).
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
            spent[idx] += 1;
            if seat.approach(target, 2) {
                next[idx] += 1;
                spent[idx] = 0;
            }
            assert!(spent[idx] < ACT_BUDGET, "route leg {} {target:?} not reached: {}", next[idx], seat.summary());
        }
        logged_pair_exchange(traveller, t_log, observer, o_log);
    }
}

/// Find the nearest waypoint 0x51, approach within interact range, and send 0x13 until 0x63.
fn open_waypoint(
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

/// Operate the current level's waypoint and take 0x49 to `dest` (retrying if the 10 s hostile
/// delay refuses the first attempt with sound 0x13). Returns the 0x63 menu packet.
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
        let (wp_guid, menu) = open_waypoint(seat, log, observer, o_log, wp_classes);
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

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_warriv_takes_the_player_to_lut_gholein() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = act2_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("ActTraveller.d2s");
    let peer_path = dir.path().join("LiveBeta.d2s");
    let mut save = live_save(TRAVELLER, ALPHA_STATS, &[], &tables);
    save[QUEST_RECORD + 2 * QUEST_ANDARIEL] |= 1;
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    // Pre-enable the four Act II outdoor waypoints in the save, leaving Lut Gholein's waypoint
    // unset so travelling with Warriv must enable it.
    for level in ACT2_TRIPS {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    // The observer's saved act determines the join town, here Lut Gholein.
    let mut observer_save = live_save(BETA, ALPHA_STATS, &[], &tables);
    observer_save[0xa8] = 0x80 | 1;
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

    // 1. Talk to Warriv and choose travel (menu 0).
    let act1: BTreeSet<u32> = BTreeSet::new();
    let warriv = reach_npc(&mut seat, &mut log, WARRIV_ACT1, &act1);
    talk(&mut seat, &mut log, warriv);
    let act1_units: BTreeSet<u32> = seat.monsters.keys().copied().collect();
    let from = log.len();
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    choose_npc_travel(&mut seat, warriv, LUT_GHOLEIN);
    let mut loaded = None;
    for _ in 0..ACT_BUDGET {
        logged_exchange(&mut seat, &mut log);
        let load = log[from..].iter().position(|f| f[0] == 0x03).map(|at| from + at);
        if let Some(load) = load
            && let Some(ready) = log[load..].iter().position(|f| f.as_slice() == [0x04])
        {
            loaded = Some((load, load + ready));
            break;
        }
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
    let Some((load, ready)) = loaded else { panic!("no 0x03 and 0x04 after Warriv's menu: {ops:02x?}: {}", seat.summary()) };

    // 2. Act travel hides old rooms, sends state 5, 0x03 and 0x53, then reveals new rooms.
    let mut fails = Vec::new();
    if log[load - 1] != [0x05] {
        fails.push(format!("SendStateCommand(5) does not precede the 0x03: {ops:02x?}"));
    }
    if !log[from..load - 1].iter().any(|f| f[0] == 0x08) {
        fails.push(format!("no 0x08 of the old rooms before the state command: {ops:02x?}"));
    }
    match ServerMessage::decode(&log[load]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == u16::from(LUT_GHOLEIN) => {}
        other => fails.push(format!("the 0x03: {other:?}")),
    }
    if log[load + 1][0] != 0x53 {
        fails.push(format!("the 0x53 does not follow the 0x03: {ops:02x?}"));
    }
    let reveals: Vec<u8> = log[load..ready]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::RoomAdd(room)) => Some(room.area),
            _ => None,
        })
        .collect();
    if reveals.first() != Some(&LUT_GHOLEIN) || log[load + 2][0] != 0x07 {
        fails.push(format!("the first reveal after the 0x53: {reveals:02x?}: {ops:02x?}"));
    }
    let warped = log[load..].iter().any(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::Reassign(reassign)) => reassign.unit_type == 0 && Some(reassign.unit_id) == seat.guid && reassign.reassign == 1,
        _ => false,
    });
    if !warped {
        fails.push(format!("no own 0x15 with the teleport flag after the 0x03: {ops:02x?}"));
    }
    eprintln!("act travel: {} packets from the menu to the 0x04, reveals {reveals:02x?}", ready - from);
    // Acknowledge the Act II cutscene (0x61 0x02) with 0x48.
    seat.send(&[0x48]);
    logged_exchange(&mut seat, &mut log);

    // 3. Lut Gholein is live: Warriv's Act II unit is reached and answers 0x13 with its 0x27.
    let warriv2 = reach_npc(&mut seat, &mut log, WARRIV_ACT2, &act1_units);
    talk(&mut seat, &mut log, warriv2);
    seat.send(&npc_command(0x30, warriv2));
    logged_exchange(&mut seat, &mut log);
    eprintln!("act travel: Warriv in Lut Gholein at {:?}, player at {:?}", seat.monsters[&warriv2].at, seat.position());

    // 4. An observing client joins the game in Lut Gholein; both walk to the Lut Gholein waypoint,
    //    where the observer remains idle for the waypoint tour.
    let mut observer = Seat::new(BETA.name, ready_saved_character(address, false, false, BETA));
    send_join_act(&mut observer.wire);
    let mut obs_log = Vec::new();
    for _ in 0..ACT_BUDGET {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        if observer.ready && observer.position().is_some() {
            break;
        }
    }
    if !observer.ready || observer.position().is_none() {
        fails.push(format!("observer did not reach 0x04 in Lut Gholein: {}", observer.summary()));
    }
    let obs_load = obs_log.iter().find_map(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::LoadAct(act)) => Some((act.act, act.town_area)),
        _ => None,
    });
    if obs_load != Some((1, u16::from(LUT_GHOLEIN))) {
        fails.push(format!("observer 0x03 in Lut Gholein: {obs_load:?}"));
    }
    if !observer.areas.contains(&LUT_GHOLEIN) {
        fails.push(format!("observer areas missing Lut Gholein: {:?}", observer.areas));
    }
    walk_route_pair(&mut seat, &mut log, &mut observer, &mut obs_log, LUT_GHOLEIN_WAYPOINT_ROUTE);
    if !observer.others_created.contains(&traveller_guid) && !observer.others_moved.contains(&traveller_guid) {
        fails.push(format!("observer did not see traveller {traveller_guid} in Lut Gholein: {}", observer.summary()));
    }

    // 5. Batched Act II waypoint trip across all generated Act II waypoint levels while the
    //    observer remains idle at Lut Gholein's waypoint: 0x28 -> 0x2a -> 0x2b -> 0x2c -> 0x2e -> 0x28.
    let removed_before = observer.players_removed.len();
    let town_menu = take_waypoint_to(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, ACT2_TRIPS[0]);
    for level in std::iter::once(LUT_GHOLEIN).chain(ACT2_TRIPS) {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&town_menu, id) {
            fails.push(format!("0x63 waypoint menu missing level {level:#x} (wp {id}): {town_menu:02x?}"));
        }
    }
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.players_removed[removed_before..].contains(&traveller_guid) {
        fails.push(format!("observer did not receive 0x0A when traveller left Lut Gholein: {:?}", &observer.players_removed[removed_before..]));
    }
    for &dest in &ACT2_TRIPS[1..] {
        take_waypoint_to(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, dest);
    }
    let creates_before = observer.player_creates.len();
    take_waypoint_to(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, LUT_GHOLEIN);
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.player_creates[creates_before..].contains(&traveller_guid) {
        fails.push(format!("observer did not receive 0x59 when traveller returned to Lut Gholein: {:?}", &observer.player_creates[creates_before..]));
    }
    if observer.areas != BTreeSet::from([LUT_GHOLEIN]) {
        fails.push(format!("idle observer areas drifted beyond Lut Gholein: {:?}", observer.areas));
    }
    seat.assert_no_jumps("act2");
    observer.assert_no_jumps("act2");
    eprintln!("act travel: completed Act II waypoint tour {:?} with idle observer in Lut Gholein", ACT2_TRIPS);

    leave(&mut observer);
    leave(&mut seat);
    stop(server, "act travel");
    assert!(fails.is_empty(), "{fails:#?}");
}
