//! Visit Jail Level 1 and Catacombs Level 2 by waypoint. Check room reveals,
//! monsters, objects and movement in each maze. A town observer sees departure
//! (0x0A) and return (0x59).

use super::*;

const MAZE_TRAVELLER: CharacterFixture = CharacterFixture {
    name: "MazeWalker",
    ..PRIMARY_CHARACTER
};
const MAZE_OBSERVER: CharacterFixture = CharacterFixture {
    name: "MazeWatcher",
    ..SECONDARY_CHARACTER
};

const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

const ROGUE_ENCAMPMENT: u8 = 0x01;
const JAIL_LEVEL_1: u8 = 0x1d;
const CATACOMBS_LEVEL_2: u8 = 0x23;
const SOUND_WAYPOINT_REFUSED: u16 = 0x13;
const MAZE_BUDGET: u32 = 300;

/// Read `levels.bin` (`Waypoint` at 0xe4, stride 0x220) and `objects.bin` (`OperateFn` at 0x1b3 == 23,
/// stride 0x1c0) from the installed archives.
fn maze_waypoint_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let level_count = u32::from_le_bytes(levels_bytes[..4].try_into().unwrap()) as usize;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, JAIL_LEVEL_1, CATACOMBS_LEVEL_2] {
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

fn open_waypoint(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
) -> (u32, Vec<u8>) {
    let from = log.len();
    for attempt in 0..MAZE_BUDGET {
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

fn take_waypoint_to(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
) -> (Vec<u8>, usize) {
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
        for _ in 0..MAZE_BUDGET {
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

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu.len() == 21
        && menu[0] == 0x63
        && menu[5..7] == [0x02, 0x01]
        && (menu[7 + usize::from(id / 8)] & (1 << (id % 8))) != 0
}

/// Walk a short distance inside a generated maze dungeon from the spawn point by probing open
/// offsets around the player's current cell, returning `(origin, farthest_reached)`.
fn walk_in_dungeon(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    observer: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
) -> ([i32; 2], [i32; 2]) {
    let origin = seat.position().expect("placed in dungeon");
    let mut best = origin;
    let probes: &[[i32; 2]] = &[
        [6, 0],
        [-6, 0],
        [0, 6],
        [0, -6],
        [5, 5],
        [-5, 5],
        [5, -5],
        [-5, -5],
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

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_maze_waypoint_tour_jail_and_catacombs() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = maze_waypoint_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("MazeWalker.d2s");
    let peer_path = dir.path().join("MazeWatcher.d2s");

    let mut save = live_save(MAZE_TRAVELLER, ALPHA_STATS, &[], &tables);
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    for level in [ROGUE_ENCAMPMENT, JAIL_LEVEL_1, CATACOMBS_LEVEL_2] {
        let id = wp_ids[&level];
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    fs::write(&peer_path, live_save(MAZE_OBSERVER, ALPHA_STATS, &[], &tables)).unwrap();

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
        MAZE_TRAVELLER.name,
        ready_saved_character(address, false, false, MAZE_TRAVELLER),
    );
    let mut observer = Seat::new(
        MAZE_OBSERVER.name,
        ready_saved_character(address, false, false, MAZE_OBSERVER),
    );
    send_join_act(&mut seat.wire);
    send_join_act(&mut observer.wire);
    until_ready(&mut [&mut seat, &mut observer]);
    let traveller_guid = seat.guid.expect("traveller guid");
    let mut log = Vec::new();
    let mut obs_log = Vec::new();
    let mut fails = Vec::new();

    // Let both clients settle in Rogue Encampment so observer sees traveller before departure.
    for _ in 0..8 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }

    // Walk around the Rogue Encampment campfire/torches to reach the town waypoint (`[4499, 4609]`).
    for &step in &[[4481, 4628], [4496, 4627], [4498, 4617]] {
        seat.order = None;
        for _ in 0..MAZE_BUDGET {
            if seat.approach(step, 2) {
                break;
            }
            logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
        }
    }

    // 1. Take Rogue Encampment waypoint into Jail Level 1 (0x1d).
    let removed_before = observer.players_removed.len();
    let (town_menu, jail_from) = take_waypoint_to(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        &wp_classes,
        JAIL_LEVEL_1,
    );
    for level in [ROGUE_ENCAMPMENT, JAIL_LEVEL_1, CATACOMBS_LEVEL_2] {
        let id = wp_ids[&level];
        if !menu_has_waypoint(&town_menu, id) {
            fails.push(format!("0x63 town menu missing level {level:#x} (wp {id}): {town_menu:02x?}"));
        }
    }
    for _ in 0..12 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.players_removed[removed_before..].contains(&traveller_guid) {
        fails.push(format!(
            "observer did not receive 0x0A when traveller entered Jail 1: {:?}",
            &observer.players_removed[removed_before..]
        ));
    }
    // On the live seed the rooms in view of the Jail 1 waypoint hold no monsters.
    hop_until_monster(&mut seat, MONSTER_REACH, HOP_BUDGET, |seat| {
        logged_pair_exchange(seat, &mut log, &mut observer, &mut obs_log)
    });
    let jail_rooms = log[jail_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == JAIL_LEVEL_1))
        .count();
    let jail_monsters = log[jail_from..].iter().filter(|f| f[0] == 0xAC).count();
    let jail_objects = log[jail_from..].iter().filter(|f| f[0] == 0x51).count();
    let jail_has_wp = log[jail_from..].iter().any(|f| {
        f.len() >= 8
            && f[0] == 0x51
            && wp_classes.contains(&u16::from_le_bytes([f[6], f[7]]))
    });
    if jail_rooms == 0 {
        fails.push("Jail 1: missing 0x07 room reveal".into());
    }
    if jail_monsters == 0 {
        fails.push("Jail 1: missing 0xAC monsters".into());
    }
    if jail_objects == 0 || !jail_has_wp {
        fails.push(format!("Jail 1: objects={jail_objects} has_wp={jail_has_wp}"));
    }
    let (jail_start, jail_walked) = walk_in_dungeon(&mut seat, &mut log, &mut observer, &mut obs_log);
    if distance(jail_start, jail_walked) < 3 {
        fails.push(format!("Jail 1: player did not walk in dungeon: start={jail_start:?} reached={jail_walked:?}"));
    }
    eprintln!(
        "maze tour Jail 1 (0x1d): rooms={jail_rooms} monsters(0xAC)={jail_monsters} objects(0x51)={jail_objects} walked {jail_start:?} -> {jail_walked:?}"
    );

    // 2. Take Jail Level 1 waypoint into Catacombs Level 2 (0x23).
    let (_, cata_from) = take_waypoint_to(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        &wp_classes,
        CATACOMBS_LEVEL_2,
    );
    for _ in 0..12 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    let cata_rooms = log[cata_from..]
        .iter()
        .filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(r)) if r.area == CATACOMBS_LEVEL_2))
        .count();
    let cata_monsters = log[cata_from..].iter().filter(|f| f[0] == 0xAC).count();
    let cata_objects = log[cata_from..].iter().filter(|f| f[0] == 0x51).count();
    let cata_has_wp = log[cata_from..].iter().any(|f| {
        f.len() >= 8
            && f[0] == 0x51
            && wp_classes.contains(&u16::from_le_bytes([f[6], f[7]]))
    });
    if cata_rooms == 0 {
        fails.push("Catacombs 2: missing 0x07 room reveal".into());
    }
    if cata_monsters == 0 {
        fails.push("Catacombs 2: missing 0xAC monsters".into());
    }
    if cata_objects == 0 || !cata_has_wp {
        fails.push(format!("Catacombs 2: objects={cata_objects} has_wp={cata_has_wp}"));
    }
    let (cata_start, cata_walked) = walk_in_dungeon(&mut seat, &mut log, &mut observer, &mut obs_log);
    if distance(cata_start, cata_walked) < 3 {
        fails.push(format!("Catacombs 2: player did not walk in dungeon: start={cata_start:?} reached={cata_walked:?}"));
    }
    eprintln!(
        "maze tour Catacombs 2 (0x23): rooms={cata_rooms} monsters(0xAC)={cata_monsters} objects(0x51)={cata_objects} walked {cata_start:?} -> {cata_walked:?}"
    );

    // 3. Return from Catacombs Level 2 via waypoint back to Rogue Encampment (0x01).
    let creates_before = observer.player_creates.len();
    take_waypoint_to(
        &mut seat,
        &mut log,
        &mut observer,
        &mut obs_log,
        &wp_classes,
        ROGUE_ENCAMPMENT,
    );
    for _ in 0..12 {
        logged_pair_exchange(&mut seat, &mut log, &mut observer, &mut obs_log);
    }
    if !observer.player_creates[creates_before..].contains(&traveller_guid) {
        fails.push(format!(
            "observer did not receive 0x59 when traveller returned to town: {:?}",
            &observer.player_creates[creates_before..]
        ));
    }
    seat.assert_no_jumps("maze");
    observer.assert_no_jumps("maze");

    leave(&mut observer);
    leave(&mut seat);
    stop(server, "maze tour");
    assert!(fails.is_empty(), "{fails:#?}");
}
