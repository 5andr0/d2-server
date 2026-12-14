//! Cross-act travel to Harrogath and all five Act V indoor waypoints. The
//! traveller checks the waypoint bits, room reveals, monsters and objects in
//! Crystalline Passage, Glacial Trail, Halls of Pain, Ancients' Way and Worldstone
//! Keep Level 2. An observer remains in town.
//!
//! Interacting with stairs (0x13, unit type 5) descends to Level 3 and then the
//! Throne of Destruction. Each floor must reveal the return warp and allow
//! movement. A belt scroll takes the traveller back to Harrogath, where the
//! observer sees the return without changing areas.

use super::act45_quests::{SKILL_TELEPORT, SORC_TELEPORT_INDEX, select_right_skill, walk_with_idle_observer};
use super::*;

const ACT5_TRAVELLER: CharacterFixture = CharacterFixture {
    name: "Act5MazeWalk",
    ranks: &[(7, 1), (SORC_TELEPORT_INDEX, 1)], // Telekinesis and Teleport
    ..PRIMARY_CHARACTER
};
const ACT5_OBSERVER: CharacterFixture = CharacterFixture {
    name: "Act5MazeEye",
    ..SECONDARY_CHARACTER
};

const ACT5_MAZE_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 4000 << 8),
    (9, 4000 << 8),
    (10, 2000 << 8),
    (11, 2000 << 8),
    (12, 99),
];

const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

const UNIT_WARP: u32 = 5;
const ROGUE_ENCAMPMENT: u8 = 0x01;
const HARROGATH: u8 = 0x6d;
const CRYSTALLINE_PASSAGE: u8 = 0x71;
const GLACIAL_TRAIL: u8 = 0x73;
const ANCIENTS_WAY: u8 = 0x76;
const HALLS_OF_PAIN: u8 = 0x7b;
const WORLDSTONE_KEEP_2: u8 = 0x81;
const WORLDSTONE_KEEP_3: u8 = 0x82;
const THRONE_OF_DESTRUCTION: u8 = 0x83;

const ACT5_INDOOR_WPS: [u8; 5] = [
    CRYSTALLINE_PASSAGE,
    GLACIAL_TRAIL,
    HALLS_OF_PAIN,
    ANCIENTS_WAY,
    WORLDSTONE_KEEP_2,
];

const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const ACT5_MAZE_BUDGET: u32 = 350;

/// Open-cell BFS route from Worldstone Keep Level 2 (`0x81`) waypoint spawn (`[12618, 11943]`) to
/// the stairs to 0x82 (`[12519, 12256]`, class 82) on `COMMITTED_MAP_SEED` (verified by
/// `world::act5_maze_tests::worldstone_keep_routes_are_open`).
const WSK2_TO_WSK3_ROUTE: &[[i32; 2]] = &[
    [12622, 11947], [12622, 11955], [12622, 11963], [12622, 11971], [12622, 11979], [12623, 11986],
    [12624, 11993], [12624, 12001], [12624, 12009], [12624, 12017], [12624, 12025], [12624, 12033],
    [12624, 12041], [12624, 12049], [12624, 12057], [12624, 12065], [12624, 12073], [12624, 12081],
    [12625, 12088], [12631, 12090], [12639, 12090], [12639, 12098], [12639, 12106], [12639, 12114],
    [12636, 12119], [12636, 12127], [12634, 12133], [12634, 12141], [12630, 12145], [12624, 12147],
    [12624, 12155], [12624, 12163], [12627, 12168], [12635, 12168], [12643, 12168], [12646, 12173],
    [12646, 12181], [12646, 12189], [12646, 12197], [12646, 12205], [12645, 12212], [12639, 12214],
    [12632, 12215], [12625, 12216], [12622, 12221], [12619, 12226], [12616, 12231], [12616, 12239],
    [12616, 12247], [12616, 12255], [12615, 12262], [12609, 12264], [12604, 12267], [12603, 12274],
    [12597, 12276], [12589, 12276], [12581, 12276], [12573, 12276], [12566, 12277], [12558, 12277],
    [12551, 12278], [12543, 12278], [12535, 12278], [12527, 12278], [12523, 12274], [12523, 12266],
    [12523, 12260],
];

/// Open-cell BFS route from Worldstone Keep Level 3 (`0x82`) stair arrival (`[12601, 13602]`) to
/// the stairs to 0x83 (`[12719, 13516]`, class 82) on `COMMITTED_MAP_SEED` (verified by
/// `world::act5_maze_tests::worldstone_keep_routes_are_open`).
const WSK3_TO_THRONE_ROUTE: &[[i32; 2]] = &[
    [12594, 13603], [12594, 13611], [12589, 13614], [12581, 13614], [12575, 13616], [12567, 13616],
    [12559, 13616], [12551, 13616], [12544, 13615], [12545, 13608], [12547, 13602], [12547, 13594],
    [12547, 13586], [12547, 13578], [12547, 13570], [12548, 13563], [12555, 13562], [12563, 13562],
    [12571, 13562], [12572, 13555], [12573, 13548], [12580, 13547], [12585, 13544], [12593, 13544],
    [12594, 13551], [12595, 13558], [12603, 13558], [12610, 13559], [12615, 13556], [12622, 13555],
    [12630, 13555], [12637, 13556], [12644, 13555], [12651, 13554], [12653, 13548], [12660, 13547],
    [12667, 13546], [12673, 13544], [12679, 13542], [12687, 13542], [12695, 13542], [12703, 13542],
    [12711, 13542], [12718, 13541], [12718, 13533], [12718, 13525], [12718, 13520],
];

fn act5_maze_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, HARROGATH]
        .into_iter()
        .chain(ACT5_INDOOR_WPS)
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

pub(super) fn logged_exchange(seat: &mut Seat, log: &mut Vec<Vec<u8>>) {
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

pub(super) fn active_warps(log: &[Vec<u8>]) -> BTreeMap<u32, (u8, [i32; 2])> {
    let mut warps = BTreeMap::new();
    for frame in log {
        match ServerMessage::decode(frame) {
            Ok(ServerMessage::AssignWarp(w)) if u32::from(w.unit_type) == UNIT_WARP => {
                warps.insert(w.unit_id, (w.class_id, cell([w.x, w.y])));
            }
            Ok(ServerMessage::RemoveUnit(r)) if u32::from(r.unit_type) == UNIT_WARP => {
                warps.remove(&r.unit_id);
            }
            _ => {}
        }
    }
    warps
}

pub(super) fn interact_warp(guid: u32) -> Vec<u8> {
    let mut cmd = vec![0x13];
    cmd.extend_from_slice(&UNIT_WARP.to_le_bytes());
    cmd.extend_from_slice(&guid.to_le_bytes());
    cmd
}

pub(super) fn open_waypoint_solo(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..ACT5_MAZE_BUDGET {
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
    for attempt in 0..ACT5_MAZE_BUDGET {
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
        for _ in 0..ACT5_MAZE_BUDGET {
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
                    Ok(ServerMessage::Reassign(r))
                        if r.unit_type == 0 && r.unit_id == guid_self && r.reassign == 1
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

fn take_warp_tile_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    class_filter: impl Fn(u8) -> bool,
    dest_area: u8,
) -> (u32, usize) {
    let guid_self = seat.guid.expect("traveller guid");
    let mut sent_from = None;
    for attempt in 0..ACT5_MAZE_BUDGET {
        let pos = seat.position().expect("placed");
        let warps = active_warps(log);
        let target = warps
            .iter()
            .filter(|(_, (class, _))| class_filter(*class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((warp_guid, at)) = target {
            if seat.approach(at, 4) && attempt % 12 == 0 {
                if sent_from.is_none() {
                    sent_from = Some(log.len());
                }
                seat.send(&interact_warp(warp_guid));
            }
            logged_pair_exchange(seat, log, observer, o_log);
            if let Some(from) = sent_from {
                let has_area = log[from..].iter().any(|f| {
                    matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == dest_area)
                });
                let has_reassign = log[from..].iter().any(|f| {
                    matches!(
                        ServerMessage::decode(f),
                        Ok(ServerMessage::Reassign(r))
                            if r.unit_type == 0 && r.unit_id == guid_self && r.reassign == 1
                    )
                });
                if has_area && has_reassign {
                    return (warp_guid, from);
                }
            }
        } else {
            logged_pair_exchange(seat, log, observer, o_log);
        }
    }
    panic!(
        "UNIT_WARP to area {dest_area:#x} did not complete: warps {:?}, {}",
        active_warps(log),
        seat.summary()
    );
}

/// The open-cell routes do not account for moving packs. Walk each leg first,
/// then use Teleport toward that same cell if the passage stays blocked.
fn walk_route_pair(
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    route: &[[i32; 2]],
) {
    for (idx, &target) in route.iter().enumerate() {
        let tol = if idx + 1 == route.len() { 3 } else { 4 };
        traveller.order = None;
        walk_with_idle_observer(traveller, t_log, observer, o_log, &[target], tol, true);
    }
}

fn walk_in_dungeon_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
) -> ([i32; 2], [i32; 2]) {
    let origin = seat.position().expect("placed");
    let mut best = origin;
    let probes: &[[i32; 2]] = &[
        [6, 0], [-6, 0], [0, 6], [0, -6], [5, 5], [-5, 5], [5, -5], [-5, -5],
    ];
    for &[dx, dy] in probes {
        let target = [origin[0] + dx, origin[1] + dy];
        seat.order = None;
        for _ in 0..24 {
            let cur = seat.position().expect("placed");
            if distance(origin, cur) > distance(origin, best) {
                best = cur;
            }
            if distance(origin, best) >= 3 {
                return (origin, best);
            }
            seat.approach(target, 1);
            logged_pair_exchange(seat, log, observer, o_log);
        }
    }
    (origin, best)
}

pub(super) fn wait_for_act_warp(seat: &mut Seat, log: &mut Vec<Vec<u8>>, from: usize) -> (usize, usize) {
    seat.objects.clear();
    seat.monsters.clear();
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    let mut loaded = None;
    for _ in 0..ACT5_MAZE_BUDGET {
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
    expect_waypoint: bool,
    label: &str,
    fails: &mut Vec<String>,
) {
    let mut saw_room = false;
    let mut saw_monster = false;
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
            0xac => saw_monster = true,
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
    if !saw_monster {
        fails.push(format!("{label}: missing 0xAC monster/NPC packets in level {level:#x}"));
    }
    if expect_waypoint && (!saw_object || !saw_waypoint) {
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

fn join_observer(
    address: SocketAddr,
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    expected_act: u8,
    expected_town: u8,
    fails: &mut Vec<String>,
) -> (Seat, Vec<Vec<u8>>, u32) {
    let mut observer = Seat::new(
        ACT5_OBSERVER.name,
        ready_saved_character(address, false, false, ACT5_OBSERVER),
    );
    observer.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut observer.wire);
    let mut obs_log = Vec::new();
    for _ in 0..ACT5_MAZE_BUDGET {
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
fn character_live_world_act5_indoor_waypoints_and_worldstone_stairs() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = act5_maze_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("Act5MazeWalk.d2s");
    let peer_path = dir.path().join("Act5MazeEye.d2s");

    let mut save = live_save(
        ACT5_TRAVELLER,
        ACT5_MAZE_STATS,
        &[belt_town_portal_scroll(0)],
        &tables,
    );
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    for level in [ROGUE_ENCAMPMENT, HARROGATH]
        .into_iter()
        .chain(ACT5_INDOOR_WPS)
    {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    // The observer joins Harrogath based on the saved act.
    let mut observer_save = live_save(ACT5_OBSERVER, ALPHA_STATS, &[], &tables);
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

    let mut seat = Seat::new(
        ACT5_TRAVELLER.name,
        ready_saved_character(address, false, false, ACT5_TRAVELLER),
    );
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let traveller_guid = seat.guid.expect("traveller guid");
    let mut log = Vec::new();
    let mut fails = Vec::new();

    // 1. Travel cross-act from Rogue Encampment (0x01) -> Harrogath (0x6d, Act V).
    for step in [[4494, 4628], [4499, 4618]] {
        seat.order = None;
        for _ in 0..ACT5_MAZE_BUDGET {
            if seat.approach(step, 3) {
                break;
            }
            logged_exchange(&mut seat, &mut log);
        }
    }
    let (re_wp_guid, _) = open_waypoint_solo(&mut seat, &mut log, &wp_classes);
    let from = log.len();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&re_wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(HARROGATH).to_le_bytes());
    seat.send(&cmd);
    let (load_a5, ready_a5) = wait_for_act_warp(&mut seat, &mut log, from);
    verify_warp_packets(
        &log,
        &seat,
        from,
        load_a5,
        ready_a5,
        4,
        HARROGATH,
        "Act V Harrogath warp",
        &mut fails,
    );

    // 2. Observer joins Harrogath (LoadAct(4, 0x6d)); traveller arrived directly at Harrogath's
    //    waypoint via cross-act 0x49.
    let (mut obs, mut obs_log, _obs_guid) =
        join_observer(address, &mut seat, &mut log, 4, HARROGATH, &mut fails);
    verify_level_packets(&log, load_a5, HARROGATH, &wp_classes, true, "Harrogath", &mut fails);

    // 3. Tour all 5 newly wired Act V indoor waypoints (WP 33, 34, 35, 37, 38) beside the observer.
    let removed_before = obs.players_removed.len();
    let (a5_menu, cp_from) = take_waypoint_pair(
        &mut seat,
        &mut log,
        &mut obs,
        &mut obs_log,
        &wp_classes,
        CRYSTALLINE_PASSAGE,
    );
    for level in std::iter::once(HARROGATH).chain(ACT5_INDOOR_WPS) {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&a5_menu, id) {
            fails.push(format!("Act V 0x63 menu missing level {level:#x} (wp {id})"));
        }
    }
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
    }
    if !obs.players_removed[removed_before..].contains(&traveller_guid) {
        fails.push("Act V observer missed 0x0A on Crystalline Passage departure".into());
    }
    // On the live seed the rooms in view of the waypoint hold no monsters.
    hop_until_monster(&mut seat, MONSTER_REACH, HOP_BUDGET, |seat| logged_pair_exchange(seat, &mut log, &mut obs, &mut obs_log));
    verify_level_packets(
        &log,
        cp_from,
        CRYSTALLINE_PASSAGE,
        &wp_classes,
        true,
        "Crystalline Passage (0x71)",
        &mut fails,
    );
    let (cp_o, cp_b) = walk_in_dungeon_pair(&mut seat, &mut log, &mut obs, &mut obs_log);
    if distance(cp_o, cp_b) < 3 {
        fails.push(format!("traveller did not move in Crystalline Passage: {cp_o:?} -> {cp_b:?}"));
    }

    for &(dest, label, walk_probe) in &[
        (GLACIAL_TRAIL, "Glacial Trail (0x73)", true),
        (HALLS_OF_PAIN, "Halls of Pain (0x7b)", true),
        (ANCIENTS_WAY, "Ancients' Way (0x76)", true),
        (WORLDSTONE_KEEP_2, "Worldstone Keep Level 2 (0x81)", false),
    ] {
        let (_, dest_from) = take_waypoint_pair(
            &mut seat,
            &mut log,
            &mut obs,
            &mut obs_log,
            &wp_classes,
            dest,
        );
        for _ in 0..8 {
            logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
        }
        // On the live seed the rooms in view of some waypoints (Glacial Trail) hold no monsters.
        hop_until_monster(&mut seat, MONSTER_REACH, HOP_BUDGET, |seat| logged_pair_exchange(seat, &mut log, &mut obs, &mut obs_log));
        verify_level_packets(&log, dest_from, dest, &wp_classes, true, label, &mut fails);
        if walk_probe {
            let (o, b) = walk_in_dungeon_pair(&mut seat, &mut log, &mut obs, &mut obs_log);
            if distance(o, b) < 3 {
                fails.push(format!("traveller did not move in {label}: {o:?} -> {b:?}"));
            }
        }
    }
    eprintln!("act5_maze: completed all 5 Act V indoor waypoints (0x71, 0x73, 0x7b, 0x76, 0x81)");

    // 4. Take the stairs from Worldstone Keep 2 through Level 3 to the Throne.
    let selection = seat.set_skills.len();
    seat.send(&select_right_skill(SKILL_TELEPORT));
    walk_route_pair(
        &mut seat,
        &mut log,
        &mut obs,
        &mut obs_log,
        WSK2_TO_WSK3_ROUTE,
    );
    assert!(
        seat.set_skills[selection..].contains(&(0, traveller_guid, false, SKILL_TELEPORT, u32::MAX)),
        "traveller could not select Teleport for blocked Keep passages"
    );
    let (wsk2_warp_guid, wsk3_from) = take_warp_tile_pair(
        &mut seat,
        &mut log,
        &mut obs,
        &mut obs_log,
        |class| class == 82,
        WORLDSTONE_KEEP_3,
    );
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
    }
    verify_level_packets(
        &log,
        wsk3_from,
        WORLDSTONE_KEEP_3,
        &wp_classes,
        false,
        "Worldstone Keep Level 3 (0x82)",
        &mut fails,
    );
    let wsk3_warps = active_warps(&log).len();
    if wsk3_warps == 0 {
        fails.push(format!("WSK 3 (entered via warp {wsk2_warp_guid}) had no 0x09 AssignWarp"));
    }

    walk_route_pair(
        &mut seat,
        &mut log,
        &mut obs,
        &mut obs_log,
        WSK3_TO_THRONE_ROUTE,
    );
    let (wsk3_warp_guid, throne_from) = take_warp_tile_pair(
        &mut seat,
        &mut log,
        &mut obs,
        &mut obs_log,
        |class| class == 82,
        THRONE_OF_DESTRUCTION,
    );
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
    }
    verify_level_packets(
        &log,
        throne_from,
        THRONE_OF_DESTRUCTION,
        &wp_classes,
        false,
        "Throne of Destruction (0x83)",
        &mut fails,
    );
    let throne_return_warps = active_warps(&log)
        .values()
        .filter(|&&(class, _)| class == 81)
        .count();
    if throne_return_warps == 0 {
        fails.push(format!(
            "Throne of Destruction (entered via warp {wsk3_warp_guid}) missing return 0x09 AssignWarp (class 81)"
        ));
    }
    let (th_o, th_b) = walk_in_dungeon_pair(&mut seat, &mut log, &mut obs, &mut obs_log);
    if distance(th_o, th_b) < 3 {
        fails.push(format!("traveller did not move in Throne of Destruction: {th_o:?} -> {th_b:?}"));
    }
    eprintln!(
        "act5_maze: descended WSK 2 ({wsk2_warp_guid}) -> WSK 3 ({wsk3_warp_guid}) -> Throne of Destruction"
    );

    // 5. Return to Harrogath via belt Town Portal scroll beside the idle observer.
    let scroll = seat
        .owned
        .iter()
        .find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::InBelt)
        .map(|(&guid, _)| guid)
        .expect("belt Town Portal scroll");
    let known_objs: BTreeSet<u32> = seat.objects.keys().copied().collect();
    seat.send(&use_belt(scroll));
    let mut field_portal = None;
    for _ in 0..PORTAL_BUDGET {
        logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
        if let Some((&guid, &(_, at))) = seat
            .objects
            .iter()
            .find(|(guid, (class, _))| *class == TOWN_PORTAL && !known_objs.contains(guid))
        {
            field_portal = Some((guid, at));
            break;
        }
    }
    let (portal_guid, portal_at) = field_portal.expect("spawned Throne Town Portal");
    let creates_before = obs.player_creates.len();
    let tp_from = log.len();
    let mut back_in_harrogath = false;
    for attempt in 0..PORTAL_BUDGET {
        if seat.approach(portal_at, 4) && attempt % 10 == 0 {
            seat.send(&interact_object(portal_guid));
        }
        logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
        let has_harrogath = log[tp_from..].iter().any(|f| {
            matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == HARROGATH)
        });
        let has_reassign = log[tp_from..].iter().any(|f| {
            matches!(
                ServerMessage::decode(f),
                Ok(ServerMessage::Reassign(r))
                    if r.unit_type == 0 && r.unit_id == traveller_guid && r.reassign == 1
            )
        });
        if has_harrogath && has_reassign {
            back_in_harrogath = true;
            break;
        }
    }
    if !back_in_harrogath {
        fails.push(format!("traveller did not return to Harrogath via Town Portal: {}", seat.summary()));
    }
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut obs, &mut obs_log);
    }
    if !obs.player_creates[creates_before..].contains(&traveller_guid) {
        fails.push("Act V observer missed 0x59 on Harrogath Town Portal return".into());
    }
    if obs.areas != BTreeSet::from([HARROGATH]) {
        fails.push(format!("Act V observer areas drifted: {:?}", obs.areas));
    }
    seat.assert_no_jumps("act5_maze_traveller");
    obs.assert_no_jumps("act5_maze_observer");

    leave(&mut obs);
    leave(&mut seat);
    stop(server, "act5_maze live world");
    assert!(fails.is_empty(), "{fails:#?}");
}
