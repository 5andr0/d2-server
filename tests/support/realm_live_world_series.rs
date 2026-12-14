//! Compare each scripted session with its expected message stream using the
//! same save, client script and [`SERIES_SEED`]. The proxy timestamps TCP
//! chunks in both directions. After decompression, client messages follow
//! all server frames that had arrived in full at send time.
//!
//! [`normalise`] applies four rules before comparing all remaining bytes.
//!
//! - N1 drops Ping and Pong (0x6D and 0x8F). They measure exchange timing,
//!   which can vary independently of the action being tested.
//! - N2 clears offsets 0x02 and 0x0A in 0x22. The removal and level bonus
//!   fields have unspecified values in these item skill updates.
//! - N3 clears padding at bytes 7 and 9 and unused slots at 12..40 in 0x27
//!   only when the message count is one.
//! - N4 clears bytes after the first NUL in the 0x82 owner name (5..21).
//!
//! Set `D2_SERVER_EXPECTED_SERIES` to the directory of `<scenario>.expected.d2series`
//! files to enable the comparison. `D2_SERVER_SERIES_OUT` selects the output
//! directory. By default the test prints and keeps a temporary directory.

use super::*;
use d2_gs::d2gs_compression::inflate_server_stream;
use d2_gs::d2gs_messages::c2s_frame_len;
use std::fmt::Write as _;
use std::net::{Shutdown, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

include!("series_town_route.rs");

/// Forcing the game seed also sets the map seed. Keep it aligned with
/// the fixed routes on `COMMITTED_MAP_SEED`.
const SERIES_SEED: u32 = 3;
/// Token for the first game opened by a fresh single-character host.
const SERIES_TOKEN: u16 = 1;
const SERIES_BUDGET: u32 = 400;

const HIRELING_HERO: CharacterFixture = CharacterFixture { name: "CapHire", ..PRIMARY_CHARACTER };
const WALKER: CharacterFixture = CharacterFixture { name: "CapWalker", ..PRIMARY_CHARACTER };
const WOODSMAN: CharacterFixture = CharacterFixture { name: "CapWood", ..PRIMARY_CHARACTER };
/// Levels.txt: Cold Plains and Dark Wood.
const COLD_PLAINS: u8 = 3;
const DARK_WOOD: u8 = 5;
const BLOOD_MOOR: u8 = 2;
const DEN_OF_EVIL: u8 = 8;
const LUT_GHOLEIN: u8 = 0x28;
const STAIR_WALKER: CharacterFixture = CharacterFixture { name: "CapStairs", ..PRIMARY_CHARACTER };
const ACT_TRAVELLER: CharacterFixture = CharacterFixture { name: "CapTravel", ..PRIMARY_CHARACTER };
/// Warp unit type for 0x13 interactions.
const UNIT_WARP: u32 = 5;
/// Quest records start at byte 345, two bytes per quest. Bit 0 marks completion
/// for Den of Evil (1) and Sisters to the Slaughter (6).
const QUEST_RECORD: usize = 345;
const QUEST_DEN: usize = 1;
const QUEST_ANDARIEL: usize = 6;
/// A durable fighter for the long Blood Moor walk: `ALPHA_STATS` with 800 stamina.
const STAIR_STATS: &[(u32, u32)] = &[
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
const IDLE_PEER: CharacterFixture = CharacterFixture { name: "CapPeer", ..SECONDARY_CHARACTER };

/// The longest step of the waypoint search.
/// The save's waypoint section: the Normal bank (0x0102 at 641, then the bits).
const WAYPOINT_NORMAL_BITS: usize = 643;

#[derive(Clone, Debug)]
struct Chunk {
    c2s: bool,
    micros: u64,
    bytes: Vec<u8>,
}

/// A one-connection TCP proxy that records both directions.
struct Recorder {
    listen: SocketAddr,
    done: thread::JoinHandle<Vec<Chunk>>,
}

fn record_through(target: SocketAddr) -> Recorder {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = listener.local_addr().unwrap();
    let done = thread::spawn(move || {
        let (client, _) = listener.accept().unwrap();
        let server = TcpStream::connect_timeout(&target, Duration::from_secs(10))
            .unwrap_or_else(|error| panic!("recording proxy cannot reach {target}: {error}"));
        client.set_nodelay(true).unwrap();
        server.set_nodelay(true).unwrap();
        let log = Arc::new(Mutex::new(Vec::<Chunk>::new()));
        let start = Instant::now();
        let client_done = Arc::new(AtomicBool::new(false));
        let pump = |mut from: TcpStream, mut to: TcpStream, c2s: bool| {
            let log = Arc::clone(&log);
            let client_done = Arc::clone(&client_done);
            thread::spawn(move || {
                if !c2s {
                    from.set_read_timeout(Some(Duration::from_millis(250))).unwrap();
                }
                let mut ended_at: Option<Instant> = None;
                let mut buffer = vec![0; 1 << 16];
                loop {
                    match from.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(n) => {
                            // Recorded before it is forwarded: the log order is causal.
                            log.lock().unwrap().push(Chunk {
                                c2s,
                                micros: start.elapsed().as_micros() as u64,
                                bytes: buffer[..n].to_vec(),
                            });
                            if to.write_all(&buffer[..n]).is_err() && c2s {
                                break;
                            }
                        }
                        Err(error)
                            if !c2s && matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
                        {
                            if client_done.load(Ordering::SeqCst) {
                                let since = *ended_at.get_or_insert_with(Instant::now);
                                if since.elapsed() > Duration::from_secs(5) {
                                    break;
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                if c2s {
                    client_done.store(true, Ordering::SeqCst);
                }
                let _ = to.shutdown(Shutdown::Write);
            })
        };
        let up = pump(client.try_clone().unwrap(), server.try_clone().unwrap(), true);
        let down = pump(server, client, false);
        up.join().unwrap();
        down.join().unwrap();
        Arc::try_unwrap(log).unwrap().into_inner().unwrap()
    });
    Recorder { listen, done }
}

const SERIES_MAGIC: &[u8; 8] = b"D2SER1\0\0";

fn write_series(path: &Path, chunks: &[Chunk]) {
    let mut out = SERIES_MAGIC.to_vec();
    for chunk in chunks {
        out.push(u8::from(!chunk.c2s));
        out.extend_from_slice(&chunk.micros.to_le_bytes());
        out.extend_from_slice(&(chunk.bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&chunk.bytes);
    }
    fs::write(path, out).unwrap();
}

fn read_series(path: &Path) -> Vec<Chunk> {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    assert_eq!(&bytes[..8], SERIES_MAGIC, "{}", path.display());
    let mut at = 8;
    let mut chunks = Vec::new();
    while at < bytes.len() {
        let c2s = bytes[at] == 0;
        let micros = u64::from_le_bytes(bytes[at + 1..at + 9].try_into().unwrap());
        let len = u32::from_le_bytes(bytes[at + 9..at + 13].try_into().unwrap()) as usize;
        chunks.push(Chunk { c2s, micros, bytes: bytes[at + 13..at + 13 + len].to_vec() });
        at += 13 + len;
    }
    chunks
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Msg {
    c2s: bool,
    bytes: Vec<u8>,
}

/// Every message of a recorded series in the order the client could have seen them.
fn messages(chunks: &[Chunk]) -> Vec<Msg> {
    let mut raw = Vec::new();
    let mut client: Vec<(usize, &[u8])> = Vec::new();
    for chunk in chunks {
        if chunk.c2s {
            client.push((raw.len(), chunk.bytes.as_slice()));
        } else {
            raw.extend_from_slice(&chunk.bytes);
        }
    }
    // (raw offset at which the message's frame was complete, message)
    let mut server: Vec<(usize, Vec<u8>)> = Vec::new();
    fn split(bytes: &[u8], avail: &mut dyn FnMut(usize) -> usize, server: &mut Vec<(usize, Vec<u8>)>) {
        let mut at = 0;
        while at < bytes.len() {
            let FrameLen::Complete(n) = s2c_frame_len(&bytes[at..]) else { break };
            if n == 0 || at + n > bytes.len() {
                break;
            }
            server.push((avail(at), bytes[at..at + n].to_vec()));
            at += n;
        }
        if at < bytes.len() {
            server.push((usize::MAX, bytes[at..].to_vec()));
        }
    }
    match inflate_server_stream(&raw).expect("inflate the server stream") {
        Some(stream) => {
            let end = raw.len() - stream.rest;
            let origins = stream.origins.clone();
            split(
                &stream.bytes,
                &mut move |at| {
                    let index = origins.partition_point(|&(offset, _)| offset <= at) - 1;
                    origins.get(index + 1).map_or(end, |&(_, raw)| raw)
                },
                &mut server,
            );
        }
        None => split(&raw, &mut |at| at + 1, &mut server),
    }
    let mut out = Vec::new();
    let mut next = 0;
    let mut pending: Vec<u8> = Vec::new();
    for (sent_at, bytes) in client {
        while next < server.len() && server[next].0 <= sent_at {
            out.push(Msg { c2s: false, bytes: std::mem::take(&mut server[next].1) });
            next += 1;
        }
        pending.extend_from_slice(bytes);
        loop {
            match c2s_frame_len(&pending) {
                FrameLen::Complete(n) if n > 0 && n <= pending.len() => {
                    out.push(Msg { c2s: true, bytes: pending.drain(..n).collect() });
                }
                FrameLen::Unsupported if !pending.is_empty() => {
                    out.push(Msg { c2s: true, bytes: std::mem::take(&mut pending) });
                }
                _ => break,
            }
        }
    }
    for (_, bytes) in server.into_iter().skip(next) {
        out.push(Msg { c2s: false, bytes });
    }
    out
}

/// Drop the exchange clock and clear unspecified fields as described in N1–N4.
fn normalise(messages: &[Msg]) -> Vec<Msg> {
    messages
        .iter()
        .filter(|msg| !matches!((msg.c2s, msg.bytes.first()), (true, Some(&0x6d)) | (false, Some(&0x8f))))
        .map(|msg| {
            let mut msg = msg.clone();
            match (msg.c2s, msg.bytes.first(), msg.bytes.len()) {
                (false, Some(&0x22), 12) => {
                    msg.bytes[2] = 0;
                    msg.bytes[10] = 0;
                }
                (false, Some(&0x27), 40) if msg.bytes[6] == 1 => {
                    msg.bytes[7] = 0;
                    msg.bytes[9] = 0;
                    msg.bytes[12..].fill(0);
                }
                (false, Some(&0x82), 29) => {
                    if let Some(nul) = msg.bytes[5..21].iter().position(|&b| b == 0) {
                        msg.bytes[5 + nul..21].fill(0);
                    }
                }
                _ => {}
            }
            msg
        })
        .collect()
}

fn hex(bytes: &[u8], limit: usize) -> String {
    let mut text: String = bytes.iter().take(limit).map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ");
    if bytes.len() > limit {
        let _ = write!(text, " ..(+{})", bytes.len() - limit);
    }
    text
}

fn dump(path: &Path, messages: &[Msg]) {
    let mut text = String::new();
    for (index, msg) in messages.iter().enumerate() {
        let _ = writeln!(text, "{index:6} {} {}", if msg.c2s { "C>S" } else { "S>C" }, hex(&msg.bytes, 4096));
    }
    fs::write(path, text).unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    Same(usize, usize),
    Del(usize),
    Ins(usize),
}

/// Myers' O((N+M)D) diff; `None` past `max_d` edits.
fn diff<T: PartialEq>(a: &[T], b: &[T], max_d: usize) -> Option<Vec<Edit>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let offset = (n + m + 1) as usize;
    let mut v = vec![0isize; 2 * offset + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let max = (n + m) as usize;
    for d in 0..=max.min(max_d) {
        let d = d as isize;
        let lo = (offset as isize - d - 1).max(0) as usize;
        trace.push(v[lo..=(offset + d as usize + 1).min(v.len() - 1)].to_vec());
        let mut k = -d;
        while k <= d {
            let index = (k + offset as isize) as usize;
            let mut x = if k == -d || (k != d && v[index - 1] < v[index + 1]) { v[index + 1] } else { v[index - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[index] = x;
            if x >= n && y >= m {
                // Backtrack.
                let mut edits = Vec::new();
                let (mut x, mut y) = (n, m);
                for d in (0..=d).rev() {
                    let lo = offset as isize - d - 1;
                    let row = &trace[d as usize];
                    let at = |k: isize| row[(k + offset as isize - lo.max(0)) as usize];
                    let k = x - y;
                    let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) { k + 1 } else { k - 1 };
                    let prev_x = at(prev_k);
                    let prev_y = prev_x - prev_k;
                    while x > prev_x && y > prev_y {
                        x -= 1;
                        y -= 1;
                        edits.push(Edit::Same(x as usize, y as usize));
                    }
                    if d > 0 {
                        if x == prev_x {
                            y -= 1;
                            edits.push(Edit::Ins(y as usize));
                        } else {
                            x -= 1;
                            edits.push(Edit::Del(x as usize));
                        }
                    }
                }
                edits.reverse();
                return Some(edits);
            }
            k += 2;
        }
    }
    None
}

/// One labelled stretch of a series: a marker client message and everything until the next.
struct Segment {
    label: String,
    messages: Vec<Msg>,
}

/// Client messages that start a segment: logon, JoinAct, item use, interact, waypoint, leave.
const MARKERS: [u8; 7] = [0x68, 0x6b, 0x20, 0x26, 0x13, 0x49, 0x69];

fn segments(messages: &[Msg]) -> Vec<Segment> {
    let mut out = vec![Segment { label: "greeting".into(), messages: Vec::new() }];
    let mut seen: BTreeMap<u8, usize> = BTreeMap::new();
    for msg in messages {
        if msg.c2s && MARKERS.contains(&msg.bytes[0]) {
            let count = seen.entry(msg.bytes[0]).or_default();
            *count += 1;
            out.push(Segment { label: format!("c2s {:02x} #{}", msg.bytes[0], count), messages: Vec::new() });
        }
        out.last_mut().unwrap().messages.push(msg.clone());
    }
    out
}

/// Differences of two message lists, as report lines; true when equal.
fn compare_lists(report: &mut String, title: &str, expected: &[Msg], rust: &[Msg], hunks: usize) -> bool {
    let equal = expected == rust;
    let _ = writeln!(report, "  {title}: expected {} msgs, rust {} msgs: {}", expected.len(), rust.len(), if equal { "EQUAL" } else { "DIFFERENT" });
    if equal {
        return true;
    }
    let Some(edits) = diff(expected, rust, 4000) else {
        let first = expected.iter().zip(rust).position(|(a, b)| a != b).unwrap_or(expected.len().min(rust.len()));
        let _ = writeln!(report, "    more than 4000 edits; first difference at {first}");
        return false;
    };
    let same = edits.iter().filter(|e| matches!(e, Edit::Same(..))).count();
    let _ = writeln!(report, "    common {same}, expected-only {}, rust-only {}", expected.len() - same, rust.len() - same);
    let mut shown = 0;
    let mut index = 0;
    while index < edits.len() && shown < hunks {
        if matches!(edits[index], Edit::Same(..)) {
            index += 1;
            continue;
        }
        let start = index;
        while index < edits.len() && !matches!(edits[index], Edit::Same(..)) {
            index += 1;
        }
        let context = edits[..start].iter().rev().find_map(|e| match e {
            Edit::Same(i, _) => Some(*i),
            _ => None,
        });
        let _ = writeln!(
            report,
            "    hunk after expected msg {}:",
            context.map_or("start".to_owned(), |i| format!("{i} ({})", hex(&expected[i].bytes, 12)))
        );
        for edit in &edits[start..index.min(start + 40)] {
            let (side, msg) = match *edit {
                Edit::Del(i) => ("-exp ", &expected[i]),
                Edit::Ins(j) => ("+rust", &rust[j]),
                Edit::Same(..) => unreachable!(),
            };
            let _ = writeln!(report, "      {side} {} {}", if msg.c2s { "C>S" } else { "S>C" }, hex(&msg.bytes, 40));
        }
        if index - start > 40 {
            let _ = writeln!(report, "      ... {} more edits in this hunk", index - start - 40);
        }
        shown += 1;
    }
    false
}

fn opcode_counts(messages: &[Msg]) -> BTreeMap<(bool, u8), usize> {
    let mut counts = BTreeMap::new();
    for msg in messages {
        *counts.entry((msg.c2s, msg.bytes[0])).or_default() += 1;
    }
    counts
}

/// The messages of `messages` from the first one `start` accepts (inclusive) to the first
/// later one `end` accepts (inclusive), kept when `keep` accepts them.
fn window(messages: &[Msg], start: impl Fn(&Msg) -> bool, end: impl Fn(&Msg) -> bool, keep: impl Fn(&Msg) -> bool) -> Vec<Msg> {
    let Some(from) = messages.iter().position(&start) else { return Vec::new() };
    let to = messages[from + 1..].iter().position(&end).map_or(messages.len(), |at| from + 1 + at + 1);
    messages[from..to].iter().filter(|msg| keep(msg)).cloned().collect()
}

fn s2c(op: u8) -> impl Fn(&Msg) -> bool {
    move |msg: &Msg| !msg.c2s && msg.bytes[0] == op
}

fn c2s_op(op: u8) -> impl Fn(&Msg) -> bool {
    move |msg: &Msg| msg.c2s && msg.bytes[0] == op
}

/// The row views: the stretches each tracked behaviour is judged on.
fn row_views(messages: &[Msg]) -> Vec<(&'static str, Vec<Msg>)> {
    let all = |_: &Msg| true;
    let server = |msg: &Msg| !msg.c2s;
    let mut views = vec![
        // JoinAct to the own 0x04: the whole load (bootstrap, hireling, quest join, rooms).
        ("join: 0x6B through the first 0x04", window(messages, c2s_op(0x6b), |m| !m.c2s && m.bytes == [0x04], all)),
        // Room adds and removes of the whole session, in order.
        ("rooms: every 0x07 / 0x08", messages.iter().filter(|m| !m.c2s && matches!(m.bytes[0], 0x07 | 0x08)).cloned().collect()),
        // Level-entry output: NPC intro flags and quest messages of the whole session.
        (
            "level entry: every 0x91 / 0x28 / 0x29 / 0x5D / 0x5E / 0x4C",
            messages.iter().filter(|m| !m.c2s && matches!(m.bytes[0], 0x91 | 0x28 | 0x29 | 0x5d | 0x5e | 0x4c)).cloned().collect(),
        ),
    ];
    let item_ops = |m: &Msg| !m.c2s && matches!(m.bytes[0], 0x7c | 0x2c | 0x9c | 0x9d | 0x51 | 0x0a | 0x22 | 0x3e | 0x3f | 0x42 | 0x60);
    views.push(("town portal scroll 0x20: to the next marker, item/portal/sound ops", window(messages, c2s_op(0x20), |m| m.c2s && MARKERS.contains(&m.bytes[0]), item_ops)));
    views.push(("town portal belt 0x26: to the next marker, item/portal/sound ops", window(messages, c2s_op(0x26), |m| m.c2s && MARKERS.contains(&m.bytes[0]), item_ops)));
    // Waypoint relocation: 0x49 through the 0x04 after the move (or the next marker).
    views.push((
        "waypoint 0x49: through the next 0x04 / marker, all server messages",
        window(messages, c2s_op(0x49), |m| (!m.c2s && m.bytes == [0x04]) || (m.c2s && MARKERS.contains(&m.bytes[0])), server),
    ));
    // Stair warps: from each 0x13 on a warp unit (type 5) through the next own 0x04, every
    // server message; retries inside a taken stair's stretch belong to it.
    let mut stairs = Vec::new();
    let mut from = 0;
    while let Some(at) = messages[from..].iter().position(|m| m.c2s && m.bytes.len() == 9 && m.bytes[0] == 0x13 && m.bytes[1] == 5).map(|at| from + at) {
        let to = messages[at + 1..].iter().position(|m| !m.c2s && m.bytes == [0x04]).map_or(messages.len(), |end| at + 1 + end + 1);
        stairs.extend(messages[at..to].iter().filter(|m| !m.c2s).cloned());
        from = to;
    }
    views.push(("stairs 0x13 type 5: through each next 0x04, all server messages", stairs));
    views.push((
        "waypoint menu 0x63",
        messages.iter().filter(|m| s2c(0x63)(m)).cloned().collect(),
    ));
    // Population after a waypoint move: every monster add (0xAC) and object add (0x51) as sent.
    let after_waypoint = messages.iter().position(c2s_op(0x49)).map_or(&messages[..0], |at| &messages[at..]);
    let adds = |m: &&Msg| !m.c2s && ((m.bytes[0] == 0xac && m.bytes.len() >= 13) || (m.bytes[0] == 0x51 && m.bytes.len() == 14));
    views.push(("population after 0x49: every 0xAC / 0x51", after_waypoint.iter().filter(adds).cloned().collect()));
    // The same adds without GUIDs and order: (op, class, x, y) sorted, so a GUID drift
    // elsewhere does not hide a population match. 0xAC: guid 1..5, class 5..7, x 7..9, y 9..11;
    // 0x51: type 1, guid 2..6, class 6..8, x 8..10, y 10..12.
    let mut placed: Vec<Msg> = after_waypoint
        .iter()
        .filter(adds)
        .map(|m| {
            let at = if m.bytes[0] == 0xac { 5 } else { 6 };
            let mut bytes = vec![m.bytes[0]];
            bytes.extend_from_slice(&m.bytes[at..at + 6]);
            Msg { c2s: false, bytes }
        })
        .collect();
    placed.sort_by(|a, b| a.bytes.cmp(&b.bytes));
    views.push(("population after 0x49: (op, class, x, y) without GUIDs, sorted", placed));
    views
}

/// The scripted single-seat client of one scenario; the steps reached, for the report.
type Script = fn(&mut Seat, &Path, &mut Vec<String>);

struct Scenario {
    name: &'static str,
    character: CharacterFixture,
    save: Vec<u8>,
    script: Script,
}

fn logon_with_token(peer: &mut impl Write, character: CharacterFixture, token: u16) {
    let logon = GameLogon {
        game_hash: GAME_HASH,
        game_token: token,
        character_class: character.class_id,
        locale: 0,
        character_name: character.name,
    };
    peer.write_all(&logon.encode().unwrap()).unwrap();
}

fn exchange_one(seat: &mut Seat) {
    exchange(&mut [&mut *seat]);
}

/// Exchanges until `done`, at most `budget`; true when it held.
fn until(seat: &mut Seat, budget: u32, mut done: impl FnMut(&mut Seat) -> bool) -> bool {
    for _ in 0..budget {
        if done(seat) {
            return true;
        }
        exchange_one(seat);
    }
    done(seat)
}

/// Runs the route legs `[from, to)`; false when a leg was not reached.
fn walk(seat: &mut Seat, legs: impl Iterator<Item = [u16; 2]>) -> bool {
    for leg in legs {
        let target = cell(leg);
        if !until(seat, SERIES_BUDGET, |seat| seat.approach(target, 3)) {
            return false;
        }
    }
    true
}

/// Sends 0x69 and reads until the server closes the stream or stays silent for 5 s.
fn leave_quietly(seat: &mut Seat) -> Vec<u8> {
    seat.send(&[0x69]);
    seat.wire.get_mut().set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut ops = Vec::new();
    let mut buffer = Vec::new();
    loop {
        let mut byte = [0];
        match seat.wire.read(&mut byte) {
            Ok(0) | Err(_) => break,
            Ok(_) => buffer.push(byte[0]),
        }
        if let FrameLen::Complete(n) = s2c_frame_len(&buffer)
            && n == buffer.len()
        {
            ops.push(buffer[0]);
            buffer.clear();
        }
    }
    ops
}

fn hireling_script(seat: &mut Seat, _data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}, join ops {:02x?}", seat.position(), seat.join_ops));
    for _ in 0..40 {
        exchange_one(seat);
    }
    steps.push(format!("idle 40, hirelings {:?}", seat.hirelings()));
}

fn waypoint_classes(data: &Path) -> BTreeSet<u16> {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let objects = archives.read(r"data\global\excel\objects.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(objects[..4].try_into().unwrap()) as usize;
    (0..count).filter(|&class| objects[4 + class * 0x1c0 + 0x1b3] == 23).map(|class| class as u16).collect()
}

fn waypoint_id(data: &Path, level: usize) -> u8 {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let levels = archives.read(r"data\global\excel\levels.bin").unwrap().unwrap().bytes;
    levels[4 + level * 0x220 + 0xe4]
}

/// Walks a fixed open-cell route to the town waypoint and opens it; its GUID once the 0x63
/// menu arrives. The route (`series_town_route.rs`, planned by `series_route_tests.rs` over the
/// populated layout) starts at the JoinAct cell or at the Town Portal arrival, whichever is
/// nearer, so neither host runs into the campfire or the blocked cells north of the landing.
/// Interact with 0x13 so the server walks the final steps to the waypoint.
fn open_town_waypoint(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) -> Option<u32> {
    let classes = waypoint_classes(data);
    let waypoint_at = |seat: &Seat| {
        let at = seat.position().unwrap();
        seat.objects.iter().filter(|(_, (class, _))| classes.contains(class)).min_by_key(|(_, (_, wp))| distance(at, *wp)).map(|(&guid, &(_, wp))| (guid, wp))
    };
    let at = seat.position().unwrap();
    let (root, route, name) = if distance(at, cell(SERIES_PORTAL_ARRIVAL)) <= distance(at, cell(LIVE_TOWN_START)) {
        (SERIES_PORTAL_ARRIVAL, SERIES_ARRIVAL_TO_WAYPOINT, "arrival")
    } else {
        (LIVE_TOWN_START, SERIES_START_TO_WAYPOINT, "start")
    };
    seat.order = None;
    if !walk(seat, std::iter::once(root).chain(route.iter().copied())) {
        steps.push(format!("STOP: the {name} route to the waypoint stalled: {}", seat.summary()));
        return None;
    }
    let mut menu: Option<u32> = None;
    let mut attempt = 0;
    let opened = until(seat, SERIES_BUDGET, |seat| {
        if let Some(guid) = seat.waypoint_menus.last() {
            menu = Some(*guid);
            return true;
        }
        if let Some((guid, _)) = waypoint_at(seat)
            && attempt % 10 == 0
        {
            seat.send(&interact_object(guid));
        }
        attempt += 1;
        false
    });
    let Some(waypoint) = menu.filter(|_| opened) else {
        steps.push(format!("STOP: no town waypoint menu: {}", seat.summary()));
        return None;
    };
    steps.push(format!("town waypoint {waypoint} menu at {:?} ({name} route)", seat.position()));
    Some(waypoint)
}

fn warps(seat: &Seat) -> usize {
    seat.samples.iter().filter(|s| matches!(s, Sample::Warp(_))).count()
}

/// Sends the 0x49 to `level` and exchanges until the seat has warped into it.
fn take_waypoint(seat: &mut Seat, waypoint: u32, level: u8) -> bool {
    let mut take = vec![0x49];
    take.extend_from_slice(&waypoint.to_le_bytes());
    take.extend_from_slice(&u32::from(level).to_le_bytes());
    let warps_before = warps(seat);
    seat.send(&take);
    until(seat, SERIES_BUDGET, |seat| warps(seat) > warps_before && seat.areas.contains(&level))
}

/// Take the waypoint to the Dark Wood, then idle while the arrival rooms
/// populate. Compare monster and object additions.
fn dark_wood_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    for _ in 0..10 {
        exchange_one(seat);
    }
    let Some(waypoint) = open_town_waypoint(seat, data, steps) else { return };
    if !take_waypoint(seat, waypoint, DARK_WOOD) {
        steps.push(format!("STOP: the waypoint did not take the woodsman: {}", seat.summary()));
        return;
    }
    for _ in 0..60 {
        exchange_one(seat);
    }
    steps.push(format!(
        "waypoint to the Dark Wood: at {:?}, areas {:?}, {} monsters, {} objects",
        seat.position(),
        seat.areas,
        seat.monsters.len(),
        seat.objects.len()
    ));
}

fn walker_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    for _ in 0..10 {
        exchange_one(seat);
    }
    // 1. Into the Blood Moor (level entry 1 -> 2).
    if !walk(seat, LIVE_ROUTE[..LIVE_ROUTE_MOOR_FROM + 3].iter().copied()) {
        steps.push(format!("STOP: route not walked: {}", seat.summary()));
        return;
    }
    for _ in 0..10 {
        exchange_one(seat);
    }
    steps.push(format!("in the Blood Moor at {:?}, areas {:?}", seat.position(), seat.areas));
    // 2. The stored Town Portal scroll (0x20) at the own position.
    let Some(scroll) = seat.owned.iter().find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::Stored).map(|(&g, _)| g) else {
        steps.push(format!("STOP: no stored scroll: {}", seat.summary()));
        return;
    };
    let cast_at = seat.position().unwrap();
    let known: BTreeSet<u32> = seat.objects.keys().copied().collect();
    seat.send(&use_item_at(scroll, cast_at));
    let mut field = None;
    until(seat, SERIES_BUDGET, |seat| {
        field = seat
            .objects
            .iter()
            .find(|(guid, (class, at))| *class == TOWN_PORTAL && !known.contains(guid) && !in_town(*at))
            .map(|(&guid, &(_, at))| (guid, at));
        field.is_some()
    });
    for _ in 0..10 {
        exchange_one(seat);
    }
    let Some(field) = field else {
        steps.push(format!("STOP: no field portal: {}", seat.summary()));
        return;
    };
    steps.push(format!("scroll {scroll} cast at {cast_at:?}: field portal {field:?}"));
    // 3. Through the field portal into the town (level entry 2 -> 1 by portal).
    let before = warps(seat);
    if !until(seat, SERIES_BUDGET, |seat| {
        if warps(seat) > before {
            return true;
        }
        if seat.exchanges % 15 == 0 {
            seat.send(&interact_object(field.0));
        }
        false
    }) {
        steps.push(format!("STOP: the field portal did not take the walker: {}", seat.summary()));
        return;
    }
    for _ in 0..20 {
        exchange_one(seat);
    }
    steps.push(format!("portal to town: at {:?}, 0x91 frames {}", seat.position(), seat.npc_intros.len()));
    // 4. The town waypoint to the Cold Plains (0x49).
    let Some(waypoint) = open_town_waypoint(seat, data, steps) else { return };
    if !take_waypoint(seat, waypoint, COLD_PLAINS) {
        steps.push(format!("STOP: the waypoint did not take the walker: {}", seat.summary()));
        return;
    }
    for _ in 0..30 {
        exchange_one(seat);
    }
    steps.push(format!("waypoint to the Cold Plains: at {:?}, areas {:?}", seat.position(), seat.areas));
    // 5. The belt Town Portal scroll (0x26) in the Cold Plains.
    let Some(belt) = seat.owned.iter().find(|(_, (code, mode))| code == b"tsc " && *mode == ItemMode::InBelt).map(|(&g, _)| g) else {
        steps.push(format!("STOP: no belt scroll: {}", seat.summary()));
        return;
    };
    let known: BTreeSet<u32> = seat.objects.keys().copied().collect();
    seat.send(&use_belt(belt));
    let found = until(seat, SERIES_BUDGET, |seat| {
        seat.objects.iter().any(|(guid, (class, _))| *class == TOWN_PORTAL && !known.contains(guid))
    });
    for _ in 0..20 {
        exchange_one(seat);
    }
    steps.push(format!("belt scroll {belt}: new portal {found}"));
}

fn interact_warp(guid: u32) -> Vec<u8> {
    let mut command = vec![0x13];
    command.extend_from_slice(&UNIT_WARP.to_le_bytes());
    command.extend_from_slice(&guid.to_le_bytes());
    command
}

/// Takes the known warp unit nearest `near` whose class passes `class`: 0x13 every 15
/// exchanges until a teleporting 0x15 lands the seat in `level`. Its GUID and class.
fn take_stairs(seat: &mut Seat, near: [i32; 2], class: impl Fn(u8) -> bool, level: u8) -> Result<(u32, u8), String> {
    let Some((guid, (warp_class, at))) = seat
        .warps
        .iter()
        .filter(|(_, (c, _))| class(*c))
        .min_by_key(|(_, (_, at))| distance(near, *at))
        .map(|(&g, &w)| (g, w))
    else {
        return Err(format!("no warp unit known near {near:?}: {:?}", seat.warps));
    };
    let before = warps(seat);
    let mut attempt = 0;
    let taken = until(seat, SERIES_BUDGET, |seat| {
        if warps(seat) > before && seat.areas.contains(&level) {
            return true;
        }
        if attempt % 15 == 0 {
            seat.send(&interact_warp(guid));
        }
        attempt += 1;
        false
    });
    if taken {
        Ok((guid, warp_class))
    } else {
        Err(format!("the warp {guid} (class {warp_class}, at {at:?}) did not take the seat into level {level}: {}", seat.summary()))
    }
}

/// Follow `SERIES_START_TO_DEN` from the Blood Moor and use 0x13 to enter
/// the Den. Take its class-4 exit back to the Blood Moor.
fn stairs_script(seat: &mut Seat, _data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}", seat.position()));
    for _ in 0..10 {
        exchange_one(seat);
    }
    if !walk(seat, SERIES_START_TO_DEN.iter().copied()) {
        steps.push(format!("STOP: the Den route stalled: {}", seat.summary()));
        return;
    }
    steps.push(format!("at the Den entrance {:?}, warps {:?}", seat.position(), seat.warps));
    let entrance = match take_stairs(seat, cell(SERIES_DEN_WARP), |class| class <= 3, DEN_OF_EVIL) {
        Ok(taken) => taken,
        Err(why) => return steps.push(format!("STOP: {why}")),
    };
    for _ in 0..30 {
        exchange_one(seat);
    }
    steps.push(format!("stairs {entrance:?} into the Den of Evil: at {:?}, areas {:?}, {} monsters", seat.position(), seat.areas, seat.monsters.len()));
    let here = seat.position().unwrap();
    let exit = match take_stairs(seat, here, |class| class == 4, BLOOD_MOOR) {
        Ok(taken) => taken,
        Err(why) => return steps.push(format!("STOP: {why}")),
    };
    for _ in 0..30 {
        exchange_one(seat);
    }
    steps.push(format!("stairs {exit:?} back to the Blood Moor: at {:?}", seat.position()));
}

/// Join with Den of Evil and Andariel complete. Check the quest output,
/// then take the town waypoint to Lut Gholein (0x49).
fn act_travel_script(seat: &mut Seat, data: &Path, steps: &mut Vec<String>) {
    until_ready(&mut [&mut *seat]);
    steps.push(format!("ready at {:?}, join ops {:02x?}", seat.position(), seat.join_ops));
    for _ in 0..10 {
        exchange_one(seat);
    }
    let Some(waypoint) = open_town_waypoint(seat, data, steps) else { return };
    if !take_waypoint(seat, waypoint, LUT_GHOLEIN) {
        steps.push(format!("STOP: the waypoint did not take the traveller to Lut Gholein: {}", seat.summary()));
        return;
    }
    for _ in 0..40 {
        exchange_one(seat);
    }
    steps.push(format!("waypoint to Lut Gholein: at {:?}, areas {:?}, {} objects", seat.position(), seat.areas, seat.objects.len()));
}

fn scenarios(data: &Path) -> Vec<Scenario> {
    let tables = item_tables(data);
    let mut hire = with_npc_intros(live_save(HIRELING_HERO, ALPHA_STATS, &[], &tables), 0x14);
    hire[0xaf..0xbf].copy_from_slice(&HIRELING_RECORD);
    // An expansion save with a hireling needs its item list immediately after
    // the corpse block's `jf`. A missing list fails the load with 0x16, sent
    // as 0xB4 reason 0x0A.
    let jf = hire.windows(4).rposition(|window| window == b"jfkf").expect("the expansion tail") + 2;
    hire.splice(jf..jf, *b"JM\0\0");
    finalize_character_save(&mut hire);
    let mut walker = with_npc_intros(
        live_save(WALKER, ALPHA_STATS, &[belt_potion(0), town_portal_scroll(0, 0), belt_town_portal_scroll(1)], &tables),
        0x14,
    );
    assert_eq!(&walker[WAYPOINT_NORMAL_BITS - 2..WAYPOINT_NORMAL_BITS], &[0x02, 0x01]);
    for level in [1, 3] {
        let id = waypoint_id(data, level);
        walker[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut walker);
    let mut woodsman = with_npc_intros(live_save(WOODSMAN, ALPHA_STATS, &[], &tables), 0x14);
    for level in [1, usize::from(DARK_WOOD)] {
        let id = waypoint_id(data, level);
        woodsman[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut woodsman);
    let stairs = with_npc_intros(live_save(STAIR_WALKER, STAIR_STATS, &[], &tables), 0x14);
    let mut traveller = with_npc_intros(live_save(ACT_TRAVELLER, ALPHA_STATS, &[], &tables), 0x14);
    traveller[QUEST_RECORD + 2 * QUEST_DEN] |= 1;
    traveller[QUEST_RECORD + 2 * QUEST_ANDARIEL] |= 1;
    for level in [1, usize::from(LUT_GHOLEIN)] {
        let id = waypoint_id(data, level);
        traveller[WAYPOINT_NORMAL_BITS + usize::from(id / 8)] |= 1 << (id % 8);
    }
    finalize_character_save(&mut traveller);
    vec![
        Scenario { name: "hireling-join", character: HIRELING_HERO, save: hire, script: hireling_script },
        Scenario { name: "walker", character: WALKER, save: walker, script: walker_script },
        Scenario { name: "dark-wood", character: WOODSMAN, save: woodsman, script: dark_wood_script },
        Scenario { name: "stairs", character: STAIR_WALKER, save: stairs, script: stairs_script },
        Scenario { name: "act-travel", character: ACT_TRAVELLER, save: traveller, script: act_travel_script },
    ]
}

/// Drives `scenario` through a recording proxy to `target` and returns the recorded series.
fn drive(scenario: &Scenario, target: SocketAddr, data: &Path) -> (Vec<Chunk>, Vec<String>) {
    let recorder = record_through(target);
    let mut steps = Vec::new();
    // A failing step still yields the series recorded so far; the panic text becomes the last step.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let socket = TcpStream::connect_timeout(&recorder.listen, SOCKET_TIMEOUT).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        let mut wire = Inbound::new(socket);
        let mut greeting = [0; 2];
        wire.read_exact(&mut greeting).unwrap();
        wire.apply_compression_info(&greeting, &mut Vec::new());
        steps.push(format!("greeting {greeting:02x?}"));
        logon_with_token(&mut wire, scenario.character, SERIES_TOKEN);
        let mut seat = Seat::new(scenario.character.name, wire);
        // GameFlags, GameLoading, LoadSuccessful: read as ordinary frames.
        for _ in 0..3 {
            let frame = next_frame(&mut seat.wire).expect("the logon reply");
            steps.push(format!("logon reply {:02x?}", &frame[..frame.len().min(8)]));
            seat.handle(&frame);
        }
        send_join_act(&mut seat.wire);
        (scenario.script)(&mut seat, data, &mut steps);
        let tail = leave_quietly(&mut seat);
        steps.push(format!("leave: {tail:02x?}"));
    }));
    if let Err(panic) = outcome {
        let text = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_default();
        steps.push(format!("PANIC: {text}"));
    }
    for step in &steps {
        eprintln!("[{}] {step}", scenario.name);
    }
    (recorder.done.join().unwrap(), steps)
}

fn start_rust(scenario: &Scenario, data: &Path, dir: &Path) -> (Host, SocketAddr) {
    let cap = dir.join(format!("{}-rust", scenario.name));
    fs::create_dir_all(&cap).unwrap();
    let save = cap.join(format!("{}.d2s", scenario.character.name));
    fs::write(&save, &scenario.save).unwrap();
    let tables = item_tables(data);
    let peer = cap.join(format!("{}.d2s", IDLE_PEER.name));
    fs::write(&peer, live_save(IDLE_PEER, ALPHA_STATS, &[], &tables)).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    command
        .args(["serve-character", "--live-world", "--huffman", "--data-dir"])
        .arg(data)
        .arg("--save")
        .arg(&save)
        .arg("--peer-save")
        .arg(&peer)
        .args(["--game-hash", &GAME_HASH.to_string(), "--game-token", &SERIES_TOKEN.to_string()])
        .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed", &SERIES_SEED.to_string()])
        .env("D2_POP_TRACE", cap.join("population.txt"))
        .stdin(Stdio::piped());
    let _ = fs::remove_file(cap.join("population.txt"));
    Host::spawn(command)
}

fn compare(report: &mut String, name: &str, expected: &[Msg], rust: &[Msg]) -> BTreeMap<String, bool> {
    let (expected, rust) = (normalise(expected), normalise(rust));
    let _ = writeln!(report, "## {name}\n");
    let mut verdicts = BTreeMap::new();
    let _ = writeln!(report, "client messages:");
    let client = |list: &[Msg]| list.iter().filter(|m| m.c2s).cloned().collect::<Vec<_>>();
    verdicts.insert("client".to_owned(), compare_lists(report, "all client messages", &client(&expected), &client(&rust), 4));
    let _ = writeln!(report, "\nrow views:");
    for ((title, a), (_, b)) in row_views(&expected).into_iter().zip(row_views(&rust)) {
        verdicts.insert(title.to_owned(), compare_lists(report, title, &a, &b, 6));
    }
    let _ = writeln!(report, "\nsegments:");
    let (sa, sb) = (segments(&expected), segments(&rust));
    for (a, b) in sa.iter().zip(&sb) {
        let title = if a.label == b.label { a.label.clone() } else { format!("{} / {}", a.label, b.label) };
        compare_lists(report, &title, &a.messages, &b.messages, 3);
    }
    if sa.len() != sb.len() {
        let _ = writeln!(report, "  segment counts differ: expected {}, rust {}", sa.len(), sb.len());
    }
    let _ = writeln!(report, "\nopcode counts (direction, opcode: expected / rust), differing only:");
    let (ca, cb) = (opcode_counts(&expected), opcode_counts(&rust));
    let keys: BTreeSet<_> = ca.keys().chain(cb.keys()).copied().collect();
    for key in keys {
        let (x, y) = (ca.get(&key).copied().unwrap_or(0), cb.get(&key).copied().unwrap_or(0));
        if x != y {
            let _ = writeln!(report, "  {} {:02x}: {x} / {y}", if key.0 { "C>S" } else { "S>C" }, key.1);
        }
    }
    let _ = writeln!(report);
    verdicts
}

#[test]
#[ignore = "requires installed Legacy Diablo II data and the expected series (D2_SERVER_EXPECTED_SERIES)"]
fn rust_streams_match_the_expected_series() {
    let Some(data) = env::var_os("D2_SERVER_TEST_DATA") else {
        eprintln!("series comparison: D2_SERVER_TEST_DATA unset, skipped");
        return;
    };
    let data = PathBuf::from(data);
    let Some(expected_dir) = env::var_os("D2_SERVER_EXPECTED_SERIES").map(PathBuf::from) else {
        eprintln!("series comparison: D2_SERVER_EXPECTED_SERIES unset, skipped");
        return;
    };
    let out = env::var_os("D2_SERVER_SERIES_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| env::temp_dir().join(format!("series-{}", std::process::id())));
    fs::create_dir_all(&out).unwrap();
    let mut report = format!(
        "# series comparison

seed {SERIES_SEED}, token {SERIES_TOKEN}; normalisation N1 (0x6D/0x8F dropped), N2 (0x22 bytes 2, 10), N3 (count-1 0x27 bytes 7, 9, 12..40), N4 (0x82 name bytes after the NUL)

"
    );
    let mut failures = Vec::new();
    // D2_SERVER_SERIES_SCENARIOS: a comma list of scenario names to run (default: all).
    let only = env::var("D2_SERVER_SERIES_SCENARIOS").ok();
    for scenario in scenarios(&data) {
        if only.as_deref().is_some_and(|only| !only.split(',').any(|name| name == scenario.name)) {
            continue;
        }
        fs::write(out.join(format!("{}.d2s", scenario.name)), &scenario.save).unwrap();
        let expected_path = expected_dir.join(format!("{}.expected.d2series", scenario.name));
        let (server, address) = start_rust(&scenario, &data, &out);
        let (chunks, rust_steps) = drive(&scenario, address, &data);
        stop(server, scenario.name);
        let rust_path = out.join(format!("{}.rust.d2series", scenario.name));
        write_series(&rust_path, &chunks);

        let expected = messages(&read_series(&expected_path));
        let rust = messages(&read_series(&rust_path));
        dump(&out.join(format!("{}.expected.txt", scenario.name)), &expected);
        dump(&out.join(format!("{}.rust.txt", scenario.name)), &rust);
        let _ = writeln!(report, "expected series ({}): {}", scenario.name, expected_path.display());
        let _ = writeln!(report, "rust steps ({}):", scenario.name);
        for step in &rust_steps {
            let _ = writeln!(report, "  {step}");
        }
        let verdicts = compare(&mut report, scenario.name, &expected, &rust);
        for (view, equal) in verdicts {
            if !equal {
                failures.push(format!("{}: {view}", scenario.name));
            }
        }
    }
    fs::write(out.join("report.md"), &report).unwrap();
    eprintln!("{report}");
    eprintln!("series output: {}", out.display());
    eprintln!("series differing views: {failures:#?}");
}

#[test]
fn series_decoding_places_client_messages_after_complete_server_frames() {
    // A raw (mode 0) stream: greeting, a 0x02 (LoadSuccessful), then the client's 0x6B, then 0x04.
    let chunks = vec![
        Chunk { c2s: false, micros: 0, bytes: vec![0xaf, 0x00] },
        Chunk { c2s: false, micros: 1, bytes: vec![0x02] },
        Chunk { c2s: true, micros: 2, bytes: vec![0x6b, 0x6d, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12] },
        Chunk { c2s: false, micros: 3, bytes: vec![0x04] },
    ];
    let list = messages(&chunks);
    let shape: Vec<(bool, u8)> = list.iter().map(|m| (m.c2s, m.bytes[0])).collect();
    assert_eq!(shape, [(false, 0xaf), (false, 0x02), (true, 0x6b), (true, 0x6d), (false, 0x04)]);
    assert_eq!(normalise(&list).len(), 4);
    let mut skill = vec![0x22, 0, 0xee, 1, 0, 0, 0, 0xdb, 0, 2, 0xee, 0];
    let mut info = vec![0x27, 1, 1, 0, 0, 0, 1, 0x55, 3, 0x76, 0x7c, 0x0d];
    info.extend([0xa5; 28]);
    let masked = normalise(&[Msg { c2s: false, bytes: skill.clone() }, Msg { c2s: false, bytes: info.clone() }]);
    (skill[2], skill[10]) = (0, 0);
    (info[7], info[9]) = (0, 0);
    info[12..].fill(0);
    assert_eq!(masked[0].bytes, skill);
    assert_eq!(masked[1].bytes, info);
    // N4: the walker's expected 0x82.
    let mut owner = vec![0x82, 1, 0, 0, 0];
    owner.extend(b"CapWalker\0\xb1\x0c\x00\x83\xb1\x0c");
    owner.extend([0x1d, 0, 0, 0, 0x1e, 0, 0, 0]);
    let masked = normalise(&[Msg { c2s: false, bytes: owner.clone() }]);
    owner[15..21].fill(0);
    assert_eq!(masked[0].bytes, owner);
    let a: Vec<u8> = b"abcxdef".to_vec();
    let b: Vec<u8> = b"abydef".to_vec();
    let edits = diff(&a, &b, 10).unwrap();
    let same = edits.iter().filter(|e| matches!(e, Edit::Same(..))).count();
    assert_eq!(same, 5);
}

#[path = "realm_live_world_skill_series.rs"]
mod skill_series;
/// The act travel, red portal, gambling and pickup scenarios share this harness.
#[path = "realm_live_world_act_series.rs"]
mod act_series;
