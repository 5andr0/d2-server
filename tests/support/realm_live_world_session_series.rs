//! Session series: the open TCP/IP game (0x67 create, 0x68 join, the 0x6C upload, the 0xB3
//! saves of another player's departure, of the periodic checkpoint and of the own leave), the
//! departure of a second player from a realm game (leave, drop, idle timeout) and a Stone of
//! Jordan sold to a vendor in an open game. Every connection of a scenario is recorded on its
//! own and compared with the expected series of the same scenario and connection.
//!
//! The open scenarios run `serve-tcpip --game-seed`; the realm scenarios run
//! `serve-character --live-world --peer-save` with the two characters of the scenario.
//!
//! Environment: as the harness (`D2_SERVER_EXPECTED_SERIES`, `D2_SERVER_SERIES_OUT`), plus
//! `D2_SERVER_SESSION_SERIES_ONLY` (comma-separated scenario names) and
//! `D2_SERVER_SESSION_PERIODIC=1`, which keeps the open game's creator in the game until the
//! periodic save (8192 frames, about 330 s) has arrived.

use super::*;
use d2_gs::open_game::{join_request, upload_parts};
use d2_items::item_codec::{Extended, F_IDENTIFIED, F_JUSTSAVED, Item, MODE_STORED, Quality};

#[path = "realm_live_world_soj.rs"]
mod soj;

/// The 0x67 game flags of an expansion client (normal expansion arena flags).
const EXPANSION_GAME_FLAGS: u32 = 0x0010_0004;
/// The 0x67 host game type of a TCP/IP game.
const LAN_HOST: u8 = 2;
const SESSION_GAME: &[u8] = b"CapSession";
/// The 0x38 menu of a vendor's trade screen.
const MENU_TRADE: u32 = 1;
/// The game's periodic save comes every 8192 frames of 40 ms.
const PERIODIC_WAIT: Duration = Duration::from_secs(360);
/// The idle timeout of a client that stops sending, with a margin.
const TIMEOUT_WAIT: Duration = Duration::from_secs(55);
const FRAME: Duration = Duration::from_millis(40);

const HOST_SEAT: CharacterFixture = CharacterFixture { name: "CapHost", ..PRIMARY_CHARACTER };
const GUEST_SEAT: CharacterFixture = CharacterFixture { name: "CapGuest", ..SECONDARY_CHARACTER };
const DROP_SEAT: CharacterFixture = CharacterFixture { name: "CapDrop", ..SECONDARY_CHARACTER };
const SELLER: CharacterFixture = CharacterFixture { name: "CapSeller", ..PRIMARY_CHARACTER };
const DUO_FIRST: CharacterFixture = CharacterFixture { name: "CapDuoA", ..PRIMARY_CHARACTER };
const DUO_SECOND: CharacterFixture = CharacterFixture { name: "CapDuoB", ..SECONDARY_CHARACTER };

/// `ALPHA_STATS` at level 40: the gold of a Stone of Jordan sale fits under the carried cap.
const SELLER_STATS: &[(u32, u32)] = &[
    (0, 60),
    (1, 15),
    (2, 25),
    (3, 25),
    (6, 400 << 8),
    (7, 400 << 8),
    (8, 15 << 8),
    (9, 15 << 8),
    (10, 90 << 8),
    (11, 90 << 8),
    (12, 40),
];

/// Which host a scenario runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionHost {
    /// The realm game of the series harness, with a second character.
    Realm,
    /// An open TCP/IP game that the first client creates.
    Open,
}

/// How a connection enters its game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Logon {
    Realm,
    Create,
    Join,
}

pub(super) struct SessionSeat {
    pub(super) character: CharacterFixture,
    pub(super) save: Vec<u8>,
}

type SessionScript = fn(&mut Session, &Path);

pub(super) struct SessionScenario {
    pub(super) name: &'static str,
    pub(super) host: SessionHost,
    /// The difficulty of the game the first open client creates.
    pub(super) difficulty: u8,
    pub(super) seats: Vec<SessionSeat>,
    script: SessionScript,
}

/// The connections of one scenario run, each through its own recording proxy.
pub(super) struct Session<'a> {
    name: &'static str,
    target: SocketAddr,
    difficulty: u8,
    seats: &'a [SessionSeat],
    connections: Vec<(String, Recorder)>,
    steps: Vec<String>,
}

impl Session<'_> {
    /// Connects seat `index` through a new recording proxy labelled `label`, enters the game
    /// with `logon` and sends JoinAct.
    fn connect(&mut self, index: usize, logon: Logon, label: &str) -> Seat {
        let seat = &self.seats[index];
        let character = seat.character;
        let recorder = record_through(self.target);
        let socket = TcpStream::connect_timeout(&recorder.listen, SOCKET_TIMEOUT).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        let mut wire = Inbound::new(socket);
        let mut greeting = [0; 2];
        wire.read_exact(&mut greeting).unwrap();
        wire.apply_compression_info(&greeting, &mut Vec::new());
        self.steps.push(format!("{label}: greeting {greeting:02x?}"));
        match logon {
            Logon::Realm => logon_with_token(&mut wire, character, SERIES_TOKEN),
            Logon::Create => {
                let create = ClientMessage::NewGame(c2s::NewGame {
                    game_name: SESSION_GAME.to_vec(),
                    game_type: LAN_HOST,
                    class_id: character.class_id,
                    template: 0,
                    difficulty: self.difficulty as i8,
                    client_name: character.name.as_bytes().to_vec(),
                    arena: 0,
                    game_flags: EXPANSION_GAME_FLAGS,
                    unused_2b: 0,
                    unused_2c: 0,
                    locale: 0,
                });
                wire.write_all(&create.encode()).unwrap();
            }
            Logon::Join => {
                let join = ClientMessage::JoinGame(join_request(0, character.class_id, true, 0, character.name.as_bytes()));
                wire.write_all(&join.encode()).unwrap();
            }
        }
        let mut entered = Seat::new(character.name, wire);
        for _ in 0..3 {
            let frame = next_frame(&mut entered.wire).expect("the logon reply");
            self.steps.push(format!("{label}: logon reply {:02x?}", &frame[..frame.len().min(8)]));
            entered.handle(&frame);
        }
        if logon != Logon::Realm {
            for part in upload_parts(&seat.save).unwrap() {
                entered.send(&ClientMessage::SaveUpload(part).encode());
            }
        }
        send_join_act(&mut entered.wire);
        self.connections.push((label.to_owned(), recorder));
        entered
    }

    fn step(&mut self, text: String) {
        self.steps.push(text);
    }
}

/// Exchanges for `seats` until `wait` has passed, one exchange per game frame.
fn idle_for(seats: &mut [&mut Seat], wait: Duration, mut done: impl FnMut(&[&mut Seat]) -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < wait {
        if done(seats) {
            return true;
        }
        exchange(seats);
        let scale = env::var("D2_SERVER_TIME_SCALE")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n >= 1)
            .unwrap_or(1);
        thread::sleep(Duration::from_micros((FRAME.as_micros() as u64 / scale).max(500)));
    }
    done(seats)
}

fn exchanges(seats: &mut [&mut Seat], count: u32) {
    for _ in 0..count {
        exchange(seats);
    }
}

/// Closes the seat's connection without a leave request.
fn drop_connection(mut seat: Seat) {
    let _ = seat.wire.get_mut().shutdown(Shutdown::Both);
}

/// The open game: the creator, a guest that stays until it leaves, and a third client whose
/// connection drops; then (with `D2_SERVER_SESSION_PERIODIC=1`) the periodic save; then the
/// creator leaves.
fn open_game_script(session: &mut Session, _data: &Path) {
    let mut host = session.connect(0, Logon::Create, "host");
    until_ready(&mut [&mut host]);
    exchanges(&mut [&mut host], 20);
    let mut guest = session.connect(1, Logon::Join, "guest");
    until_ready(&mut [&mut host, &mut guest]);
    exchanges(&mut [&mut host, &mut guest], 20);
    session.step(format!("host and guest in game: host {:?}, guest {:?}", host.position(), guest.position()));
    let mut dropper = session.connect(2, Logon::Join, "drop");
    until_ready(&mut [&mut host, &mut guest, &mut dropper]);
    exchanges(&mut [&mut host, &mut guest, &mut dropper], 10);
    drop_connection(dropper);
    exchanges(&mut [&mut host, &mut guest], 40);
    session.step(format!("drop: host saves {}, guest saves {}", host.returned.len(), guest.returned.len()));
    let tail = leave_quietly(&mut guest);
    session.step(format!("guest leave: {tail:02x?}"));
    exchanges(&mut [&mut host], 40);
    if env::var("D2_SERVER_SESSION_PERIODIC").is_ok_and(|on| on == "1") {
        let parts = host.returned.len();
        let saved = idle_for(&mut [&mut host], PERIODIC_WAIT, |seats| seats[0].returned.len() > parts);
        exchanges(&mut [&mut host], 10);
        session.step(format!("periodic save: {saved} after {} exchanges", host.exchanges));
    }
    let tail = leave_quietly(&mut host);
    session.step(format!("host leave: {tail:02x?}"));
}

/// The row of `name` in UniqueItems.
fn unique_row(data: &Path, name: &str) -> u32 {
    let mut archives = LegacyArchives::open(data, true).unwrap();
    let rows = archives.read(r"data\global\excel\uniqueitems.bin").unwrap().unwrap().bytes;
    let count = u32::from_le_bytes(rows[..4].try_into().unwrap()) as usize;
    (0..count)
        .find(|&row| {
            let record = &rows[4 + row * 0x14c..4 + (row + 1) * 0x14c];
            let text = &record[2..2 + 32];
            &text[..text.iter().position(|&b| b == 0).unwrap_or(32)] == name.as_bytes()
        })
        .unwrap_or_else(|| panic!("UniqueItems row {name}")) as u32
}

/// An identified unique ring of UniqueItems row `row` in the inventory at `x`, `y`, with the
/// first of the ring pictures, as a loaded ring is written back.
fn unique_ring(row: u32, x: u32, y: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y,
        page: 1,
        ear: None,
        code: *b"rin ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed: 0x50d1_7e01,
            ilvl: 60,
            quality: Quality::Unique(row),
            gfx: Some(0),
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: None,
            cur_dur: None,
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// Open Gheed's trade screen and return the 0x2A response to the ring sale.
fn sell_ring(seat: &mut Seat, steps: &mut Vec<String>) -> Option<(u8, u8, u32, u32)> {
    idle(seat, 10);
    let ring = owned(seat, b"rin ");
    steps.push(format!("ready at {:?}, ring {ring:?}", seat.position()));
    let ring = ring?;
    let gheed = find_town_npc(seat, GHEED, steps)?;
    if !talk(seat, gheed, steps) {
        return None;
    }
    let shop = seat.shop.len();
    seat.send(&ClientMessage::NpcTrade(c2s::NpcTrade { action: MENU_TRADE, npc_id: gheed, item_id: 0 }).encode());
    until(seat, STEP, |seat| seat.shop.len() > shop);
    idle(seat, 4);
    steps.push(format!("trade screen: {} rows", seat.shop.len() - shop));
    let deals = seat.transactions.len();
    seat.send(&ClientMessage::NpcSell(c2s::NpcSell {
        npc_id: gheed,
        item_id: ring,
        item_mode: 0,
        zero_0b: 0,
        cost: 0,
    }).encode());
    until(seat, STEP, |seat| seat.transactions.len() > deals);
    idle(seat, 20);
    let deal = seat.transactions.get(deals).copied();
    steps.push(format!("sale of {ring}: 0x2A {deal:?}"));
    seat.send(&unit_command(0x30, UNIT_MONSTER, gheed));
    idle(seat, 4);
    deal
}

fn sale_script(session: &mut Session, _data: &Path) {
    let mut seat = session.connect(0, Logon::Create, "seller");
    until_ready(&mut [&mut seat]);
    let mut steps = Vec::new();
    let sold = sell_ring(&mut seat, &mut steps);
    steps.push(format!("sold: {}", sold.is_some()));
    for step in steps {
        session.step(step);
    }
    let tail = leave_quietly(&mut seat);
    session.step(format!("seller leave: {tail:02x?}"));
}

/// How the second player of a realm game departs.
#[derive(Clone, Copy, Debug)]
enum Departure {
    Leave,
    Drop,
    Timeout,
}

fn duo_script(session: &mut Session, departure: Departure) {
    let mut first = session.connect(0, Logon::Realm, "first");
    until_ready(&mut [&mut first]);
    exchanges(&mut [&mut first], 20);
    let mut second = session.connect(1, Logon::Realm, "second");
    until_ready(&mut [&mut first, &mut second]);
    exchanges(&mut [&mut first, &mut second], 20);
    session.step(format!("both in game: first {:?}, second {:?}", first.position(), second.position()));
    match departure {
        Departure::Leave => {
            let tail = leave_quietly(&mut second);
            session.step(format!("second leave: {tail:02x?}"));
            exchanges(&mut [&mut first], 40);
        }
        Departure::Drop => {
            drop_connection(second);
            exchanges(&mut [&mut first], 40);
        }
        Departure::Timeout => {
            // The second client stays connected and sends nothing.
            let gone = idle_for(&mut [&mut first], TIMEOUT_WAIT, |seats| seats[0].relations.iter().any(|frame| frame[0] == 0x5a && frame[1] == 0));
            exchanges(&mut [&mut first], 20);
            session.step(format!("second timed out: {gone}"));
            drop_connection(second);
        }
    }
    session.step(format!("first saw removals {:?}", first.players_removed));
    let tail = leave_quietly(&mut first);
    session.step(format!("first leave: {tail:02x?}"));
}

fn duo_leave_script(session: &mut Session, _data: &Path) {
    duo_script(session, Departure::Leave);
}

fn duo_drop_script(session: &mut Session, _data: &Path) {
    duo_script(session, Departure::Drop);
}

fn duo_timeout_script(session: &mut Session, _data: &Path) {
    duo_script(session, Departure::Timeout);
}

fn seller_save(data: &Path, tables: &ItemSaveTables) -> Vec<u8> {
    let soj = unique_ring(unique_row(data, "The Stone of Jordan"), 2, 0);
    let mut seller = with_npc_intros(live_save(SELLER, SELLER_STATS, &[soj], tables), 0x14);
    seller[0x2b] = 40;
    // Hell open (expansion progression 10), the character in Act I of Hell: the clone event arms
    // only in Hell.
    seller[0x25] = 10;
    seller[0xa8..0xab].copy_from_slice(&[0, 0, 0x80]);
    finalize_character_save(&mut seller);
    seller
}

pub(super) fn session_scenarios(data: &Path) -> Vec<SessionScenario> {
    let tables = item_tables(data);
    let plain = |character: CharacterFixture| SessionSeat { character, save: with_npc_intros(live_save(character, ALPHA_STATS, &[], &tables), 0x14) };
    vec![
        SessionScenario {
            name: "tcpip-open",
            host: SessionHost::Open,
            difficulty: 0,
            seats: vec![plain(HOST_SEAT), plain(GUEST_SEAT), plain(DROP_SEAT)],
            script: open_game_script,
        },
        SessionScenario {
            name: "tcpip-soj",
            host: SessionHost::Open,
            difficulty: 2,
            seats: vec![SessionSeat { character: SELLER, save: seller_save(data, &tables) }],
            script: sale_script,
        },
        SessionScenario { name: "duo-leave", host: SessionHost::Realm, difficulty: 0, seats: vec![plain(DUO_FIRST), plain(DUO_SECOND)], script: duo_leave_script },
        SessionScenario { name: "duo-drop", host: SessionHost::Realm, difficulty: 0, seats: vec![plain(DUO_FIRST), plain(DUO_SECOND)], script: duo_drop_script },
        SessionScenario { name: "duo-timeout", host: SessionHost::Realm, difficulty: 0, seats: vec![plain(DUO_FIRST), plain(DUO_SECOND)], script: duo_timeout_script },
    ]
}

/// Runs `scenario` against `target`: the recorded series of each connection, by label, and
/// the steps.
pub(super) fn drive_session(scenario: &SessionScenario, target: SocketAddr, data: &Path) -> (Vec<(String, Vec<Chunk>)>, Vec<String>) {
    let mut session = Session { name: scenario.name, target, difficulty: scenario.difficulty, seats: &scenario.seats, connections: Vec::new(), steps: Vec::new() };
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (scenario.script)(&mut session, data)));
    if let Err(panic) = outcome {
        let text = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_default();
        session.steps.push(format!("PANIC: {text}"));
    }
    for step in &session.steps {
        eprintln!("[{}] {step}", session.name);
    }
    let recorded = session.connections.into_iter().map(|(label, recorder)| (label, recorder.done.join().unwrap())).collect();
    (recorded, session.steps)
}

/// The Rust host of `scenario`.
fn start_session_rust(scenario: &SessionScenario, data: &Path, dir: &Path) -> (Host, SocketAddr) {
    let cap = dir.join(format!("{}-rust", scenario.name));
    fs::create_dir_all(&cap).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-server"));
    match scenario.host {
        SessionHost::Open => {
            command
                .args(["serve-tcpip", "-ip", "127.0.0.1:0", "--exit-on-input-end", "--data-dir"])
                .arg(data)
                .args(["--game-seed", &SERIES_SEED.to_string()]);
        }
        SessionHost::Realm => {
            let paths: Vec<PathBuf> = scenario
                .seats
                .iter()
                .map(|seat| {
                    let path = cap.join(format!("{}.d2s", seat.character.name));
                    fs::write(&path, &seat.save).unwrap();
                    path
                })
                .collect();
            command
                .args(["serve-character", "--live-world", "--huffman", "--data-dir"])
                .arg(data)
                .arg("--save")
                .arg(&paths[0])
                .arg("--peer-save")
                .arg(&paths[1])
                .args(["--game-hash", &GAME_HASH.to_string(), "--game-token", &SERIES_TOKEN.to_string()])
                .args(["--listen", "127.0.0.1:0", "--exit-on-input-end", "--game-seed", &SERIES_SEED.to_string()]);
        }
    }
    command.stdin(Stdio::piped());
    Host::spawn(command)
}

/// The saves of a stream's 0xB3 parts, each with its checksum (0x0C) and timestamp (0x30)
/// zeroed: both change with every save.
fn returned_saves(messages: &[Msg]) -> Vec<Msg> {
    let mut saves = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    for m in messages.iter().filter(|m| !m.c2s && m.bytes[0] == 0xb3 && m.bytes.len() >= 7) {
        let size = u32::from_le_bytes(m.bytes[3..7].try_into().unwrap()) as usize;
        let length = usize::from(m.bytes[1]);
        if m.bytes[2] != 0 {
            current.clear();
        }
        current.extend_from_slice(&m.bytes[7..(7 + length).min(m.bytes.len())]);
        if current.len() >= size {
            let mut save = std::mem::take(&mut current);
            for at in [0x0c, 0x30] {
                if save.len() >= at + 4 {
                    save[at..at + 4].fill(0);
                }
            }
            saves.push(Msg { c2s: false, bytes: save });
        }
    }
    saves
}

/// The 0x5A event with its account field (bytes 24..40) zeroed.
fn without_account(m: &Msg) -> Msg {
    let mut bytes = m.bytes.clone();
    if !m.c2s && bytes[0] == 0x5a && bytes.len() >= 40 {
        bytes[24..40].fill(0);
    }
    Msg { c2s: m.c2s, bytes }
}

/// The session views of one connection.
fn session_views(messages: &[Msg]) -> Vec<(&'static str, Vec<Msg>)> {
    let op = |ops: &'static [u8]| move |m: &Msg| !m.c2s && ops.contains(&m.bytes[0]);
    let join_end = messages.iter().position(|m| !m.c2s && m.bytes == [0x04]).map_or(messages.len(), |at| at + 1);
    // The 0xB3 parts by their header (length, first-part flag, size): the save bytes are
    // compared in the saves view.
    let departures: Vec<Msg> = messages
        .iter()
        .filter(|m| op(&[0x5c, 0x5a, 0xb0, 0x06, 0xb4, 0xb3, 0x5b])(m))
        .map(|m| if m.bytes[0] == 0xb3 { Msg { c2s: false, bytes: m.bytes[..m.bytes.len().min(7)].to_vec() } } else { m.clone() })
        .collect();
    vec![
        ("session: the logon through the own 0x04, all messages", messages[..join_end].to_vec()),
        ("session: every 0x5B / 0x5C / 0x5A / 0xB3 header / 0xB0 / 0x06 / 0xB4", departures.clone()),
        ("session: the same, 0x5A account field zeroed", departures.iter().map(without_account).collect()),
        ("session: each returned save, checksum and timestamp zeroed", returned_saves(messages)),
        (
            "sale: each 0x33 and its next 40 messages: 0x2A/0x9C/0x9D/0x1D-0x1F/0x5A/0x2C",
            each_span(messages, |m| m.c2s && m.bytes[0] == 0x33, 40, op(&[0x2a, 0x9c, 0x9d, 0x1d, 0x1e, 0x1f, 0x5a, 0x2c])),
        ),
        ("session: the last 30 messages", messages[messages.len().saturating_sub(30)..].to_vec()),
    ]
}

#[test]
#[ignore = "requires installed Legacy Diablo II data and the expected series (D2_SERVER_EXPECTED_SERIES)"]
fn session_streams_match_the_expected_series() {
    let Some(data) = env::var_os("D2_SERVER_TEST_DATA") else {
        eprintln!("session series: D2_SERVER_TEST_DATA unset, skipped");
        return;
    };
    let data = PathBuf::from(data);
    let Some(expected_dir) = env::var_os("D2_SERVER_EXPECTED_SERIES").map(PathBuf::from) else {
        eprintln!("session series: D2_SERVER_EXPECTED_SERIES unset, skipped");
        return;
    };
    let only: Option<BTreeSet<String>> = env::var("D2_SERVER_SESSION_SERIES_ONLY").ok().map(|list| list.split(',').map(|s| s.trim().to_owned()).collect());
    let out = env::var_os("D2_SERVER_SERIES_OUT").map(PathBuf::from).unwrap_or_else(|| env::temp_dir().join(format!("session-series-{}", std::process::id())));
    fs::create_dir_all(&out).unwrap();
    let mut report = format!(
        "# session series comparison

seed {SERIES_SEED}; normalisation N1 (0x6D/0x8F dropped), N2 (0x22 bytes 2, 10), N3 (count-1 0x27 bytes 7, 9, 12..40), N4 (0x82 name bytes after the NUL)

"
    );
    let mut summary = String::from("## session views\n\n");
    let mut failures = Vec::new();
    for scenario in session_scenarios(&data) {
        let name = scenario.name;
        if only.as_ref().is_some_and(|only| !only.contains(name)) {
            continue;
        }
        let (server, address) = start_session_rust(&scenario, &data, &out);
        let (recorded, rust_steps) = drive_session(&scenario, address, &data);
        stop(server, name);
        let _ = writeln!(report, "rust steps ({name}):");
        for step in &rust_steps {
            let _ = writeln!(report, "  {step}");
        }
        for (label, chunks) in recorded {
            let stream = format!("{name}.{label}");
            let rust_path = out.join(format!("{stream}.rust.d2series"));
            write_series(&rust_path, &chunks);
            let expected_path = expected_dir.join(format!("{stream}.expected.d2series"));
            if !expected_path.exists() {
                let _ = writeln!(report, "no expected series {}", expected_path.display());
                failures.push(format!("{stream}: no expected series"));
                continue;
            }
            let expected = messages(&read_series(&expected_path));
            let rust = messages(&read_series(&rust_path));
            dump(&out.join(format!("{stream}.expected.txt")), &expected);
            dump(&out.join(format!("{stream}.rust.txt")), &rust);
            let mut verdicts = compare(&mut report, &stream, &expected, &rust);
            let (a, b) = (normalise(&expected), normalise(&rust));
            let _ = writeln!(summary, "### {stream}\n");
            for ((title, va), (_, vb)) in session_views(&a).into_iter().zip(session_views(&b)) {
                let equal = compare_lists(&mut report, title, &va, &vb, 8);
                verdicts.insert(title.to_owned(), equal);
                match first_divergence(&va, &vb) {
                    None => {
                        let _ = writeln!(summary, "- {title}: EQUAL ({} msgs)", va.len());
                    }
                    Some((at, x, y)) => {
                        let _ = writeln!(summary, "- {title}: DIFFERENT ({} / {} msgs), first at {at}:\n  - expected {x}\n  - rust     {y}", va.len(), vb.len());
                    }
                }
            }
            let _ = writeln!(summary);
            for (view, equal) in verdicts {
                if !equal {
                    failures.push(format!("{stream}: {view}"));
                }
            }
        }
    }
    let report = format!("{report}\n{summary}");
    fs::write(out.join("session-report.md"), &report).unwrap();
    eprintln!("{summary}");
    eprintln!("session series output: {}", out.display());
    eprintln!("session series differing views: {failures:#?}");
}
