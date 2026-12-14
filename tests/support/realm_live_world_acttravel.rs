//! First visits to Acts V and II must keep the frame loop responsive. Act
//! generation can take seconds, so the traveller waits for an off-loop build
//! while the other player keeps exchanging Pings. Beta takes the Harrogath
//! waypoint first, then Alpha travels with Warriv to Lut Gholein.
//!
//! Each warp hides the old rooms and sends state 5, act load, environment, new
//! rooms and position in order. The other player gets a removal. A slow Pong
//! is acceptable only when a reported scheduling gap explains the delay and
//! the loop pass itself stayed below the stall threshold.

use super::*;

const TRAVEL_ALPHA: CharacterFixture = CharacterFixture {
    name: "TravelAlpha",
    ..PRIMARY_CHARACTER
};
const TRAVEL_BETA: CharacterFixture = CharacterFixture {
    name: "TravelBeta",
    ..SECONDARY_CHARACTER
};

const QUEST_RECORD: usize = 345;
const QUEST_ANDARIEL: usize = 6;
const WAYPOINT_MAGIC_OFFSET: usize = 633;
const WAYPOINT_NORMAL_SIG: usize = 641;
const WAYPOINT_NORMAL_BITS: usize = 643;

const ROGUE_ENCAMPMENT: u8 = 0x01;
const LUT_GHOLEIN: u8 = 0x28;
const HARROGATH: u8 = 0x6d;
const WARRIV_ACT1: u16 = 0x9b;

const TRAVEL_BUDGET: u32 = 350;
/// The server's `STALL_REPORT_MILLIS`: a longer wait for the other client's Pong is a stall.
const STALL_MILLIS: u128 = 1_000;

fn travel_tables(data: &Path) -> (BTreeMap<u8, u8>, BTreeSet<u16>) {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    let mut wp_ids = BTreeMap::new();
    for level in [ROGUE_ENCAMPMENT, HARROGATH] {
        let id = levels[4 + usize::from(level) * 0x220 + 0xe4];
        assert_ne!(id, 0xff, "level {level:#x} has no waypoint in levels.bin");
        wp_ids.insert(level, id);
    }
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    let wp_classes: BTreeSet<u16> = (0..count)
        .filter(|class| objects[4 + class * 0x1c0 + 0x1b3] == 23)
        .map(|class| class as u16)
        .collect();
    assert!(!wp_classes.is_empty(), "objects.bin has no waypoint classes");
    (wp_ids, wp_classes)
}

/// One Ping exchange of both seats; returns how long the `watched` seat waited for its Pong.
fn timed_pair_exchange(
    a: &mut Seat,
    a_log: &mut Vec<Vec<u8>>,
    b: &mut Seat,
    b_log: &mut Vec<Vec<u8>>,
    watched_is_b: bool,
) -> Duration {
    let sent = Instant::now();
    a.ping_sent = sent;
    b.ping_sent = sent;
    a.send(&ADMISSION_PING);
    b.send(&ADMISSION_PING);
    let mut watched = Duration::ZERO;
    for (index, (seat, log)) in [(a, a_log), (b, b_log)].into_iter().enumerate() {
        let before = seat.position();
        loop {
            let frame = next_frame(&mut seat.wire)
                .unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
            log.push(frame.clone());
            if seat.handle(&frame) {
                break;
            }
        }
        if (index == 1) == watched_is_b {
            watched = sent.elapsed();
        }
        seat.exchanges += 1;
        if seat.position() == before {
            seat.idle += 1;
        }
    }
    watched
}

fn npc_command(opcode: u8, guid: u32) -> Vec<u8> {
    let mut packet = vec![opcode];
    packet.extend_from_slice(&UNIT_MONSTER.to_le_bytes());
    packet.extend_from_slice(&guid.to_le_bytes());
    packet
}

/// The traveller's act load: exchanges until its 0x03 and the 0x04 after it. Returns the
/// load and ready indices, the other seat's longest Pong wait meanwhile, and the waits of
/// `STALL_MILLIS` or more that a server scheduling gap explains.
///
/// A wait that long counts against the server unless the server reported, during that
/// exchange, a `host loop stalled` gap and every gap it reported then was spent outside its
/// pass (`pass` under `STALL_MILLIS` of wall time: the poll sleep and the wait to be scheduled
/// again on a loaded host). A wait with no such report, or with a pass that itself ran that
/// long (frame work, a blocking call or a wait for an act build), is returned as the longest.
fn travel_and_watch(
    traveller: &mut Seat,
    t_log: &mut Vec<Vec<u8>>,
    other: &mut Seat,
    o_log: &mut Vec<Vec<u8>>,
    from: usize,
    stderr: &Path,
) -> (usize, usize, Duration, u32, Vec<(Duration, Vec<String>)>) {
    // A stalled host would otherwise fail the read before the measurement.
    traveller.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    other.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    let mut longest = Duration::ZERO;
    let mut excused = Vec::new();
    let mut before_load = 0;
    let mut loaded = None;
    for _ in 0..TRAVEL_BUDGET {
        let stalls_before = stall_lines(stderr).len();
        let waited = timed_pair_exchange(traveller, t_log, other, o_log, true);
        if waited.as_millis() >= STALL_MILLIS {
            let gaps = stall_lines(stderr).split_off(stalls_before);
            if !gaps.is_empty() && gaps.iter().all(|line| !pass_wall_stalled(line)) {
                excused.push((waited, gaps));
            } else {
                longest = longest.max(waited);
            }
        } else {
            longest = longest.max(waited);
        }
        let load = t_log[from..].iter().position(|f| f[0] == 0x03).map(|at| from + at);
        if load.is_none() {
            before_load += 1;
        }
        if let Some(load) = load
            && let Some(ready) = t_log[load..].iter().position(|f| f.as_slice() == [0x04])
        {
            loaded = Some((load, load + ready));
            break;
        }
    }
    traveller.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    other.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let (load, ready) = loaded.unwrap_or_else(|| {
        let ops: Vec<u8> = t_log[from..].iter().map(|f| f[0]).collect();
        panic!("{}: no 0x03 and 0x04 after the travel: {ops:02x?}: {}", traveller.name, traveller.summary())
    });
    (load, ready, longest, before_load, excused)
}

/// Whether a `host loop stalled ... (pass N ms, ...)` line's previous pass ran `STALL_MILLIS`
/// or more of wall time (CPU or blocked); a line without the split counts as such a pass.
fn pass_wall_stalled(line: &str) -> bool {
    line.split_once("(pass ")
        .and_then(|(_, rest)| rest.split_once(" ms"))
        .and_then(|(millis, _)| millis.parse::<u128>().ok())
        .is_none_or(|millis| millis >= STALL_MILLIS)
}

#[allow(clippy::too_many_arguments)]
fn verify_travel(
    log: &[Vec<u8>],
    seat: &Seat,
    from: usize,
    load: usize,
    ready: usize,
    act: u8,
    town: u8,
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
        Ok(ServerMessage::LoadAct(load_act)) if load_act.act == act && load_act.town_area == u16::from(town) => {}
        other => fails.push(format!("{label}: unexpected 0x03 {other:?}")),
    }
    if log[load + 1][0] != 0x53 {
        fails.push(format!("{label}: 0x53 does not follow 0x03: {ops:02x?}"));
    }
    let first_reveal = log[load..ready].iter().find_map(|f| match ServerMessage::decode(f) {
        Ok(ServerMessage::RoomAdd(room)) => Some(room.area),
        _ => None,
    });
    if first_reveal != Some(town) || log[load + 2][0] != 0x07 {
        fails.push(format!("{label}: first reveal after 0x53: {first_reveal:02x?}: {ops:02x?}"));
    }
    let reassigned = log[load..].iter().any(|f| {
        matches!(
            ServerMessage::decode(f),
            Ok(ServerMessage::Reassign(r)) if r.unit_type == 0 && Some(r.unit_id) == seat.guid && r.reassign == 1
        )
    });
    if !reassigned {
        fails.push(format!("{label}: no own 0x15 reassign=1 after 0x03"));
    }
}

/// The `host loop stalled` lines of the server's standard error so far.
fn stall_lines(stderr: &Path) -> Vec<String> {
    stderr_lines(stderr, &["host loop stalled"])
}

/// The server's standard error lines so far that contain one of `needles`.
fn stderr_lines(stderr: &Path, needles: &[&str]) -> Vec<String> {
    let text = fs::read(stderr).unwrap_or_default();
    String::from_utf8_lossy(&text)
        .lines()
        .filter(|line| needles.iter().any(|needle| line.contains(needle)))
        .map(str::to_owned)
        .collect()
}

/// The live world's reports of an act built in the frame loop or a frame loop that waits for an
/// act's off-loop build (`LiveWorld::ensure_act`): the in-loop builds this case rules out.
fn in_loop_build_lines(stderr: &Path) -> Vec<String> {
    stderr_lines(stderr, &["is built in the frame loop", "the frame loop waits for act"])
}

/// Whether a `host loop stalled ... (pass N ms, cpu C ms, idle M ms)` line's gap was the loop's
/// own work: the previous pass used `STALL_MILLIS` or more of the loop thread's CPU time. A
/// wall-clock pass that long with less CPU time waited to run (preempted or paging). Without
/// the CPU time the pass's wall time decides; a line without the split counts as work.
fn stall_in_pass(line: &str) -> bool {
    let millis = |key: &str| {
        line.split_once(key)
            .and_then(|(_, rest)| rest.split_once(" ms"))
            .and_then(|(millis, _)| millis.parse::<u128>().ok())
    };
    millis(", cpu ").or_else(|| millis("(pass ")).is_none_or(|millis| millis >= STALL_MILLIS)
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_first_act_builds_keep_serving_the_other_client() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let data_path = Path::new(&data);
    let tables = item_tables(data_path);
    let (wp_ids, wp_classes) = travel_tables(data_path);
    let dir = tempfile::tempdir().unwrap();
    let alpha_path = dir.path().join("TravelAlpha.d2s");
    let beta_path = dir.path().join("TravelBeta.d2s");
    let stderr_path = dir.path().join("server-stderr.txt");

    let mut alpha_save = live_save(TRAVEL_ALPHA, ALPHA_STATS, &[], &tables);
    alpha_save[QUEST_RECORD + 2 * QUEST_ANDARIEL] |= 1;
    finalize_character_save(&mut alpha_save);
    fs::write(&alpha_path, alpha_save).unwrap();
    let mut beta_save = live_save(TRAVEL_BETA, ALPHA_STATS, &[], &tables);
    assert_eq!(&beta_save[WAYPOINT_MAGIC_OFFSET..WAYPOINT_MAGIC_OFFSET + 2], b"WS");
    assert_eq!(&beta_save[WAYPOINT_NORMAL_SIG..WAYPOINT_NORMAL_SIG + 2], &[0x02, 0x01]);
    for level in [ROGUE_ENCAMPMENT, HARROGATH] {
        let id = wp_ids[&level];
        beta_save[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut beta_save);
    fs::write(&beta_path, beta_save).unwrap();

    let stderr = fs::File::create(&stderr_path).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--data-dir"])
        .arg(&data)
        .arg("--save")
        .arg(&alpha_path)
        .arg("--peer-save")
        .arg(&beta_path)
        .arg("--game-hash")
        .arg(GAME_HASH.to_string())
        .arg("--game-token")
        .arg(GAME_TOKEN.to_string())
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed"])
        .arg(live_game_seed().to_string())
        .stdin(Stdio::piped())
        .stderr(Stdio::from(stderr));
    let (server, address) = Host::spawn(command);

    let mut alpha = Seat::new(TRAVEL_ALPHA.name, ready_saved_character(address, false, false, TRAVEL_ALPHA));
    let mut beta = Seat::new(TRAVEL_BETA.name, ready_saved_character(address, false, false, TRAVEL_BETA));
    alpha.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    beta.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut alpha.wire);
    send_join_act(&mut beta.wire);
    until_ready(&mut [&mut alpha, &mut beta]);
    alpha.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    beta.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    let alpha_guid = alpha.guid.expect("alpha guid");
    let beta_guid = beta.guid.expect("beta guid");
    let mut alpha_log = Vec::new();
    let mut beta_log = Vec::new();
    let mut fails = Vec::new();
    // The joins themselves may stall (`serve-character` creates its world at the first
    // JoinAct); the travels must not.
    for _ in 0..8 {
        timed_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, false);
    }
    let stalls_at_join = stall_lines(&stderr_path);
    let in_loop_at_join = in_loop_build_lines(&stderr_path);

    // 1. Beta: Rogue Encampment waypoint -> Harrogath (Act V's first build), Alpha pinging.
    for step in [[4494, 4628], [4499, 4618]] {
        beta.order = None;
        for _ in 0..TRAVEL_BUDGET {
            if beta.approach(step, 3) {
                break;
            }
            timed_pair_exchange(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, true);
        }
    }
    let menu_from = beta_log.len();
    let mut wp_guid = None;
    for attempt in 0..TRAVEL_BUDGET {
        if let Some(menu) = beta_log[menu_from..].iter().find(|f| f.len() == 21 && f[0] == 0x63) {
            wp_guid = Some(u32::from_le_bytes(menu[1..5].try_into().unwrap()));
            break;
        }
        let pos = beta.position().expect("placed");
        let wp = beta
            .objects
            .iter()
            .filter(|(_, (class, _))| wp_classes.contains(class))
            .min_by_key(|(_, (_, at))| distance(pos, *at))
            .map(|(&guid, &(_, at))| (guid, at));
        if let Some((guid, at)) = wp
            && beta.approach(at, 4)
            && attempt % 10 == 0
        {
            beta.send(&interact_object(guid));
        }
        timed_pair_exchange(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, true);
    }
    let wp_guid = wp_guid.unwrap_or_else(|| panic!("no Rogue Encampment waypoint menu: {}", beta.summary()));
    let removed_before = alpha.players_removed.len();
    let beta_from = beta_log.len();
    let mut take = vec![0x49];
    take.extend_from_slice(&wp_guid.to_le_bytes());
    take.extend_from_slice(&u32::from(HARROGATH).to_le_bytes());
    beta.send(&take);
    beta.objects.clear();
    beta.monsters.clear();
    let (load, ready, alpha_longest, alpha_parked, alpha_excused) =
        travel_and_watch(&mut beta, &mut beta_log, &mut alpha, &mut alpha_log, beta_from, &stderr_path);
    verify_travel(&beta_log, &beta, beta_from, load, ready, 4, HARROGATH, "Beta's Act V travel", &mut fails);
    if !alpha.players_removed[removed_before..].contains(&beta_guid) {
        fails.push("Alpha did not receive 0x0A for Beta leaving Act I".into());
    }
    if alpha_longest.as_millis() >= STALL_MILLIS {
        fails.push(format!("Alpha's Pong waited {alpha_longest:?} during Act V's first build"));
    }

    // 2. Alpha: Warriv -> Lut Gholein (Act II's first build), Beta pinging in Harrogath.
    let mut warriv = None;
    for _ in 0..TRAVEL_BUDGET {
        let npc = alpha
            .monsters
            .iter()
            .find(|(_, m)| m.class == WARRIV_ACT1 && m.alive)
            .map(|(&guid, m)| (guid, m.at));
        if let Some((guid, at)) = npc
            && alpha.approach(at, 3)
        {
            warriv = Some(guid);
            break;
        }
        timed_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, true);
    }
    let warriv = warriv.unwrap_or_else(|| panic!("Warriv not reached: {}", alpha.summary()));
    let infos = alpha.npc_infos.len();
    let mut talked = false;
    for attempt in 0..TRAVEL_BUDGET {
        if alpha.npc_infos[infos..].iter().any(|&(_, guid, _)| guid == warriv) {
            alpha.send(&npc_command(0x2F, warriv));
            timed_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, true);
            talked = true;
            break;
        }
        if attempt % 12 == 0 {
            if let Some(at) = alpha.monsters.get(&warriv).map(|m| m.at) {
                alpha.approach(at, 3);
            }
            alpha.send(&npc_command(0x13, warriv));
        }
        timed_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, true);
    }
    assert!(talked, "no 0x27 from Warriv: {}", alpha.summary());
    let alpha_from = alpha_log.len();
    choose_npc_travel(&mut alpha, warriv, LUT_GHOLEIN);
    alpha.objects.clear();
    alpha.monsters.clear();
    let (load, ready, beta_longest, beta_parked, beta_excused) =
        travel_and_watch(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, alpha_from, &stderr_path);
    verify_travel(&alpha_log, &alpha, alpha_from, load, ready, 1, LUT_GHOLEIN, "Alpha's Act II travel", &mut fails);
    if beta_longest.as_millis() >= STALL_MILLIS {
        fails.push(format!("Beta's Pong waited {beta_longest:?} during Act II's first build"));
    }
    alpha.send(&[0x48]);
    for _ in 0..8 {
        timed_pair_exchange(&mut alpha, &mut alpha_log, &mut beta, &mut beta_log, true);
    }

    // Act builds must never hold the frame loop. A busy host can delay scheduling
    // after a poll, so report wall-clock gaps and fail only when the previous
    // pass used at least `STALL_MILLIS` of loop-thread CPU time.
    let in_loop = in_loop_build_lines(&stderr_path);
    if in_loop.len() != in_loop_at_join.len() {
        fails.push(format!("act built in the frame loop after the joins: {:?}", &in_loop[in_loop_at_join.len()..]));
    }
    let stalls = stall_lines(&stderr_path);
    let (in_pass, idle): (Vec<&String>, Vec<&String>) = stalls[stalls_at_join.len()..].iter().partition(|line| stall_in_pass(line));
    if !in_pass.is_empty() {
        fails.push(format!("host loop passes stalled after the joins: {in_pass:?}"));
    }
    let builds: Vec<String> = String::from_utf8_lossy(&fs::read(&stderr_path).unwrap_or_default())
        .lines()
        .filter(|line| line.contains("built off the frame loop") || line.contains("travels to act") || line.contains("frame loop waits"))
        .map(str::to_owned)
        .collect();
    eprintln!(
        "acttravel: Alpha's longest Pong wait {alpha_longest:?} over {alpha_parked} exchanges before Beta's 0x03 (Act V); \
         Beta's longest {beta_longest:?} over {beta_parked} before Alpha's 0x03 (Act II); stalls at join {stalls_at_join:?}; \
         scheduling gaps after the joins {idle:?}; Pong waits a scheduling gap explains {alpha_excused:?} / {beta_excused:?}; \
         {builds:?}; guids {alpha_guid}/{beta_guid}"
    );
    leave(&mut beta);
    leave(&mut alpha);
    stop(server, "acttravel");
    assert!(fails.is_empty(), "{fails:#?}");
}
