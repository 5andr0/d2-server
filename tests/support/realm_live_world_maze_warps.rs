//! Visit the Outer and Inner Cloisters and take the Den of Evil stairs in
//! both directions with 0x13 on a type-5 warp. A town observer sees departure
//! and the return by portal. After the observer leaves, cross-act waypoints
//! lead to Arcane Sanctuary and Durance of Hate Level 2. Check room reveals,
//! arrival positions, monsters, waypoints and movement in each dungeon.

use super::*;

const WARP_TRAVELLER: CharacterFixture = CharacterFixture {
    name: "WarpWalker",
    ..PRIMARY_CHARACTER
};
const WARP_OBSERVER: CharacterFixture = CharacterFixture {
    name: "WarpWatcher",
    ..SECONDARY_CHARACTER
};

const WARP_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 800 << 8),
    (11, 800 << 8),
    (12, 1),
];

const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

const UNIT_WARP: u32 = 5;
const ROGUE_ENCAMPMENT: u8 = 0x01;
const BLOOD_MOOR: u8 = 0x02;
const DEN_OF_EVIL: u8 = 0x08;
const OUTER_CLOISTER: u8 = 0x1b;
const INNER_CLOISTER: u8 = 0x20;
const LUT_GHOLEIN: u16 = 0x28;
const ARCANE_SANCTUARY: u8 = 0x4a;
const KURAST_DOCKTOWN: u16 = 0x4b;
const DURANCE_OF_HATE_2: u8 = 0x65;
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const WARP_BUDGET: u32 = 300;

/// Shortest open-cell route from Rogue Encampment start (`[4473, 4628]`) to the Blood Moor ->
/// Den of Evil entrance (`[4934, 4661]`) on `COMMITTED_MAP_SEED`.
pub(super) const DEN_WARP_ROUTE: &[[u16; 2]] = &[
    [4481, 4628], [4488, 4627], [4496, 4627], [4504, 4627], [4512, 4627], [4520, 4627],
    [4525, 4630], [4533, 4630], [4541, 4630], [4547, 4632], [4549, 4638], [4553, 4642],
    [4560, 4643], [4568, 4643], [4576, 4643], [4584, 4643], [4592, 4643], [4600, 4643],
    [4608, 4643], [4616, 4643], [4624, 4643], [4632, 4643], [4640, 4643], [4644, 4647],
    [4645, 4654], [4652, 4655], [4660, 4655], [4668, 4655], [4676, 4655], [4684, 4655],
    [4692, 4655], [4700, 4655], [4708, 4655], [4713, 4658], [4721, 4658], [4727, 4660],
    [4727, 4668], [4727, 4676], [4727, 4684], [4727, 4692], [4727, 4700], [4727, 4708],
    [4732, 4711], [4734, 4717], [4742, 4717], [4747, 4720], [4755, 4720], [4763, 4720],
    [4771, 4720], [4779, 4720], [4787, 4720], [4795, 4720], [4803, 4720], [4811, 4720],
    [4813, 4726], [4813, 4734], [4817, 4738], [4825, 4738], [4833, 4738], [4841, 4738],
    [4849, 4738], [4857, 4738], [4865, 4738], [4873, 4738], [4881, 4738], [4889, 4738],
    [4897, 4738], [4904, 4737], [4905, 4730], [4908, 4725], [4916, 4725], [4924, 4725],
    [4932, 4725], [4940, 4725], [4948, 4725], [4956, 4725], [4956, 4717], [4956, 4709],
    [4956, 4701], [4956, 4693], [4956, 4685], [4956, 4677], [4954, 4671], [4948, 4669],
    [4941, 4668], [4939, 4662], [4937, 4662],
];

fn maze_waypoint_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, OUTER_CLOISTER, INNER_CLOISTER, ARCANE_SANCTUARY, DURANCE_OF_HATE_2] {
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

/// Active warps reconstructed from 0x09 assignments in `log`, respecting 0x0A
/// removals of unit type 5.
fn active_warps(log: &[Vec<u8>]) -> BTreeMap<u32, (u8, [i32; 2])> {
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

fn interact_warp(guid: u32) -> Vec<u8> {
    let mut cmd = vec![0x13];
    cmd.extend_from_slice(&UNIT_WARP.to_le_bytes());
    cmd.extend_from_slice(&guid.to_le_bytes());
    cmd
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
    for attempt in 0..WARP_BUDGET {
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

fn open_waypoint_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..WARP_BUDGET {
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
                seat.send(&interact_object(guid));
            }
        }
        logged_pair_exchange(seat, log, observer, o_log);
    }
    panic!("no 0x63 waypoint menu: objects {:?}, {}", seat.objects, seat.summary());
}

fn open_waypoint_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>, wp_classes: &BTreeSet<u16>) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..WARP_BUDGET {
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
                seat.send(&interact_object(guid));
            }
        }
        logged_exchange(seat, log);
    }
    panic!("no solo 0x63 waypoint menu: objects {:?}, {}", seat.objects, seat.summary());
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
        for _ in 0..WARP_BUDGET {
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

fn wait_for_act_warp(seat: &mut Seat, log: &mut Vec<Vec<u8>>, from: usize) -> (usize, usize) {
    seat.objects.clear();
    seat.monsters.clear();
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(90))).unwrap();
    let mut loaded = None;
    for _ in 0..WARP_BUDGET {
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
        panic!("no 0x03 and 0x04 after cross-act waypoint: {ops:02x?}: {}", seat.summary());
    })
}

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu.len() == 21
        && menu[0] == 0x63
        && menu[5..7] == [0x02, 0x01]
        && (menu[7 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

fn walk_in_dungeon_pair(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
) -> ([i32; 2], [i32; 2]) {
    let origin = seat.position().expect("placed in dungeon");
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

fn walk_in_dungeon_solo(seat: &mut Seat, log: &mut Vec<Vec<u8>>) -> ([i32; 2], [i32; 2]) {
    let origin = seat.position().expect("placed in dungeon");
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
            logged_exchange(seat, log);
        }
    }
    (origin, best)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_warp_tiles_and_act123_waypoints() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = maze_waypoint_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("WarpWalker.d2s");
    let peer_path = dir.path().join("WarpWatcher.d2s");

    let mut save = live_save(WARP_TRAVELLER, WARP_STATS, &[belt_town_portal_scroll(0)], &tables);
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    for level in [ROGUE_ENCAMPMENT, OUTER_CLOISTER, INNER_CLOISTER, ARCANE_SANCTUARY, DURANCE_OF_HATE_2] {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    fs::write(&peer_path, live_save(WARP_OBSERVER, ALPHA_STATS, &[], &tables)).unwrap();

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
        WARP_TRAVELLER.name,
        ready_saved_character(address, false, false, WARP_TRAVELLER),
    );
    let mut observer = Seat::new(
        WARP_OBSERVER.name,
        ready_saved_character(address, false, false, WARP_OBSERVER),
    );
    send_join_act(&mut seat.wire);
    send_join_act(&mut observer.wire);
    until_ready(&mut [&mut seat, &mut observer]);
    let traveller_guid = seat.guid.expect("traveller guid");
    let observer_guid = observer.guid.expect("observer guid");
    let mut log = Vec::new();
    let mut obs_log = Vec::new();
    let mut fails = Vec::new();

    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }

    // 1. Walk to Rogue Encampment waypoint and tour Outer Cloister (0x1b) + Inner Cloister (0x20)
    //    beside the idle observer in town.
    for &step in &[[4481, 4628], [4496, 4627], [4498, 4617]] {
        seat.order = None;
        for _ in 0..WARP_BUDGET {
            if seat.approach(step, 2) {
                break;
            }
            logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        }
    }

    let removed_before = observer.players_removed.len();
    let (town_menu, outer_from) = take_waypoint_pair(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        &wp_classes,
        OUTER_CLOISTER,
    );
    for level in [ROGUE_ENCAMPMENT, OUTER_CLOISTER, INNER_CLOISTER, ARCANE_SANCTUARY, DURANCE_OF_HATE_2] {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&town_menu, id) {
            fails.push(format!("0x63 waypoint menu missing level {level:#x} (wp {id}): {town_menu:02x?}"));
        }
    }
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.players_removed[removed_before..].contains(&traveller_guid) {
        fails.push(format!(
            "observer missed 0x0A on Outer Cloister departure: {:?}",
            &observer.players_removed[removed_before..]
        ));
    }
    let outer_rooms = log[outer_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == OUTER_CLOISTER))
        .count();
    let outer_wps = log[outer_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::WorldObject(o)) if wp_classes.contains(&o.object)))
        .count();
    let (outer_origin, outer_best) = walk_in_dungeon_pair(&mut seat, &mut log, &mut observer, &mut obs_log);
    let outer_monsters = log[outer_from..].iter().filter(|f| f[0] == 0xAC).count();
    if outer_rooms == 0 || outer_wps == 0 || outer_monsters == 0 {
        fails.push(format!("Outer Cloister missing rooms/wp/monsters: rooms={outer_rooms} wps={outer_wps} monsters={outer_monsters}"));
    }
    if distance(outer_origin, outer_best) < 3 {
        fails.push(format!("traveller did not move in Outer Cloister: {outer_origin:?} -> {outer_best:?}"));
    }

    let (_, inner_from) = take_waypoint_pair(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        &wp_classes,
        INNER_CLOISTER,
    );
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    let inner_rooms = log[inner_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == INNER_CLOISTER))
        .count();
    let inner_wps = log[inner_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::WorldObject(o)) if wp_classes.contains(&o.object)))
        .count();
    let (inner_origin, inner_best) = walk_in_dungeon_pair(&mut seat, &mut log, &mut observer, &mut obs_log);
    if inner_rooms == 0 || inner_wps == 0 {
        fails.push(format!("Inner Cloister missing rooms/wp: rooms={inner_rooms} wps={inner_wps}"));
    }
    if distance(inner_origin, inner_best) < 3 {
        fails.push(format!("traveller did not move in Inner Cloister: {inner_origin:?} -> {inner_best:?}"));
    }

    let creates_before = observer.player_creates.len();
    take_waypoint_pair(&mut seat, &mut log, &mut observer, &mut obs_log, &wp_classes, ROGUE_ENCAMPMENT);
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.player_creates[creates_before..].contains(&traveller_guid) {
        fails.push(format!(
            "observer missed 0x59 on Rogue Encampment return: {:?}",
            &observer.player_creates[creates_before..]
        ));
    }

    // 2. Walk to the Den of Evil entrance in the Blood Moor. Use 0x13 on
    // the type-5 stairs to enter and leave.
    let mut den_legs: Vec<[u16; 2]> = vec![[4496, 4627]];
    den_legs.extend_from_slice(&DEN_WARP_ROUTE[3..]);
    for (idx, &leg) in den_legs.iter().enumerate() {
        let target = cell(leg);
        let tol = if idx + 1 == den_legs.len() { 3 } else { 4 };
        seat.order = None;
        let mut reached = false;
        for _ in 0..WARP_BUDGET {
            if seat.approach(target, tol) {
                reached = true;
                break;
            }
            logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        }
        if !reached {
            fails.push(format!("Den warp route leg {idx} {target:?} not reached: {}", seat.summary()));
            break;
        }
    }

    let (den_enter_guid, den_from) = take_warp_tile_pair(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        |class| class <= 3,
        DEN_OF_EVIL,
    );
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    let den_rooms = log[den_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == DEN_OF_EVIL))
        .count();
    let den_exit_warps = active_warps(&log)
        .values()
        .filter(|&&(class, _)| class == 4)
        .count();
    let (den_origin, den_best) = walk_in_dungeon_pair(&mut seat, &mut log, &mut observer, &mut obs_log);
    let den_monsters = log[den_from..].iter().filter(|f| f[0] == 0xAC).count();
    if den_rooms == 0 || den_monsters == 0 || den_exit_warps == 0 {
        fails.push(format!(
            "Den of Evil (entered via warp {den_enter_guid}) missing rooms/monsters/exit: rooms={den_rooms} monsters={den_monsters} exit_warps={den_exit_warps}"
        ));
    }
    if distance(den_origin, den_best) < 3 {
        fails.push(format!("traveller did not move in Den of Evil: {den_origin:?} -> {den_best:?}"));
    }

    // Take the exit (class 4) back to the Blood Moor (0x02).
    let (den_exit_guid, moor_back_from) = take_warp_tile_pair(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        |class| class == 4,
        BLOOD_MOOR,
    );
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    let moor_back_rooms = log[moor_back_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == BLOOD_MOOR))
        .count();
    if moor_back_rooms == 0 {
        fails.push(format!("Blood Moor exit from Den warp {den_exit_guid} had no RoomAdd(0x02)"));
    }

    if observer.areas != BTreeSet::from([ROGUE_ENCAMPMENT]) {
        fails.push(format!("idle observer areas drifted beyond Rogue Encampment: {:?}", observer.areas));
    }
    observer.assert_no_jumps("maze_warps_observer");

    // 3. Return to Rogue Encampment via belt Town Portal scroll, then release the observer and
    //    take cross-act waypoints to Arcane Sanctuary (0x4a) and Durance of Hate Level 2 (0x65).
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
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        if let Some((&guid, &(_, at))) = seat
            .objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known_objs.contains(guid) && !in_town(*at))
        {
            field_portal = Some((guid, at));
            break;
        }
    }
    let (portal_guid, portal_at) = field_portal.expect("spawned field Town Portal");
    let tp_from = log.len();
    for attempt in 0..PORTAL_BUDGET {
        if seat.approach(portal_at, 4) && attempt % 10 == 0 {
            seat.send(&interact_object(portal_guid));
        }
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        let has_reassign = log[tp_from..].iter().any(|f| {
            matches!(
                ServerMessage::decode(f),
                Ok(ServerMessage::Reassign(r))
                    if r.unit_type == 0 && r.unit_id == traveller_guid && r.reassign == 1
            )
        });
        if has_reassign && seat.position().is_some_and(in_town) {
            break;
        }
    }
    assert!(
        in_town(seat.position().expect("placed after TP")),
        "traveller did not return to Rogue Encampment via TP: {}",
        seat.summary()
    );

    let obs_removed_before = seat.players_removed.len();
    leave(&mut observer);
    for _ in 0..40 {
        logged_exchange(&mut seat, &mut log);
        if seat.players_removed[obs_removed_before..].contains(&observer_guid) {
            break;
        }
    }

    // Approach Rogue Encampment waypoint cleanly (routing around the campfire if needed).
    for &step in &[[4496, 4627], [4498, 4617]] {
        seat.order = None;
        for _ in 0..WARP_BUDGET {
            if seat.approach(step, 3) {
                break;
            }
            logged_exchange(&mut seat, &mut log);
        }
    }

    // Cross-act waypoint: Rogue Encampment (0x01) -> Arcane Sanctuary (0x4a, Act II, WP 16).
    let (re_wp_guid, _) = open_waypoint_solo(&mut seat, &mut log, &wp_classes);
    let arcane_from = log.len();
    let mut take_arcane = vec![0x49];
    take_arcane.extend_from_slice(&re_wp_guid.to_le_bytes());
    take_arcane.extend_from_slice(&u32::from(ARCANE_SANCTUARY).to_le_bytes());
    seat.send(&take_arcane);
    let (load_act2, _) = wait_for_act_warp(&mut seat, &mut log, arcane_from);
    match ServerMessage::decode(&log[load_act2]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 1 && act.town_area == LUT_GHOLEIN => {}
        other => fails.push(format!("Arcane Sanctuary LoadAct mismatch: {other:?}")),
    }
    for _ in 0..8 {
        logged_exchange(&mut seat, &mut log);
    }
    let arcane_rooms = log[arcane_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == ARCANE_SANCTUARY))
        .count();
    let arcane_wps = log[arcane_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::WorldObject(o)) if wp_classes.contains(&o.object)))
        .count();
    let (arcane_origin, arcane_best) = walk_in_dungeon_solo(&mut seat, &mut log);
    let arcane_monsters = log[arcane_from..].iter().filter(|f| f[0] == 0xAC).count();
    if arcane_rooms == 0 || arcane_wps == 0 || arcane_monsters == 0 {
        fails.push(format!("Arcane Sanctuary missing rooms/wp/monsters: rooms={arcane_rooms} wps={arcane_wps} monsters={arcane_monsters}"));
    }
    if distance(arcane_origin, arcane_best) < 3 {
        fails.push(format!("traveller did not move in Arcane Sanctuary: {arcane_origin:?} -> {arcane_best:?}"));
    }

    // Cross-act waypoint: Arcane Sanctuary (0x4a) -> Durance of Hate Level 2 (0x65, Act III, WP 26).
    let (arc_wp_guid, _) = open_waypoint_solo(&mut seat, &mut log, &wp_classes);
    let durance_from = log.len();
    let mut take_durance = vec![0x49];
    take_durance.extend_from_slice(&arc_wp_guid.to_le_bytes());
    take_durance.extend_from_slice(&u32::from(DURANCE_OF_HATE_2).to_le_bytes());
    seat.send(&take_durance);
    let (load_act3, _) = wait_for_act_warp(&mut seat, &mut log, durance_from);
    match ServerMessage::decode(&log[load_act3]) {
        Ok(ServerMessage::LoadAct(act)) if act.act == 2 && act.town_area == KURAST_DOCKTOWN => {}
        other => fails.push(format!("Durance of Hate 2 LoadAct mismatch: {other:?}")),
    }
    for _ in 0..8 {
        logged_exchange(&mut seat, &mut log);
    }
    let durance_rooms = log[durance_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == DURANCE_OF_HATE_2))
        .count();
    let durance_wps = log[durance_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::WorldObject(o)) if wp_classes.contains(&o.object)))
        .count();
    let (durance_origin, durance_best) = walk_in_dungeon_solo(&mut seat, &mut log);
    let durance_monsters = log[durance_from..].iter().filter(|f| f[0] == 0xAC).count();
    if durance_rooms == 0 || durance_wps == 0 || durance_monsters == 0 {
        fails.push(format!("Durance of Hate 2 missing rooms/wp/monsters: rooms={durance_rooms} wps={durance_wps} monsters={durance_monsters}"));
    }
    if distance(durance_origin, durance_best) < 3 {
        fails.push(format!("traveller did not move in Durance of Hate 2: {durance_origin:?} -> {durance_best:?}"));
    }

    seat.assert_no_jumps("maze_warps_traveller");
    eprintln!(
        "maze_warps live-world: Den warp ({den_enter_guid} <-> {den_exit_guid}, rooms={den_rooms}, monsters={den_monsters}), Outer Cloister (rooms={outer_rooms}, monsters={outer_monsters}), Inner Cloister (rooms={inner_rooms}), Arcane Sanctuary (rooms={arcane_rooms}, monsters={arcane_monsters}), Durance 2 (rooms={durance_rooms}, monsters={durance_monsters})"
    );

    leave(&mut seat);
    stop(server, "maze_warps");
    assert!(fails.is_empty(), "{fails:#?}");
}
