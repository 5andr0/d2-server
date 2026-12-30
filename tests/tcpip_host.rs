//! `serve-tcpip` over TCP: several direct clients create, join and leave one open game, upload
//! their characters and get their saves back.
//!
//! The host runs in process on an accelerated clock so the periodic save (every 8192nd game
//! frame) arrives within the test; one test runs the real 40 ms clock. Every client pings like
//! the game client does.

use std::{
    collections::VecDeque,
    env,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use d2_gs::{
    d2r,
    d2gs::Position,
    d2gs_compression::Inbound,
    d2gs_events::GameEvent,
    d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c, s2c_frame_len},
    movement::{MoveCommand, ServerMotion},
    skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget},
    open_game::{self, CLIENT_VERSION, OPEN_GAME_ID, ReturnAssembler, join_request, upload_parts},
    system_error::code,
};
use d2_items::{
    item_codec::{Extended, F_COMPACT, F_IDENTIFIED, F_JUSTSAVED, Item, MODE_BELT, MODE_EQUIP, MODE_STORED, NormalData, Quality, Stat, write_item},
    items::{BodyLoc, ItemBase, ItemLocation, ItemMode, decode_item_bits},
};
use d2_save::{
    item_save::{ItemSaveTables, read_corpse_list, read_item_list},
    save_header::{HEADER_LEN, SaveHeader, checksum},
    save_sections::{CharStat, SKILL_COUNT, encode_stats},
};
use d2_server::{
    archives::LegacyArchives,
    data_source::{DataKind, DataRoot},
    host::StopHandle,
    tcpip::{self, HostedGame},
};
use d2_tables::table::Table;

include!("support/live_world_route.rs");
include!("support/series_town_route.rs");
#[path = "support/native_tcpip.rs"]
mod native_tcpip;
#[path = "support/old_save_fixture.rs"]
mod old_save_fixture;
use old_save_fixture::*;
#[path = "support/old_save_tcpip.rs"]
mod old_save_tcpip;
#[path = "support/inifuss_leave.rs"]
mod inifuss_leave;
#[path = "support/partial_corpse_tcpip.rs"]
mod partial_corpse_tcpip;
#[path = "support/fresh_corpse_tcpip.rs"]
mod fresh_corpse_tcpip;
#[path = "support/throw_rejoin_tcpip.rs"]
mod throw_rejoin_tcpip;
#[path = "support/stop_during_load_tcpip.rs"]
mod stop_during_load_tcpip;

/// Default game milliseconds per real millisecond when `D2_SERVER_TIME_SCALE` is unset.
const CLOCK_SCALE: u64 = 10;
const PING_EVERY: Duration = Duration::from_millis(500);

fn test_time_scale(default_scale: Option<u64>) -> Option<u64> {
    if let Ok(raw) = env::var("D2_SERVER_TIME_SCALE")
        && let Ok(n) = raw.trim().parse::<u64>()
        && n >= 1
    {
        return Some(n.min(60));
    }
    default_scale
}

fn scaled_ping_every() -> Duration {
    let scale = test_time_scale(Some(CLOCK_SCALE)).unwrap_or(1);
    Duration::from_millis((PING_EVERY.as_millis() as u64 / scale).max(200))
}

fn scaled_walk_order_again() -> Duration {
    let scale = test_time_scale(Some(CLOCK_SCALE)).unwrap_or(1);
    Duration::from_millis((3_200 / scale).max(80))
}

fn scaled_walk_poll() -> Duration {
    let scale = test_time_scale(Some(CLOCK_SCALE)).unwrap_or(1);
    Duration::from_micros((10_000 / scale).max(500))
}
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
/// The first JoinAct waits for the world build.
const LOAD_TIMEOUT: Duration = Duration::from_secs(120);
/// 8192 frames on the accelerated clock, with room for a slow host.
const PERIODIC_TIMEOUT: Duration = Duration::from_secs(240);
const EXPANSION_CLIENT_UPDATE: u32 = 0x0010_0004;
/// The forced game seed on which the town routes of `support/` were planned.
const ROUTE_GAME_SEED: u32 = 3;

fn data_dir() -> PathBuf {
    PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"))
}

/// A level-1 expansion softcore character in Act I of Normal, with no items.
fn character_save(name: &str, class_id: u8) -> Vec<u8> {
    character_save_with_gold(name, class_id, 0)
}

/// [`character_save`] with `gold` in the inventory, the level, which bounds the gold a player may
/// hold and drop, and life and stamina, so that a run stays a run.
fn character_save_with_gold(name: &str, class_id: u8, gold: u32) -> Vec<u8> {
    let stats = if gold == 0 { Vec::new() } else { vitals(50, gold) };
    character_save_with(name, class_id, &stats, &[])
}

/// [`character_save_with_gold`] with the attributes `attributes` (strength, energy, dexterity,
/// vitality by stat id) as well.
fn character_save_with_stats(name: &str, class_id: u8, gold: u32, attributes: &[(u32, u32)]) -> Vec<u8> {
    let mut stats = if gold == 0 { Vec::new() } else { vitals(50, gold) };
    stats.extend(attributes.iter().map(|&(id, value)| CharStat { id, param: 0, value }));
    stats.sort_by_key(|stat| stat.id);
    character_save_with(name, class_id, &stats, &[])
}

/// [`character_save`] with `stats` and the player item list `items` ("JM", count, records;
/// empty for no items).
fn character_save_with(name: &str, class_id: u8, stats: &[CharStat], items: &[u8]) -> Vec<u8> {
    let mut bytes = character_prefix(name, class_id);
    let width = |id| match id {
        0..=3 => Some((10, 0)),
        STAT_LIFE | STAT_MAX_LIFE | STAT_STAMINA | STAT_MAX_STAMINA => Some((21, 0)),
        STAT_LEVEL => Some((7, 0)),
        STAT_GOLD => Some((25, 0)),
        _ => None,
    };
    bytes.extend_from_slice(&encode_stats(stats, width).unwrap());
    bytes.extend_from_slice(b"if");
    bytes.extend_from_slice(&[0; SKILL_COUNT]);
    bytes.extend_from_slice(if items.is_empty() { b"JM\0\0" } else { items });
    bytes.extend_from_slice(b"JM\0\0jfkf\0");
    let size = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

/// The header-only save the game client uploads for a character created in its menu: the
/// new-character status bit and nothing after the header.
fn new_character_save(name: &str, class_id: u8) -> Vec<u8> {
    let mut bytes = character_save(name, class_id);
    bytes.truncate(HEADER_LEN);
    bytes[SAVED_STATUS_OFFSET] = 0x21;
    let size = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    bytes[12..16].fill(0);
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

struct Server {
    address: SocketAddr,
    stop: StopHandle,
    done: JoinHandle<io::Result<()>>,
}

impl Server {
    fn start(hosted: Option<HostedGame>, seats: usize) -> Self {
        Self::start_clocked(hosted, seats, Some(CLOCK_SCALE))
    }

    /// `clock_scale` `None` runs the host's own 40 ms frame clock.
    fn start_clocked(hosted: Option<HostedGame>, seats: usize, clock_scale: Option<u64>) -> Self {
        Self::start_with(hosted, seats, clock_scale, 0x1234_5678)
    }

    fn start_with(hosted: Option<HostedGame>, seats: usize, clock_scale: Option<u64>, game_seed: u32) -> Self {
        Self::start_with_data(hosted, seats, clock_scale, game_seed, DataRoot::legacy(data_dir()))
    }

    fn start_with_data(hosted: Option<HostedGame>, seats: usize, clock_scale: Option<u64>, game_seed: u32, data_root: DataRoot) -> Self {
        Self::start_with_setup(hosted, seats, clock_scale, game_seed, data_root, || {})
    }

    fn start_with_setup(
        hosted: Option<HostedGame>, seats: usize, clock_scale: Option<u64>, game_seed: u32,
        data_root: DataRoot, setup: impl FnOnce() + Send + 'static,
    ) -> Self {
        let stop = StopHandle::default();
        let host_stop = stop.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (ready, listening) = mpsc::sync_channel(1);
        let done = thread::spawn(move || {
            setup();
            let config = tcpip::Config {
                data_root,
                listen: address,
                seats,
                game_seed: Some(game_seed),
                hosted,
            };
            let effective_scale = test_time_scale(clock_scale);
            let started = Instant::now();
            let scale_u128 = u128::from(effective_scale.unwrap_or(1));
            let clock = move || ((started.elapsed().as_micros().saturating_mul(scale_u128)) / 1_000) as u64;
            tcpip::serve_on(
                listener,
                config,
                &host_stop,
                &|_| {
                    let _ = ready.send(());
                    Ok(())
                },
                effective_scale.is_some().then_some(&clock as &(dyn Fn() -> u64 + Sync)),
            )
        });
        listening
            .recv_timeout(LOAD_TIMEOUT)
            .expect("the host loads its data and listens");
        Self {
            address,
            stop,
            done,
        }
    }

    /// The host returns by itself once its game ended.
    fn finished(self) {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while !self.done.is_finished() {
            assert!(Instant::now() < deadline, "the host keeps running after its game ended");
            thread::sleep(Duration::from_millis(20));
        }
        self.done.join().unwrap().expect("the host ends without an error");
    }
}

enum Event {
    Message(ServerMessage),
    Native(d2r::Event),
    Closed(String),
}

struct Client {
    label: &'static str,
    native: bool,
    writer: Arc<Mutex<TcpStream>>,
    events: Receiver<Event>,
    pending: VecDeque<ServerMessage>,
    native_events: VecDeque<d2r::Event>,
    closed: Option<String>,
    /// The client pings on its own thread while this is set, as the game client does.
    pinging: Arc<AtomicBool>,
}

impl Client {
    fn connect(label: &'static str, address: SocketAddr) -> Self {
        Self::connect_with_profile(label, address, None)
    }

    fn socket(address: SocketAddr) -> TcpStream {
        let socket = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        socket
    }

    fn connect_with_profile(label: &'static str, address: SocketAddr, profile: Option<d2r::Profile>) -> Self {
        Self::connect_with_mods(label, address, profile, &[])
    }

    fn connect_with_mods(
        label: &'static str,
        address: SocketAddr,
        profile: Option<d2r::Profile>,
        mods: &[d2_gs::d2r_mods::ClientModEntry],
    ) -> Self {
        let mut socket = Self::socket(address);
        if let Some(profile) = profile {
            d2r::negotiate_client_with_mods(&mut socket, profile, mods).expect("native profile before the greeting");
        }
        let native = profile.is_some();
        let writer = Arc::new(Mutex::new(socket.try_clone().unwrap()));
        let mut inbound = Inbound::new(socket);
        let mut greeting = [0; 2];
        inbound.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, open_game::GREETING, "{label}: Huffman greeting");
        inbound.apply_compression_info(&greeting, &mut Vec::new());
        inbound.get_ref().set_read_timeout(None).unwrap();
        let (events, received) = mpsc::channel();
        thread::spawn(move || {
            loop {
                match read_message(&mut inbound, native) {
                    Ok(message) => {
                        if events.send(message).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = events.send(Event::Closed(error));
                        return;
                    }
                }
            }
        });
        let pinging = Arc::new(AtomicBool::new(false));
        let (ping_writer, active) = (Arc::clone(&writer), Arc::clone(&pinging));
        thread::spawn(move || {
            let started = Instant::now();
            loop {
                thread::sleep(scaled_ping_every());
                if !active.load(Ordering::Acquire) {
                    // Pinging pauses before the logon and ends with the connection.
                    if Arc::strong_count(&active) == 1 {
                        return;
                    }
                    continue;
                }
                let tick = started.elapsed().as_millis() as u32;
                let ping = ClientMessage::Move(MoveCommand::Ping { tick, delay: 0 }).encode();
                if ping_writer.lock().unwrap().write_all(&ping).is_err() {
                    return;
                }
            }
        });
        Self {
            label,
            native,
            writer,
            events: received,
            pending: VecDeque::new(),
            native_events: VecDeque::new(),
            closed: None,
            pinging,
        }
    }

    fn send(&mut self, message: ClientMessage) {
        self.writer.lock().unwrap().write_all(&message.encode()).unwrap();
    }

    fn set_pinging(&self, on: bool) {
        self.pinging.store(on, Ordering::Release);
    }

    fn create(&mut self, game: &str, name: &str, class_id: u8) {
        self.create_with_type(game, name, class_id, 2);
    }

    fn create_in_difficulty(&mut self, game: &str, name: &str, class_id: u8, difficulty: u8) {
        self.send(ClientMessage::NewGame(c2s::NewGame {
            game_name: game.as_bytes().to_vec(),
            game_type: 2,
            class_id,
            template: 0,
            difficulty: difficulty as i8,
            client_name: name.as_bytes().to_vec(),
            arena: 0,
            game_flags: EXPANSION_CLIENT_UPDATE,
            unused_2b: 0,
            unused_2c: 0,
            locale: 0,
        }));
    }

    fn create_with_type(&mut self, game: &str, name: &str, class_id: u8, game_type: u8) {
        self.send(ClientMessage::NewGame(c2s::NewGame {
            game_name: game.as_bytes().to_vec(),
            game_type,
            class_id,
            template: 0,
            difficulty: 0,
            client_name: name.as_bytes().to_vec(),
            arena: 0,
            game_flags: EXPANSION_CLIENT_UPDATE,
            unused_2b: 0,
            unused_2c: 0,
            locale: 0,
        }));
    }

    fn join(&mut self, name: &str, class_id: u8) {
        self.send(ClientMessage::JoinGame(join_request(
            0,
            class_id,
            true,
            0,
            name.as_bytes(),
        )));
    }

    fn expect_ready(&mut self, arena_flags: u32) {
        self.expect_ready_in_difficulty(arena_flags, 0);
    }

    fn expect_ready_in_difficulty(&mut self, arena_flags: u32, difficulty: u8) {
        let flags = self.expect("0x01", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::GameFlags(_))
        });
        let ServerMessage::GameFlags(flags) = flags else {
            unreachable!()
        };
        assert_eq!(flags.arena_flags, arena_flags, "{}: arena flags", self.label);
        assert_eq!(flags.expansion, 1, "{}: expansion", self.label);
        assert_eq!(flags.difficulty, difficulty, "{}: difficulty", self.label);
        self.expect("0x00", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::GameLoading(_))
        });
        self.expect("0x02", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::LoadSuccessful(_))
        });
        self.set_pinging(true);
    }

    fn upload(&mut self, save: &[u8]) {
        let parts = if self.native { open_game::upload_parts_d2r(save) } else { upload_parts(save) };
        for part in parts.unwrap() {
            self.send(ClientMessage::SaveUpload(part));
        }
    }

    fn join_act(&mut self) {
        self.send(ClientMessage::JoinAct(c2s::JoinAct {}));
        self.expect("0x04", LOAD_TIMEOUT, |message| {
            matches!(message, ServerMessage::LoadComplete(_))
        });
    }

    /// The game client's join: 0x68, a ping and every upload part at once, without waiting
    /// for the readiness messages.
    fn join_with_upload(&mut self, name: &str, class_id: u8, save: &[u8]) {
        self.join(name, class_id);
        self.send(ClientMessage::Move(MoveCommand::Ping { tick: 0, delay: 0 }));
        self.upload(save);
    }

    fn leave(&mut self) {
        self.set_pinging(false);
        self.send(ClientMessage::EndGame(c2s::EndGame {}));
    }

    fn poll(&mut self, wait: Duration) {
        match self.events.recv_timeout(wait) {
            Ok(Event::Message(message)) => self.pending.push_back(message),
            Ok(Event::Native(event)) => self.native_events.push_back(event),
            Ok(Event::Closed(reason)) => self.closed = Some(reason),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                self.closed.get_or_insert_with(|| "reader ended".into());
            }
        }
    }

    /// The first message, waiting or already received, that `wanted` accepts; the others
    /// stay queued in order.
    fn expect(
        &mut self,
        what: &str,
        timeout: Duration,
        wanted: impl Fn(&ServerMessage) -> bool,
    ) -> ServerMessage {
        self.expect_queued(what, timeout, |client| &mut client.pending, wanted)
    }

    fn expect_native(
        &mut self,
        what: &str,
        timeout: Duration,
        wanted: impl Fn(&d2r::Event) -> bool,
    ) -> d2r::Event {
        assert!(self.native, "native events require a negotiated profile");
        self.expect_queued(what, timeout, |client| &mut client.native_events, wanted)
    }

    fn expect_queued<T>(
        &mut self,
        what: &str,
        timeout: Duration,
        queue: impl Fn(&mut Self) -> &mut VecDeque<T>,
        wanted: impl Fn(&T) -> bool,
    ) -> T {
        let deadline = Instant::now() + timeout;
        let mut scanned = 0;
        loop {
            let pending = queue(self);
            if let Some(index) = pending.iter().skip(scanned).position(&wanted) {
                return pending.remove(scanned + index).unwrap();
            }
            scanned = pending.len();
            if let Some(reason) = &self.closed {
                panic!("{}: closed ({reason}) while waiting for {what}", self.label);
            }
            assert!(
                Instant::now() < deadline,
                "{}: no {what} within {timeout:?}",
                self.label
            );
            self.poll(Duration::from_millis(20));
        }
    }

    /// The next complete save in 0xB3 parts.
    fn expect_save(&mut self, what: &str, timeout: Duration) -> Vec<u8> {
        let deadline = Instant::now() + timeout;
        let mut assembler = if self.native { ReturnAssembler::new_d2r() } else { ReturnAssembler::new() };
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let ServerMessage::SavePart(part) = self.expect(what, remaining, |message| {
                matches!(message, ServerMessage::SavePart(_))
            }) else {
                unreachable!()
            };
            if let Some(save) = assembler.push(&part).unwrap() {
                return save;
            }
        }
    }

    /// The connection closes; the messages before the close are returned.
    fn expect_closed(&mut self, what: &str) -> Vec<ServerMessage> {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while self.closed.is_none() {
            assert!(Instant::now() < deadline, "{}: still open, expected {what}", self.label);
            self.poll(Duration::from_millis(20));
        }
        self.pending.drain(..).collect()
    }

    fn expect_refusal(&mut self, error_code: u32) {
        let messages = self.expect_closed("a refusal");
        assert!(
            matches!(
                messages.as_slice(),
                [ServerMessage::SystemError(s2c::SystemError { error_code: sent })] if *sent == error_code
            ),
            "{}: expected 0xB4 {error_code:#x}, got {messages:?}",
            self.label
        );
    }

    /// Everything received within `wait`, without consuming it.
    fn settle(&mut self, wait: Duration) -> &VecDeque<ServerMessage> {
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline && self.closed.is_none() {
            self.poll(Duration::from_millis(20));
        }
        &self.pending
    }

    /// The 0x5B of `name`; returns the player's unit id.
    fn expect_player(&mut self, name: &str) -> u32 {
        let joined = self.expect(&format!("0x5B of {name}"), SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::PlayerJoined(joined) if trimmed(&joined.name) == name.as_bytes())
        });
        let ServerMessage::PlayerJoined(joined) = joined else {
            unreachable!()
        };
        joined.unit_id
    }

    /// The 0x5C of the player `unit_id` named `name`, with no departure event of that player
    /// ahead of it; then, for `event` `Some(type)`, that player's 0x5A of this type.
    fn expect_departure(&mut self, unit_id: u32, name: &str, event: Option<u8>) {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        let at = loop {
            if let Some(at) = self.pending.iter().position(|message| {
                matches!(message, ServerMessage::PlayerLeft(left) if left.unit_id == unit_id)
            }) {
                break at;
            }
            if let Some(reason) = &self.closed {
                panic!("{}: closed ({reason}) while waiting for the 0x5C of {name}", self.label);
            }
            assert!(Instant::now() < deadline, "{}: no 0x5C of {name}", self.label);
            self.poll(Duration::from_millis(20));
        };
        let early: Vec<_> = self
            .pending
            .iter()
            .take(at)
            .filter(|message| departure_event(message, name).is_some())
            .collect();
        assert!(early.is_empty(), "{}: departure event ahead of the 0x5C: {early:?}", self.label);
        self.pending.remove(at);
        if let Some(event_type) = event {
            let departure = self.expect(&format!("0x5A {event_type} of {name}"), SOCKET_TIMEOUT, |message| {
                departure_event(message, name) == Some(event_type)
            });
            assert_eq!(event_account(&departure), b"", "{}: an open game's event names no account", self.label);
        }
    }

    /// The 0x5A join event of `name`: an open game's logon carries no account, so it names none.
    fn expect_join_event(&mut self, name: &str) {
        let joined = self.expect(&format!("0x5A 2 of {name}"), SOCKET_TIMEOUT, |message| {
            player_event(message, name) == Some(2)
        });
        assert_eq!(event_account(&joined), b"", "{}: an open game's event names no account", self.label);
    }

    fn close(&self) {
        self.set_pinging(false);
        let _ = self.writer.lock().unwrap().shutdown(Shutdown::Both);
    }
}

fn read_message(inbound: &mut Inbound<TcpStream>, native: bool) -> Result<Event, String> {
    let mut buffer = Vec::new();
    loop {
        let mut byte = [0];
        inbound
            .read_exact(&mut byte)
            .map_err(|error| format!("{error} after {buffer:02x?}"))?;
        buffer.push(byte[0]);
        // Native events can be interleaved with the ordinary game messages.
        if native
            && matches!(
                buffer[0],
                d2r::TERROR_ZONE
                    | d2r::WARLOCK_STATE
                    | d2r::WARLOCK_SKILL_SUCCESS
                    | d2r::MONSTER_STATUS
                    | d2r::HIRELING_SPEEDS
                    | d2r::DIFFICULTY_SCALING
                    | d2r::MOD_MESSAGE
            )
        {
            if d2r::frame_len(&buffer).map_err(|e| e.to_string())?.is_some() {
                return d2r::Event::decode(&buffer).map(Event::Native).map_err(|e| e.to_string());
            }
            continue;
        }
        match s2c_frame_len(&buffer) {
            FrameLen::Complete(size) if buffer.len() == size => {
                return ServerMessage::decode(&buffer)
                    .map(Event::Message)
                    .map_err(|error| format!("undecodable {buffer:02x?}: {error:?}"));
            }
            FrameLen::Unsupported => return Err(format!("unsupported frame {buffer:02x?}")),
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
    }
}

/// The type of a 0x5A player event (timed out, dropped, joined, left) about `name`.
fn player_event(message: &ServerMessage, name: &str) -> Option<u8> {
    let ServerMessage::GameEvent(event) = message else {
        return None;
    };
    // Color, argument, argument types, then the 16-byte character name.
    (event.event_type <= 3 && trimmed(&event.payload[6..22]) == name.as_bytes()).then_some(event.event_type)
}

/// The type of a 0x5A departure event (timed out, dropped, left) about `name`.
fn departure_event(message: &ServerMessage, name: &str) -> Option<u8> {
    player_event(message, name).filter(|&event_type| event_type != 2)
}

/// The account a 0x5A player event names: the 16 bytes after the character name.
fn event_account(message: &ServerMessage) -> &[u8] {
    let ServerMessage::GameEvent(event) = message else {
        panic!("not a 0x5A: {message:?}");
    };
    trimmed(&event.payload[22..38])
}

fn trimmed(name: &[u8]) -> &[u8] {
    let end = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
    &name[..end]
}

fn saved_name(save: &[u8]) -> Vec<u8> {
    trimmed(SaveHeader::parse(save).expect("a returned save parses").name).to_vec()
}

/// The first 0x67 creates the game, 0x68 clients join it, refusals carry their 0xB4 code,
/// the players see each other, the periodic save and the save after another player's leave
/// reach every player, and the creator's leave ends the game.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn created_game_serves_several_direct_clients() {
    let server = Server::start(None, 8);

    // The game menu probes the host: it reads the greeting and closes.
    Client::connect("probe", server.address).close();

    // No game yet: a join is refused.
    let mut early = Client::connect("early", server.address);
    early.join("Early", 0);
    early.expect_refusal(code::ILLEGAL_JOIN);

    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("TcpGame", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();
    alpha.expect_player("Alpha");

    // A second create while the game exists is closed without a reply.
    let mut second = Client::connect("second", server.address);
    second.create("Other", "Second", 2);
    let reply = second.expect_closed("a silent close");
    assert!(reply.is_empty(), "second create: {reply:?}");

    // A name already in the game, case aside, and an old client version are refused.
    let mut duplicate = Client::connect("duplicate", server.address);
    duplicate.join("aLPHA", 3);
    duplicate.expect_refusal(code::ILLEGAL_JOIN);
    let mut outdated = Client::connect("outdated", server.address);
    let mut request = join_request(0, 3, true, 0, b"Outdated");
    request.version = CLIENT_VERSION - 1;
    outdated.send(ClientMessage::JoinGame(request));
    outdated.expect_refusal(code::VERSION_MISMATCH);
    // An illegal character name is dropped without a reply.
    let mut illegal = Client::connect("illegal", server.address);
    illegal.join("Bad-Name-", 3);
    let reply = illegal.expect_closed("a silent close");
    assert!(reply.is_empty(), "illegal name: {reply:?}");
    // Another game id is refused.
    let mut stray = Client::connect("stray", server.address);
    let mut request = join_request(0, 3, true, 0, b"Stray");
    request.game_id = OPEN_GAME_ID + 1;
    stray.send(ClientMessage::JoinGame(request));
    stray.expect_refusal(code::ILLEGAL_JOIN);

    let mut beta = Client::connect("beta", server.address);
    beta.join_with_upload("Beta", 3, &character_save("Beta", 3));
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.join_act();

    // Both players see each other.
    beta.expect_player("Alpha");
    beta.expect_player("Beta");
    let beta_id = alpha.expect_player("Beta");
    alpha.expect_join_event("Beta");

    // The periodic save reaches both players.
    let periodic = alpha.expect_save("the periodic save", PERIODIC_TIMEOUT);
    assert_eq!(saved_name(&periodic), b"Alpha");
    let periodic = beta.expect_save("the periodic save", PERIODIC_TIMEOUT);
    assert_eq!(saved_name(&periodic), b"Beta");

    // Beta leaves: its save comes back before 0xB0, and Alpha gets a fresh save.
    beta.leave();
    let left = beta.expect_save("the leave save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&left), b"Beta");
    beta.expect("0xB0", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::Motion(ServerMotion::Terminated))
    });
    beta.expect_closed("the closed connection");
    // Alpha gets the 0x5C of Beta, then the "left our world" event.
    alpha.expect_departure(beta_id, "Beta", Some(3));
    let after_leave = alpha.expect_save("the save after another player left", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&after_leave), b"Alpha");

    // A third player joins and stays while the creator leaves: the game ends for it too.
    let mut gamma = Client::connect("gamma", server.address);
    gamma.join_with_upload("Gamma", 4, &character_save("Gamma", 4));
    gamma.expect_ready(EXPANSION_CLIENT_UPDATE);
    gamma.join_act();
    alpha.expect_player("Gamma");

    alpha.leave();
    let left = alpha.expect_save("the creator's leave save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&left), b"Alpha");
    alpha.expect_closed("the closed connection");
    gamma.set_pinging(false);
    gamma.expect("0xB0", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::Motion(ServerMotion::Terminated))
    });
    let shutdown = gamma.expect_save("the shutdown save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&shutdown), b"Gamma");
    gamma.expect("0x06", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::GameExitSuccessful(_))
    });
    gamma.expect_closed("the closed connection");

    // The ended game admits nobody; the host returns.
    server.finished();
}

/// C->S 0x13 on another player in town asks for a trade: 0x77 0 to the initiator, 0x77 1 to the
/// other player. Before it, 0x13 on a missile unit type and on the player's own unit start
/// nothing.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn interact_with_another_player_requests_a_trade() {
    let server = Server::start(None, 8);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("TcpGame", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();
    let alpha_id = alpha.expect_player("Alpha");
    let mut beta = Client::connect("beta", server.address);
    beta.join_with_upload("Beta", 3, &character_save("Beta", 3));
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.join_act();
    beta.expect_player("Beta");
    let beta_id = alpha.expect_player("Beta");

    let interact = |unit_type: u32, unit_id: u32| ClientMessage::Interact(c2s::Interact { unit_type, unit_id });
    alpha.send(interact(3, beta_id));
    alpha.send(interact(0, alpha_id));
    alpha.send(interact(0, beta_id));
    let first = alpha.expect("0x77", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::TradeAction(_)));
    assert!(matches!(first, ServerMessage::TradeAction(s2c::TradeAction { action: 0 })), "{first:?}");
    let request = beta.expect("0x77", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::TradeAction(_)));
    assert!(matches!(request, ServerMessage::TradeAction(s2c::TradeAction { action: 1 })), "{request:?}");
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        alpha.poll(Duration::from_millis(20));
    }
    let more: Vec<_> = alpha.pending.iter().filter(|message| matches!(message, ServerMessage::TradeAction(_))).collect();
    assert!(more.is_empty(), "alpha: {more:?}");

    beta.leave();
    beta.expect_save("the leave save", SOCKET_TIMEOUT);
    beta.expect_closed("the closed connection");
    alpha.leave();
    alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// C->S 0x16 on a gold pile within reach, sent right after a 0x03 run: the pile is picked up and
/// the player runs on, as the position in the 0x15 reply to a later out-of-range walk shows.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_running_player_picks_up_gold_within_reach_and_runs_on() {
    let server = Server::start(None, 8);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("TcpGame", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save_with_gold("Alpha", 1, 1_000));
    alpha.join_act();
    let alpha_id = alpha.expect_player("Alpha");
    let placed = alpha.expect("the 0x15 of Alpha", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::Reassign(placed) if placed.unit_type == 0 && placed.unit_id == alpha_id)
    });
    let ServerMessage::Reassign(placed) = placed else { unreachable!() };
    let mut at = (i32::from(placed.x), i32::from(placed.y));

    // A run that a wall cuts short does not tell the two cases apart: try the eight directions
    // until one run goes 8 subtiles or more past its start.
    let directions = [(14, 0), (-14, 0), (0, 14), (0, -14), (10, 10), (-10, 10), (10, -10), (-10, -10)];
    let mut piles = Vec::new();
    let mut runs = Vec::new();
    for (dx, dy) in directions {
        alpha.send(ClientMessage::DropGold(c2s::DropGold { unit_id: alpha_id, gold: 100 }));
        let dropped = alpha.expect("the 0x9C of the dropped pile", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::ItemWorld(item) if !piles.contains(&item.item_id))
        });
        let ServerMessage::ItemWorld(dropped) = dropped else { unreachable!() };
        let pile = dropped.item_id;
        piles.push(pile);

        let goal = Position { x: (at.0 + dx) as u16, y: (at.1 + dy) as u16 };
        alpha.send(ClientMessage::Move(MoveCommand::Run(goal)));
        alpha.send(ClientMessage::PickupItem(c2s::PickupItem { unit_type: 4, unit_id: pile, to_cursor: 0 }));
        alpha.expect("the 0x0A of the picked pile", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 4, unit_id }) if *unit_id == pile)
        });

        // Once the run is over, a walk far out of range is refused with a 0x15 that carries the
        // player's position on the host.
        let start = at;
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            alpha.poll(Duration::from_millis(20));
        }
        let own_reassign = |message: &ServerMessage| {
            matches!(message, ServerMessage::Reassign(placed) if placed.unit_type == 0 && placed.unit_id == alpha_id)
        };
        alpha.pending.retain(|message| !own_reassign(message));
        let far = Position { x: (start.0 + 200) as u16, y: start.1 as u16 };
        alpha.send(ClientMessage::Move(MoveCommand::Walk(far)));
        let placed = alpha.expect("the 0x15 of the refused walk", SOCKET_TIMEOUT, own_reassign);
        let ServerMessage::Reassign(placed) = placed else { unreachable!() };
        at = (i32::from(placed.x), i32::from(placed.y));
        let moved = (at.0 - start.0).abs().max((at.1 - start.1).abs());
        runs.push(((dx, dy), moved));
        if moved >= 8 {
            break;
        }
    }
    assert!(runs.last().is_some_and(|&(_, moved)| moved >= 8), "no run went on past the pickup: {runs:?}");

    alpha.leave();
    let left = alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&left), b"Alpha");
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// A game the host created lists itself, takes joins only, refuses a missing upload and a
/// full game, and ends with the departure of its last player.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn hosted_game_ends_with_its_last_player() {
    let hosted = HostedGame {
        name: b"Hosted".to_vec(),
        difficulty: 0,
        expansion: true,
        hardcore: false,
        edition: 3,
        terror_zones: false,
        terror_creator: None,
    };
    let server = Server::start(Some(hosted), 2);

    let mut list = Client::connect("list", server.address);
    list.send(ClientMessage::JoinList(c2s::JoinList {}));
    let entry = list.expect("0xB2", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::GameListEntry(entry) if entry.game_id == OPEN_GAME_ID)
    });
    let ServerMessage::GameListEntry(entry) = entry else {
        unreachable!()
    };
    assert_eq!(trimmed(&entry.game_name), b"Hosted");
    assert_eq!(entry.client_count, 0);
    list.close();

    // The game exists: a create is closed without a reply.
    let mut creator = Client::connect("creator", server.address);
    creator.create("Mine", "Creator", 1);
    let reply = creator.expect_closed("a silent close");
    assert!(reply.is_empty(), "create in a hosted game: {reply:?}");

    let mut alpha = Client::connect("alpha", server.address);
    alpha.join("Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();

    // No upload: the load fails with 0x0E.
    let mut empty = Client::connect("empty", server.address);
    empty.join("Empty", 2);
    empty.expect_ready(EXPANSION_CLIENT_UPDATE);
    empty.send(ClientMessage::JoinAct(c2s::JoinAct {}));
    empty.set_pinging(false);
    let refusal = empty.expect("0xB4", LOAD_TIMEOUT, |message| {
        matches!(message, ServerMessage::SystemError(_))
    });
    assert!(
        matches!(refusal, ServerMessage::SystemError(s2c::SystemError { error_code: 0x0e })),
        "{refusal:?}"
    );
    empty.expect_closed("the closed connection");

    let mut beta = Client::connect("beta", server.address);
    beta.join("Beta", 3);
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.upload(&character_save("Beta", 3));
    beta.join_act();
    let beta_id = alpha.expect_player("Beta");

    // Both seats are taken.
    let mut third = Client::connect("third", server.address);
    third.join("Third", 4);
    third.expect_refusal(code::GAME_FULL);

    // A dropped connection gets no save; the remaining player gets the type 0 event of Beta,
    // without an account, ahead of its 0x5C, and a save.
    beta.close();
    let first = alpha.expect("the departure of Beta", SOCKET_TIMEOUT, |message| {
        departure_event(message, "Beta").is_some()
            || matches!(message, ServerMessage::PlayerLeft(left) if left.unit_id == beta_id)
    });
    assert_eq!(departure_event(&first, "Beta"), Some(0), "the drop event precedes the 0x5C: {first:?}");
    assert_eq!(event_account(&first), b"", "an open game's event names no account");
    alpha.expect_departure(beta_id, "Beta", None);
    let after_drop = alpha.expect_save("the save after another player dropped", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&after_drop), b"Alpha");
    let events: Vec<_> = alpha
        .pending
        .iter()
        .filter(|message| departure_event(message, "Beta").is_some())
        .collect();
    assert!(events.is_empty(), "a second event of the dropped connection: {events:?}");

    alpha.leave();
    let left = alpha.expect_save("the last player's leave save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&left), b"Alpha");
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// A host stop (Ctrl-C) ends the game as the creator's departure does: every player gets 0xB0,
/// the save of its character and 0x06, and the host returns without an error.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn host_stop_saves_every_player() {
    let server = Server::start(None, 8);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("StopGame", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();
    let mut beta = Client::connect("beta", server.address);
    beta.join_with_upload("Beta", 3, &character_save("Beta", 3));
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.join_act();
    alpha.expect_player("Beta");
    // A client still in its join gets the stop too, without a save.
    let mut late = Client::connect("late", server.address);
    late.join("Late", 4);
    late.expect_ready(EXPANSION_CLIENT_UPDATE);

    server.stop.request_stop();
    for (client, name) in [(&mut alpha, "Alpha"), (&mut beta, "Beta")] {
        client.set_pinging(false);
        client.expect("0xB0", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::Motion(ServerMotion::Terminated))
        });
        let saved = client.expect_save("the stop save", SOCKET_TIMEOUT);
        assert_eq!(saved_name(&saved), name.as_bytes());
        client.expect("0x06", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::GameExitSuccessful(_))
        });
        client.expect_closed("the closed connection");
    }
    late.set_pinging(false);
    let messages = late.expect_closed("the closed connection");
    assert!(
        !messages.iter().any(|message| matches!(message, ServerMessage::SavePart(_))),
        "a client without a character gets no save: {messages:?}"
    );
    server.finished();
}

/// The periodic save on the real 40 ms clock: the game frame counts from the creation of the
/// game, through another player's join and leave, and the saves arrive at frames 8192 and
/// 16384 (327.68 s and 655.36 s).
#[test]
#[ignore = "runs about eleven minutes on the real clock; requires D2_SERVER_TEST_DATA"]
fn periodic_save_runs_on_the_real_clock() {
    const FRAME: Duration = Duration::from_millis(40);
    const PERIOD: u32 = 8192;
    let server = Server::start_clocked(None, 8, None);
    let mut alpha = Client::connect("alpha", server.address);
    let created = Instant::now();
    alpha.create("RealClock", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();

    // Another player joins and leaves; the remaining player's save after it is not periodic.
    thread::sleep(Duration::from_secs(20));
    let mut beta = Client::connect("beta", server.address);
    beta.join_with_upload("Beta", 3, &character_save("Beta", 3));
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.join_act();
    let beta_id = alpha.expect_player("Beta");
    thread::sleep(Duration::from_secs(20));
    beta.leave();
    beta.expect_save("the leave save", SOCKET_TIMEOUT);
    beta.expect_closed("the closed connection");
    alpha.expect_departure(beta_id, "Beta", Some(3));
    alpha.expect_save("the save after another player left", SOCKET_TIMEOUT);

    // Alpha idles; the saves follow the frame count of the game.
    let mut arrivals = Vec::new();
    for count in 1..=2_u32 {
        let due = FRAME * PERIOD * count;
        let wait = due.saturating_sub(created.elapsed()) + Duration::from_secs(30);
        let saved = alpha.expect_save(&format!("periodic save {count}"), wait);
        let at = created.elapsed();
        assert_eq!(saved_name(&saved), b"Alpha");
        eprintln!("periodic save {count}: {at:?} after the create, due at {due:?}");
        arrivals.push(at);
        // The game starts a few frames after the create; the save is never early.
        assert!(at + Duration::from_secs(1) >= due, "save {count} early: {at:?} < {due:?}");
        assert!(at <= due + Duration::from_secs(3), "save {count} late: {at:?} > {due:?}");
    }
    let interval = arrivals[1] - arrivals[0];
    eprintln!("periodic save interval: {interval:?}");
    assert!(
        interval.abs_diff(FRAME * PERIOD) <= Duration::from_millis(500),
        "interval {interval:?}"
    );
    alpha.leave();
    alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// Clients that misbehave are dropped without disturbing the game: bytes that are no logon, an
/// upload of 0x2000 bytes or more, and a part longer than its announced total. Four clients that
/// join at the same moment all enter the game and see each other.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn misbehaving_clients_are_dropped_and_simultaneous_joins_enter() {
    let server = Server::start(None, 8);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("Robust", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();

    // Bytes that are no logon close the connection without a reply.
    let mut garbage = Client::connect("garbage", server.address);
    garbage.writer.lock().unwrap().write_all(&[0xff; 64]).unwrap();
    let reply = garbage.expect_closed("the closed connection");
    assert!(reply.is_empty(), "garbage: {reply:?}");

    // An upload of 0x2000 bytes ends the session.
    let mut oversize = Client::connect("oversize", server.address);
    oversize.join("Oversize", 2);
    oversize.expect_ready(EXPANSION_CLIENT_UPDATE);
    oversize.set_pinging(false);
    oversize.send(ClientMessage::SaveUpload(c2s::SaveUpload { save_size: 0x2000, data: vec![0; 0xff], pad_trailer: 0 }));
    oversize.expect_closed("the closed connection");

    // A part that runs past the announced total ends the session.
    let mut overflow = Client::connect("overflow", server.address);
    overflow.join("Overflow", 3);
    overflow.expect_ready(EXPANSION_CLIENT_UPDATE);
    overflow.set_pinging(false);
    overflow.send(ClientMessage::SaveUpload(c2s::SaveUpload { save_size: 0x100, data: vec![0; 0xff], pad_trailer: 0 }));
    overflow.send(ClientMessage::SaveUpload(c2s::SaveUpload { save_size: 0x100, data: vec![0; 0xff], pad_trailer: 0 }));
    overflow.expect_closed("the closed connection");

    // Four joins at once.
    const NAMES: [&str; 4] = ["Bravo", "Charlie", "Delta", "Echo"];
    let address = server.address;
    let joiners: Vec<JoinHandle<Client>> = NAMES
        .iter()
        .enumerate()
        .map(|(index, &name)| {
            thread::spawn(move || {
                let label: &'static str = name;
                let mut client = Client::connect(label, address);
                let class_id = index as u8 + 2;
                client.join_with_upload(name, class_id, &character_save(name, class_id));
                client.expect_ready(EXPANSION_CLIENT_UPDATE);
                client.join_act();
                client
            })
        })
        .collect();
    let mut joined: Vec<Client> = joiners.into_iter().map(|joiner| joiner.join().unwrap()).collect();
    for name in NAMES {
        alpha.expect_player(name);
    }
    for client in &mut joined {
        client.expect_player("Alpha");
        for name in NAMES {
            client.expect_player(name);
        }
    }

    // The creator leaves: the game ends for the four, each with its save.
    alpha.leave();
    alpha.expect_save("the creator's leave save", SOCKET_TIMEOUT);
    alpha.expect_closed("the closed connection");
    for (client, name) in joined.iter_mut().zip(NAMES) {
        client.set_pinging(false);
        let saved = client.expect_save("the game end save", SOCKET_TIMEOUT);
        assert_eq!(saved_name(&saved), name.as_bytes());
        client.expect_closed("the closed connection");
    }
    server.finished();
}

/// A client that sends what the server cannot serve is disconnected alone, in the order of a
/// server-side disconnect, and the game goes on: an in-game save upload whose total reaches the
/// upload limit, and a save whose carried item is too large for its item message. The other
/// player gets the type 0 event and the 0x5C of each and stays; later players still join.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_client_sending_what_cannot_be_served_is_disconnected_alone() {
    let server = Server::start(None, 8);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("Kicks", "Alpha", 1);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save("Alpha", 1));
    alpha.join_act();

    let mut beta = Client::connect("beta", server.address);
    beta.join_with_upload("Beta", 3, &character_save("Beta", 3));
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.join_act();
    let beta_id = alpha.expect_player("Beta");
    beta.expect_player("Alpha");

    // In game, a save upload of 0x2000 bytes disconnects Beta.
    beta.send(ClientMessage::SaveUpload(c2s::SaveUpload { save_size: 0x2000, data: vec![0; 0xff], pad_trailer: 0 }));
    beta.set_pinging(false);
    beta.expect("0xB0", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::Motion(ServerMotion::Terminated))
    });
    beta.expect_closed("the closed connection");
    let first = alpha.expect("the departure of Beta", SOCKET_TIMEOUT, |message| {
        departure_event(message, "Beta").is_some()
            || matches!(message, ServerMessage::PlayerLeft(left) if left.unit_id == beta_id)
    });
    assert_eq!(departure_event(&first, "Beta"), Some(0), "the event precedes the 0x5C: {first:?}");
    alpha.expect_departure(beta_id, "Beta", None);
    let after_kick = alpha.expect_save("the save after Beta was disconnected", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&after_kick), b"Alpha");

    // A carried axe with 120 single-skill stats: no item message holds it.
    let tables = item_tables();
    let mut axe = saved_item(b"hax ", MODE_STORED, 0, 0, 0, Some(28));
    axe.ext.as_mut().unwrap().lists = vec![(0..120).map(|param| Stat { id: 107, param, value: 1 }).collect()];
    let mut gamma = Client::connect("gamma", server.address);
    gamma.join_with_upload("Gamma", 4, &with_items(character_save("Gamma", 4), &[axe], &tables));
    gamma.expect_ready(EXPANSION_CLIENT_UPDATE);
    // The kick comes in the frame after the admission, before the join completes.
    gamma.send(ClientMessage::JoinAct(c2s::JoinAct {}));
    gamma.set_pinging(false);
    let received = gamma.expect_closed("the closed connection");
    assert!(
        received.iter().any(|message| matches!(message, ServerMessage::Motion(ServerMotion::Terminated))),
        "gamma: no 0xB0 before the close"
    );
    let item_ids: Vec<u32> = received
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) => Some(item.item_id),
            ServerMessage::ItemOwned(item) => Some(item.item_id),
            _ => None,
        })
        .collect();
    assert!(item_ids.is_empty(), "gamma: item messages {item_ids:?}");
    let gone = alpha.expect("the departure of Gamma", SOCKET_TIMEOUT, |message| departure_event(message, "Gamma").is_some());
    assert_eq!(departure_event(&gone, "Gamma"), Some(0), "{gone:?}");

    // The game goes on.
    let mut delta = Client::connect("delta", server.address);
    delta.join_with_upload("Delta", 5, &character_save("Delta", 5));
    delta.expect_ready(EXPANSION_CLIENT_UPDATE);
    delta.join_act();
    alpha.expect_player("Delta");
    delta.expect_player("Alpha");

    alpha.leave();
    let left = alpha.expect_save("the creator's leave save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&left), b"Alpha");
    alpha.expect_closed("the closed connection");
    delta.set_pinging(false);
    let shutdown = delta.expect_save("the shutdown save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&shutdown), b"Delta");
    delta.expect_closed("the closed connection");
    server.finished();
}

/// The number of `opcode` messages in `messages`.
fn count_opcode<'a>(messages: impl IntoIterator<Item = &'a ServerMessage>, opcode: u8) -> usize {
    messages.into_iter().filter(|message| message.opcode() == opcode).count()
}

/// A character the client created in its menu arrives as a header-only save: the host creates
/// it with its class starter items, runs the creation's quest join and then the load's, and
/// returns a complete save.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn new_character_gets_starter_items_and_both_quest_joins() {
    let server = Server::start(None, 8);

    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("FreshGame", "Alpha", 0);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&new_character_save("Alpha", 0));
    alpha.join_act();
    alpha.expect_player("Alpha");
    let received = alpha.settle(Duration::from_secs(1));
    // The Amazon's starters: javelin, buckler, four minor healing potions and the two scrolls.
    let mut items: Vec<u32> = received
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) => Some(item.item_id),
            ServerMessage::ItemOwned(item) => Some(item.item_id),
            _ => None,
        })
        .collect();
    items.sort_unstable();
    items.dedup();
    assert_eq!(items.len(), 8, "alpha: starter items {items:?}");
    // Creation and loading each send the intro flags, the player's quest record
    // and the game's quest record.
    assert_eq!(count_opcode(received, 0x5e), 2, "alpha: 0x5E");
    assert_eq!(count_opcode(received, 0x28), 2, "alpha: 0x28");
    assert_eq!(count_opcode(received, 0x29), 2, "alpha: 0x29");
    // A stored starter goes to the cursor (0x19, 0x9D take) and the drop (0x17) puts it
    // beside the player (0x9C dropped to ground).
    let stored = received
        .iter()
        .find_map(|message| match message {
            ServerMessage::ItemWorld(item) if item.action == 4 => Some(item.item_id),
            ServerMessage::ItemOwned(item) if item.action == 4 => Some(item.item_id),
            _ => None,
        })
        .expect("alpha: a stored starter");
    alpha.pending.clear();
    alpha.send(ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: stored }));
    alpha.expect("the 0x9D take of the stored starter", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::ItemOwned(item) if item.item_id == stored && item.action == 5)
    });
    alpha.send(ClientMessage::DropItem(c2s::DropItem { item_id: stored }));
    alpha.expect("the 0x9C drop of the stored starter", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::ItemWorld(item) if item.item_id == stored && item.action == 2)
    });

    // A loaded character gets the load's quest join only.
    let mut beta = Client::connect("beta", server.address);
    beta.join_with_upload("Beta", 3, &character_save("Beta", 3));
    beta.expect_ready(EXPANSION_CLIENT_UPDATE);
    beta.join_act();
    beta.expect_player("Beta");
    let received = beta.settle(Duration::from_secs(1));
    assert_eq!(count_opcode(received, 0x5e), 1, "beta: 0x5E");
    assert_eq!(count_opcode(received, 0x29), 1, "beta: 0x29");
    alpha.expect_player("Beta");
    beta.leave();
    beta.expect_save("the leave save", SOCKET_TIMEOUT);
    beta.expect_closed("the closed connection");

    // The created character comes back as a complete save.
    alpha.leave();
    let left = alpha.expect_save("the created character's leave save", SOCKET_TIMEOUT);
    assert_eq!(saved_name(&left), b"Alpha");
    assert!(left.len() > HEADER_LEN, "alpha: the leave save is {} bytes", left.len());
    assert_eq!(left[SAVED_LEVEL_OFFSET], 1);
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// A first save retains NEW on the starter records. A separate game must admit the same
/// inventory, including the staff skill, and write the loaded records without NEW.
#[test]
#[ignore = "requires D2_SERVER_TEST_DATA and optionally D2_SERVER_TEST_DATA_D2R"]
fn starter_items_and_skills_survive_the_first_save_and_a_separate_game() {
    let tables = item_tables();
    let mut roots = vec![DataRoot::legacy(data_dir())];
    if let Some(dirs) = env::var_os("D2_SERVER_TEST_DATA_D2R") {
        for dir in env::split_paths(&dirs).filter(|path| !path.as_os_str().is_empty()) {
            roots.push(DataRoot::new(DataKind::D2r, dir));
        }
    }
    for root in roots {
        for (name, class, special, first_hand) in [("Willow", 1, 36, 36), ("Rowan", 0, 2, 0)] {
            let mut expected = vec![*b"hp1 "; 4];
            expected.extend([*b"tsc ", *b"isc "]);
            if class == 1 {
                expected.push(*b"sst ");
            } else {
                expected.extend([*b"jav ", *b"buc "]);
            }
            expected.sort_unstable();
            let mut save = new_character_save(name, class);
            let mut right = first_hand;
            for fresh in [true, false] {
                let server = Server::start_with_data(None, 8, Some(CLOCK_SCALE), 0x1234_5678, root.clone());
                let mut client = Client::connect("starter", server.address);
                client.create("Starters", name, class);
                client.expect_ready(EXPANSION_CLIENT_UPDATE);
                client.upload(&save);
                client.join_act();
                let player = client.expect_player(name);
                let received = client.settle(Duration::from_secs(1));
                let mut seen: Vec<_> = received.iter().filter_map(item_message).filter_map(|(_, _, code, _)| code).collect();
                seen.sort_unstable();
                assert_eq!(seen, expected, "{name} {:?}, fresh={fresh}", root.kind);
                let selected = |skill| ServerMessage::SetSkill(s2c::SetSkill {
                    unit_type: 0, unit_id: player, hand: 0, skill, owner_id: u32::MAX,
                });
                assert!(received.contains(&selected(right)), "{name} right skill {right}, fresh={fresh}");
                client.pending.clear();
                right = if right == 0 { special } else { 0 };
                client.send(ClientMessage::SelectSkill(c2s::SelectSkill { skill: right, hand: 0, source: u32::MAX }));
                client.expect("right skill selection", SOCKET_TIMEOUT, |message| *message == selected(right));
                client.leave();
                save = client.expect_save("the starter leave save", SOCKET_TIMEOUT);
                client.expect_closed("the closed connection");
                server.finished();
                assert_eq!(save[SAVED_STATUS_OFFSET], 0x20);
                let (items, corpses) = saved_items(&save, &tables);
                assert!(corpses.is_empty());
                let mut saved = codes(&items);
                saved.sort_unstable();
                assert_eq!(saved, expected);
                assert!(items.iter().all(|item| (item.flags & d2_items::item_codec::F_NEW != 0) == fresh));
            }
        }
    }
}

/// `save` with `items` as the player's item list.
fn with_items(mut save: Vec<u8>, items: &[Item], tables: &ItemSaveTables) -> Vec<u8> {
    let at = save
        .windows(8)
        .rposition(|window| window == b"JM\0\0JM\0\0")
        .expect("empty player and corpse lists");
    let mut list = b"JM".to_vec();
    list.extend_from_slice(&u16::try_from(items.len()).unwrap().to_le_bytes());
    for item in items {
        write_item(&mut list, item, tables).unwrap();
    }
    save.splice(at..at + 4, list);
    let size = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&size.to_le_bytes());
    save[12..16].fill(0);
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    save
}

/// A normal stack of `quantity` throwing axes at full durability worn at `body_loc`.
fn throwing_axes(body_loc: u32, quantity: u32, seed: u32) -> Item {
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_EQUIP,
        ground: None,
        body_loc,
        x: 0,
        y: 0,
        page: 0,
        ear: None,
        code: *b"tax ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 0,
            seed,
            ilvl: 3,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: Some(6),
            cur_dur: Some(6),
            gold: None,
            quantity: Some(quantity),
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// Reads `count` bits, least significant first, from `bytes` at bit `at`.
fn read_bits(bytes: &[u8], at: &mut usize, count: usize) -> u32 {
    let mut value = 0;
    for k in 0..count {
        let bit = (bytes[(*at + k) / 8] >> ((*at + k) % 8)) & 1;
        value |= u32::from(bit) << k;
    }
    *at += count;
    value
}

/// A value of the item stat update: 8 bits after a clear bit, 16 after bits 1 and 0, 32 after
/// bits 1 and 1.
fn read_sized(bytes: &[u8], at: &mut usize) -> u32 {
    if read_bits(bytes, at, 1) == 0 {
        read_bits(bytes, at, 8)
    } else if read_bits(bytes, at, 1) == 0 {
        read_bits(bytes, at, 16)
    } else {
        read_bits(bytes, at, 32)
    }
}

/// The (item, stat, value) of an item stat update (0x3E).
fn item_stat_update(message: &ServerMessage) -> Option<(u32, u32, u32)> {
    let ServerMessage::ItemStats(update) = message else { return None };
    let mut at = 0;
    let item = read_sized(&update.data, &mut at);
    read_bits(&update.data, &mut at, 1);
    let stat = read_bits(&update.data, &mut at, 9);
    let value = read_sized(&update.data, &mut at);
    Some((item, stat, value))
}

/// The id of the item the player wears at `body_loc`, from its 0x9C/0x9D.
fn worn_item(messages: &VecDeque<ServerMessage>, body_loc: BodyLoc) -> Option<u32> {
    messages.iter().find_map(|message| {
        let (item_id, bits) = match message {
            ServerMessage::ItemWorld(item) => (item.item_id, &item.bits),
            ServerMessage::ItemOwned(item) => (item.item_id, &item.bits),
            _ => return None,
        };
        match decode_item_bits(bits).location {
            Some(ItemLocation::Stored { body_loc: worn, .. }) if worn == body_loc => Some(item_id),
            _ => None,
        }
    })
}

/// A Barbarian keeps both stacks in town. The same Left Hand Throw in the Blood Moor
/// spends one axe from the left stack and reports its quantity to the owner.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn left_hand_throw_spends_the_left_stack() {
    const STRENGTH: u32 = 0;
    const DEXTERITY: u32 = 2;
    const QUANTITY: u32 = 70;
    const LEFT_HAND_THROW: u16 = 4;
    const LEFT_HAND: u16 = 0x8000;
    let tables = item_tables();
    let axes = [throwing_axes(4, 20, 0x1357_9bdf), throwing_axes(5, 20, 0x2468_ace0)];
    let save = character_save_with_stats("Thrower", 4, 1, &[(STRENGTH, 30), (DEXTERITY, 50)]);
    let save = with_items(save, &axes, &tables);
    let server = Server::start_with(None, 8, Some(CLOCK_SCALE), ROUTE_GAME_SEED);

    let mut barbarian = Client::connect("barbarian", server.address);
    barbarian.create("ThrowGame", "Thrower", 4);
    barbarian.expect_ready(EXPANSION_CLIENT_UPDATE);
    barbarian.upload(&save);
    barbarian.join_act();
    let id = barbarian.expect_player("Thrower");
    let placed = barbarian.expect("the 0x15 of the barbarian", SOCKET_TIMEOUT, |message| {
        matches!(message, ServerMessage::Reassign(placed) if placed.unit_type == 0 && placed.unit_id == id)
    });
    let ServerMessage::Reassign(placed) = placed else { unreachable!() };
    let received = barbarian.settle(Duration::from_secs(1));
    let right = worn_item(received, BodyLoc::RightArm).expect("the right stack");
    let left = worn_item(received, BodyLoc::LeftArm).expect("the left stack");
    barbarian.pending.clear();

    barbarian.send(ClientMessage::SelectSkill(c2s::SelectSkill {
        skill: LEFT_HAND_THROW,
        hand: LEFT_HAND,
        source: u32::MAX,
    }));
    let throw = |[x, y]: [u16; 2]| ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        stand: false,
        target: CastTarget::Point { x: x + 6, y },
    });
    let start = [placed.x, placed.y];
    assert_eq!(start, LIVE_TOWN_START);
    barbarian.send(throw(start));
    let quantity = |message: &ServerMessage| item_stat_update(message).is_some_and(|(_, stat, _)| stat == QUANTITY);
    assert!(!barbarian.settle(Duration::from_secs(1)).iter().any(quantity), "a throw spent ammunition in town");

    // Stop one waypoint beyond the border so the walk's two-cell tolerance stays in the field.
    let route: Vec<_> = LIVE_ROUTE[..LIVE_ROUTE_MOOR_FROM + 2].iter().map(|point| point.map(i32::from)).collect();
    let [x, y] = *route.last().unwrap();
    let (at, seen) = walk_until(&mut barbarian, id, Some(start.map(i32::from)), &route, None, Duration::from_secs(60), |message| {
        own_position(message, id).filter(|[px, py]| px.abs_diff(x) <= 2 && py.abs_diff(y) <= 2)
    });
    assert!(!seen.iter().any(quantity), "the refused throw fired on leaving town");
    barbarian.send(throw(at.map(|v| v as u16)));
    let spent = barbarian.expect("the 0x3E quantity of a stack", SOCKET_TIMEOUT, quantity);
    assert_eq!(item_stat_update(&spent), Some((left, QUANTITY, 19)), "right stack {right:#x}");
    let received = barbarian.settle(Duration::from_secs(1));
    let others: Vec<_> = received
        .iter()
        .filter_map(item_stat_update)
        .filter(|&(item, stat, _)| stat == QUANTITY && (item == left || item == right))
        .collect();
    assert!(others.is_empty(), "unexpected further stack changes: {others:?}");

    barbarian.leave();
    barbarian.expect_save("the leave save", SOCKET_TIMEOUT);
    barbarian.expect_closed("the closed connection");
    server.finished();
}

/// A host that cannot bind reports the error.
#[test]
fn bind_failure_is_an_error() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = tcpip::Config {
        data_root: DataRoot::new(DataKind::Legacy, PathBuf::from("missing")),
        listen: taken.local_addr().unwrap(),
        seats: 8,
        game_seed: None,
        hosted: None,
    };
    assert!(tcpip::serve(config).is_err());
}

/// The item save tables of the installed data.
fn item_tables() -> ItemSaveTables {
    item_tables_and_stat_cost().0
}

fn item_tables_and_stat_cost() -> (ItemSaveTables, Table) {
    let mut archives = LegacyArchives::open(&data_dir(), true).unwrap();
    let [stat_cost, item_types, weapons, armor, misc] =
        ["itemstatcost", "itemtypes", "weapons", "armor", "misc"].map(|name| {
            let path = format!(r"data\global\excel\{name}.txt");
            let bytes = archives.read(&path).unwrap().unwrap().bytes;
            Table::parse(name, &bytes)
        });
    let items = ItemSaveTables::from_tables(&stat_cost, &item_types, &weapons, &armor, &misc).unwrap();
    (items, stat_cost)
}

/// A saved item record: compact without `durability`, else a normal-quality complete item.
fn saved_item(code: &[u8; 4], mode: u32, body_loc: u32, x: u32, y: u32, durability: Option<i64>) -> Item {
    let compact = durability.is_none();
    Item {
        flags: F_IDENTIFIED | F_JUSTSAVED | if compact { F_COMPACT } else { 0 },
        format: 101,
        mode,
        ground: None,
        body_loc,
        x,
        y,
        // The inventory page of a stored record.
        page: if mode == MODE_STORED { 1 } else { 0 },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: (!compact).then(|| Extended {
            n_socketed: 0,
            seed: 0x0a45_1001 ^ u32::from_le_bytes(*code),
            ilvl: 2,
            quality: Quality::Normal(NormalData { charm: None, body_part: None, scroll: None }),
            gfx: None,
            auto_affix: None,
            runeword: None,
            defense: None,
            max_dur: durability,
            cur_dur: durability,
            gold: None,
            quantity: None,
            sockets: None,
            set_mask: None,
            lists: vec![Vec::new()],
        }),
        socketed: Vec::new(),
    }
}

/// The player item list of `items`, checked to read back as written.
fn player_list(items: &[Item], tables: &ItemSaveTables) -> Vec<u8> {
    let mut list = b"JM".to_vec();
    list.extend_from_slice(&u16::try_from(items.len()).unwrap().to_le_bytes());
    for item in items {
        write_item(&mut list, item, tables).unwrap();
    }
    let read = read_item_list(&list, &mut 0, tables).expect("the written list reads back");
    assert_eq!(read.iter().map(|item| item.code).collect::<Vec<_>>(), items.iter().map(|item| item.code).collect::<Vec<_>>());
    list
}

/// The player item list and the corpses of a returned save.
fn saved_items(save: &[u8], tables: &ItemSaveTables) -> (Vec<Item>, Vec<d2_save::item_save::Corpse>) {
    let skills = save.windows(2).position(|w| w == b"if").expect("the skill section");
    let mut pos = skills + 2 + SKILL_COUNT;
    let player = read_item_list(save, &mut pos, tables).expect("the player list");
    let corpses = read_corpse_list(save, &mut pos, tables).expect("the corpse block");
    (player, corpses)
}

fn codes(items: &[Item]) -> Vec<[u8; 4]> {
    items.iter().map(|item| item.code).collect()
}

/// The item id, owner and base code of a 0x9C or 0x9D.
fn item_message(message: &ServerMessage) -> Option<(u32, Option<u32>, Option<[u8; 4]>, Option<ItemMode>)> {
    let (id, owner, bits) = match message {
        ServerMessage::ItemWorld(item) => (item.item_id, None, &item.bits),
        ServerMessage::ItemOwned(item) => (item.item_id, Some(item.owner_id), &item.bits),
        _ => return None,
    };
    let decoded = decode_item_bits(bits);
    let code = match decoded.base {
        Some(ItemBase::Code(code)) => Some(code.0),
        _ => None,
    };
    Some((id, owner, code, decoded.mode))
}

/// Load the character and follow the seeded town route until Akara is visible.
fn visit_akara(server: &Server, save: &[u8], expected_scroll: [u8; 4]) -> (Client, u32, u32, Vec<ServerMessage>) {
    const CLASS_AKARA: u16 = 0x94;
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("RewardGame", "Alpha", 0);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(save);
    alpha.join_act();
    let alpha_id = alpha.expect_player("Alpha");
    let received: Vec<ServerMessage> = alpha.settle(Duration::from_secs(2)).iter().cloned().collect();
    alpha.pending.clear();
    let scroll = received
        .iter()
        .filter_map(item_message)
        .find(|&(_, _, code, _)| code == Some(expected_scroll))
        .map(|(id, ..)| id)
        .expect("alpha: the loaded scroll");
    let npcs: Vec<(u16, u32, u16, u16)> = received
        .iter()
        .filter_map(|message| match message {
            ServerMessage::AssignNpc(npc) => Some((npc.class_id, npc.unit_id, npc.x, npc.y)),
            _ => None,
        })
        .collect();
    // Akara stands in her clearing east of the start: walk the open east road into it until her
    // 0xAC arrives.
    let mut alpha_walk = Vec::new();
    let akara = match npcs.iter().find(|npc| npc.0 == CLASS_AKARA) {
        Some(npc) => npc.1,
        None => {
            let at = received.iter().rev().find_map(|message| own_position(message, alpha_id));
            let route: Vec<[i32; 2]> = LIVE_ROUTE[..7].iter().map(|point| point.map(i32::from)).chain([[4532, 4612]]).collect();
            let (akara, seen) = walk_until(&mut alpha, alpha_id, at, &route, None, Duration::from_secs(60), |message| match message {
                ServerMessage::AssignNpc(npc) if npc.class_id == CLASS_AKARA => Some(npc.unit_id),
                _ => None,
            });
            alpha_walk = seen;
            akara
        }
    };

    (alpha, scroll, akara, alpha_walk)
}

/// Akara deciphers the Scroll of Inifuss on a 0x31 gossip request with code 0x70.
/// The original leaves the inventory. The client receives the deciphered scroll
/// as a stored item, and the leave save retains the replacement.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_quest_reward_item_reaches_the_client_and_the_save() {
    const GOSSIP_DECIPHER: u32 = 0x70;
    let tables = item_tables();
    let list = player_list(&[saved_item(b"bks ", MODE_STORED, 0, 0, 0, None)], &tables);
    let server = Server::start_with(None, 8, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let save = character_save_with("Alpha", 0, &vitals(50, 0), &list);
    let (mut alpha, scroll, akara, alpha_walk) = visit_akara(&server, &save, *b"bks ");
    alpha.send(ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: akara, message: GOSSIP_DECIPHER }));
    let reward = alpha.expect("the deciphered scroll", SOCKET_TIMEOUT, |message| {
        item_message(message).is_some_and(|(_, _, code, _)| code == Some(*b"bkd "))
    });
    let (reward_id, _, _, reward_mode) = item_message(&reward).unwrap();
    assert_eq!(reward_mode, Some(ItemMode::Stored), "alpha: the reward is stored: {reward:?}");
    // Only the owner receives the scroll removal (0x9D action 5).
    let after: Vec<ServerMessage> = alpha.settle(Duration::from_secs(1)).iter().cloned().collect();
    let seen: Vec<&ServerMessage> = alpha_walk.iter().chain([&reward]).chain(&after).collect();
    assert!(
        seen.iter().any(|message| matches!(message, ServerMessage::ItemOwned(item) if item.item_id == scroll && item.action == 5)),
        "alpha: no 0x9D action 5 removes the scroll {scroll:#x}"
    );

    alpha.leave();
    let left = alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    let (player, _) = saved_items(&left, &tables);
    assert_eq!(codes(&player), [*b"bkd "], "alpha: the leave save holds the deciphered scroll (id {reward_id:#x})");
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// The own position of a 0x95, 0x96 or own 0x15.
fn own_position(message: &ServerMessage, player: u32) -> Option<[i32; 2]> {
    let at = match message {
        ServerMessage::Vitals(vitals) => [vitals.x, vitals.y],
        ServerMessage::WalkVerify(verify) => [verify.x, verify.y],
        ServerMessage::Reassign(placed) if placed.unit_type == 0 && placed.unit_id == player => [placed.x, placed.y],
        _ => return None,
    };
    (at != [0, 0]).then(|| at.map(i32::from))
}

/// Runs a player from `at` along `route` until `stop` answers for a received message, and
/// returns that answer with every message seen. With `bounce_from` the walk turns at the route's
/// end and again at that waypoint; without it, it stays at the end.
fn walk_until<T>(
    client: &mut Client,
    player: u32,
    mut at: Option<[i32; 2]>,
    route: &[[i32; 2]],
    bounce_from: Option<usize>,
    budget: Duration,
    mut stop: impl FnMut(&ServerMessage) -> Option<T>,
) -> (T, Vec<ServerMessage>) {
    let order_again = scaled_walk_order_again();
    let (mut index, mut forward) = (0_usize, true);
    let mut order: Option<Instant> = None;
    let mut misses = 0_u32;
    let mut seen = Vec::new();
    let deadline = Instant::now() + budget;
    loop {
        assert!(Instant::now() < deadline, "{}: nothing stopped the walk after {budget:?} at {at:?}, waypoint {index}", client.label);
        client.poll(scaled_walk_poll());
        if let Some(reason) = &client.closed {
            panic!("{}: closed ({reason}) on the walk", client.label);
        }
        let mut answer = None;
        for message in client.pending.drain(..) {
            if let Some(position) = own_position(&message, player) {
                at = Some(position);
            }
            if answer.is_none() {
                answer = stop(&message);
            }
            seen.push(message);
        }
        if let Some(answer) = answer {
            return (answer, seen);
        }
        let Some(position) = at else { continue };
        let goal = route[index];
        if (position[0] - goal[0]).abs().max((position[1] - goal[1]).abs()) <= 2 {
            let last = index + 1 == route.len();
            match bounce_from {
                None if last => continue,
                Some(_) if forward && last => forward = false,
                Some(from) if !forward && index == from => forward = true,
                _ => {}
            }
            index = if forward { index + 1 } else { index - 1 };
            order = None;
            misses = 0;
            continue;
        }
        if order.is_some_and(|sent| sent.elapsed() < order_again) {
            continue;
        }
        // A hit or a blocked corner ends a run: order again, from a side step after misses.
        misses += 1;
        let target = if misses % 4 == 0 {
            let step = [[3, 0], [0, 3], [-3, 0], [0, -3]][(misses / 4 % 4) as usize];
            [position[0] + step[0], position[1] + step[1]]
        } else {
            goal
        };
        client.send(ClientMessage::Move(MoveCommand::Run(Position { x: target[0] as u16, y: target[1] as u16 })));
        order = Some(Instant::now());
    }
}

fn check_private_body_inventory(message: &ServerMessage, corpse: u32) {
    match message {
        ServerMessage::ItemOwned(i) if i.owner_type == 0 => assert_ne!(i.owner_id, corpse, "body item: {message:?}"),
        ServerMessage::Relator1(u) if u.unit_type == 0 => assert_ne!(u.unit_id, corpse, "body modifiers: {message:?}"),
        ServerMessage::Relator2(u) if u.unit_type == 0 => assert_ne!(u.unit_id, corpse, "body requirements: {message:?}"),
        _ => {}
    }
}

/// A player with one life point walks into the Blood Moor until its monsters kill it.
/// The death save holds the key on the player and the axe in the body's private inventory.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_player_dies_with_items_and_the_death_save_holds_the_dead_body() {
    /// How long the walk may take for a kill.
    const DEATH_BUDGET: Duration = Duration::from_secs(240);
    const RIGHT_ARM: u32 = 4;
    let tables = item_tables();
    let items = [
        saved_item(b"key ", MODE_STORED, 0, 0, 0, None),
        saved_item(b"hp1 ", MODE_BELT, 0, 0, 0, None),
        saved_item(b"hax ", MODE_EQUIP, RIGHT_ARM, 0, 0, Some(28)),
    ];
    let list = player_list(&items, &tables);
    let server = Server::start_with(None, 8, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("DeathGame", "Alpha", 0);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&character_save_with("Alpha", 0, &vitals(1, 300), &list));
    alpha.join_act();
    let alpha_id = alpha.expect_player("Alpha");
    let received: Vec<ServerMessage> = alpha.settle(Duration::from_secs(1)).iter().cloned().collect();
    alpha.pending.clear();
    let axe = received
        .iter()
        .filter_map(item_message)
        .find(|&(_, _, code, _)| code == Some(*b"hax "))
        .map(|(id, ..)| id)
        .expect("alpha: the loaded axe");
    let at = received.iter().rev().find_map(|message| own_position(message, alpha_id));
    assert_eq!(at, Some(LIVE_TOWN_START.map(i32::from)), "alpha: the routes start at the JoinAct cell of game seed {ROUTE_GAME_SEED}");

    // Walk the route to its end, then back and forth through the moor.
    let route: Vec<[i32; 2]> = SERIES_START_TO_DEN.iter().map(|point| point.map(i32::from)).collect();
    let (corpse, seen) = walk_until(&mut alpha, alpha_id, at, &route, Some(LIVE_ROUTE_MOOR_FROM), DEATH_BUDGET, |message| match message {
        ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: true, owner, corpse }) if *owner == alpha_id => Some(*corpse),
        _ => None,
    });

    let after = alpha.settle(Duration::from_secs(1));
    let mut death = seen.iter().chain(after);
    for message in death.clone() {
        check_private_body_inventory(message, corpse);
    }
    let reveal = ServerMessage::Motion(ServerMotion::Corpse { player_message: true, assign: true, owner: alpha_id, corpse });
    assert!(death.clone().any(|m| *m == reveal));
    assert!(death.any(|m| matches!(m, ServerMessage::ItemOwned(i) if i.owner_type == 0 && i.owner_id == alpha_id
        && i.item_id == axe && i.action == d2_items::items::ItemAction::Unequip.raw())));

    // The death save keeps the key on the player and the axe on the corpse.
    let saved = alpha.expect_save("the death save", SOCKET_TIMEOUT);
    let (player, corpses) = saved_items(&saved, &tables);
    assert!(codes(&player).contains(&*b"key "), "alpha: the death save keeps the key: {:?}", codes(&player));
    assert!(!codes(&player).contains(&*b"hax "), "alpha: the axe left the player: {:?}", codes(&player));
    assert_eq!(corpses.len(), 1, "alpha: one dead body in the death save");
    assert!(codes(&corpses[0].items).contains(&*b"hax "), "alpha: the body holds the axe: {:?}", codes(&corpses[0].items));

    alpha.leave();
    alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// `save` with its empty corpse list replaced by one dead body at (`x`, `y`) holding the item list
/// `body` (the block a death save writes: "JM", a count of 1, the 12-byte record, the list).
fn with_corpse(mut save: Vec<u8>, x: u32, y: u32, body: &[u8]) -> Vec<u8> {
    let tail = b"JM\0\0jfkf\0";
    assert!(save.ends_with(tail));
    save.truncate(save.len() - tail.len());
    save.extend_from_slice(b"JM\x01\0");
    for word in [0, x, y] {
        save.extend_from_slice(&word.to_le_bytes());
    }
    save.extend_from_slice(body);
    save.extend_from_slice(b"jfkf\0");
    let size = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&size.to_le_bytes());
    save[12..16].fill(0);
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    save
}

/// A player whose save holds its dead body (as the death save does) joins. Town placement assigns the
/// body (0x8E), the body lies in the town with the axe it holds, the player takes it back (0x16
/// on the body), the body leaves (0x8E unassign, then 0x0A) and the leave save holds the axe on the
/// player and an empty corpse list.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_dead_player_rejoins_takes_its_body_back_and_saves_an_empty_corpse_list() {
    const RIGHT_ARM: u32 = 4;
    let tables = item_tables();
    let list = player_list(&[saved_item(b"key ", MODE_STORED, 0, 0, 0, None)], &tables);
    let body = player_list(&[saved_item(b"hax ", MODE_EQUIP, RIGHT_ARM, 0, 0, Some(28))], &tables);
    let save = with_corpse(character_save_with("Alpha", 0, &vitals(50, 0), &list), 5_000, 5_000, &body);
    let server = Server::start_with(None, 8, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("BodyGame", "Alpha", 0);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&save);
    alpha.join_act();
    let alpha_id = alpha.expect_player("Alpha");
    let received: Vec<ServerMessage> = alpha.settle(Duration::from_secs(2)).iter().cloned().collect();
    alpha.pending.clear();
    let assigned: Vec<u32> = received
        .iter()
        .filter_map(|message| match message {
            ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: true, owner, corpse }) if *owner == alpha_id => Some(*corpse),
            _ => None,
        })
        .collect();
    assert_eq!(assigned.len(), 1, "alpha: a single 0x8E at placement: {received:?}");
    let corpse = assigned[0];
    let at = received
        .iter()
        .find_map(|message| match message {
            ServerMessage::CreatePlayer(body) if body.unit_id == corpse => Some([i32::from(body.x), i32::from(body.y)]),
            _ => None,
        })
        .expect("alpha: the body's 0x59 in the town");
    assert!(received.contains(&ServerMessage::Motion(ServerMotion::Corpse { player_message: true, assign: false, owner: alpha_id, corpse })));
    for message in &received {
        check_private_body_inventory(message, corpse);
    }

    // If the corpse is out of reach, the player walks to it before pickup.
    let own = received.iter().rev().find_map(|message| own_position(message, alpha_id));
    let near = |p: [i32; 2]| (p[0] - at[0]).abs().max((p[1] - at[1]).abs()) <= 8;
    if !own.is_some_and(near) {
        walk_until(&mut alpha, alpha_id, own, &[at], None, Duration::from_secs(60), |message| own_position(message, alpha_id).filter(|&p| near(p)));
    }
    alpha.send(ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: corpse, to_cursor: 0 }));
    // Match either event each time so a premature removal cannot stay in the pending queue.
    let unassign = ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: false, owner: alpha_id, corpse });
    let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 0, unit_id: corpse });
    let recovery = |message: &ServerMessage| *message == unassign || *message == remove;
    assert_eq!(alpha.expect("the 0x8E unassign of the taken body", SOCKET_TIMEOUT, recovery), unassign);
    assert_eq!(alpha.expect("the 0x0A of the taken body", SOCKET_TIMEOUT, recovery), remove);

    alpha.leave();
    let left = alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    let (player, corpses) = saved_items(&left, &tables);
    assert!(codes(&player).contains(&*b"hax "), "alpha: the axe is back on the player: {:?}", codes(&player));
    assert!(codes(&player).contains(&*b"key "), "alpha: the key stays: {:?}", codes(&player));
    assert!(corpses.is_empty(), "alpha: the leave save holds an empty corpse list");
    let skills = left.windows(2).position(|w| w == b"if").unwrap();
    let mut pos = skills + 2 + SKILL_COUNT;
    read_item_list(&left, &mut pos, &tables).unwrap();
    assert_eq!(&left[pos..pos + 4], b"JM\0\0", "alpha: the corpse list is \"JM\", 0");
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// The save header's hireling record: alive, name seed 0x1234, name index 3, Hireling.txt id 1
/// (a Rogue Scout, monster class 271) and 5000 experience.
const HIRELING_RECORD: [u8; 16] = [0, 0, 0, 0, 0x34, 0x12, 0, 0, 3, 0, 1, 0, 0x88, 0x13, 0, 0];
const HIRELING_RECORD_OFFSET: usize = 0xaf;
const ROGUE_SCOUT_CLASS: u16 = 271;
const PET_TYPE_HIREABLE: u8 = 7;

/// `save` with the hireling record and the hireling's (empty) item list after the corpse block's
/// "jf", which an expansion save holds whenever it names a hireling.
fn with_hireling(mut save: Vec<u8>) -> Vec<u8> {
    save[HIRELING_RECORD_OFFSET..HIRELING_RECORD_OFFSET + HIRELING_RECORD.len()].copy_from_slice(&HIRELING_RECORD);
    let tail = b"jfkf\0";
    assert!(save.ends_with(tail));
    let at = save.len() - tail.len() + 2;
    save.splice(at..at, *b"JM\0\0");
    let size = u32::try_from(save.len()).unwrap();
    save[8..12].copy_from_slice(&size.to_le_bytes());
    save[12..16].fill(0);
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    save
}

/// A save with a hireling joins an open game: the load sends the hireling's 0x81 (hireable, the
/// owner, the saved name seed), the placement creates the hireling unit next to the player, and
/// the leave save returns the hireling record and its item list after the corpse block.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_saved_hireling_joins_with_its_owner_and_returns_in_the_leave_save() {
    let tables = item_tables();
    let save = with_hireling(character_save_with("Alpha", 0, &vitals(50, 0), &[]));
    let server = Server::start(None, 8);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create("MercGame", "Alpha", 0);
    alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
    alpha.upload(&save);
    alpha.join_act();
    let alpha_id = alpha.expect_player("Alpha");
    let received: Vec<ServerMessage> = alpha.settle(Duration::from_secs(2)).iter().cloned().collect();
    alpha.pending.clear();

    let pets: Vec<&s2c::AssignMerc> = received
        .iter()
        .filter_map(|message| match message {
            ServerMessage::AssignMerc(pet) => Some(pet),
            _ => None,
        })
        .collect();
    let [pet] = pets.as_slice() else { panic!("alpha: one 0x81: {received:?}") };
    assert_eq!(pet.pet_type, PET_TYPE_HIREABLE, "alpha: a hireable pet");
    assert_eq!(pet.owner_id, alpha_id, "alpha: the owner of the hireling");
    assert_eq!(pet.name_seed, 0x1234, "alpha: the saved name seed");
    assert_eq!(pet.monstats, ROGUE_SCOUT_CLASS, "alpha: the class of Hireling.txt id 1");
    let unit = received
        .iter()
        .find_map(|message| match message {
            ServerMessage::AssignNpc(unit) if unit.unit_id == pet.pet_id => Some(unit),
            _ => None,
        })
        .unwrap_or_else(|| panic!("alpha: the hireling unit {} is assigned: {received:?}", pet.pet_id));
    assert_eq!(unit.class_id, ROGUE_SCOUT_CLASS, "alpha: the hireling unit's class");
    assert!(unit.life > 0, "alpha: a living hireling");
    let own = received.iter().rev().find_map(|message| own_position(message, alpha_id)).expect("alpha: its own position");
    let near = (own[0] - i32::from(unit.x)).abs().max((own[1] - i32::from(unit.y)).abs());
    assert!(near <= 4, "alpha: the hireling stands by the player: {own:?} {:?}", (unit.x, unit.y));

    alpha.leave();
    let left = alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    assert_eq!(
        left[HIRELING_RECORD_OFFSET..HIRELING_RECORD_OFFSET + HIRELING_RECORD.len()],
        HIRELING_RECORD,
        "alpha: the saved hireling record"
    );
    let skills = left.windows(2).position(|w| w == b"if").unwrap();
    let mut pos = skills + 2 + SKILL_COUNT;
    read_item_list(&left, &mut pos, &tables).unwrap();
    read_corpse_list(&left, &mut pos, &tables).unwrap();
    assert_eq!(&left[pos..pos + 2], b"jf", "alpha: the expansion block follows the corpse list");
    pos += 2;
    let hireling_items = read_item_list(&left, &mut pos, &tables).expect("alpha: the hireling's item list");
    assert!(hireling_items.is_empty(), "alpha: the hireling carries nothing: {:?}", codes(&hireling_items));
    assert_eq!(&left[pos..pos + 2], b"kf", "alpha: the golem block follows the hireling list");
    alpha.expect_closed("the closed connection");
    server.finished();
}

/// Games that `serve-control --debug-commands` puts into a chosen state through its `debug`
/// command on standard input (a monster class next to a player, an item at its feet, a warp),
/// with the players' clients over TCP/IP.
mod debug_commands {
    use std::{
        io::{BufRead, BufReader},
        process::{Child, ChildStdin, Command, Stdio},
    };

    use serde_json::{Map, Value, json};

    use super::*;

    const WINDOW1: i64 = 392;
    const ROGUE_HIRELING: i64 = 271;
    const ZOMBIE1: i64 = 5;
    const BLOOD_MOOR: i64 = 2;
    /// The Forgotten Tower's ground floor: a level without monsters.
    const FORGOTTEN_TOWER: i64 = 20;
    const MONSTER_MODE_DEATH: i64 = 0;
    const MONSTER_MODE_DEAD: i64 = 12;
    const RIGHT_ARM: u32 = 4;
    const STRENGTH: u32 = 0;
    const DEXTERITY: u32 = 2;
    const SAVED_PROGRESSION_OFFSET: usize = 37;
    /// The progression an expansion character needs for Nightmare.
    const EXPANSION_NIGHTMARE_TITLE: u8 = 5;

    /// `serve-control --debug-commands` as a child process.
    struct ControlHost {
        child: Child,
        stdin: ChildStdin,
        events: Receiver<Value>,
        pending: VecDeque<Value>,
        next_id: u32,
    }

    impl ControlHost {
        fn start() -> Self {
            let mut child = Command::new(env!("CARGO_BIN_EXE_d2-server"))
                .arg("serve-control")
                .arg("--data-dir")
                .arg(data_dir())
                .arg("--debug-commands")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(if env::var_os("D2_SERVER_TEST_LOG").is_some() {
                    Stdio::inherit()
                } else {
                    Stdio::null()
                })
                .spawn()
                .expect("start serve-control");
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (sender, events) = mpsc::channel();
            thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { return };
                    let event = serde_json::from_str::<Value>(&line)
                        .unwrap_or_else(|error| panic!("event line {line:?} is not JSON: {error}"));
                    if sender.send(event).is_err() {
                        return;
                    }
                }
            });
            let mut host = Self { child, stdin, events, pending: VecDeque::new(), next_id: 0 };
            host.expect("ready", |event| event["event"] == "ready");
            host
        }

        fn send(&mut self, command: &Value) {
            writeln!(self.stdin, "{command}").unwrap();
            self.stdin.flush().unwrap();
        }

        /// The first event, waiting or already received, that `wanted` accepts.
        fn expect(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
            let deadline = Instant::now() + LOAD_TIMEOUT;
            loop {
                if let Some(index) = self.pending.iter().position(&wanted) {
                    return self.pending.remove(index).unwrap();
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                match self.events.recv_timeout(remaining) {
                    Ok(event) => self.pending.push_back(event),
                    Err(error) => panic!("no {what} ({error}); pending {:?}", self.pending),
                }
            }
        }

        /// Hosts a game (`game` null: the first client creates it) and returns where it listens.
        fn host(&mut self, game: Value) -> SocketAddr {
            self.send(&json!({"cmd": "host", "id": "h", "listen": "127.0.0.1:0",
                              "game_seed": ROUTE_GAME_SEED, "game": game}));
            let listening = self.expect("listening", |event| event["event"] == "listening");
            listening["addr"].as_str().unwrap().parse().unwrap()
        }

        /// One `debug` command and its `debug` or `error` event.
        fn debug(&mut self, operation: Value) -> Value {
            self.next_id += 1;
            let id = format!("d{}", self.next_id);
            let mut command = Map::new();
            command.insert("cmd".into(), json!("debug"));
            command.insert("id".into(), json!(id));
            command.extend(operation.as_object().unwrap().clone());
            self.send(&Value::Object(command));
            let answer = self.expect(&format!("the answer to {operation}"), |event| {
                event["id"] == id.as_str() && (event["event"] == "debug" || event["event"] == "error")
            });
            eprintln!("debug: {operation} -> {answer}");
            answer
        }

        /// A `debug` command that succeeds.
        fn ok(&mut self, operation: Value) -> Value {
            let answer = self.debug(operation.clone());
            assert_eq!((&answer["event"], &answer["ok"]), (&json!("debug"), &json!(true)), "{operation}: {answer}");
            answer
        }

        /// A `debug` command that fails with `code`.
        fn fails(&mut self, operation: Value, code: &str) -> String {
            let answer = self.debug(operation.clone());
            assert_eq!((&answer["event"], &answer["code"]), (&json!("error"), &json!(code)), "{operation}: {answer}");
            answer["message"].as_str().unwrap().to_owned()
        }

        /// Shutdown, bye and a clean exit.
        fn finish(mut self) {
            self.send(&json!({"cmd": "shutdown"}));
            self.expect("bye", |event| event["event"] == "bye");
            let deadline = Instant::now() + SOCKET_TIMEOUT;
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    assert_eq!(status.code(), Some(0));
                    return;
                }
                assert!(Instant::now() < deadline, "serve-control still runs after bye");
                thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for ControlHost {
        fn drop(&mut self) {
            if self.child.try_wait().ok().flatten().is_none() {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    fn number(values: &Value, key: &str) -> i64 {
        values[key].as_i64().unwrap_or_else(|| panic!("{key} in {values}"))
    }

    fn excel(name: &str) -> Table {
        let mut archives = LegacyArchives::open(&data_dir(), true).unwrap();
        let path = format!(r"data\global\excel\{name}.txt");
        Table::parse(name, &archives.read(&path).unwrap().unwrap().bytes)
    }

    /// The `column` value of the row whose `key` column is `id`.
    fn excel_value(table: &Table, key: &str, id: i64, column: &str) -> i64 {
        let row = table
            .records()
            .into_iter()
            .find(|row| table.int(row, key) == id && !table.get(row, key).is_empty())
            .unwrap_or_else(|| panic!("no row {key} {id}"));
        table.int(row, column)
    }

    /// A Window (MonStats 392, `deathDmg`) placed next to a player in a level without monsters
    /// dies to the player's attacks and takes 1/32 of the player's life with it: the life the
    /// game keeps and the life the client is sent both drop by `life >> 5` at its death, and by
    /// nothing before it. An item spawned at the player's feet reaches the client as a ground
    /// item. The command's failures answer with their codes.
    #[test]
    #[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
    fn a_dying_window_takes_a_32nd_of_the_life_of_the_player_next_to_it() {
        const KILL_BUDGET: Duration = Duration::from_secs(120);
        let tables = item_tables();
        let axe = [saved_item(b"hax ", MODE_EQUIP, RIGHT_ARM, 0, 0, Some(28))];
        let stats = {
            let mut stats = vitals(50, 0);
            stats.extend([CharStat { id: STRENGTH, param: 0, value: 200 }, CharStat { id: DEXTERITY, param: 0, value: 150 }]);
            stats.sort_by_key(|stat| stat.id);
            stats
        };
        let save = character_save_with("Alpha", 4, &stats, &player_list(&axe, &tables));
        let mut host = ControlHost::start();
        host.fails(json!({"op": "player", "name": "Alpha"}), "idle");
        let address = host.host(Value::Null);
        let mut alpha = Client::connect("alpha", address);
        alpha.create("WindowGame", "Alpha", 4);
        alpha.expect_ready(EXPANSION_CLIENT_UPDATE);
        alpha.upload(&save);
        alpha.join_act();
        alpha.expect_player("Alpha");
        alpha.settle(Duration::from_secs(1));
        host.fails(json!({"op": "fly", "name": "Alpha"}), "bad-command");
        host.fails(json!({"op": "warp", "name": "Alpha"}), "bad-command");
        let nobody = host.fails(json!({"op": "player", "name": "Nobody"}), "debug");
        assert_eq!(nobody, "no player Nobody in the game");
        let unknown = host.fails(json!({"op": "spawn-monster", "name": "alpha", "class": 99_999}), "debug");
        assert_eq!(unknown, "no monster class 99999");

        let warped = host.ok(json!({"op": "warp", "name": "Alpha", "level": FORGOTTEN_TOWER}));
        assert_eq!(number(&warped, "level"), FORGOTTEN_TOWER, "the warp reaches the tower");
        alpha.settle(Duration::from_secs(2));
        alpha.pending.clear();

        // An item at the player's feet: the quest item drop path.
        let item = host.ok(json!({"op": "spawn-item", "name": "Alpha", "code": "hp1"}));
        assert_eq!(item["code"], "hp1");
        let item_id = number(&item, "guid") as u32;
        alpha.expect("the 0x9C of the spawned potion", SOCKET_TIMEOUT, |message| {
            item_message(message).is_some_and(|(id, _, code, _)| id == item_id && code == Some(*b"hp1 "))
        });

        let player = host.ok(json!({"op": "player", "name": "Alpha"}));
        let (px, py) = (number(&player, "x"), number(&player, "y"));
        let life_before = number(&player, "life");
        let window = host.ok(json!({"op": "spawn-monster", "name": "Alpha", "class": WINDOW1, "dx": 2, "dy": 0}));
        let window_id = number(&window, "guid") as u32;
        assert_eq!(number(&window, "class"), WINDOW1);
        let near = (number(&window, "x") - px).abs().max((number(&window, "y") - py).abs());
        assert!(near <= 2, "the window stands next to the player: {window} player {player}");
        alpha.expect("the 0xAC of the window", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::AssignNpc(npc) if npc.unit_id == window_id && i64::from(npc.class_id) == WINDOW1)
        });

        // Strike until the window dies; nothing else hurts the player before that.
        let deadline = Instant::now() + KILL_BUDGET;
        loop {
            assert!(Instant::now() < deadline, "the window survives {KILL_BUDGET:?} of attacks");
            let state = host.ok(json!({"op": "monster", "name": "Alpha", "guid": window_id}));
            if [MONSTER_MODE_DEATH, MONSTER_MODE_DEAD].contains(&number(&state, "mode")) {
                break;
            }
            let now = host.ok(json!({"op": "player", "name": "Alpha"}));
            assert_eq!(number(&now, "life"), life_before, "the living window does not hurt the player");
            alpha.send(ClientMessage::Cast(CastCommand {
                hand: CastHand::Left,
                repeat: CastRepeat::Press,
                stand: false,
                target: CastTarget::Unit { unit_type: 1, unit_id: window_id },
            }));
            alpha.settle(Duration::from_millis(300));
        }
        let expected = life_before - (life_before >> 5);
        let after = host.ok(json!({"op": "player", "name": "Alpha"}));
        assert_eq!(number(&after, "life"), expected, "the death takes life >> 5 of {life_before}");
        let shown = (expected >> 8) as u16;
        alpha.expect("the 0x18 or 0x95 of the reduced life", SOCKET_TIMEOUT, |message| match message {
            ServerMessage::Vitals(vitals) => vitals.life == shown,
            ServerMessage::VitalsPrediction(vitals) => vitals.life == shown,
            _ => false,
        });

        alpha.leave();
        alpha.expect_save("the leave save", SOCKET_TIMEOUT);
        alpha.expect_closed("the closed connection");
        host.expect("host-ended", |event| event["event"] == "host-ended");
        host.fails(json!({"op": "player", "name": "Alpha"}), "idle");
        host.finish();
    }

    /// The expansion Nightmare `save`: progression 5 and the Nightmare act byte active.
    fn nightmare(mut save: Vec<u8>) -> Vec<u8> {
        save[SAVED_PROGRESSION_OFFSET] = EXPANSION_NIGHTMARE_TITLE;
        save[SAVED_DIFFICULTY_OFFSET] = 0;
        save[SAVED_DIFFICULTY_OFFSET + 1] = 0x80;
        save[12..16].fill(0);
        let sum = checksum(&save);
        save[12..16].copy_from_slice(&sum.to_le_bytes());
        save
    }

    /// In an expansion Nightmare game a monster of a hireling class (a Rogue, MonStats 271)
    /// takes the level of the first difficulty column of its class and not the area's
    /// Nightmare level, while a plain monster (a Zombie, 5) placed next to it in the Blood Moor
    /// takes the area's expansion Nightmare level.
    #[test]
    #[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
    fn a_hireling_class_reads_the_first_difficulty_column_in_nightmare() {
        let monstats = excel("monstats");
        let levels = excel("levels");
        let rogue_level = excel_value(&monstats, "hcIdx", ROGUE_HIRELING, "Level");
        let rogue_nightmare = excel_value(&monstats, "hcIdx", ROGUE_HIRELING, "Level(N)");
        let moor_nightmare = excel_value(&levels, "Id", BLOOD_MOOR, "MonLvl2Ex");
        assert_ne!(rogue_level, rogue_nightmare, "the class's columns differ");
        assert_ne!(rogue_level, moor_nightmare, "the area level differs");

        let mut host = ControlHost::start();
        let address = host.host(json!({"name": "NightGame", "difficulty": "nightmare"}));
        let mut alpha = Client::connect("alpha", address);
        alpha.join("Alpha", 0);
        let flags = alpha.expect("0x01", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::GameFlags(_)));
        let ServerMessage::GameFlags(flags) = flags else { unreachable!() };
        assert_eq!(flags.difficulty, 1, "a Nightmare game");
        alpha.expect("0x02", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::LoadSuccessful(_)));
        alpha.set_pinging(true);
        alpha.upload(&nightmare(character_save_with("Alpha", 0, &vitals(50, 0), &[])));
        alpha.join_act();
        alpha.expect_player("Alpha");
        alpha.settle(Duration::from_secs(1));

        let warped = host.ok(json!({"op": "warp", "name": "Alpha", "level": BLOOD_MOOR}));
        assert_eq!(number(&warped, "level"), BLOOD_MOOR, "the warp reaches the Blood Moor");
        let rogue = host.ok(json!({"op": "spawn-monster", "name": "Alpha", "class": ROGUE_HIRELING, "dx": 3}));
        let zombie = host.ok(json!({"op": "spawn-monster", "name": "Alpha", "class": ZOMBIE1, "dy": 3}));
        assert_eq!(number(&rogue, "class"), ROGUE_HIRELING);
        assert_eq!(number(&zombie, "class"), ZOMBIE1);
        assert_eq!(number(&rogue, "level"), rogue_level, "the hireling class reads the first column: {rogue}");
        assert_eq!(number(&zombie, "level"), moor_nightmare, "a plain monster takes the area level: {zombie}");
        for (what, values) in [("rogue", &rogue), ("zombie", &zombie)] {
            let id = number(values, "guid") as u32;
            alpha.expect(&format!("the 0xAC of the {what}"), SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::AssignNpc(npc) if npc.unit_id == id)
            });
        }

        alpha.leave();
        alpha.expect_save("the leave save", SOCKET_TIMEOUT);
        alpha.expect_closed("the closed connection");
        host.expect("host-ended", |event| event["event"] == "host-ended");
        host.finish();
    }

    #[test]
    #[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
    fn spawn_corpse_places_selectable_dead_corpses_around_player() {
        let mut host = ControlHost::start();
        let address = host.host(json!({"name": "CorpseGame"}));
        let mut alpha = Client::connect("alpha", address);
        alpha.join("Alpha", 0);
        alpha.expect("0x01", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::GameFlags(_)));
        alpha.expect("0x02", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::LoadSuccessful(_)));
        alpha.set_pinging(true);
        alpha.upload(&character_save_with("Alpha", 0, &vitals(50, 0), &[]));
        alpha.join_act();
        alpha.expect_player("Alpha");
        alpha.settle(Duration::from_secs(1));

        let warped = host.ok(json!({"op": "warp", "name": "Alpha", "level": BLOOD_MOOR}));
        assert_eq!(number(&warped, "level"), BLOOD_MOOR);
        let spawned = host.ok(json!({"op": "spawn-corpse", "name": "Alpha", "class": ZOMBIE1, "dx": 2, "dy": 0, "count": 3}));
        assert_eq!(number(&spawned, "class"), ZOMBIE1);
        assert_eq!(number(&spawned, "mode"), MONSTER_MODE_DEAD);
        assert_eq!(number(&spawned, "life"), 0);
        assert!(number(&spawned, "max_life") > 0, "corpse keeps max_life for Corpse Explosion: {spawned}");
        assert_eq!(number(&spawned, "corpse_selectable"), 1);
        assert_eq!(number(&spawned, "count"), 3);
        let guids: Vec<u32> = spawned["guids"]
            .as_array()
            .expect("guids array")
            .iter()
            .map(|v| v.as_u64().expect("guid u64") as u32)
            .collect();
        assert_eq!(guids.len(), 3);
        for id in guids {
            let msg = alpha.expect(&format!("the 0xAC of corpse {id}"), SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::AssignNpc(npc) if npc.unit_id == id)
            });
            let ServerMessage::AssignNpc(npc) = msg else { unreachable!() };
            assert_eq!(npc.life, 0, "corpse 0xAC must have 0 life");
            assert_eq!(npc.bits[0] & 0x0F, MONSTER_MODE_DEAD as u8, "corpse 0xAC must start in mode::DEAD (12)");
        }

        alpha.leave();
        alpha.expect_save("the leave save", SOCKET_TIMEOUT);
        alpha.expect_closed("the closed connection");
        host.expect("host-ended", |event| event["event"] == "host-ended");
        host.finish();
    }
}

/// Selling a unique Stone of Jordan in a Hell TCP/IP game announces both the sale count
/// (`0x5A` type `0x11`) and "Diablo Walks the Earth" (`0x5A` type `0x12`).
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn selling_a_stone_of_jordan_in_hell_tcpip_triggers_diablo_clone() {
    const CLASS_AKARA: u16 = 0x94;
    const HELL_DIFFICULTY: u8 = 2;
    const EXPANSION_HELL_TITLE: u8 = 10;
    const MENU_TRADE: u32 = 1;
    const UNIT_MONSTER: u32 = 1;

    let mut archives = LegacyArchives::open(&data_dir(), true).unwrap();
    let unique_bin = archives
        .read(r"data\global\excel\uniqueitems.bin")
        .unwrap()
        .unwrap()
        .bytes;
    let unique_count = u32::from_le_bytes(unique_bin[..4].try_into().unwrap()) as usize;
    let soj_row = (0..unique_count)
        .find(|&row| {
            let record = &unique_bin[4 + row * 0x14c..4 + (row + 1) * 0x14c];
            let text = &record[2..2 + 32];
            &text[..text.iter().position(|&b| b == 0).unwrap_or(32)] == b"The Stone of Jordan"
        })
        .expect("The Stone of Jordan in UniqueItems.bin") as u32;

    let tables = item_tables();
    let soj = Item {
        flags: F_IDENTIFIED | F_JUSTSAVED,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x: 0,
        y: 0,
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
            quality: Quality::Unique(soj_row),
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
    };
    let list = player_list(&[soj], &tables);
    let mut save = character_save_with("CloneSeller", 0, &vitals(50, 0), &list);
    save[37] = EXPANSION_HELL_TITLE;
    save[0x2b] = 50;
    save[SAVED_DIFFICULTY_OFFSET..SAVED_DIFFICULTY_OFFSET + 3].copy_from_slice(&[0, 0, 0x80]);
    save[12..16].fill(0);
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());

    let server = Server::start_with(None, 1, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let mut alpha = Client::connect("alpha", server.address);
    alpha.create_in_difficulty("CloneGame", "CloneSeller", 0, HELL_DIFFICULTY);
    alpha.expect_ready_in_difficulty(EXPANSION_CLIENT_UPDATE, HELL_DIFFICULTY);
    alpha.upload(&save);
    alpha.join_act();
    let alpha_id = alpha.expect_player("CloneSeller");
    let received: Vec<ServerMessage> = alpha.settle(Duration::from_secs(2)).iter().cloned().collect();
    alpha.pending.clear();

    let ring_id = received
        .iter()
        .filter_map(item_message)
        .find(|&(_, _, code, _)| code == Some(*b"rin "))
        .map(|(id, ..)| id)
        .expect("loaded Stone of Jordan");

    let mut akara = received.iter().find_map(|message| match message {
        ServerMessage::AssignNpc(npc) if npc.class_id == CLASS_AKARA => Some((npc.unit_id, [i32::from(npc.x), i32::from(npc.y)])),
        _ => None,
    });
    let mut at = received.iter().rev().find_map(|message| own_position(message, alpha_id));
    if akara.is_none() {
        let route: Vec<[i32; 2]> = LIVE_ROUTE[..7]
            .iter()
            .map(|point| point.map(i32::from))
            .chain([[4532, 4612]])
            .collect();
        let (found, seen) = walk_until(&mut alpha, alpha_id, at, &route, None, Duration::from_secs(60), |message| match message {
            ServerMessage::AssignNpc(npc) if npc.class_id == CLASS_AKARA => Some((npc.unit_id, [i32::from(npc.x), i32::from(npc.y)])),
            _ => None,
        });
        if let Some(pos) = seen.iter().rev().find_map(|message| own_position(message, alpha_id)) {
            at = Some(pos);
        }
        akara = Some(found);
    }
    let (akara_id, akara_pos) = akara.expect("Akara assigned");

    // Walk along the open east town road into Akara's clearing, then up to her.
    let to_akara: Vec<[i32; 2]> = LIVE_ROUTE[..7]
        .iter()
        .map(|point| point.map(i32::from))
        .chain([[4532, 4612], akara_pos])
        .collect();
    if at.is_none_or(|p| (p[0] - akara_pos[0]).abs().max((p[1] - akara_pos[1]).abs()) > 4) {
        let _ = walk_until(&mut alpha, alpha_id, at, &to_akara, None, Duration::from_secs(30), |message| {
            own_position(message, alpha_id)
                .filter(|&p| (p[0] - akara_pos[0]).abs().max((p[1] - akara_pos[1]).abs()) <= 4)
        });
    }
    let greet_deadline = Instant::now() + SOCKET_TIMEOUT;
    let mut greeted = false;
    let mut last_interact: Option<Instant> = None;
    while Instant::now() < greet_deadline && !greeted {
        if last_interact.is_none_or(|t| t.elapsed() >= Duration::from_millis(200)) {
            alpha.send(ClientMessage::Move(MoveCommand::RunToUnit { unit_type: UNIT_MONSTER, unit_id: akara_id }));
            alpha.send(ClientMessage::Interact(c2s::Interact { unit_type: UNIT_MONSTER, unit_id: akara_id }));
            last_interact = Some(Instant::now());
        }
        alpha.poll(Duration::from_millis(50));
        if alpha.pending.drain(..).any(|m| matches!(m, ServerMessage::NpcInfo(info) if info.unit_id == akara_id)) {
            greeted = true;
        }
    }
    assert!(greeted, "Akara did not answer 0x13 Interact with 0x27 NpcInfo");
    alpha.send(ClientMessage::NpcInit(c2s::NpcInit { unit_type: UNIT_MONSTER, unit_id: akara_id }));
    alpha.send(ClientMessage::NpcTrade(c2s::NpcTrade { action: MENU_TRADE, npc_id: akara_id, item_id: 0 }));
    alpha.expect("Akara trade stock", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::ItemWorld(_)));
    alpha.settle(Duration::from_millis(300));
    alpha.pending.clear();

    alpha.send(ClientMessage::NpcSell(c2s::NpcSell {
        npc_id: akara_id,
        item_id: ring_id,
        item_mode: 0,
        zero_0b: 0,
        cost: 0,
    }));

    let mut events = Vec::new();
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    while Instant::now() < deadline && events.len() < 2 {
        match alpha.events.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Message(ServerMessage::GameEvent(event))) => {
                if let GameEvent::Text { event_type: kind @ (0x11 | 0x12), color, param, .. } = GameEvent::parse(&event) {
                    events.push((kind, color, param));
                }
            }
            Ok(Event::Closed(reason)) => panic!("closed before Diablo Clone notices: {reason}"),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => panic!("reader stopped before Diablo Clone notices"),
        }
    }
    assert_eq!(events, [(0x11, 4, 1), (0x12, 4, 0)], "Hell TCP/IP SoJ sale must emit count and walk notices");

    alpha.leave();
    alpha.expect_save("the leave save", SOCKET_TIMEOUT);
    alpha.expect_closed("the closed connection");
    server.finished();
}
