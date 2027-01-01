//! `serve-control` as a child process: its command and event lines, the games it hosts one
//! after another, its errors, its exit statuses and its memory over many games.

use std::{
    collections::VecDeque,
    env,
    io::{BufRead, BufReader, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use d2_gs::{
    d2gs_compression::Inbound,
    d2gs_messages::{ClientMessage, FrameLen, ServerMessage, c2s, s2c_frame_len},
    movement::{MoveCommand, ServerMotion},
    open_game::{self, ReturnAssembler, join_request, upload_parts},
};
use d2_save::{
    save_header::{MAGIC, SaveHeader, VERSION, checksum},
    save_sections::{SKILL_COUNT, STATS_OFFSET, encode_stats},
};
use serde_json::{Value, json};

const PING_EVERY: Duration = Duration::from_millis(500);

fn scaled_ping_every() -> Duration {
    let scale = env::var("D2_SERVER_TIME_SCALE")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(1);
    Duration::from_millis((PING_EVERY.as_millis() as u64 / scale).max(200))
}
const SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
/// The data read, a world build and the first JoinAct.
const LOAD_TIMEOUT: Duration = Duration::from_secs(120);
const EXPANSION_CLIENT_UPDATE: u32 = 0x0010_0004;
const SAVED_NAME_OFFSET: usize = 20;
const SAVED_STATUS_OFFSET: usize = 36;
const SAVED_CLASS_OFFSET: usize = 40;
const SAVED_SKILL_COUNT_OFFSET: usize = 0x2a;
const SAVED_LEVEL_OFFSET: usize = 0x2b;
const SAVED_TIMESTAMP_OFFSET: usize = 0x30;
const SAVED_DIFFICULTY_OFFSET: usize = 0xa8;

fn data_dir() -> PathBuf {
    PathBuf::from(env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"))
}

/// A level-1 expansion softcore character in Act I of Normal, with no items.
fn character_save(name: &str, class_id: u8, title: u8) -> Vec<u8> {
    let mut bytes = vec![0; STATS_OFFSET];
    bytes[335..345].copy_from_slice(b"Woo!\x06\0\0\0\x2a\x01");
    bytes[633..641].copy_from_slice(b"WS\x01\0\0\0\x50\0");
    for offset in [641, 665, 689] {
        bytes[offset..offset + 2].copy_from_slice(&0x0102_u16.to_le_bytes());
    }
    bytes[713..717].copy_from_slice(&[0x01, 0x77, 0x34, 0x00]);
    bytes.extend_from_slice(&encode_stats(&[], |_| None).unwrap());
    bytes.extend_from_slice(b"if");
    bytes.extend_from_slice(&[0; SKILL_COUNT]);
    bytes.extend_from_slice(b"JM\0\0");
    bytes.extend_from_slice(b"JM\0\0jfkf\0");
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
    bytes[SAVED_NAME_OFFSET..SAVED_NAME_OFFSET + name.len()].copy_from_slice(name.as_bytes());
    bytes[SAVED_STATUS_OFFSET] = 0x20;
    bytes[SAVED_STATUS_OFFSET + 1] = title;
    bytes[SAVED_CLASS_OFFSET] = class_id;
    bytes[SAVED_SKILL_COUNT_OFFSET] = SKILL_COUNT as u8;
    bytes[SAVED_LEVEL_OFFSET] = 1;
    bytes[SAVED_TIMESTAMP_OFFSET..SAVED_TIMESTAMP_OFFSET + 4]
        .copy_from_slice(&946_684_800_u32.to_le_bytes());
    bytes[SAVED_DIFFICULTY_OFFSET] = 0x80;
    let size = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&size.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    bytes
}

fn saved_name(save: &[u8]) -> Vec<u8> {
    let name = SaveHeader::parse(save).expect("a returned save parses").name;
    let end = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
    name[..end].to_vec()
}

/// The control host as a child process.
struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<Value>,
    pending: VecDeque<Value>,
    /// The `prepared` events `next` passed over.
    prepared: Vec<Value>,
    /// The event reader drops the event output after the next line it reads.
    close_events: Arc<AtomicBool>,
}

impl Host {
    fn start(args: &[&str]) -> Self {
        Self::start_with(args, &[])
    }

    fn start_with(args: &[&str], vars: &[(&str, &str)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_d2-server"))
            .arg("serve-control")
            .args(args)
            .envs(vars.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if env::var_os("D2_SERVER_TEST_LOG").is_some() {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .spawn()
            .expect("start serve-control");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let close_events = Arc::new(AtomicBool::new(false));
        let close = Arc::clone(&close_events);
        let (sender, events) = mpsc::channel();
        thread::spawn(move || {
            let mut lines = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match lines.read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                if close.load(Ordering::Acquire) {
                    return;
                }
                let event = serde_json::from_str::<Value>(&line)
                    .unwrap_or_else(|error| panic!("event line {line:?} is not JSON: {error}"));
                if sender.send(event).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            stdin,
            events,
            pending: VecDeque::new(),
            prepared: Vec::new(),
            close_events,
        }
    }

    fn legacy() -> Self {
        Self::start(&["--data-dir", data_dir().to_str().unwrap()])
    }

    fn send(&mut self, command: &str) {
        let stdin = self.stdin.as_mut().expect("standard input is open");
        writeln!(stdin, "{command}").unwrap();
        stdin.flush().unwrap();
    }

    fn command(&mut self, command: Value) {
        self.send(&command.to_string());
    }

    fn close_input(&mut self) {
        self.stdin = None;
    }

    /// The first event, waiting or already received, that `wanted` accepts; the others stay
    /// queued in order.
    fn expect_with(&mut self, what: &str, timeout: Duration, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(index) = self.pending.iter().position(&wanted) {
                return self.pending.remove(index).unwrap();
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(remaining) {
                Ok(event) => self.pending.push_back(event),
                Err(RecvTimeoutError::Timeout) => {
                    panic!("no {what} within {timeout:?}; pending {:?}", self.pending)
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("the event output ended before {what}; pending {:?}", self.pending)
                }
            }
        }
    }

    fn expect(&mut self, event: &str) -> Value {
        self.expect_with(event, LOAD_TIMEOUT, |value| value["event"] == event)
    }

    /// The next event, which must be `event`. `prepared` events come between the others when
    /// their preparation ends; they are set aside in `prepared`.
    fn next(&mut self, event: &str) -> Value {
        let next = loop {
            let next = match self.pending.pop_front() {
                Some(next) => next,
                None => self
                    .events
                    .recv_timeout(LOAD_TIMEOUT)
                    .unwrap_or_else(|error| panic!("no event, expected {event}: {error}")),
            };
            if next["event"] == "prepared" && event != "prepared" {
                self.prepared.push(next);
                continue;
            }
            break next;
        };
        assert_eq!(next["event"], event, "expected {event}, got {next}");
        next
    }

    fn no_more_events(&mut self, wait: Duration) {
        self.pending.retain(|event| event["event"] != "prepared");
        assert!(self.pending.is_empty(), "unexpected events {:?}", self.pending);
        while let Ok(event) = self.events.recv_timeout(wait) {
            if event["event"] != "prepared" {
                panic!("unexpected event {event}");
            }
        }
    }

    fn wait(&mut self, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("serve-control still runs after {timeout:?}");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Hosts a game and returns where it listens.
    fn host(&mut self, command: Value) -> SocketAddr {
        let id = command["id"].clone();
        self.command(command);
        let listening = self.expect("listening");
        assert_eq!(listening["id"], id);
        listening["addr"].as_str().unwrap().parse().unwrap()
    }

    fn rss_kib(&self) -> u64 {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id())).unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
            .expect("VmRSS")
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

enum Received {
    Message(ServerMessage),
    Closed(String),
}

struct Client {
    label: &'static str,
    writer: Arc<Mutex<TcpStream>>,
    received: Receiver<Received>,
    pending: VecDeque<ServerMessage>,
    closed: Option<String>,
    pinging: Arc<AtomicBool>,
    /// The title of the character it uploads (the high byte of the save status).
    title: u8,
}

impl Client {
    fn connect(label: &'static str, address: SocketAddr) -> Self {
        let socket = TcpStream::connect_timeout(&address, SOCKET_TIMEOUT).unwrap();
        socket.set_nodelay(true).unwrap();
        socket.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        let writer = Arc::new(Mutex::new(socket.try_clone().unwrap()));
        let mut inbound = Inbound::new(socket);
        let mut greeting = [0; 2];
        inbound.read_exact(&mut greeting).unwrap();
        assert_eq!(greeting, open_game::GREETING, "{label}: Huffman greeting");
        inbound.apply_compression_info(&greeting, &mut Vec::new());
        inbound.get_ref().set_read_timeout(None).unwrap();
        let (sender, received) = mpsc::channel();
        thread::spawn(move || {
            loop {
                match read_message(&mut inbound) {
                    Ok(message) => {
                        if sender.send(Received::Message(message)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Received::Closed(error));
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
            writer,
            received,
            pending: VecDeque::new(),
            closed: None,
            pinging,
            title: 0,
        }
    }

    fn send(&mut self, message: ClientMessage) {
        self.writer.lock().unwrap().write_all(&message.encode()).unwrap();
    }

    fn create(&mut self, game: &str, name: &str, class_id: u8) {
        self.send(ClientMessage::NewGame(c2s::NewGame {
            game_name: game.as_bytes().to_vec(),
            game_type: 2,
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
        self.send(ClientMessage::JoinGame(join_request(0, class_id, true, 0, name.as_bytes())));
    }

    fn expect_ready(&mut self) {
        self.expect("0x01", SOCKET_TIMEOUT, |message| matches!(message, ServerMessage::GameFlags(_)));
        self.expect("0x02", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::LoadSuccessful(_))
        });
        self.pinging.store(true, Ordering::Release);
    }

    /// Logs on with `logon`, uploads the character and enters the game.
    fn enter(&mut self, logon: impl FnOnce(&mut Self), name: &str, class_id: u8) {
        logon(self);
        self.expect_ready();
        for part in upload_parts(&character_save(name, class_id, self.title)).unwrap() {
            self.send(ClientMessage::SaveUpload(part));
        }
        self.send(ClientMessage::JoinAct(c2s::JoinAct {}));
        self.expect("0x04", LOAD_TIMEOUT, |message| matches!(message, ServerMessage::LoadComplete(_)));
    }

    fn leave(&mut self) {
        self.pinging.store(false, Ordering::Release);
        self.send(ClientMessage::EndGame(c2s::EndGame {}));
    }

    fn poll(&mut self, wait: Duration) {
        match self.received.recv_timeout(wait) {
            Ok(Received::Message(message)) => self.pending.push_back(message),
            Ok(Received::Closed(reason)) => self.closed = Some(reason),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                self.closed.get_or_insert_with(|| "reader ended".into());
            }
        }
    }

    fn expect(&mut self, what: &str, timeout: Duration, wanted: impl Fn(&ServerMessage) -> bool) -> ServerMessage {
        let deadline = Instant::now() + timeout;
        let mut scanned = 0;
        loop {
            if let Some(index) = self.pending.iter().skip(scanned).position(&wanted) {
                return self.pending.remove(scanned + index).unwrap();
            }
            scanned = self.pending.len();
            if let Some(reason) = &self.closed {
                panic!("{}: closed ({reason}) while waiting for {what}", self.label);
            }
            assert!(Instant::now() < deadline, "{}: no {what} within {timeout:?}", self.label);
            self.poll(Duration::from_millis(20));
        }
    }

    fn expect_save(&mut self, what: &str) -> Vec<u8> {
        let mut assembler = ReturnAssembler::new();
        loop {
            let ServerMessage::SavePart(part) = self.expect(what, SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::SavePart(_))
            }) else {
                unreachable!()
            };
            if let Some(save) = assembler.push(&part).unwrap() {
                return save;
            }
        }
    }

    fn expect_closed(&mut self, what: &str) {
        let deadline = Instant::now() + SOCKET_TIMEOUT;
        while self.closed.is_none() {
            assert!(Instant::now() < deadline, "{}: still open, expected {what}", self.label);
            self.poll(Duration::from_millis(20));
        }
    }

    /// The end of a game: 0xB0, the save of `name`, 0x06 and the close. Returns the save.
    fn expect_game_end(&mut self, name: &str) -> Vec<u8> {
        self.pinging.store(false, Ordering::Release);
        self.expect("0xB0", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::Motion(ServerMotion::Terminated))
        });
        let save = self.expect_save("the end save");
        assert_eq!(saved_name(&save), name.as_bytes(), "{}", self.label);
        self.expect("0x06", SOCKET_TIMEOUT, |message| {
            matches!(message, ServerMessage::GameExitSuccessful(_))
        });
        self.expect_closed("the closed connection");
        save
    }

    fn close(&self) {
        self.pinging.store(false, Ordering::Release);
        let _ = self.writer.lock().unwrap().shutdown(Shutdown::Both);
    }
}

fn read_message(inbound: &mut Inbound<TcpStream>) -> Result<ServerMessage, String> {
    let mut buffer = Vec::new();
    loop {
        match s2c_frame_len(&buffer) {
            FrameLen::Complete(size) if buffer.len() == size => {
                return ServerMessage::decode(&buffer)
                    .map_err(|error| format!("undecodable {buffer:02x?}: {error:?}"));
            }
            FrameLen::Unsupported => return Err(format!("unsupported frame {buffer:02x?}")),
            FrameLen::Complete(_) | FrameLen::Incomplete => {}
        }
        let mut byte = [0];
        inbound
            .read_exact(&mut byte)
            .map_err(|error| format!("{error} after {buffer:02x?}"))?;
        buffer.push(byte[0]);
    }
}

fn expect_ready(host: &mut Host) -> Value {
    let ready = host.next("ready");
    assert_eq!(ready["protocol"], 1);
    assert!(ready["server"].as_str().is_some_and(|server| !server.is_empty()), "{ready}");
    assert_eq!(ready["data"], "legacy");
    assert_eq!(ready["data_build"], Value::Null, "the classic data names no build");
    assert!(ready["load_ms"].is_u64(), "{ready}");
    ready
}

/// One process hosts a game a client creates, ends it with stop-host, hosts a game it creates
/// itself on another port until its last player leaves, hosts a third and ends it with
/// shutdown. Each game reports its creation, its players and their saves.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn games_follow_one_another_in_one_process() {
    let mut host = Host::legacy();
    expect_ready(&mut host);
    host.command(json!({"cmd": "status", "id": "s0"}));
    assert_eq!(
        host.next("status"),
        json!({"event": "status", "id": "s0", "state": "idle", "addr": null, "players": []})
    );

    // A game the first client creates; stop-host ends it.
    let first = host.host(json!({"cmd": "host", "id": "h1", "listen": "127.0.0.1:0", "seats": 8}));
    let mut alpha = Client::connect("alpha", first);
    alpha.enter(|client| client.create("FirstGame", "Alpha", 1), "Alpha", 1);
    assert_eq!(
        host.next("game"),
        json!({"event": "game", "id": "h1", "name": "FirstGame", "difficulty": "normal",
               "hardcore": false, "classic": false})
    );
    assert_eq!(
        host.next("player"),
        json!({"event": "player", "kind": "joined", "id": "h1", "seat": 0, "name": "Alpha",
               "class": "sorceress"})
    );
    host.command(json!({"cmd": "status", "id": "s1", "unknown": [1]}));
    assert_eq!(
        host.next("status"),
        json!({"event": "status", "id": "s1", "state": "hosting", "addr": first.to_string(),
               "players": [{"seat": 0, "name": "Alpha"}]})
    );
    host.command(json!({"cmd": "host", "id": "h1b", "listen": "127.0.0.1:0"}));
    let busy = host.next("error");
    assert_eq!((&busy["id"], &busy["code"]), (&json!("h1b"), &json!("busy")));

    host.command(json!({"cmd": "stop-host", "id": "x1"}));
    let save = alpha.expect_game_end("Alpha");
    assert_eq!(
        host.next("save"),
        json!({"event": "save", "id": "h1", "name": "Alpha", "bytes": save.len(), "reason": "end"})
    );
    assert_eq!(
        host.next("player"),
        json!({"event": "player", "kind": "left", "id": "h1", "seat": 0, "name": "Alpha",
               "cause": "ended"})
    );
    assert_eq!(host.next("host-ended"), json!({"event": "host-ended", "id": "h1", "reason": "stopped"}));
    host.command(json!({"cmd": "stop-host", "id": "x2"}));
    let idle = host.next("error");
    assert_eq!((&idle["id"], &idle["code"]), (&json!("x2"), &json!("idle")));

    // A game the host creates: it exists before the host listens; its last player's leave
    // ends it.
    host.command(json!({"cmd": "host", "id": "h2", "listen": "127.0.0.1:0", "seats": 2,
                        "game": {"name": "Second", "difficulty": "normal"}}));
    assert_eq!(
        host.next("game"),
        json!({"event": "game", "id": "h2", "name": "Second", "difficulty": "normal",
               "hardcore": false, "classic": false})
    );
    let listening = host.next("listening");
    let second: SocketAddr = listening["addr"].as_str().unwrap().parse().unwrap();
    assert_ne!(second, first, "the second game listens on its own port");
    assert!(TcpStream::connect_timeout(&first, SOCKET_TIMEOUT).is_err(), "the first listener closed");
    let mut beta = Client::connect("beta", second);
    beta.enter(|client| client.join("Beta", 3), "Beta", 3);
    assert_eq!(host.next("player")["class"], "paladin");
    beta.leave();
    let save = beta.expect_save("the leave save");
    assert_eq!(saved_name(&save), b"Beta");
    assert_eq!(
        host.next("save"),
        json!({"event": "save", "id": "h2", "name": "Beta", "bytes": save.len(), "reason": "leave"})
    );
    assert_eq!(
        host.next("player"),
        json!({"event": "player", "kind": "left", "id": "h2", "seat": 0, "name": "Beta",
               "cause": "left"})
    );
    assert_eq!(
        host.next("host-ended"),
        json!({"event": "host-ended", "id": "h2", "reason": "last-player-left"})
    );

    // A third game; shutdown ends it in order and ends the process.
    let third = host.host(json!({"cmd": "host", "id": "h3", "listen": "127.0.0.1:0"}));
    let mut gamma = Client::connect("gamma", third);
    gamma.enter(|client| client.create("Third", "Gamma", 4), "Gamma", 4);
    host.next("game");
    host.next("player");
    host.command(json!({"cmd": "shutdown"}));
    gamma.expect_game_end("Gamma");
    assert_eq!(host.next("save")["reason"], "end");
    assert_eq!(host.next("player")["cause"], "ended");
    assert_eq!(host.next("host-ended"), json!({"event": "host-ended", "id": "h3", "reason": "stopped"}));
    assert_eq!(host.next("bye"), json!({"event": "bye"}));
    let status = host.wait(SOCKET_TIMEOUT);
    assert_eq!(status.code(), Some(0));
    alpha.close();
}

/// The host prepares the next game's world after ready and again after each game ended: a
/// `prepared` event names its mode. A game of another mode or with a forced seed builds its
/// own world, and the next game is prepared for the mode of the last one.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn the_next_game_is_prepared_after_ready_and_after_each_game() {
    let mut host = Host::legacy();
    expect_ready(&mut host);
    let prepared = host.next("prepared");
    assert_eq!((&prepared["difficulty"], &prepared["classic"]), (&json!("normal"), &json!(false)), "{prepared}");
    assert!(prepared["ms"].is_u64(), "{prepared}");

    let play = |host: &mut Host, command: Value, create: bool| {
        let id = command["id"].clone();
        // A Nightmare game admits a character with the expansion Nightmare title.
        let nightmare = command["game"]["difficulty"] == "nightmare";
        let address = host.host(command);
        let mut alpha = Client::connect("alpha", address);
        if nightmare {
            alpha.title = 5;
        }
        if create {
            alpha.enter(|client| client.create("Prepared", "Alpha", 1), "Alpha", 1);
        } else {
            alpha.enter(|client| client.join("Alpha", 1), "Alpha", 1);
        }
        host.expect_with("alpha's join", LOAD_TIMEOUT, |event| event["event"] == "player");
        host.command(json!({"cmd": "stop-host"}));
        alpha.expect_game_end("Alpha");
        let ended = host.expect_with("the game's end", LOAD_TIMEOUT, |event| event["event"] == "host-ended");
        assert_eq!(ended["id"], id);
        let prepared = host.expect("prepared");
        host.pending.clear();
        prepared
    };
    // The prepared game, a game with a forced seed and a hosted game of another mode.
    let prepared = play(&mut host, json!({"cmd": "host", "id": "p1", "listen": "127.0.0.1:0"}), true);
    assert_eq!(prepared["difficulty"], "normal");
    let seeded = json!({"cmd": "host", "id": "p2", "listen": "127.0.0.1:0", "game_seed": 77});
    assert_eq!(play(&mut host, seeded, true)["difficulty"], "normal");
    let nightmare = json!({"cmd": "host", "id": "p3", "listen": "127.0.0.1:0",
                           "game": {"name": "Night", "difficulty": "nightmare"}});
    let prepared = play(&mut host, nightmare.clone(), false);
    assert_eq!((&prepared["difficulty"], &prepared["classic"]), (&json!("nightmare"), &json!(false)));
    // The next game of that mode starts from the prepared world.
    let mut nightmare = nightmare;
    nightmare["id"] = json!("p4");
    play(&mut host, nightmare, false);
    host.command(json!({"cmd": "shutdown"}));
    host.expect("bye");
    assert_eq!(host.wait(SOCKET_TIMEOUT).code(), Some(0));
}

/// Commands sent before ready wait for it. Check protocol errors and shutdown at EOF.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn failed_commands_report_their_codes_and_the_input_end_ends_the_host() {
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_addr = taken.local_addr().unwrap();
    let mut host = Host::legacy();
    host.command(json!({"cmd": "status", "id": "early"}));
    host.send("not json");
    host.send("");
    host.send("[1, 2]");
    host.command(json!({"id": "nocmd"}));
    host.command(json!({"cmd": "fly", "id": "fly"}));
    host.command(json!({"cmd": "status", "id": 7}));
    host.command(json!({"cmd": "host", "id": "badseats", "listen": "127.0.0.1:0", "seats": 9}));
    host.command(json!({"cmd": "host", "id": "badgame", "listen": "127.0.0.1:0",
                        "game": {"name": "x", "difficulty": "easy"}}));
    host.command(json!({"cmd": "host", "id": "nolisten"}));
    host.command(json!({"cmd": "stop-host", "id": "idle"}));
    host.command(json!({"cmd": "host", "id": "taken", "listen": taken_addr.to_string()}));
    host.command(json!({"cmd": "status", "id": "after"}));

    expect_ready(&mut host);
    assert_eq!(host.next("status")["id"], "early");
    let mut failure = |id: Value, code: &str| {
        let error = host.next("error");
        assert_eq!((&error["id"], &error["code"]), (&id, &json!(code)), "{error}");
        assert!(error["message"].as_str().is_some_and(|message| !message.is_empty()));
    };
    failure(Value::Null, "bad-command");
    failure(Value::Null, "bad-command");
    failure(json!("nocmd"), "bad-command");
    failure(json!("fly"), "bad-command");
    failure(Value::Null, "bad-command");
    failure(json!("badseats"), "bad-command");
    failure(json!("badgame"), "bad-command");
    failure(json!("nolisten"), "bad-command");
    failure(json!("idle"), "idle");
    failure(json!("taken"), "bind");
    let after = host.next("status");
    assert_eq!((&after["id"], &after["state"]), (&json!("after"), &json!("idle")));

    // The end of the input ends a running game in order.
    let address = host.host(json!({"cmd": "host", "id": "eof", "listen": "127.0.0.1:0"}));
    let mut alpha = Client::connect("alpha", address);
    alpha.enter(|client| client.create("EofGame", "Alpha", 0), "Alpha", 0);
    host.next("game");
    assert_eq!(host.next("player")["class"], "amazon");
    host.command(json!({"cmd": "debug", "id": "request", "op": "player", "name": "Alpha"}));
    let error = host.next("error");
    assert_eq!(error["id"], "request");
    assert_eq!(error["code"], "bad-command");
    host.close_input();
    alpha.expect_game_end("Alpha");
    host.next("save");
    host.next("player");
    assert_eq!(host.next("host-ended")["reason"], "stopped");
    host.next("bye");
    assert_eq!(host.wait(SOCKET_TIMEOUT).code(), Some(0));
    host.no_more_events(Duration::from_millis(100));
    drop(taken);
}

/// Data that cannot be read: an error event, no ready, status 1. An invalid command line:
/// status 2 and no event.
#[test]
fn unreadable_data_and_bad_arguments_exit_with_their_status() {
    let missing = env::temp_dir().join("d2-server-serve-control-missing-data");
    let mut host = Host::start(&["--data-dir", missing.to_str().unwrap()]);
    let error = host.next("error");
    assert_eq!((&error["id"], &error["code"]), (&Value::Null, &json!("data")), "{error}");
    assert_eq!(host.wait(SOCKET_TIMEOUT).code(), Some(1));
    host.no_more_events(Duration::from_millis(100));

    for args in [
        &["--bogus"][..],
        &[][..],
        &["--data-dir"][..],
        &["--data", "neither", "--data-dir", "x"][..],
        &["--debug-commands", "--data-dir", "x"][..],
    ] {
        let mut host = Host::start(args);
        assert_eq!(host.wait(SOCKET_TIMEOUT).code(), Some(2), "{args:?}");
        host.no_more_events(Duration::from_millis(100));
    }
}

/// An event output the parent closed ends the host the way the end of the input does: every
/// player gets 0xB0, its save and 0x06, and the process exits.
#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn a_closed_event_output_ends_the_host_in_order() {
    let mut host = Host::legacy();
    expect_ready(&mut host);
    let address = host.host(json!({"cmd": "host", "id": "pipe", "listen": "127.0.0.1:0"}));
    let mut alpha = Client::connect("alpha", address);
    alpha.enter(|client| client.create("PipeGame", "Alpha", 2), "Alpha", 2);
    let mut beta = Client::connect("beta", address);
    beta.enter(|client| client.join("Beta", 5), "Beta", 5);
    host.expect_with("both players", LOAD_TIMEOUT, |event| event["name"] == "Beta");

    // The reader drops the event output after the next line: the answer to this status.
    host.close_events.store(true, Ordering::Release);
    host.command(json!({"cmd": "status"}));
    // Wait for the reader to drop the output, then make the host write to it.
    thread::sleep(Duration::from_millis(500));
    host.command(json!({"cmd": "status"}));

    alpha.expect_game_end("Alpha");
    beta.expect_game_end("Beta");
    let status = host.wait(SOCKET_TIMEOUT);
    assert_eq!(status.code(), Some(0), "the orderly end exits normally");
}

/// Many games in one process: the resident memory after each game, printed, stays within a
/// bound once the first games warmed the process. The host runs with one allocator arena, so
/// its resident memory follows what it holds rather than what idle per-thread arenas keep.
#[test]
#[cfg(target_os = "linux")]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn memory_stays_bounded_over_many_games() {
    const GAMES: usize = 20;
    let data_dir = data_dir();
    let mut host = Host::start_with(
        &["--data-dir", data_dir.to_str().unwrap()],
        &[("MALLOC_ARENA_MAX", "1")],
    );
    expect_ready(&mut host);
    let mut rss = vec![host.rss_kib()];
    for game in 0..GAMES {
        let address = host.host(json!({"cmd": "host", "id": format!("g{game}"), "listen": "127.0.0.1:0"}));
        let mut alpha = Client::connect("alpha", address);
        alpha.enter(|client| client.create("Cycle", "Alpha", 1), "Alpha", 1);
        let mut beta = Client::connect("beta", address);
        beta.enter(|client| client.join("Beta", 4), "Beta", 4);
        host.expect_with("beta's join", LOAD_TIMEOUT, |event| event["name"] == "Beta");
        beta.leave();
        beta.expect_save("beta's leave save");
        host.command(json!({"cmd": "stop-host"}));
        alpha.expect_game_end("Alpha");
        host.expect_with("the game's end", LOAD_TIMEOUT, |event| event["event"] == "host-ended");
        host.pending.clear();
        rss.push(host.rss_kib());
    }
    eprintln!("VmRSS kiB after ready and after each game: {rss:?}");
    host.command(json!({"cmd": "shutdown"}));
    host.expect("bye");
    assert_eq!(host.wait(SOCKET_TIMEOUT).code(), Some(0));
    let warmed = rss[2];
    let last = *rss.last().unwrap();
    // An ended game frees its world and its room sets; the host holds the next game's
    // world, prepared after each game.
    assert!(
        last <= warmed + 8 * 1024,
        "resident memory grew from {warmed} kiB after two games to {last} kiB after {GAMES}: {rss:?}"
    );
}
