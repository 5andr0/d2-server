//! Join towns follow the low seven bits of the saved act for the current
//! difficulty. Values of five or more fall back to Act I. Other players,
//! waypoints and quest completion do not determine the spawn act. A Nightmare
//! character lacking title progression receives 0xB4 reason 0x11 before the
//! requested act starts building.
//!
//! Across all difficulties, join in the same or different towns, open the town
//! waypoint, leave and rejoin after restart. Each town placement consumes one
//! seed draw. The save keeps the act and waypoint bits, so the same join order
//! must reproduce the town starts even after walking away.

use std::ffi::OsStr;

use super::*;

const LATE_ALPHA: CharacterFixture = CharacterFixture {
    name: "LateAlpha",
    ..PRIMARY_CHARACTER
};
const LATE_BETA: CharacterFixture = CharacterFixture {
    name: "LateBeta",
    ..SECONDARY_CHARACTER
};

const ACT_BYTE_BASE: usize = 0xa8;
const TITLE_PROGRESSION_OFFSET: usize = 0x25;
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_BANK_BASE: usize = 641;
const WAYPOINT_BANK_STRIDE: usize = 24;
/// The five town levels: Rogue Encampment, Lut Gholein, Kurast Docks, Pandemonium Fortress,
/// Harrogath.
const TOWNS: [u8; 5] = [0x01, 0x28, 0x4b, 0x67, 0x6d];
const LATE_BUDGET: u32 = 350;

/// Routes from town starts to waypoints on `COMMITTED_MAP_SEED`. The Fortress
/// waypoint is already visible at the start.
const LUT_GHOLEIN_ROUTE: &[[i32; 2]] = &[
    [5145, 5203], [5145, 5195], [5139, 5193], [5131, 5193], [5123, 5193], [5115, 5193],
    [5110, 5190], [5102, 5190], [5094, 5190], [5090, 5186], [5090, 5178], [5090, 5170],
    [5090, 5162], [5090, 5154], [5090, 5146], [5090, 5138], [5087, 5133], [5084, 5128],
    [5084, 5120], [5084, 5112], [5084, 5104], [5081, 5099], [5074, 5098], [5071, 5093],
    [5071, 5086],
];
const KURAST_DOCKS_ROUTE: &[[i32; 2]] = &[
    [5126, 5168], [5133, 5167], [5133, 5159], [5133, 5151], [5133, 5143], [5133, 5135],
    [5133, 5127], [5133, 5119], [5133, 5111], [5135, 5105], [5137, 5099], [5144, 5098],
    [5152, 5098], [5153, 5091], [5158, 5088], [5158, 5080], [5158, 5072], [5158, 5064],
    [5158, 5056], [5158, 5051],
];
const HARROGATH_ROUTE: &[[i32; 2]] = &[
    [5102, 5027], [5104, 5033], [5105, 5040], [5105, 5048], [5109, 5052], [5111, 5058],
    [5111, 5065],
];

fn waypoint_route(act: u8) -> &'static [[i32; 2]] {
    match act {
        1 => LUT_GHOLEIN_ROUTE,
        2 => KURAST_DOCKS_ROUTE,
        4 => HARROGATH_ROUTE,
        _ => &[],
    }
}

/// Town starts on `COMMITTED_MAP_SEED`.
fn known_start(act: u8) -> Option<[i32; 2]> {
    match act {
        1 => Some([5153, 5203]),
        2 => Some([5118, 5168]),
        4 => Some([5098, 5023]),
        _ => None,
    }
}

struct LateTables {
    /// `levels.bin` `Waypoint` of each town.
    town_wp: [u8; 5],
    wp_classes: BTreeSet<u16>,
}

fn late_tables(data: &Path) -> LateTables {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let town_wp = TOWNS.map(|level| {
        let id = levels[4 + usize::from(level) * 0x220 + 0xe4];
        assert_ne!(id, 0xff, "town {level:#x} has no waypoint in levels.bin");
        id
    });
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    let wp_classes: BTreeSet<u16> = (0..count)
        .filter(|class| objects[4 + class * 0x1c0 + 0x1b3] == 23)
        .map(|class| class as u16)
        .collect();
    assert!(!wp_classes.is_empty(), "objects.bin has no waypoint classes");
    LateTables { town_wp, wp_classes }
}

/// A level-1 expansion save with the three difficulty act bytes and the title progression.
fn late_save(character: CharacterFixture, tables: &ItemSaveTables, acts: [u8; 3], progression: u8) -> Vec<u8> {
    let mut bytes = live_save(character, ALPHA_STATS, &[], tables);
    assert_eq!(&bytes[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    bytes[TITLE_PROGRESSION_OFFSET] = progression;
    bytes[ACT_BYTE_BASE..ACT_BYTE_BASE + 3].copy_from_slice(&acts);
    finalize_character_save(&mut bytes);
    bytes
}

fn waypoint_saved(save: &[u8], difficulty: u8, id: u8) -> bool {
    let bank = WAYPOINT_BANK_BASE + usize::from(difficulty) * WAYPOINT_BANK_STRIDE;
    save[bank..bank + 2] == [0x02, 0x01] && save[bank + 2 + usize::from(id / 8)] & (1 << (id % 8)) != 0
}

fn menu_has_waypoint(menu: &[u8], id: u8) -> bool {
    menu.len() == 21 && menu[5..7] == [0x02, 0x01] && menu[7 + usize::from(id / 8)] & (1 << (id % 8)) != 0
}

fn spawn_late_host(data: &OsStr, save: &Path, peer: &Path, difficulty: u8, stderr: &Path) -> (Host, SocketAddr) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--difficulty"])
        .arg(difficulty.to_string())
        .arg("--data-dir")
        .arg(data)
        .arg("--save")
        .arg(save)
        .arg("--peer-save")
        .arg(peer)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped())
        .stderr(Stdio::from(fs::File::create(stderr).unwrap()));
    Host::spawn(command)
}

/// Character logon into a game of `difficulty`: 0x01 carries the difficulty and its arena bits.
fn logon(address: SocketAddr, character: CharacterFixture, difficulty: u8) -> Seat {
    let mut peer = connect(address, false);
    send_character_logon(&mut peer, character.name, character.class_id);
    assert_eq!(
        receive(&mut peer),
        ServerMessage::GameFlags(s2c::GameFlags {
            difficulty,
            arena_flags: 0x0010_0004 | (u32::from(difficulty) << 12),
            expansion: 1,
            ..Default::default()
        }),
    );
    assert!(matches!(receive(&mut peer), ServerMessage::GameLoading(_)));
    assert!(matches!(receive(&mut peer), ServerMessage::LoadSuccessful(_)));
    peer.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    Seat::new(character.name, peer)
}

/// One 0x6D/0x8F exchange of every seat, logging each frame it read.
fn logged(seats: &mut [(&mut Seat, &mut Vec<Vec<u8>>)]) {
    for (seat, _) in seats.iter_mut() {
        seat.ping_sent = Instant::now();
        seat.send(&ADMISSION_PING);
    }
    for (seat, log) in seats.iter_mut() {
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

/// JoinAct of `seat` while every seated seat keeps exchanging; returns once its 0x04 and first
/// position arrived.
fn join(seat: &mut Seat, log: &mut Vec<Vec<u8>>, seated: &mut [(&mut Seat, &mut Vec<Vec<u8>>)]) {
    send_join_act(&mut seat.wire);
    for _ in 0..LATE_BUDGET {
        if seat.ready && seat.position().is_some() {
            seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
            return;
        }
        let mut all: Vec<(&mut Seat, &mut Vec<Vec<u8>>)> = seated.iter_mut().map(|(s, l)| (&mut **s, &mut **l)).collect();
        all.push((&mut *seat, &mut *log));
        logged(&mut all);
    }
    panic!("{}: no 0x04 after JoinAct: {}", seat.name, seat.summary());
}

/// Check portal flags (0x5F), act and town (0x03), environment (0x53), spawn
/// room (0x07), room reveals including the spawn room again, then the owner's
/// 0x15, 0x7E and 0x04. Return the first reported position.
fn verify_join(log: &[Vec<u8>], seat: &Seat, act: u8, label: &str, fails: &mut Vec<String>) -> Option<[i32; 2]> {
    let town = TOWNS[usize::from(act)];
    let Some(ready) = log.iter().position(|f| f.as_slice() == [0x04]) else {
        fails.push(format!("{label}: no 0x04"));
        return None;
    };
    let ops: Vec<u8> = log[..ready].iter().map(|f| f[0]).collect();
    let loads: Vec<usize> = ops.iter().enumerate().filter(|&(_, &op)| op == 0x03).map(|(at, _)| at).collect();
    let [load] = loads.as_slice() else {
        fails.push(format!("{label}: {} 0x03 before the 0x04: {ops:02x?}", loads.len()));
        return None;
    };
    let load = *load;
    match ServerMessage::decode(&log[load]) {
        Ok(ServerMessage::LoadAct(load_act)) if load_act.act == act && load_act.town_area == u16::from(town) => {}
        other => fails.push(format!("{label}: the 0x03 {other:?}, expected act {act} town {town:#x}")),
    }
    if !ops[..load].contains(&0x5f) {
        fails.push(format!("{label}: the load's 0x5F does not precede the 0x03: {ops:02x?}"));
    }
    if ops.get(load + 1) != Some(&0x53) {
        fails.push(format!("{label}: the 0x53 does not follow the 0x03: {ops:02x?}"));
    }
    let spawn_room = match log.get(load + 2).map(|f| ServerMessage::decode(f)) {
        Some(Ok(ServerMessage::RoomAdd(room))) if room.area == town => Some(room),
        other => {
            fails.push(format!("{label}: the spawn room's 0x07 after the 0x53: {other:?}"));
            None
        }
    };
    // The live load sends the own unit unplaced (0x59 at (0, 0)); its first position report
    // (vitals or movement) must match the initial spawn.
    let (Some(first), Some(&(source, _))) = (seat.samples.first(), seat.sources.first()) else {
        fails.push(format!("{label}: no own position report in the join"));
        return None;
    };
    let placed = match *first {
        Sample::At(at) | Sample::Warp(at) => at,
    };
    eprintln!("{label}: first own position {placed:?} from {source:#04x}");
    let own_warps: Vec<usize> = (load..ready)
        .filter(|&at| log[at][0] == 0x15 && log[at].len() == 11 && log[at][1] == 0 && Some(u32::from_le_bytes(log[at][2..6].try_into().unwrap())) == seat.guid)
        .collect();
    let [warp] = own_warps.as_slice() else {
        fails.push(format!("{label}: {} own 0x15 between the 0x03 and the 0x04: {ops:02x?}", own_warps.len()));
        return Some(placed);
    };
    let warp = *warp;
    let [x, y] = placed.map(|v| v as u16);
    let mut expected = vec![0x15, 0];
    expected.extend(seat.guid.unwrap_or_default().to_le_bytes());
    expected.extend(x.to_le_bytes());
    expected.extend(y.to_le_bytes());
    expected.push(1);
    if log[warp] != expected {
        fails.push(format!("{label}: the own 0x15 {:02x?}, expected {expected:02x?} at the first position", log[warp]));
    }
    let cofs = [0x7e, (x >> 8) as u8, y as u8, (y >> 8) as u8, 1];
    if log.get(warp + 1).map(Vec::as_slice) != Some(&cofs[..]) {
        fails.push(format!("{label}: the frame after the own 0x15 is {:02x?}, expected {cofs:02x?}", log.get(warp + 1)));
    }
    if ops.iter().filter(|&&op| op == 0x7e).count() != 1 {
        fails.push(format!("{label}: not one 0x7E before the 0x04: {ops:02x?}"));
    }
    if let Some(spawn_room) = spawn_room {
        let again = log.get(load + 3..warp).unwrap_or(&[]).iter().filter(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room == spawn_room)).count();
        if again != 1 {
            fails.push(format!("{label}: the spawn room's 0x07 {spawn_room:?} repeats {again} times in ClientSetRoom's reveals"));
        }
        let [rx, ry] = [i32::from(spawn_room.x) * 5, i32::from(spawn_room.y) * 5];
        if placed[0] < rx || placed[1] < ry {
            fails.push(format!("{label}: the spawn room {spawn_room:?} does not hold {placed:?}"));
        }
    }
    if let Some(late) = (warp..ready).find(|&at| log[at][0] == 0x07) {
        fails.push(format!("{label}: a 0x07 at {late} after the own 0x15 at {warp}: {ops:02x?}"));
    }
    if !seat.areas.contains(&town) {
        fails.push(format!("{label}: areas {:?} without the town {town:#x}", seat.areas));
    }
    for (index, frame) in log[..ready].iter().enumerate().filter(|(_, f)| f[0] == 0x07) {
        if let Ok(ServerMessage::RoomAdd(room)) = ServerMessage::decode(frame)
            && index < load
        {
            fails.push(format!("{label}: a 0x07 of area {:#x} before the 0x03", room.area));
        }
    }
    Some(placed)
}

/// Only the joining player receives the placement pair 0x15 and 0x7E.
fn verify_observer(frames: &[Vec<u8>], joiner: &Seat, label: &str, fails: &mut Vec<String>) {
    let Some(guid) = joiner.guid else {
        fails.push(format!("{label}: the joiner has no GUID"));
        return;
    };
    if frames.iter().any(|f| f[0] == 0x7e) {
        fails.push(format!("{label}: the observer received a 0x7E"));
    }
    if frames.iter().any(|f| f[0] == 0x15 && f.len() == 11 && f[1] == 0 && f[2..6] == guid.to_le_bytes()) {
        fails.push(format!("{label}: the observer received the joiner's 0x15"));
    }
}

/// Walks the town's route, then opens the nearest waypoint (0x13) until its 0x63.
fn open_town_waypoint(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    other: (&mut Seat, &mut Vec<Vec<u8>>),
    act: u8,
    wp_classes: &BTreeSet<u16>,
) -> Vec<u8> {
    let (other, o_log) = other;
    for &leg in waypoint_route(act) {
        let mut spent = 0;
        while !seat.approach(leg, 2) {
            spent += 1;
            assert!(spent < LATE_BUDGET, "{}: route leg {leg:?} not reached: {}", seat.name, seat.summary());
            logged(&mut [(&mut *seat, &mut *log), (&mut *other, &mut *o_log)]);
        }
    }
    let from = log.len();
    for attempt in 0..LATE_BUDGET {
        if let Some(menu) = log[from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            return menu.clone();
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
        logged(&mut [(&mut *seat, &mut *log), (&mut *other, &mut *o_log)]);
    }
    panic!("{}: no 0x63 in act {act}: objects {:?}, {}", seat.name, seat.objects, seat.summary());
}

/// The server's standard error so far.
fn server_log(stderr: &Path) -> String {
    String::from_utf8_lossy(&fs::read(stderr).unwrap_or_default()).into_owned()
}

struct LateCase {
    label: &'static str,
    difficulty: u8,
    /// The two saves' acts in the game's difficulty.
    acts: [u8; 2],
    /// Walk to the town waypoint and open it in the first phase.
    waypoints: bool,
}

/// Case 1: both saves join their acts, open their town waypoints and leave; the restarted
/// process admits the rewritten saves into the same acts and starts.
fn late_round_trip(data: &OsStr, item_tables: &ItemSaveTables, tables: &LateTables, case: &LateCase, fails: &mut Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("LateAlpha.d2s"), dir.path().join("LateBeta.d2s")];
    let characters = [LATE_ALPHA, LATE_BETA];
    let difficulty = case.difficulty;
    let mut originals = Vec::new();
    for ((path, character), act) in paths.iter().zip(characters).zip(case.acts) {
        // Only the game difficulty's byte names the act; the other banks stay inactive.
        let mut acts = [0; 3];
        acts[usize::from(difficulty)] = 0x80 | act;
        let save = late_save(character, item_tables, acts, difficulty * 5);
        let wp = tables.town_wp[usize::from(act)];
        if waypoint_saved(&save, difficulty, wp) {
            fails.push(format!("{}: the fixture already holds waypoint {wp}", case.label));
        }
        fs::write(path, &save).unwrap();
        originals.push(save);
    }
    let mut starts: [Option<[i32; 2]>; 2] = [None, None];
    for phase in 0..2 {
        let stderr = dir.path().join(format!("server-{phase}.txt"));
        let (server, address) = spawn_late_host(data, &paths[0], &paths[1], difficulty, &stderr);
        let mut alpha = logon(address, LATE_ALPHA, difficulty);
        let mut alpha_log = Vec::new();
        join(&mut alpha, &mut alpha_log, &mut []);
        let mut beta = logon(address, LATE_BETA, difficulty);
        let mut beta_log = Vec::new();
        let observed = alpha_log.len();
        join(&mut beta, &mut beta_log, &mut [(&mut alpha, &mut alpha_log)]);
        verify_observer(&alpha_log[observed..], &beta, &format!("{} phase {phase} observer", case.label), fails);
        for (index, (seat, log)) in [(&alpha, &alpha_log), (&beta, &beta_log)].into_iter().enumerate() {
            let act = case.acts[index];
            let label = format!("{} phase {phase} {}", case.label, seat.name);
            let placed = verify_join(log, seat, act, &label, fails);
            if placed.is_some() && seat.position() != placed {
                fails.push(format!("{label}: position {:?} after the join, placed at {placed:?}", seat.position()));
            }
            match phase {
                // `known_start` is the act's first spawn draw: the first join into it.
                0 => {
                    if let (Some(expected), Some(at)) = (known_start(act), placed)
                        && (index == 0 || case.acts[0] != act)
                        && expected != at
                    {
                        fails.push(format!("{label}: town start {at:?}, the act travel start {expected:?}"));
                    }
                    starts[index] = placed;
                }
                _ => {
                    if placed != starts[index] {
                        fails.push(format!("{label}: rejoined at {placed:?}, first joined at {:?}", starts[index]));
                    }
                }
            }
        }
        eprintln!(
            "latejoin {} phase {phase}: alpha {:?} in {:02x?}, beta {:?} in {:02x?}",
            case.label,
            alpha.position(),
            alpha.areas,
            beta.position(),
            beta.areas
        );
        if phase == 0 && case.waypoints {
            for index in 0..2 {
                let act = case.acts[index];
                let wp = tables.town_wp[usize::from(act)];
                let menu = if index == 0 {
                    open_town_waypoint(&mut alpha, &mut alpha_log, (&mut beta, &mut beta_log), act, &tables.wp_classes)
                } else {
                    open_town_waypoint(&mut beta, &mut beta_log, (&mut alpha, &mut alpha_log), act, &tables.wp_classes)
                };
                if !menu_has_waypoint(&menu, wp) {
                    fails.push(format!("{} {}: the 0x63 lacks the town waypoint {wp}: {menu:02x?}", case.label, characters[index].name));
                }
            }
        }
        leave(&mut beta);
        leave(&mut alpha);
        stop(server, case.label);
        let log = server_log(&stderr);
        if log.contains("frame loop waits") {
            fails.push(format!("{} phase {phase}: the frame loop waited for an act build", case.label));
        }
        for (index, path) in paths.iter().enumerate() {
            let act = case.acts[index];
            let saved = fs::read(path).unwrap();
            if saved[ACT_BYTE_BASE + usize::from(difficulty)] != 0x80 | act {
                fails.push(format!(
                    "{} phase {phase} {}: saved act bytes {:02x?}",
                    case.label,
                    characters[index].name,
                    &saved[ACT_BYTE_BASE..ACT_BYTE_BASE + 3]
                ));
            }
            let wp = tables.town_wp[usize::from(act)];
            if !case.waypoints {
                continue;
            }
            if !waypoint_saved(&saved, difficulty, wp) {
                fails.push(format!("{} phase {phase} {}: waypoint {wp} not saved", case.label, characters[index].name));
            }
            if phase == 0 && saved == originals[index] {
                fails.push(format!("{} {}: the departure did not rewrite the save", case.label, characters[index].name));
            }
        }
    }
}

/// Case 2: an out-of-range Normal act byte joins Act I while the other player sits in Act V,
/// and the Nightmare byte of the same save is not read in a Normal game.
fn late_fallback(data: &OsStr, item_tables: &ItemSaveTables, fails: &mut Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let seated = dir.path().join("LateAlpha.d2s");
    let fallback = dir.path().join("LateBeta.d2s");
    fs::write(&seated, late_save(LATE_ALPHA, item_tables, [0x84, 0, 0], 0)).unwrap();
    fs::write(&fallback, late_save(LATE_BETA, item_tables, [0x85, 0x83, 0], 5)).unwrap();
    let stderr = dir.path().join("server.txt");
    let (server, address) = spawn_late_host(data, &seated, &fallback, 0, &stderr);
    let mut alpha = logon(address, LATE_ALPHA, 0);
    let mut alpha_log = Vec::new();
    join(&mut alpha, &mut alpha_log, &mut []);
    verify_join(&alpha_log, &alpha, 4, "fallback seated Act V", fails);
    let mut beta = logon(address, LATE_BETA, 0);
    let mut beta_log = Vec::new();
    let observed = alpha_log.len();
    join(&mut beta, &mut beta_log, &mut [(&mut alpha, &mut alpha_log)]);
    verify_join(&beta_log, &beta, 0, "fallback act byte 0x85", fails);
    verify_observer(&alpha_log[observed..], &beta, "fallback Act V observer", fails);
    for _ in 0..4 {
        logged(&mut [(&mut alpha, &mut alpha_log), (&mut beta, &mut beta_log)]);
    }
    if let Some(guid) = beta.guid
        && alpha.others_created.contains(&guid)
    {
        fails.push("fallback: the Act V player received the Act I joiner's unit".into());
    }
    leave(&mut beta);
    leave(&mut alpha);
    stop(server, "latejoin fallback");
    let saved = fs::read(&fallback).unwrap();
    if saved[ACT_BYTE_BASE] != 0x80 {
        fails.push(format!("fallback: saved act bytes {:02x?}", &saved[ACT_BYTE_BASE..ACT_BYTE_BASE + 3]));
    }
    let log = server_log(&stderr);
    if log.contains("act 3 built") {
        fails.push("fallback: the Nightmare byte's Act IV was built in a Normal game".into());
    }
}

/// Insufficient Nightmare progression fails JoinAct with 0x11 before act creation.
fn late_refusal(data: &OsStr, item_tables: &ItemSaveTables, fails: &mut Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let seated = dir.path().join("LateAlpha.d2s");
    let refused = dir.path().join("LateBeta.d2s");
    fs::write(&seated, late_save(LATE_ALPHA, item_tables, [0, 0x81, 0], 5)).unwrap();
    let refused_save = late_save(LATE_BETA, item_tables, [0, 0x83, 0], 0);
    fs::write(&refused, &refused_save).unwrap();
    let stderr = dir.path().join("server.txt");
    let (server, address) = spawn_late_host(data, &seated, &refused, 1, &stderr);
    let mut alpha = logon(address, LATE_ALPHA, 1);
    let mut alpha_log = Vec::new();
    join(&mut alpha, &mut alpha_log, &mut []);
    verify_join(&alpha_log, &alpha, 1, "refusal seated Nightmare Act II", fails);
    let mut beta = logon(address, LATE_BETA, 1);
    send_join_act(&mut beta.wire);
    let sent = Instant::now();
    let mut packet = [0; 5];
    beta.wire.read_exact(&mut packet).unwrap();
    let waited = sent.elapsed();
    if packet != [0xb4, 0x11, 0, 0, 0] {
        fails.push(format!("refusal: JoinAct answered {packet:02x?}"));
    }
    if beta.wire.read(&mut [0]).unwrap() != 0 {
        fails.push("refusal: the refused stream stayed open".into());
    }
    for _ in 0..4 {
        logged(&mut [(&mut alpha, &mut alpha_log)]);
    }
    leave(&mut alpha);
    stop(server, "latejoin refusal");
    let log = server_log(&stderr);
    if log.contains("act 3 built") {
        fails.push("refusal: the refused save's Act IV was built".into());
    }
    if fs::read(&refused).unwrap() != refused_save {
        fails.push("refusal: the refused save was rewritten".into());
    }
    eprintln!("latejoin refusal: 0xB4 after {waited:?}");
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_admits_saves_past_act_one_across_a_restart() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let item_tables = item_tables(data_path);
    let tables = late_tables(data_path);
    let mut fails = Vec::new();
    for case in [
        LateCase { label: "normal act2+act3", difficulty: 0, acts: [1, 2], waypoints: true },
        LateCase { label: "normal act4+act5", difficulty: 0, acts: [3, 4], waypoints: true },
        LateCase { label: "nightmare act2+act4", difficulty: 1, acts: [1, 3], waypoints: true },
        LateCase { label: "hell act3+act5", difficulty: 2, acts: [2, 4], waypoints: true },
        LateCase { label: "normal act1+act1", difficulty: 0, acts: [0, 0], waypoints: false },
        LateCase { label: "nightmare act3+act3", difficulty: 1, acts: [2, 2], waypoints: false },
    ] {
        late_round_trip(&data, &item_tables, &tables, &case, &mut fails);
    }
    late_fallback(&data, &item_tables, &mut fails);
    late_refusal(&data, &item_tables, &mut fails);
    assert!(fails.is_empty(), "{fails:#?}");
}
