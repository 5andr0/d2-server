//! Position deltas in walking players' 0x95 and 0x96 updates. Each byte holds
//! the low byte of the coordinate minus the low byte of the path target,
//! wrapping at 256. The target starts at zero. For movement to a location,
//! subtracting the delta from the position recovers the last path point
//! modulo 256, even after stopping.

use super::*;

const VITALS_WALKER: CharacterFixture = CharacterFixture {
    name: "VitalsWalker",
    ..PRIMARY_CHARACTER
};

/// The own-position report gap of the parent module.
const REPORT_GAP: u32 = OWN_REPORT_GAP;

/// One 0x95 / 0x96 of the own player: position and velocity bytes.
#[derive(Clone, Copy, Debug)]
struct Vitals {
    at: [u16; 2],
    velocity: [u8; 2],
}

fn vitals_of(frame: &[u8]) -> Option<Vitals> {
    let x_bit = match (frame[0], frame.len()) {
        (0x95, 13) => 53,
        (0x96, 9) => 23,
        _ => return None,
    };
    let at = [lsb_bits(frame, x_bit, 16) as u16, lsb_bits(frame, x_bit + 16, 16) as u16];
    let velocity = [lsb_bits(frame, x_bit + 32, 8) as u8, lsb_bits(frame, x_bit + 40, 8) as u8];
    Some(Vitals { at, velocity })
}

/// One 0x6D / 0x8F exchange; the vitals frames it carried.
fn logged_exchange(seat: &mut Seat) -> Vec<Vitals> {
    seat.ping_sent = Instant::now();
    seat.send(&ADMISSION_PING);
    let mut out = Vec::new();
    loop {
        let frame = next_frame(&mut seat.wire).unwrap_or_else(|| panic!("{}: server closed the stream", seat.name));
        if let Some(vitals) = vitals_of(&frame) {
            out.push(vitals);
        }
        if seat.handle(&frame) {
            break;
        }
    }
    seat.exchanges += 1;
    out
}

/// The SP1 low bytes a vitals frame implies: `(u8)pos - velocity`.
fn implied_sp1(vitals: &Vitals) -> [u8; 2] {
    [0, 1].map(|axis| (vitals.at[axis] as u8).wrapping_sub(vitals.velocity[axis]))
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn character_live_world_walking_vitals_carry_the_path_target_velocity() {
    let data = env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA");
    let tables = item_tables(Path::new(&data));
    let dir = tempfile::tempdir().unwrap();
    let save_path = dir.path().join("VitalsWalker.d2s");
    let peer_path = dir.path().join("LiveBeta.d2s");
    fs::write(&save_path, live_save(VITALS_WALKER, ALPHA_STATS, &[], &tables)).unwrap();
    fs::write(&peer_path, live_save(BETA, ALPHA_STATS, &[], &tables)).unwrap();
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
    let mut seat = Seat::new(VITALS_WALKER.name, ready_saved_character(address, false, false, VITALS_WALKER));
    seat.wire.get_mut().set_read_timeout(Some(HOST_STARTUP_TIMEOUT)).unwrap();
    send_join_act(&mut seat.wire);
    let mut joined = Vec::new();
    for _ in 0..200 {
        if seat.ready && seat.position().is_some() {
            break;
        }
        joined.extend(logged_exchange(&mut seat));
    }
    seat.wire.get_mut().set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
    assert_eq!(seat.position(), Some(cell(LIVE_TOWN_START)), "{}", seat.summary());
    // The join primes 0x95 at (0, 0), places the player with 0x15 and finishes
    // with 0x04. Wait without moving for the first placed vitals. Unchanged
    // vitals skip four forced updates, so the fifth reports the position after
    // 100 frames at 20 frames per update.
    let idle_since = Instant::now();
    while !joined.iter().any(|v| v.at != [0, 0]) && idle_since.elapsed() < Duration::from_secs(20) {
        joined.extend(logged_exchange(&mut seat));
        std::thread::sleep(Duration::from_millis(10));
    }
    // Before the first order, the target is zero and the deltas are the position's low bytes.
    let placed: Vec<_> = joined.iter().filter(|v| v.at != [0, 0]).collect();
    assert!(!placed.is_empty(), "a placed 0x95 / 0x96 at the join: {joined:?}");
    for vitals in &placed {
        assert_eq!(implied_sp1(vitals), [0, 0], "join vitals before any walk: {vitals:?}");
    }

    // client command 0x01 (walk), then 0x03 (run) out and back, along open cells of the planned route. A town
    // NPC or animal can stand in the way (the route is planned on collision alone): the order is
    // re-issued from where the player stopped. Only an issue that arrives is checked exactly
    // (its path target is the commanded cell, or the adjacent last path point when the cell is
    // occupied); every issue is checked for the position low bytes the stale SP1 0 would give.
    let orders: [(u8, [u16; 2]); 3] = [(0x01, LIVE_ROUTE[0]), (0x03, LIVE_ROUTE[3]), (0x03, LIVE_ROUTE[0])];
    let mut previous_sp1 = [0u8; 2];
    let mut moving_samples = 0;
    let mut checked_orders = 0;
    let mut issues = Vec::new();
    for (opcode, target) in orders {
        let target_sp1 = [target[0] as u8, target[1] as u8];
        // Standing still, the forced update skips four times and then keeps skipping only while
        // the player stays within a cell of its last report. After REPORT_GAP idle frames the
        // first forced update once the player has moved two cells reports the move mid-path.
        for _ in 0..REPORT_GAP {
            if let Some(last) = logged_exchange(&mut seat).last() {
                previous_sp1 = implied_sp1(last);
            }
        }
        let mut arrived = false;
        for attempt in 0..10 {
            let from = seat.position().map(|[x, y]| [x as u16, y as u16]).expect("placed");
            let mut packet = vec![opcode];
            packet.extend_from_slice(&target[0].to_le_bytes());
            packet.extend_from_slice(&target[1].to_le_bytes());
            seat.send(&packet);
            let mut seen = Vec::new();
            let (mut near, mut still, mut last) = (0, 0, seat.position());
            for _ in 0..3 * REPORT_GAP {
                seen.extend(logged_exchange(&mut seat));
                let at = seat.position();
                still = if at == last { still + 1 } else { 0 };
                last = at;
                // The skip rule sends no vitals for a last step of one cell (moved < 2).
                near = if at.is_some_and(|at| distance(at, cell(target)) <= 1) { near + 1 } else { 0 };
                if near == 8 || still == REPORT_GAP {
                    break;
                }
            }
            arrived = near == 8;
            // A frame flushed before the order's dispatch still carries the previous SP1.
            let stale = |v: &Vitals| v.at == from && implied_sp1(v) == previous_sp1;
            // The target is the last path point. If a town unit occupies the requested
            // cell, the player stops beside it and reports zero deltas there.
            let path_end = match seen.iter().filter(|v| !stale(v)).last() {
                Some(v) if v.velocity == [0, 0] && distance(cell(v.at), cell(target)) <= 1 => [v.at[0] as u8, v.at[1] as u8],
                _ => target_sp1,
            };
            for vitals in seen.iter().filter(|v| !stale(v)) {
                assert_ne!(
                    vitals.velocity,
                    [vitals.at[0] as u8, vitals.at[1] as u8],
                    "order {opcode:#04x} to {target:?} (issue {attempt}): velocity = position low bytes: {vitals:?} of {seen:?}"
                );
                if arrived {
                    assert_eq!(implied_sp1(vitals), path_end, "order {opcode:#04x} to {target:?}: {vitals:?} of {seen:?}");
                }
                // Mid-path (neither the start nor the path end), the velocity is the remaining
                // offset to the commanded target; an issue that stopped early still walked toward it.
                let sp1 = if arrived { path_end } else { target_sp1 };
                if vitals.at != from && [vitals.at[0] as u8, vitals.at[1] as u8] != sp1 && implied_sp1(vitals) == sp1 {
                    moving_samples += 1;
                }
            }
            if let Some(last) = seen.last() {
                previous_sp1 = implied_sp1(last);
            }
            issues.push(format!("{opcode:#04x} to {target:?} issue {attempt} from {from:?} arrived {arrived}: {seen:?}"));
            if arrived {
                checked_orders += 1;
                break;
            }
        }
        assert!(arrived, "order {opcode:#04x} to {target:?}: {}", seat.summary());
    }
    assert_eq!(checked_orders, orders.len());
    assert!(moving_samples > 0, "the runs sent vitals mid-path:\n{}", issues.join("\n"));
    leave(&mut seat);
    stop(server, "vitals walker");
}
