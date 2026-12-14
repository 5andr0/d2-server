//! The traveller combines Wirt's Leg and a Tome of Town Portal, enters the
//! Secret Cow Level and returns. The test checks both portal ends, room reveals
//! and Hell Bovines. A town observer sees departure (0x0A) and return (0x59).
//!
//! The traveller then takes a waypoint to Pandemonium Fortress, visits the City
//! of the Damned and River of Flame, and travels with Tyrael to Harrogath. The
//! observer rejoins each town to check visibility during the outdoor waypoint
//! tours. Travel to Harrogath must unlock waypoint 30 and persist it on disk.

use d2_items::item_codec::{Extended, NormalData, Quality};

use super::*;

const TRAVELLER: CharacterFixture = CharacterFixture {
    name: "Act45Walker",
    ..PRIMARY_CHARACTER
};
const OBSERVER: CharacterFixture = CharacterFixture {
    name: "Act45Watch",
    ..SECONDARY_CHARACTER
};

const QUEST_RECORD: usize = 345;
const QUEST_TERRORS_END: usize = 26;
const QUEST_EVE_WORD: usize = 40;
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

const ROGUE_ENCAMPMENT: u8 = 0x01;
const COW_LEVEL: u8 = 0x27;
const PANDEMONIUM_FORTRESS: u8 = 0x67;
const CITY_OF_THE_DAMNED: u8 = 0x6a;
const RIVER_OF_FLAME: u8 = 0x6b;
const HARROGATH: u8 = 0x6d;
const FRIGID_HIGHLANDS: u8 = 0x6f;
const ARREAT_PLATEAU: u8 = 0x70;
const FROZEN_TUNDRA: u8 = 0x75;

const ACT4_TRIPS: [u8; 2] = [CITY_OF_THE_DAMNED, RIVER_OF_FLAME];
const ACT5_TRIPS: [u8; 3] = [FRIGID_HIGHLANDS, ARREAT_PLATEAU, FROZEN_TUNDRA];

const RED_PORTAL_CLASS: u16 = 0x3c;
const HELL_BOVINE_CLASS: u16 = 391;
const TYRAEL_CLASS: u16 = 0x16f;
const BUTTON_TRANSMUTE: u16 = 0x18;
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const ACT45_BUDGET: u32 = 350;
/// Open-cell route from Harrogath's start (`[5098, 5023]`) to its waypoint (`[5113, 5068]`)
/// verified by `world::act45_tests::harrogath_start_to_waypoint_route_is_open`.
const HARROGATH_WAYPOINT_ROUTE: &[[i32; 2]] = &[
    [5102, 5027], [5104, 5033], [5105, 5040], [5105, 5048], [5109, 5052], [5111, 5058],
    [5111, 5065],
];

fn cube_item(
    code: &[u8; 4],
    page: u32,
    x: u32,
    y: u32,
    qty: Option<u32>,
    durability: Option<i64>,
) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y,
        page,
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x0a45_0001 ^ (x << 4) ^ y ^ u32::from_le_bytes(*code),
            ilvl: 10,
            quality: Quality::Normal(NormalData {
                charm: None,
                body_part: None,
                scroll: (code == b"tbk ").then_some(0),
            }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: durability,
            cur_dur: durability,
            gold: None,
            quantity: qty,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

fn act45_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, PANDEMONIUM_FORTRESS, HARROGATH]
        .into_iter()
        .chain(ACT4_TRIPS)
        .chain(ACT5_TRIPS)
    {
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
        let frame = next_frame(&mut seat.wire)
            .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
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

fn logged_pair_exchange(
    a: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    b: &mut Seat,
    b_log: &mut Vec<Vec<u8>>,
) {
    a.ping_sent = Instant::now();
    b.ping_sent = Instant::now();
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    for (seat, log) in [(a, a_log), (b, b_log)] {
        let before = seat.position();
        loop {
            let frame = next_frame(&mut seat.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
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

fn click_button(button: u16) -> Vec<u8> {
    let mut packet = vec![0x4F];
    packet.extend_from_slice(&button.to_le_bytes());
    packet.extend_from_slice(&[0; 4]);
    packet
}

fn talk_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, npc: u32) {
    let infos = seat.npc_infos.len();
    for attempt in 0..ACT45_BUDGET {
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
    panic!("no 0x27 from NPC {npc}: {}", seat.summary());
}

fn reach_npc_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    class: u16,
    known: &BTreeSet<u32>,
) -> u32 {
    for _ in 0..ACT45_BUDGET {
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

fn open_waypoint_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..ACT45_BUDGET {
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
        if let Some((guid, at)) = wp
            && seat.approach(at, 4)
            && attempt % 10 == 0
        {
            seat.send(&interact_object(guid));
        }
        logged_exchange(seat, log);
    }
    panic!("no 0x63 waypoint menu (solo): objects {:?}, {}", seat.objects, seat.summary());
}

fn open_waypoint_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..ACT45_BUDGET {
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
        if let Some((guid, at)) = wp
            && seat.approach(at, 4)
            && attempt % 10 == 0
        {
            seat.send(&interact_object(guid));
        }
        logged_pair_exchange(seat, log, observer, o_log);
    }
    panic!("no 0x63 waypoint menu (pair): objects {:?}, {}", seat.objects, seat.summary());
}

fn walk_route_pair(
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    route: &[[i32; 2]],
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
            let target = route[next[idx]];
            spent[idx] += 1;
            if seat.approach(target, 2) {
                next[idx] += 1;
                spent[idx] = 0;
            }
            assert!(
                spent[idx] < ACT45_BUDGET,
                "route leg {} {target:?} not reached: {}",
                next[idx],
                seat.summary()
            );
        }
        logged_pair_exchange(traveller, t_log, observer, o_log);
    }
}

fn take_waypoint_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> (Vec<u8>, usize) {
    let guid_self = seat.guid.expect("traveller guid");
    for _retry in 0..16 {
        let (wp_guid, menu) = open_waypoint_solo(seat, log, wp_classes);
        let from = log.len();
        let sounds_before = seat.sounds.len();
        let mut cmd = vec![0x49];
        cmd.extend_from_slice(&wp_guid.to_le_bytes());
        cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
        seat.send(&cmd);
        let mut refused = false;
        for _ in 0..ACT45_BUDGET {
            logged_exchange(seat, log);
            if seat.sounds[sounds_before..]
                .iter()
                .any(|&s| s == (guid_self, SOUND_WAYPOINT_REFUSED))
            {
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
                return (menu, from);
            }
        }
        if refused {
            for _ in 0..30 {
                logged_exchange(seat, log);
            }
            continue;
        }
        let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
        panic!("0x49 (solo) to level {dest:#x} did not arrive: ops {ops:02x?}: {}", seat.summary());
    }
    panic!("0x49 (solo) to level {dest:#x} kept hitting hostile delay: {}", seat.summary());
}

fn take_waypoint_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> (Vec<u8>, usize) {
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
        for _ in 0..ACT45_BUDGET {
            logged_pair_exchange(seat, log, observer, o_log);
            if seat.sounds[sounds_before..]
                .iter()
                .any(|&s| s == (guid_self, SOUND_WAYPOINT_REFUSED))
            {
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
                return (menu, from);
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

fn wait_for_act_warp(seat: &mut Seat, log: &mut Vec<Vec<u8>>, from: usize) -> (usize, usize) {
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut loaded = None;
    for _ in 0..ACT45_BUDGET {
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
    loaded.unwrap_or_else(|| {
        let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
        panic!("no 0x03 and 0x04 after act warp: {ops:02x?}: {}", seat.summary())
    })
}

fn verify_warp_packets(
    log: &[Vec<u8>],
    seat: &Seat,
    from: usize,
    load: usize,
    ready: usize,
    expected_act: u8,
    expected_town: u8,
    label: &str,
    fails: &mut Vec<String>,
) {
    let ops: Vec<u8> = log[from..].iter().map(|f| f[0]).collect();
    if log[load - 1] != [0x05] {
        fails.push(format!("{label}: SendStateCommand(5) does not precede 0x03: {ops:02x?}"));
    }
    if !log[from..load - 1].iter().any(|f| f[0] == 0x08) {
        fails.push(format!("{label}: no 0x08 before 0x05: {ops:02x?}"));
    }
    match ServerMessage::decode(&log[load]) {
        Ok(ServerMessage::LoadAct(act))
            if act.act == expected_act && act.town_area == u16::from(expected_town) => {}
        other => fails.push(format!("{label}: unexpected 0x03 {other:?}")),
    }
    if log[load + 1][0] != 0x53 {
        fails.push(format!("{label}: 0x53 does not follow 0x03: {ops:02x?}"));
    }
    let reveals: Vec<u8> = log[load..ready]
        .iter()
        .filter_map(|f| match ServerMessage::decode(f) {
            Ok(ServerMessage::RoomAdd(room)) => Some(room.area),
            _ => None,
        })
        .collect();
    if reveals.first() != Some(&expected_town) || log[load + 2][0] != 0x07 {
        fails.push(format!("{label}: first reveal after 0x53: {reveals:02x?}"));
    }
    let warped = log[load..].iter().any(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::Reassign(r)) => {
            r.unit_type == 0 && Some(r.unit_id) == seat.guid && r.reassign == 1
        }
        _ => false,
    });
    if !warped {
        fails.push(format!("{label}: no own 0x15 reassign=1 after 0x03"));
    }
}

fn verify_level_packets(
    log: &[Vec<u8>],
    from: usize,
    level: u8,
    wp_classes: &BTreeSet<u16>,
    label: &str,
    fails: &mut Vec<String>,
) {
    let mut saw_room = false;
    let mut saw_npc_or_monster = false;
    let mut saw_object = false;
    let mut saw_waypoint = false;
    for frame in &log[from..] {
        match frame[0] {
            0x07 => {
                if let Ok(ServerMessage::RoomAdd(room)) = ServerMessage::decode(frame)
                    && room.area == level
                {
                    saw_room = true;
                }
            }
            0xac => saw_npc_or_monster = true,
            0x51 => {
                saw_object = true;
                if frame.len() >= 8 {
                    let class = u16::from_le_bytes([frame[6], frame[7]]);
                    if wp_classes.contains(&class) {
                        saw_waypoint = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !saw_room {
        fails.push(format!("{label}: missing 0x07 RoomAdd for level {level:#x}"));
    }
    if !saw_npc_or_monster {
        fails.push(format!("{label}: missing 0xAC monster/NPC packets in level {level:#x}"));
    }
    if !saw_object || !saw_waypoint {
        fails.push(format!(
            "{label}: missing 0x51 object/waypoint in level {level:#x} (obj={saw_object}, wp={saw_waypoint})"
        ));
    }
}

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu.len() == 21
        && menu[0] == 0x63
        && menu[5..7] == [0x02, 0x01]
        && (menu[7 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

fn save_has_waypoint(save: &[u8], id: u8) -> bool {
    save.get(WAYPOINT_NORMAL_BITS + usize::from(id / 8))
        .is_some_and(|&byte| (byte & (1 << (id % 8))) != 0)
}

fn join_observer(
    address: SocketAddr,
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    expected_act: u8,
    expected_town: u8,
    fails: &mut Vec<String>,
) -> (Seat, Vec<Vec<u8>>, u32) {
    let mut observer = Seat::new(OBSERVER.name, ready_saved_character(address, false, false, OBSERVER));
    observer.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut observer.wire);
    let mut obs_log = Vec::new();
    for _ in 0..ACT45_BUDGET {
        logged_pair_exchange(traveller, t_log, &mut observer, &mut obs_log);
        if observer.ready && observer.position().is_some() {
            break;
        }
    }
    observer.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let obs_guid = observer.guid.expect("observer guid");
    if !observer.ready || observer.position().is_none() {
        fails.push(format!("observer did not reach 0x04 in town {expected_town:#x}: {}", observer.summary()));
    }
    let obs_load = obs_log.iter().find_map(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::LoadAct(act)) => Some((act.act, act.town_area)),
        _ => None,
    });
    if obs_load != Some((expected_act, u16::from(expected_town))) {
        fails.push(format!("observer 0x03 in town {expected_town:#x}: {obs_load:?}"));
    }
    if !observer.areas.contains(&expected_town) {
        fails.push(format!("observer areas missing town {expected_town:#x}: {:?}", observer.areas));
    }
    (observer, obs_log, obs_guid)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_cow_act4_and_act5_beside_an_observer() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = act45_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("Act45Walker.d2s");
    let peer_path = dir.path().join("Act45Watch.d2s");

    let items = [
        cube_item(b"box ", 1, 0, 0, None, None),
        cube_item(b"leg ", 4, 0, 0, None, Some(66)),
        cube_item(b"tbk ", 4, 1, 0, Some(1), None),
    ];
    let mut save = live_save(TRAVELLER, ALPHA_STATS, &items, &tables);
    // Complete Baal (unlocks Cow Portal recipe) and Diablo (unlocks Tyrael Act IV -> Act V travel).
    save[QUEST_RECORD + 2 * QUEST_EVE_WORD] |= 1;
    save[QUEST_RECORD + 2 * QUEST_TERRORS_END] |= 1;
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    // Enable Pandemonium Fortress + Act IV/V outdoor waypoints; leave Harrogath WP 30 unset so
    // travelling with Tyrael must unlock and persist it.
    for level in std::iter::once(PANDEMONIUM_FORTRESS)
        .chain(ACT4_TRIPS)
        .chain(ACT5_TRIPS)
    {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    // The observer joins Harrogath based on the saved act.
    let mut observer_save = live_save(OBSERVER, ALPHA_STATS, &[], &tables);
    observer_save[0xa8] = 0x80 | 4;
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
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let traveller_guid = seat.guid.expect("traveller guid");
    let mut log = Vec::new();
    let mut fails = Vec::new();

    // 1. Secret Cow Level (0x27 / 39): traveller transmutes Wirt's Leg + Tome of TP in Rogue
    //    Encampment to spawn the Cow red portal (0x3C dest 39), enters it (0x13), verifies level
    //    39 rooms (0x07), Hell Bovines (0xAC), and return red portal (0x51), then returns.
    let cube_guid = seat
        .owned
        .iter()
        .find(|(_, (code, _))| code == b"box ")
        .map(|(&guid, _)| guid)
        .expect("traveller Horadric Cube");
    let pos = seat.position().expect("placed");
    seat.send(&use_item_at(cube_guid, pos));
    for _ in 0..6 {
        logged_exchange(&mut seat, &mut log);
    }
    seat.send(&click_button(BUTTON_TRANSMUTE));
    let mut town_portal = None;
    for _ in 0..ACT45_BUDGET {
        if let Some((&guid, &(_, at))) = seat.objects.iter().find(|(_, (c, _))| *c == RED_PORTAL_CLASS) {
            town_portal = Some((guid, at));
            break;
        }
        logged_exchange(&mut seat, &mut log);
    }
    let (town_portal_guid, town_portal_at) =
        town_portal.expect("Cow red portal (0x3C) spawned in Rogue Encampment");
    seat.send(&click_button(0x17));
    for _ in 0..4 {
        logged_exchange(&mut seat, &mut log);
    }

    let cow_from = log.len();
    let mut in_cow = false;
    for attempt in 0..ACT45_BUDGET {
        if log[cow_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == COW_LEVEL)
        }) && log[cow_from..].iter().any(|f| {
            matches!(
                ServerMessage::decode(f),
                Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == traveller_guid && r.reassign == 1
            )
        }) {
            in_cow = true;
            break;
        }
        if seat.approach(town_portal_at, 4) && attempt % 10 == 0 {
            seat.send(&interact_object(town_portal_guid));
        }
        logged_exchange(&mut seat, &mut log);
    }
    assert!(in_cow, "traveller did not enter Cow Level (0x27): {}", seat.summary());
    for _ in 0..10 {
        logged_exchange(&mut seat, &mut log);
    }
    // On the live seed the rooms in view of the arrival hold no Hell Bovines; the walk back to
    // the arrival takes the ones the hops met out of view again, so the 0xAC assigns count.
    let assigns_from = seat.monster_assigns.len();
    hop_until_monster(&mut seat, MONSTER_REACH, HOP_BUDGET, |seat| logged_exchange(seat, &mut log));
    let cow_bovines = seat.monster_assigns[assigns_from..]
        .iter()
        .filter(|&&(_, class, _)| class == HELL_BOVINE_CLASS)
        .map(|&(guid, _, _)| guid)
        .collect::<BTreeSet<_>>()
        .len();
    let cow_return_portal = seat
        .objects
        .iter()
        .find(|(guid, (class, _))| *class == RED_PORTAL_CLASS && **guid != town_portal_guid)
        .map(|(&guid, &(_, at))| (guid, at));
    if cow_bovines == 0 {
        fails.push(format!("Cow Level missing 0xAC Hell Bovines (class 391): {}", seat.summary()));
    }
    if cow_return_portal.is_none() {
        fails.push(format!("Cow Level missing 0x51 return red portal (0x3C): {:?}", seat.objects));
    }
    eprintln!("act45: Cow Level live ({cow_bovines} Hell Bovines visible, return portal {cow_return_portal:?})");

    // Return to Rogue Encampment through the Cow Level red portal.
    if let Some((ret_guid, ret_at)) = cow_return_portal {
        let ret_from = log.len();
        let mut back = false;
        for attempt in 0..ACT45_BUDGET {
            if log[ret_from..].iter().any(|f| {
                matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == ROGUE_ENCAMPMENT)
            }) && log[ret_from..].iter().any(|f| {
                matches!(
                    ServerMessage::decode(f),
                    Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == traveller_guid && r.reassign == 1
                )
            }) {
                back = true;
                break;
            }
            if seat.approach(ret_at, 4) && attempt % 10 == 0 {
                seat.send(&interact_object(ret_guid));
            }
            logged_exchange(&mut seat, &mut log);
        }
        if !back {
            fails.push("traveller did not return from Cow Level to Rogue Encampment".into());
        }
    }

    // 2. Act IV (0x67 Pandemonium Fortress -> 0x6a City of the Damned -> 0x6b River of Flame -> 0x67):
    //    Step around the Rogue Encampment brazier at [4486, 4621] to reach waypoint [4499, 4609].
    for step in [[4494, 4628], [4499, 4618]] {
        for _ in 0..ACT45_BUDGET {
            if seat.approach(step, 3) {
                break;
            }
            logged_exchange(&mut seat, &mut log);
        }
    }
    let (re_wp_guid, _) = open_waypoint_solo(&mut seat, &mut log, &wp_classes);
    let act1_units: BTreeSet<u32> = seat.monsters.keys().copied().collect();
    let from = log.len();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&re_wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(PANDEMONIUM_FORTRESS).to_le_bytes());
    seat.send(&cmd);
    let (load_a4, ready_a4) = wait_for_act_warp(&mut seat, &mut log, from);
    verify_warp_packets(
        &log,
        &seat,
        from,
        load_a4,
        ready_a4,
        3,
        PANDEMONIUM_FORTRESS,
        "Act IV Fortress warp",
        &mut fails,
    );
    for _ in 0..4 {
        logged_exchange(&mut seat, &mut log);
    }
    verify_level_packets(&log, load_a4, PANDEMONIUM_FORTRESS, &wp_classes, "Pandemonium Fortress", &mut fails);
    eprintln!("act45: Pandemonium Fortress loaded ({} packets)", ready_a4 - from);

    // Tour Act IV waypoints: 0x67 -> 0x6a (City of the Damned) -> 0x6b (River of Flame) -> 0x67.
    let (a4_menu, cotd_from) = take_waypoint_solo(&mut seat, &mut log, &wp_classes, CITY_OF_THE_DAMNED);
    for level in std::iter::once(PANDEMONIUM_FORTRESS).chain(ACT4_TRIPS) {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&a4_menu, id) {
            fails.push(format!("Act IV 0x63 menu missing level {level:#x} (wp {id})"));
        }
    }
    for _ in 0..8 {
        logged_exchange(&mut seat, &mut log);
    }
    verify_level_packets(&log, cotd_from, CITY_OF_THE_DAMNED, &wp_classes, "City of the Damned", &mut fails);

    let (_, rof_from) = take_waypoint_solo(&mut seat, &mut log, &wp_classes, RIVER_OF_FLAME);
    for _ in 0..8 {
        logged_exchange(&mut seat, &mut log);
    }
    verify_level_packets(&log, rof_from, RIVER_OF_FLAME, &wp_classes, "River of Flame", &mut fails);

    let _ = take_waypoint_solo(&mut seat, &mut log, &wp_classes, PANDEMONIUM_FORTRESS);
    for _ in 0..8 {
        logged_exchange(&mut seat, &mut log);
    }
    eprintln!("act45: completed Act IV waypoint tour {ACT4_TRIPS:02x?}");

    // 3. Tyrael (0x16f) Act IV -> Act V travel hook: talk, menu 0 -> Harrogath (0x6d) + enable WP 30.
    let tyrael = reach_npc_solo(&mut seat, &mut log, TYRAEL_CLASS, &act1_units);
    talk_solo(&mut seat, &mut log, tyrael);
    let from = log.len();
    choose_npc_travel(&mut seat, tyrael, HARROGATH);
    let (load_a5, ready_a5) = wait_for_act_warp(&mut seat, &mut log, from);
    verify_warp_packets(
        &log,
        &seat,
        from,
        load_a5,
        ready_a5,
        4,
        HARROGATH,
        "Tyrael Act V Harrogath warp",
        &mut fails,
    );
    eprintln!("act45: Tyrael warped traveller to Harrogath ({} packets)", ready_a5 - from);
    // Acknowledge Tyrael's Act V cutscene (0x61 0x05) with 0x48.
    seat.send(&[0x48]);
    logged_exchange(&mut seat, &mut log);

    // 4. Act V (0x6d Harrogath -> 0x6f Frigid Highlands -> 0x70 Arreat Plateau -> 0x75 Frozen Tundra -> 0x6d):
    let (mut obs5, mut obs5_log, _obs5_guid) =
        join_observer(address, &mut seat, &mut log, 4, HARROGATH, &mut fails);
    walk_route_pair(&mut seat, &mut log, &mut obs5, &mut obs5_log, HARROGATH_WAYPOINT_ROUTE);
    verify_level_packets(&log, load_a5, HARROGATH, &wp_classes, "Harrogath", &mut fails);

    let removed_before = obs5.players_removed.len();
    let (a5_menu, fh_from) = take_waypoint_pair(
        &mut seat,
        &mut log,
        &mut obs5,
        &mut obs5_log,
        &wp_classes,
        FRIGID_HIGHLANDS,
    );
    for level in std::iter::once(HARROGATH).chain(ACT5_TRIPS) {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&a5_menu, id) {
            fails.push(format!("Act V 0x63 menu missing level {level:#x} (wp {id})"));
        }
    }
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
    }
    verify_level_packets(&log, fh_from, FRIGID_HIGHLANDS, &wp_classes, "Frigid Highlands", &mut fails);
    if !obs5.players_removed[removed_before..].contains(&traveller_guid) {
        fails.push("Act V observer did not receive 0x0A on Frigid Highlands departure".into());
    }

    for &dest in &ACT5_TRIPS[1..] {
        let (_, dest_from) = take_waypoint_pair(
            &mut seat,
            &mut log,
            &mut obs5,
            &mut obs5_log,
            &wp_classes,
            dest,
        );
        for _ in 0..8 {
            logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
        }
        verify_level_packets(
            &log,
            dest_from,
            dest,
            &wp_classes,
            &format!("Act V level {dest:#x}"),
            &mut fails,
        );
    }

    let creates_before = obs5.player_creates.len();
    let _ = take_waypoint_pair(
        &mut seat,
        &mut log,
        &mut obs5,
        &mut obs5_log,
        &wp_classes,
        HARROGATH,
    );
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs5, &mut obs5_log);
    }
    if !obs5.player_creates[creates_before..].contains(&traveller_guid) {
        fails.push("Act V observer did not receive 0x59 on Harrogath return".into());
    }
    if obs5.areas != BTreeSet::from([HARROGATH]) {
        fails.push(format!("Act V observer areas drifted: {:?}", obs5.areas));
    }
    seat.assert_no_jumps("act45");
    obs5.assert_no_jumps("act5");
    eprintln!("act45: completed Act V waypoint tour {ACT5_TRIPS:02x?} beside observer");

    leave(&mut obs5);
    leave(&mut seat);
    stop(server, "act45 live world");

    let saved = fs::read(&save_path).expect("read persisted Act45Walker.d2s");
    if !save_has_waypoint(&saved, wp_ids[&HARROGATH]) {
        fails.push(format!("persisted save missing Harrogath wp {}", wp_ids[&HARROGATH]));
    }
    assert!(fails.is_empty(), "{fails:#?}");
}
