//! `serve-tcpip` under faults: the creator leaving in a trade, clients that stop reading, close
//! their sending side, fall silent or read slowly, and the termination signals of the host.
//!
//! Check that remaining players can continue after a peer disconnects.

use super::item_spells::stored;
use super::pvp::{KILLER, VICTIM, WATCHER};
use super::tcpip::{
    EXPANSION_GAME_FLAGS, OFFER, PARTNER_GOLD, STAT_GOLD, TRADER_GOLD, data, game_end, gold, item_codes, open_host, open_leave,
    open_seat, pvp_name,
};
use super::trade::{self, click, has_frame};
use super::*;

/// The 0x5A event type of a client dropped for its time out or its failed sends.
const EVENT_TIMED_OUT: u8 = 0;
/// Whispers a flooding client writes per host frame: below the 128 commands a frame takes.
const FLOOD_PER_FRAME: usize = 48;
const FLOOD_LIMIT: Duration = Duration::from_secs(150);
/// The silence after which the watchdog drops an active client, and some slack.
const SILENCE_LIMIT: Duration = Duration::from_secs(75);

const FLOODER: CharacterFixture = CharacterFixture { name: "TcpFlooder", ..PRIMARY_CHARACTER };
const CLOSER: CharacterFixture = CharacterFixture { name: "TcpCloser", ..SECONDARY_CHARACTER };
const SILENT: CharacterFixture = CharacterFixture { name: "TcpSilent", class_id: 5, ..PRIMARY_CHARACTER };
const SLOW: CharacterFixture = CharacterFixture { name: "TcpSlow", class_id: 6, ..SECONDARY_CHARACTER };
const OBSERVER: CharacterFixture = CharacterFixture { name: "TcpObserver", ..PRIMARY_CHARACTER };

/// 0x15 whisper of `message` to `target`.
fn whisper(message: &[u8], target: &str) -> Vec<u8> {
    let mut packet = vec![0x15, 1, 0];
    packet.extend_from_slice(message);
    packet.push(0);
    packet.extend_from_slice(target.as_bytes());
    packet.extend_from_slice(&[0, 0]);
    packet
}

/// A printable message of 200 bytes that differs from the last one, so its frames compress
/// poorly.
fn flood_message(seed: &mut u32) -> Vec<u8> {
    (0..200)
        .map(|_| {
            *seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            b'!' + ((*seed >> 16) % 90) as u8
        })
        .collect()
}

/// The index in `log` of the 0x5A event `kind` naming `name`.
fn event_at(log: &[Vec<u8>], kind: u8, name: &str) -> Option<usize> {
    log.iter().position(|f| f.len() == 40 && f[..2] == [0x5A, kind] && f[8..24] == pvp_name(name))
}

/// The index in `log` of the 0x5C of `guid`.
fn leave_at(log: &[Vec<u8>], guid: u32) -> Option<usize> {
    log.iter().position(|f| f.len() == 5 && f[0] == 0x5C && f[1..5] == guid.to_le_bytes())
}

/// Reads what a dropped client still gets until the stream ends; the opcodes.
fn rest_of(seat: &mut Seat) -> Vec<u8> {
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut opcodes = Vec::new();
    while let Some(frame) = next_frame(&mut seat.wire) {
        seat.handle(&frame);
        opcodes.push(frame[0]);
    }
    opcodes
}

/// Reads the socket of a dropped client until it ends, without framing: a reset ends it too.
/// The bytes read and whether a reset ended them.
fn raw_rest(seat: &mut Seat) -> (usize, bool) {
    let socket = seat.wire.get_mut();
    socket.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let (mut total, mut buffer) = (0, [0; 8192]);
    loop {
        match socket.read(&mut buffer) {
            Ok(0) => return (total, false),
            Ok(read) => total += read,
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => return (total, true),
            Err(error) => panic!("{}: the dropped stream did not end: {error}", seat.name),
        }
    }
}

/// The creator offers a hand axe for the partner's gold and leaves before either accepts. The
/// trade aborts (0x77 0x0C) ahead of the partner's game end, the creator's save comes back with
/// what it offered, and its leave ends the game: the partner gets 0xB0, its save with the gold
/// it offered, and 0x06; the host exits with status 0.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_creator_leaves_mid_trade() {
    let data = data();
    let tables = item_tables(Path::new(&data));
    let mut trader_stats = ALPHA_STATS.to_vec();
    trader_stats.push((STAT_GOLD, TRADER_GOLD));
    let mut partner_stats = ALPHA_STATS.to_vec();
    partner_stats.push((STAT_GOLD, PARTNER_GOLD));
    let trader_save = live_save(KILLER, &trader_stats, &[stored(b"hax ", 0, 0, None, true), stored(b"axe ", 2, 0, None, true)], &tables);
    let partner_save = live_save(VICTIM, &partner_stats, &[], &tables);
    let (server, address) = open_host(&[]);
    let mut trader = open_seat(address, true, KILLER.name, KILLER.class_id, &trader_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut trader]);
    let mut partner = open_seat(address, false, VICTIM.name, VICTIM.class_id, &partner_save, EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut trader, &mut partner]);
    let hand_axe = trader.owned.iter().find(|(_, (code, _))| code == b"hax ").map(|(&guid, _)| guid).unwrap();
    let mut spent = 0;
    while !partner.approach(trader.position().unwrap(), 3) {
        exchange(&mut [&mut trader, &mut partner]);
        spent += 1;
        assert!(spent < trade::TRADE_BUDGET, "the partner beside the trader: {}", partner.summary());
    }
    trade::request_trade(&mut trader, &mut partner);
    trade::accept_request(&mut trader, &mut partner);
    trade::offer(&mut trader, &mut partner, hand_axe, b"hax ");
    let marks = (trader.trade_frames.len(), partner.trade_frames.len());
    partner.send(&click(8, OFFER));
    trade::until(&mut trader, &mut partner, "the gold offer's 0x79", |trader, partner| {
        let gold = |own: u8| {
            let mut frame = vec![0x79, own];
            frame.extend_from_slice(&OFFER.to_le_bytes());
            frame
        };
        has_frame(trader, marks.0, &gold(0)) && has_frame(partner, marks.1, &gold(1))
    });
    trade::settle(&mut trader, &mut partner, 4);

    // The creator leaves with the trade open.
    partner.log = Some(Vec::new());
    let mut server = server;
    let trader_left = open_leave(&mut trader);
    let partner_end = game_end(&mut partner);
    let log = partner.log.take().unwrap();
    let opcodes: Vec<u8> = log.iter().map(|frame| frame[0]).collect();
    let aborted = log.iter().position(|f| f.len() >= 2 && f[..2] == [0x77, 0x0c]);
    let ended = opcodes.iter().position(|&op| op == 0xb0);
    let mut fails = Vec::new();
    if !matches!((aborted, ended), (Some(aborted), Some(ended)) if aborted < ended) {
        fails.push(format!("the partner's trade abort ahead of its 0xB0: {opcodes:02x?}"));
    }
    let started = Instant::now();
    while server.child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(10));
    }
    server.finish();
    let (trader_items, partner_items) = (item_codes(&trader_left, &tables), item_codes(&partner_end, &tables));
    if !trader_items.contains(b"hax ") || !trader_items.contains(b"axe ") || gold(&trader_left, &tables) != TRADER_GOLD {
        fails.push(format!("the creator's save: {trader_items:?}, {} gold", gold(&trader_left, &tables)));
    }
    if partner_items.contains(b"hax ") || gold(&partner_end, &tables) != PARTNER_GOLD {
        fails.push(format!("the partner's save: {partner_items:?}, {} gold", gold(&partner_end, &tables)));
    }
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

/// Four faulty clients beside an observer that keeps playing:
/// - one closes its sending side: it drops with the type 0 event ahead of its 0x5C, and its
///   stream ends;
/// - one keeps whispering to itself and never reads: after three failed sends it drops with the
///   time-out event ahead of its 0x5C, and its socket closes;
/// - one falls silent: the watchdog drops it with the time-out event ahead of its 0x5C, and its
///   stream gets the save and 0xB0;
/// - one reads only every eighth frame: it stays and leaves with its save.
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_live_world_unresponsive_clients_are_disconnected() {
    let data = data();
    let tables = item_tables(Path::new(&data));
    let save = |fixture: CharacterFixture| live_save(fixture, ALPHA_STATS, &[], &tables);
    let (server, address) = open_host(&[]);
    let mut observer = open_seat(address, true, OBSERVER.name, OBSERVER.class_id, &save(OBSERVER), EXPANSION_GAME_FLAGS);
    until_ready(&mut [&mut observer]);
    let mut seats = vec![observer];
    for fixture in [FLOODER, CLOSER, SILENT, SLOW] {
        seats.push(open_seat(address, false, fixture.name, fixture.class_id, &save(fixture), EXPANSION_GAME_FLAGS));
        until_ready(&mut seats.iter_mut().collect::<Vec<_>>());
    }
    for _ in 0..4 {
        exchange(&mut seats.iter_mut().collect::<Vec<_>>());
    }
    let mut slow = seats.pop().unwrap();
    let mut silent = seats.pop().unwrap();
    let mut closer = seats.pop().unwrap();
    let mut flooder = seats.pop().unwrap();
    let mut observer = seats.pop().unwrap();
    let guid = |seat: &Seat| seat.guid.unwrap();
    observer.log = Some(Vec::new());
    let silent_since = Instant::now();
    let mut fails = Vec::new();

    // The closer ends its sending side.
    closer.wire.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
    for _ in 0..200 {
        if observer.players_removed.contains(&guid(&closer)) {
            break;
        }
        exchange(&mut [&mut observer, &mut slow]);
    }
    let closer_rest = raw_rest(&mut closer);
    let log = observer.log.as_ref().unwrap();
    let (event, leave) = (event_at(log, EVENT_TIMED_OUT, CLOSER.name), leave_at(log, guid(&closer)));
    let events = log.iter().filter(|f| f[0] == 0x5A && f.len() == 40 && f[8..24] == pvp_name(CLOSER.name)).count();
    if !matches!((event, leave), (Some(event), Some(leave)) if event < leave) || events != 1 {
        fails.push(format!("the closer's departure: one type 0 event ahead of its 0x5C: {:02x?}", log.iter().map(|f| f[0]).collect::<Vec<_>>()));
    }
    eprintln!("the closer's stream after its close: {closer_rest:?}");

    // The flooder whispers and never reads; the silent client sends nothing; the slow client
    // reads every eighth frame. The silence clock started with the silent client's last 0x6D.
    let mut seed = 1;
    let mut round = 0_u32;
    let started = Instant::now();
    let mut flooding = true;
    let mut flood_writes = 0_usize;
    while started.elapsed() < FLOOD_LIMIT.max(SILENCE_LIMIT) {
        let removed = |id: u32| observer.players_removed.contains(&id);
        if removed(guid(&flooder)) {
            flooding = false;
        }
        if !flooding && removed(guid(&silent)) {
            break;
        }
        if flooding {
            for _ in 0..FLOOD_PER_FRAME {
                let packet = whisper(&flood_message(&mut seed), FLOODER.name);
                if flooder.wire.get_mut().write_all(&packet).is_err() {
                    flooding = false;
                    break;
                }
                flood_writes += 1;
            }
        }
        if round % 8 == 7 {
            exchange(&mut [&mut observer, &mut slow]);
        } else {
            exchange(&mut [&mut observer]);
        }
        round += 1;
    }
    let silence = silent_since.elapsed();
    let log = observer.log.as_ref().unwrap();
    for (name, id) in [(FLOODER.name, guid(&flooder)), (SILENT.name, guid(&silent))] {
        let (event, leave) = (event_at(log, EVENT_TIMED_OUT, name), leave_at(log, id));
        if !matches!((event, leave), (Some(event), Some(leave)) if event < leave) {
            fails.push(format!("{name}'s time-out event ahead of its 0x5C: event {event:?}, 0x5C {leave:?}"));
        }
    }
    eprintln!("the flooder wrote {flood_writes} whispers; the silent client dropped after {silence:?}");
    if silence < Duration::from_secs(45) {
        fails.push(format!("the silent client dropped after {silence:?}, ahead of the 45 s watchdog"));
    }
    let silent_rest = rest_of(&mut silent);
    let save_at = silent_rest.iter().position(|&op| op == 0xb3);
    let end_at = silent_rest.iter().rposition(|&op| op == 0xb0);
    if !matches!((save_at, end_at), (Some(save), Some(end)) if save < end && end + 1 == silent_rest.len()) {
        fails.push(format!("the silent client's save ahead of its final 0xB0: {silent_rest:02x?}"));
    }
    let flooder_rest = raw_rest(&mut flooder);
    eprintln!("the flooder's stream after its drop: {flooder_rest:?}");

    // The slow client stayed and leaves with its save.
    if observer.players_removed.contains(&guid(&slow)) {
        fails.push(format!("the slow client was dropped: {}", slow.summary()));
    } else {
        let slow_left = open_leave(&mut slow);
        if &slow_left[20..20 + SLOW.name.len()] != SLOW.name.as_bytes() {
            fails.push("the slow client's leave save".into());
        }
    }
    let _ = open_leave(&mut observer);
    stop(server, "tcpip faults");
    assert!(fails.is_empty(), "{} failures:\n{}", fails.len(), fails.join("\n"));
}

/// SIGINT, SIGTERM and SIGHUP each stop the host as the end of its input does: every player
/// gets 0xB0, its save and 0x06, and the host exits with status 0. Its log names the signal and
/// the process that sent it.
#[cfg(unix)]
#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_host_signals_save_every_player() {
    let data = data();
    let tables = item_tables(Path::new(&data));
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|ids| ids.split_whitespace().next())
        .expect("the real uid of the test");
    for signal in ["INT", "TERM", "HUP"] {
        let log = tempfile::NamedTempFile::with_prefix("d2-server-signal-stderr-").unwrap();
        let (mut server, address) = super::tcpip::open_host_logged(&[], Stdio::from(log.reopen().unwrap()));
        let mut first = open_seat(address, true, KILLER.name, KILLER.class_id, &live_save(KILLER, ALPHA_STATS, &[], &tables), EXPANSION_GAME_FLAGS);
        until_ready(&mut [&mut first]);
        let mut second = open_seat(address, false, WATCHER.name, WATCHER.class_id, &live_save(WATCHER, ALPHA_STATS, &[], &tables), EXPANSION_GAME_FLAGS);
        until_ready(&mut [&mut first, &mut second]);
        for _ in 0..4 {
            exchange(&mut [&mut first, &mut second]);
        }
        let mut kill = Command::new("kill").arg(format!("-{signal}")).arg(server.child.id().to_string()).spawn().unwrap();
        let sender = kill.id();
        assert!(kill.wait().unwrap().success(), "kill -{signal}");
        for (seat, name) in [(&mut first, KILLER.name), (&mut second, WATCHER.name)] {
            let saved = game_end(seat);
            assert_eq!(&saved[20..20 + name.len()], name.as_bytes(), "SIG{signal}: the stop save of {name}");
        }
        let started = Instant::now();
        while server.child.try_wait().unwrap().is_none() && started.elapsed() < Duration::from_secs(60) {
            thread::sleep(Duration::from_millis(10));
        }
        eprintln!("SIG{signal}: host exited after {:?}", started.elapsed());
        server.finish();
        let written = String::from_utf8_lossy(&fs::read(log.path()).unwrap()).into_owned();
        let stops: Vec<&str> = written.lines().filter(|line| line.starts_with("stopping")).collect();
        let expected = format!("stopping (SIG{signal} from pid {sender} uid {uid}): saving every player's character");
        assert_eq!(stops, [expected.as_str()], "SIG{signal}: the stop line of the host log");
    }
}
