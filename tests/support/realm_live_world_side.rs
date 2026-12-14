//! Take the waypoint to Dry Hills, enter Halls of the Dead Level 1 and use
//! the return stairs beside the landing. Retrace the route to the waypoint,
//! travel to Spider Forest and repeat the round trip in Spider Cave. The
//! routes and paired warps use the fixed seed in `live_world_side_route.rs`.

use super::act5_maze::{active_warps, interact_warp, logged_exchange, open_waypoint_solo, wait_for_act_warp};
use super::*;

include!("live_world_side_route.rs");

const SIDE_TRAVELLER: CharacterFixture = CharacterFixture {
    name: "SideDungeonWalk",
    ..PRIMARY_CHARACTER
};
/// Admitted beside the traveller (`--live-world` takes two saves); it never joins.
const SIDE_PEER: CharacterFixture = CharacterFixture {
    name: "SideDungeonPeer",
    ..SECONDARY_CHARACTER
};

const SIDE_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 8000 << 8),
    (7, 8000 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 2000 << 8),
    (11, 2000 << 8),
    (12, 99),
];

const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

const ROGUE_ENCAMPMENT: u8 = 0x01;
const LUT_GHOLEIN: u8 = 0x28;
const KURAST_DOCKTOWN: u8 = 0x4b;
const SIDE_BUDGET: u32 = 400;
/// Limit CPU time per host pass after joining. Wall time also includes waits
/// for scheduling on a busy machine.
const PASS_CPU_BOUND_MILLIS: u64 = 250;

/// The CPU milliseconds of each host-pass diagnostic line (`slow host pass` from
/// `stall_profile`, `host loop stalled` from the frame pacing) in the server's standard error.
fn host_pass_cpu(stderr: &Path) -> Vec<(u64, String)> {
    let text = fs::read(stderr).unwrap_or_default();
    String::from_utf8_lossy(&text)
        .lines()
        .filter(|line| line.contains("slow host pass") || line.contains("host loop stalled"))
        .filter_map(|line| {
            let at = line.find("cpu ")? + 4;
            let digits: String = line[at..].chars().take_while(char::is_ascii_digit).collect();
            Some((digits.parse().ok()?, line.to_owned()))
        })
        .collect()
}

/// `levels.bin` waypoint ids of `levels` and the `objects.bin` waypoint classes (operate fn 23).
fn side_tables(data: &Path, levels: &[u8]) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels_bytes = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let mut wp_ids = BTreeMap::new();
    for &level in levels {
        let id = levels_bytes[4 + usize::from(level) * 0x220 + 0xe4];
        assert_ne!(id, 0xff, "level {level:#x} has no waypoint in levels.bin");
        wp_ids.insert(level, id);
    }
    let objects_bytes = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let obj_count = u32::from_le_bytes(objects_bytes[..4].try_into().unwrap()) as usize;
    let wp_classes = (0..obj_count)
        .filter(|class| objects_bytes[4 + class * 0x1c0 + 0x1b3] == 23)
        .map(|class| class as u16)
        .collect();
    (wp_ids, wp_classes)
}

/// The traveller's own 0x15 reassign (teleport flag) and a 0x07 of `area` in `log[from..]`.
fn arrived(log: &[Vec<u8>], from: usize, area: u8, guid: u32) -> bool {
    let has_area = log[from..]
        .iter()
        .any(|f| matches!(ServerMessage::decode(f), Ok(ServerMessage::RoomAdd(room)) if room.area == area));
    let has_reassign = log[from..].iter().any(|f| {
        matches!(
            ServerMessage::decode(f),
            Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && r.unit_id == guid && r.reassign == 1
        )
    });
    has_area && has_reassign
}

/// Follows `route` leg by leg (2 subtiles of slack, 3 on the last leg); false on a stuck leg. The
/// route points are cells of an open 4-connected walk, so a run from a cell well beside one can
/// cross a blocked cell the walk goes around.
fn walk_route(seat: &mut Seat, log: &mut Vec<Vec<u8>>, route: &[[i32; 2]], label: &str, fails: &mut Vec<String>) -> bool {
    for (idx, &target) in route.iter().enumerate() {
        let tol = if idx + 1 == route.len() { 3 } else { 2 };
        seat.order = None;
        let mut reached = false;
        for _ in 0..SIDE_BUDGET {
            if seat.approach(target, tol) {
                reached = true;
                break;
            }
            logged_exchange(seat, log);
        }
        if !reached {
            let here = seat.position().unwrap_or(target);
            let near: Vec<_> = seat.objects.values().filter(|(_, at)| distance(*at, here) <= 16 || distance(*at, target) <= 16).collect();
            fails.push(format!("{label}: leg {idx} {target:?} not reached (objects near: {near:?}): {}", seat.summary()));
            return false;
        }
    }
    true
}

/// Interact with the warp of `class` at `at` until arrival in `dest_area`.
/// Return the log index of the first 0x13 request.
fn take_warp(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    class: u8,
    at: [i32; 2],
    dest_area: u8,
    label: &str,
    fails: &mut Vec<String>,
) -> Option<usize> {
    let guid_self = seat.guid.expect("traveller guid");
    let mut sent_from = None;
    for attempt in 0..SIDE_BUDGET {
        let warp = active_warps(log).into_iter().find(|&(_, (c, p))| c == class && p == at).map(|(guid, _)| guid);
        if let Some(guid) = warp
            && seat.approach(at, 4)
            && attempt % 12 == 0
        {
            sent_from.get_or_insert(log.len());
            seat.send(&interact_warp(guid));
        }
        logged_exchange(seat, log);
        if let Some(from) = sent_from
            && arrived(log, from, dest_area, guid_self)
        {
            return Some(from);
        }
    }
    fails.push(format!(
        "{label}: UNIT_WARP class {class} at {at:?} to area {dest_area:#x} did not complete: warps {:?}, {}",
        active_warps(log),
        seat.summary()
    ));
    None
}

/// Opens the nearest waypoint and takes it to `dest` in another act; checks the 0x03 act/town and
/// the arrival in `dest`. Returns the log index of the 0x49.
fn waypoint_to_act(
    seat: &mut Seat,
    log: &mut Vec<Vec<u8>>,
    wp_classes: &BTreeSet<u16>,
    dest: u8,
    act: u8,
    town: u8,
    fails: &mut Vec<String>,
) -> usize {
    let (wp_guid, _) = open_waypoint_solo(seat, log, wp_classes);
    let from = log.len();
    let mut cmd = vec![0x49];
    cmd.extend_from_slice(&wp_guid.to_le_bytes());
    cmd.extend_from_slice(&u32::from(dest).to_le_bytes());
    seat.send(&cmd);
    let (load, _ready) = wait_for_act_warp(seat, log, from);
    match ServerMessage::decode(&log[load]) {
        Ok(ServerMessage::LoadAct(a)) if a.act == act && a.town_area == u16::from(town) => {}
        other => fails.push(format!("0x49 to {dest:#x}: unexpected 0x03 {other:?}")),
    }
    for _ in 0..8 {
        logged_exchange(seat, log);
    }
    if !arrived(log, from, dest, seat.guid.expect("traveller guid")) {
        fails.push(format!("0x49 to {dest:#x}: no 0x07 of the level or own 0x15: {}", seat.summary()));
    }
    from
}

/// The waypoint route to the entrance, the stair in, the return warp beside the landing and the
/// stair back out.
fn side_round_trip(seat: &mut Seat, log: &mut Vec<Vec<u8>>, side: &SideDungeonWalk, fails: &mut Vec<String>) -> bool {
    let (wp, dungeon) = (side.waypoint_level as u8, side.side_level as u8);
    let label = format!("{wp:#x} -> {dungeon:#x}");
    if !walk_route(seat, log, side.route, &label, fails) {
        return false;
    }
    let Some(entered) = take_warp(seat, log, side.entrance_class as u8, side.entrance, dungeon, &format!("{label} entrance"), fails) else {
        return false;
    };
    for _ in 0..8 {
        logged_exchange(seat, log);
    }
    // Paired warp rooms count as neighbors. The client can receive the return
    // warp while still at the entrance, so search the entire log.
    let exit = active_warps(log).into_iter().find(|&(_, (c, p))| i32::from(c) == side.exit_class && p == side.exit);
    if exit.is_none() {
        fails.push(format!(
            "{dungeon:#x}: return warp class {} at {:?} not assigned: warps {:?}",
            side.exit_class,
            side.exit,
            active_warps(&log[entered..])
        ));
        return false;
    }
    let assigned = log.iter().rposition(|f| {
        matches!(ServerMessage::decode(f), Ok(ServerMessage::AssignWarp(w))
            if u32::from(w.unit_type) == 5 && i32::from(w.class_id) == side.exit_class && cell([w.x, w.y]) == side.exit)
    });
    eprintln!("side: {dungeon:#x} return warp assigned at frame {assigned:?}, the stairs taken at frame {entered}");
    eprintln!("side: entered {dungeon:#x} at {:?}", seat.position());
    if take_warp(seat, log, side.exit_class as u8, side.exit, wp, &format!("{dungeon:#x} return"), fails).is_none() {
        return false;
    }
    for _ in 0..8 {
        logged_exchange(seat, log);
    }
    eprintln!("side: back in {wp:#x} at {:?}", seat.position());
    true
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_act2_and_act3_side_dungeon_round_trips() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (act2_wp, act3_wp) = (ACT2_SIDE.waypoint_level as u8, ACT3_SIDE.waypoint_level as u8);
    let (wp_ids, wp_classes) = side_tables(data_path, &[ROGUE_ENCAMPMENT, act2_wp, act3_wp]);
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("SideDungeonWalk.d2s");

    let mut save = live_save(SIDE_TRAVELLER, SIDE_STATS, &[], &tables);
    assert_eq!(&save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    for id in wp_ids.values() {
        save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut save);
    fs::write(&save_path, save).unwrap();
    let peer_path = dir.path().join("SideDungeonPeer.d2s");
    fs::write(&peer_path, live_save(SIDE_PEER, ALPHA_STATS, &[], &tables)).unwrap();

    let stderr_path = dir.path().join("server-stderr.txt");
    let stderr = fs::File::create(&stderr_path).unwrap();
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
        .stdin(Stdio::piped())
        .stderr(Stdio::from(stderr));
    let (server, address) = Host::spawn(command);

    let mut seat = Seat::new(SIDE_TRAVELLER.name, ready_saved_character(address, false, false, SIDE_TRAVELLER));
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut seat.wire);
    until_ready(&mut [&mut seat]);
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let mut log = Vec::new();
    let mut fails = Vec::new();
    // `serve-character` creates its world at the first JoinAct; the walk after it is bounded.
    for _ in 0..8 {
        logged_exchange(&mut seat, &mut log);
    }
    let passes_at_join = host_pass_cpu(&stderr_path).len();

    // 1. Take the waypoint from the Rogue Encampment to Dry Hills in Act II.
    for step in [[4494, 4628], [4499, 4618]] {
        seat.order = None;
        for _ in 0..SIDE_BUDGET {
            if seat.approach(step, 3) {
                break;
            }
            logged_exchange(&mut seat, &mut log);
        }
    }
    waypoint_to_act(&mut seat, &mut log, &wp_classes, act2_wp, 1, LUT_GHOLEIN, &mut fails);
    eprintln!("side: arrived in {act2_wp:#x} at {:?}", seat.position());

    // 2. Act II round trip, then back to the Dry Hills waypoint along the reversed route.
    let act2_done = side_round_trip(&mut seat, &mut log, &ACT2_SIDE, &mut fails);
    if act2_done {
        let back: Vec<[i32; 2]> = ACT2_SIDE.route.iter().rev().copied().chain([ACT2_SIDE.spawn]).collect();
        walk_route(&mut seat, &mut log, &back, "Dry Hills return to the waypoint", &mut fails);

        // 3. Travel from Dry Hills to Spider Forest in Act III and back through the cave.
        waypoint_to_act(&mut seat, &mut log, &wp_classes, act3_wp, 2, KURAST_DOCKTOWN, &mut fails);
        eprintln!("side: arrived in {act3_wp:#x} at {:?}", seat.position());
        side_round_trip(&mut seat, &mut log, &ACT3_SIDE, &mut fails);
    }

    seat.assert_no_jumps("side_dungeon_traveller");
    leave(&mut seat);
    stop(server, "side-dungeon live world");
    let passes = host_pass_cpu(&stderr_path);
    let walk = &passes[passes_at_join.min(passes.len())..];
    for (_, line) in walk {
        eprintln!("side: {line}");
    }
    let longest = walk.iter().map(|&(cpu, _)| cpu).max().unwrap_or(0);
    eprintln!("side: {} slow host passes after the join, longest {longest} ms cpu", walk.len());
    for (cpu, line) in walk {
        if *cpu >= PASS_CPU_BOUND_MILLIS {
            fails.push(format!("host pass over {PASS_CPU_BOUND_MILLIS} ms cpu after the join: {line}"));
        }
    }
    assert!(fails.is_empty(), "{fails:#?}");
}
