//! `serve-control`: a TCP/IP host that reads its data once and then hosts one game after
//! another on command. Commands arrive as JSON lines on standard input, events leave as JSON
//! lines on the event output; everything else the process writes is its log.
//!
//! Protocol 1:
//!
//! * events: `ready`, `prepared`, `listening`, `game`, `player` (`joined`, `left`), `save`,
//!   `host-ended`, `status`, `error` and `bye`. `prepared` tells that the next game's world is
//!   built: a `host` without `game_seed` whose game has its mode starts from it;
//! * commands: `host`, `stop-host`, `status` and `shutdown`. A command's optional `id` string
//!   comes back in the events it causes; the events of a hosted game carry the id of its
//!   `host` command. Unknown fields are ignored. Commands sent before `ready` wait for it.
//! * with `--debug-commands`, also the `debug` command and its `debug` event: an operation
//!   (`spawn-monster`, `spawn-item`, `warp`, `player`, `monster`, see `debug_commands`) for a
//!   player of the hosted game, run in the game's next frame after the clients' input. It fails
//!   with `idle` when no game is hosted and with `debug` when the player has not joined or the
//!   game cannot run it. Without the switch `debug` is an unknown cmd.
//!
//! The end of the input, `shutdown`, an interrupt and an event output that can no longer be
//! written all end the host the same way: a running game ends (every player gets 0xB0, the
//! save of its character and 0x06), `host-ended` and `bye` follow, and the process exits.

use std::{
    collections::VecDeque,
    io::{self, BufRead, Write},
    net::{IpAddr, SocketAddr, TcpListener},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    character::live_world::DebugCommand,
    data_source::DataRoot,
    debug_commands,
    host::StopHandle,
    multi_peer::MAX_REALM_SEATS,
    realm::LiveGameSettings,
    tcpip::{
        DebugRun, GameReport, HostedGame, LeaveCause, Loading, PlayerReport, Preloaded, PreparedWorld,
        SaveReason, Session, SessionEnd, SessionEvents, prebuilt_settings, serve_session_with_world,
    },
};

/// The version of the command and event lines.
pub const PROTOCOL: u32 = 1;
/// The process status after `bye`.
pub const EXIT_CLEAN: u8 = 0;
/// The process status when the data could not be read: an `error` event, and no `ready`.
pub const EXIT_PRELOAD: u8 = 1;
/// The process status for an invalid command line.
pub const EXIT_USAGE: u8 = 2;

/// The port of `listen` when it names only an address.
const DEFAULT_PORT: u16 = d2_gs::open_game::GAME_PORT;
/// How often the control loop looks at the interrupt.
const POLL: Duration = Duration::from_millis(50);
const GAME_NAME_BYTES: usize = 15;
const CLASS_NAMES: [&str; 8] = [
    "amazon",
    "sorceress",
    "necromancer",
    "paladin",
    "barbarian",
    "druid",
    "assassin",
    "warlock",
];
const DIFFICULTY_NAMES: [&str; 3] = ["normal", "nightmare", "hell"];

/// The settings of a control host, fixed for its process.
pub struct Control {
    pub data_root: DataRoot,
    /// The short revision the `ready` event reports.
    pub server: String,
    /// Whether the `debug` command is accepted (`--debug-commands`).
    pub debug_commands: bool,
}

type Id = Option<String>;

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "kebab-case")]
enum Event {
    Ready {
        protocol: u32,
        server: String,
        data: &'static str,
        data_build: Option<u32>,
        load_ms: u64,
    },
    /// The next game's world is built: a `host` of this mode without a seed starts from it.
    Prepared {
        difficulty: &'static str,
        classic: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        edition: Option<u8>,
        ms: u64,
    },
    Listening {
        id: Id,
        addr: String,
    },
    Game {
        id: Id,
        name: String,
        difficulty: &'static str,
        hardcore: bool,
        classic: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        edition: Option<u8>,
    },
    Player(PlayerEvent),
    Save {
        id: Id,
        name: String,
        bytes: usize,
        reason: &'static str,
    },
    HostEnded {
        id: Id,
        reason: &'static str,
    },
    Status {
        id: Id,
        state: &'static str,
        addr: Option<String>,
        players: Vec<StatusPlayer>,
    },
    Error {
        id: Id,
        code: &'static str,
        message: String,
    },
    Debug {
        id: Id,
        ok: bool,
        #[serde(flatten)]
        fields: Map<String, Value>,
    },
    Bye,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum PlayerEvent {
    Joined {
        id: Id,
        seat: u16,
        name: String,
        class: &'static str,
    },
    Left {
        id: Id,
        seat: u16,
        name: String,
        cause: &'static str,
    },
}

#[derive(Clone, Debug, Serialize)]
struct StatusPlayer {
    seat: u16,
    name: String,
}

fn failure(id: Id, code: &'static str, message: impl Into<String>) -> Event {
    Event::Error {
        id,
        code,
        message: message.into(),
    }
}

/// What the control loop waits for.
enum Message {
    Line(String),
    InputEnd,
    OutputBroken,
    Preloaded(Result<PreloadReport, (&'static str, String)>),
    /// The next game's world is built.
    Prepared {
        active: std::sync::Weak<()>,
        difficulty: u8,
        classic: bool,
        edition: Option<u8>,
        ms: u64,
    },
}

struct PreloadReport {
    data_build: Option<u32>,
    load_ms: u64,
}

/// The event output, written by its own thread so that a slow reader never holds up a game.
#[derive(Clone)]
struct Events(mpsc::Sender<Event>);

impl Events {
    fn emit(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

fn spawn_writer(
    mut out: Box<dyn Write + Send>,
    events: mpsc::Receiver<Event>,
    notify: mpsc::Sender<Message>,
) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("d2-control-events".into())
        .spawn(move || {
            let mut broken = false;
            for event in events {
                if broken {
                    continue;
                }
                let written = serde_json::to_vec(&event)
                    .map_err(io::Error::other)
                    .and_then(|mut line| {
                        line.push(b'\n');
                        out.write_all(&line)?;
                        out.flush()
                    });
                if let Err(error) = written {
                    eprintln!("event output failed: {error}; ending the host");
                    broken = true;
                    let _ = notify.send(Message::OutputBroken);
                }
            }
        })
}

fn spawn_reader(
    mut input: Box<dyn BufRead + Send>,
    notify: mpsc::Sender<Message>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("d2-control-commands".into())
        .spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                match input.read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        // A line that is not UTF-8 fails as JSON: a bad command.
                        let line = String::from_utf8_lossy(&line).into_owned();
                        if notify.send(Message::Line(line)).is_err() {
                            return;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        eprintln!("command input failed: {error}");
                        break;
                    }
                }
            }
            let _ = notify.send(Message::InputEnd);
        })?;
    Ok(())
}

/// The game being hosted.
struct Hosting {
    stop: StopHandle,
    addr: Option<SocketAddr>,
    players: Vec<StatusPlayer>,
    /// The debug commands for the game's next frame.
    debug: mpsc::Sender<DebugJob>,
}

/// A `debug` command on its way to the game.
struct DebugJob {
    id: Id,
    name: String,
    command: DebugCommand,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Option<Hosting>>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Option<Hosting>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Job {
    id: Id,
    listener: TcpListener,
    session: Session,
    stop: StopHandle,
    debug: mpsc::Receiver<DebugJob>,
    debug_commands: bool,
}

/// Run the control host until its end. Returns the process status.
pub fn run(
    control: Control,
    out: Box<dyn Write + Send>,
    input: Box<dyn BufRead + Send>,
    interrupt: &StopHandle,
) -> u8 {
    run_with_stash(control, out, input, interrupt, false)
}

/// Select one profile for all games served by this control host.
pub fn run_with_stash(
    control: Control,
    out: Box<dyn Write + Send>,
    input: Box<dyn BufRead + Send>,
    interrupt: &StopHandle,
    shared_stash: bool,
) -> u8 {
    run_with_options(control, out, input, interrupt, shared_stash, None)
}

/// Select one profile and optional TLS 1.3 + `bnet-crypt-vm` realm proof gate for all games
/// served by this control host.
pub fn run_with_options(
    control: Control,
    out: Box<dyn Write + Send>,
    input: Box<dyn BufRead + Send>,
    interrupt: &StopHandle,
    shared_stash: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
) -> u8 {
    let (notify, inbox) = mpsc::channel();
    let (event_sender, event_receiver) = mpsc::channel();
    let writer = match spawn_writer(out, event_receiver, notify.clone()) {
        Ok(writer) => writer,
        Err(error) => {
            eprintln!("event output thread: {error}");
            return EXIT_PRELOAD;
        }
    };
    let events = Events(event_sender);
    let finish = |events: Events, status: u8| {
        drop(events);
        let _ = writer.join();
        status
    };
    if let Err(error) = spawn_reader(input, notify.clone()) {
        events.emit(failure(None, "internal", format!("command input thread: {error}")));
        return finish(events, EXIT_PRELOAD);
    }
    let shared = Shared::default();
    let (jobs, job_inbox) = mpsc::channel::<Job>();
    let worker = {
        let events = events.clone();
        let shared = shared.clone();
        let notify = notify.clone();
        let data_root = control.data_root.clone();
        thread::Builder::new()
            .name("d2-control-host".into())
            .spawn(move || {
                host_games(
                    &data_root,
                    shared_stash,
                    realm_proof,
                    &events,
                    &shared,
                    &job_inbox,
                    &notify,
                )
            })
    };
    let worker = match worker {
        Ok(worker) => worker,
        Err(error) => {
            events.emit(failure(None, "internal", format!("host thread: {error}")));
            return finish(events, EXIT_PRELOAD);
        }
    };
    drop(notify);

    let mut ready = false;
    let mut ending = false;
    let mut backlog = VecDeque::<String>::new();
    loop {
        if interrupt.is_requested() {
            ending = true;
        }
        while ready && !ending {
            let Some(line) = backlog.pop_front() else {
                break;
            };
            ending = handle(&line, &events, &shared, &jobs, &control);
        }
        if ready && ending {
            break;
        }
        match inbox.recv_timeout(POLL) {
            Ok(Message::Line(line)) => backlog.push_back(line),
            Ok(Message::InputEnd | Message::OutputBroken) => ending = true,
            Ok(Message::Preloaded(Ok(report))) => {
                events.emit(Event::Ready {
                    protocol: PROTOCOL,
                    server: control.server.clone(),
                    data: control.data_root.kind.name(),
                    data_build: report.data_build,
                    load_ms: report.load_ms,
                });
                ready = true;
            }
            Ok(Message::Prepared { active, .. }) if active.upgrade().is_none() => {}
            Ok(Message::Prepared {
                active: _,
                difficulty,
                classic,
                edition,
                ms,
            }) => events.emit(Event::Prepared {
                difficulty: DIFFICULTY_NAMES
                    .get(usize::from(difficulty))
                    .copied()
                    .unwrap_or("normal"),
                classic,
                edition,
                ms,
            }),
            Ok(Message::Preloaded(Err((code, message)))) => {
                events.emit(failure(None, code, message));
                drop(jobs);
                let _ = worker.join();
                return finish(events, EXIT_PRELOAD);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                events.emit(failure(None, "internal", "the host thread ended"));
                return finish(events, EXIT_PRELOAD);
            }
        }
    }

    // The orderly end: the running game ends, its `host-ended` follows, then `bye`.
    if let Some(hosting) = shared.lock().as_ref() {
        hosting.stop.request_stop();
    }
    drop(jobs);
    if worker.join().is_err() {
        events.emit(failure(None, "internal", "the host thread panicked"));
    }
    events.emit(Event::Bye);
    finish(events, EXIT_CLEAN)
}

/// One command line. Returns whether the host ends.
fn handle(
    line: &str,
    events: &Events,
    shared: &Shared,
    jobs: &mpsc::Sender<Job>,
    control: &Control,
) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    let command = match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(command)) => command,
        Ok(_) => {
            events.emit(failure(None, "bad-command", "a command is a JSON object"));
            return false;
        }
        Err(fault) => {
            events.emit(failure(None, "bad-command", format!("not JSON: {fault}")));
            return false;
        }
    };
    let id = match command.get("id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => {
            events.emit(failure(None, "bad-command", "id is a string"));
            return false;
        }
    };
    match command.get("cmd").and_then(Value::as_str) {
        Some("host") => {
            let (listen, session) = match parse_host(&command, &control.data_root) {
                Ok(host) => host,
                Err(message) => {
                    events.emit(failure(id, "bad-command", message));
                    return false;
                }
            };
            let mut hosting = shared.lock();
            if hosting.is_some() {
                events.emit(failure(id, "busy", "a game is already hosted"));
                return false;
            }
            let listener = match TcpListener::bind(listen) {
                Ok(listener) => listener,
                Err(fault) => {
                    events.emit(failure(id, "bind", format!("bind {listen}: {fault}")));
                    return false;
                }
            };
            let stop = StopHandle::default();
            let (debug, debug_inbox) = mpsc::channel();
            *hosting = Some(Hosting {
                stop: stop.clone(),
                addr: None,
                players: Vec::new(),
                debug,
            });
            drop(hosting);
            let job = Job {
                id,
                listener,
                session,
                stop,
                debug: debug_inbox,
                debug_commands: control.debug_commands,
            };
            if jobs.send(job).is_err() {
                shared.lock().take();
                events.emit(failure(None, "internal", "the host thread ended"));
            }
        }
        Some("stop-host") => match shared.lock().as_ref() {
            Some(hosting) => hosting.stop.request_stop(),
            None => events.emit(failure(id, "idle", "no game is hosted")),
        },
        Some("status") => {
            let hosting = shared.lock();
            events.emit(match hosting.as_ref() {
                Some(hosting) => Event::Status {
                    id,
                    state: "hosting",
                    addr: hosting.addr.map(|addr| addr.to_string()),
                    players: hosting.players.clone(),
                },
                None => Event::Status {
                    id,
                    state: "idle",
                    addr: None,
                    players: Vec::new(),
                },
            });
        }
        Some("debug") if control.debug_commands => {
            let (name, command) = match debug_commands::parse(&command) {
                Ok(parsed) => parsed,
                Err(message) => {
                    events.emit(failure(id, "bad-command", message));
                    return false;
                }
            };
            let hosting = shared.lock();
            let Some(hosting) = hosting.as_ref() else {
                events.emit(failure(id, "idle", "no game is hosted"));
                return false;
            };
            // The game runs frames only while a client is connected: a command for a player
            // who has not joined is answered here.
            if !hosting
                .players
                .iter()
                .any(|player| player.name.eq_ignore_ascii_case(&name))
            {
                let message = format!("no player {name} in the game");
                events.emit(failure(id, "debug", message));
                return false;
            }
            let job = DebugJob {
                id: id.clone(),
                name,
                command,
            };
            if hosting.debug.send(job).is_err() {
                events.emit(failure(id, "idle", "no game is hosted"));
            }
        }
        Some("shutdown") => return true,
        Some(other) => events.emit(failure(id, "bad-command", format!("unknown cmd {other:?}"))),
        None => events.emit(failure(id, "bad-command", "a command names its cmd")),
    }
    false
}

fn parse_host(
    command: &Map<String, Value>,
    data_root: &DataRoot,
) -> Result<(SocketAddr, Session), String> {
    let listen = command
        .get("listen")
        .and_then(Value::as_str)
        .ok_or("host requires listen: \"ADDR[:PORT]\"")?;
    let listen = match listen.parse::<SocketAddr>() {
        Ok(listen) => listen,
        Err(_) => SocketAddr::new(
            listen
                .parse::<IpAddr>()
                .map_err(|_| format!("listen expects ADDR or ADDR:PORT, got {listen:?}"))?,
            DEFAULT_PORT,
        ),
    };
    let seats = match command.get("seats") {
        None | Some(Value::Null) => MAX_REALM_SEATS,
        Some(seats) => seats
            .as_u64()
            .and_then(|seats| usize::try_from(seats).ok())
            .filter(|seats| (1..=MAX_REALM_SEATS).contains(seats))
            .ok_or(format!("seats is 1 through {MAX_REALM_SEATS}"))?,
    };
    let game_seed = match command.get("game_seed") {
        None | Some(Value::Null) => None,
        Some(seed) => Some(
            seed.as_u64()
                .and_then(|seed| u32::try_from(seed).ok())
                .filter(|&seed| seed != u32::MAX)
                .ok_or("game_seed is 0 through 4294967294")?,
        ),
    };
    let hosted = match command.get("game") {
        None | Some(Value::Null) => None,
        Some(Value::Object(game)) => Some(parse_game(game, data_root.is_native_d2r())?),
        Some(_) => return Err("game is an object or null".into()),
    };
    Ok((
        listen,
        Session {
            seats,
            game_seed,
            hosted,
        },
    ))
}

fn parse_game(game: &Map<String, Value>, native: bool) -> Result<HostedGame, String> {
    let name = game
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| {
            (1..=GAME_NAME_BYTES).contains(&name.len())
                && name.bytes().all(|byte| byte.is_ascii_graphic() || byte == b' ')
        })
        .ok_or("game.name is 1 to 15 printable ASCII bytes")?;
    let difficulty = match game.get("difficulty") {
        None | Some(Value::Null) => 0,
        Some(difficulty) => difficulty
            .as_str()
            .and_then(|difficulty| DIFFICULTY_NAMES.iter().position(|name| *name == difficulty))
            .ok_or("game.difficulty is normal, nightmare or hell")? as u8,
    };
    let flag = |key: &str| match game.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(format!("game.{key} is true or false")),
    };
    let explicit_classic = match game.get("classic") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => return Err("game.classic is true or false".into()),
    };
    let (expansion, edition) = if native {
        let explicit_edition = match game.get("edition") {
            None | Some(Value::Null) => None,
            Some(value) => Some(match value {
                Value::Number(n) if n.as_u64() == Some(1) => 1,
                Value::Number(n) if n.as_u64() == Some(2) => 2,
                Value::Number(n) if n.as_u64() == Some(3) => 3,
                Value::String(s) if s.eq_ignore_ascii_case("classic") => 1,
                Value::String(s) if s.eq_ignore_ascii_case("expansion") => 2,
                Value::String(s) if s.eq_ignore_ascii_case("rotw") => 3,
                _ => return Err("game.edition is 1 (classic), 2 (expansion) or 3 (rotw)".into()),
            }),
        };
        match (explicit_edition, explicit_classic) {
            (Some(1), Some(false)) => return Err("game.edition 1 requires game.classic: true".into()),
            (Some(2 | 3), Some(true)) => return Err("game.edition 2 or 3 cannot set game.classic: true".into()),
            _ => {}
        }
        let edition = explicit_edition.unwrap_or(if explicit_classic == Some(true) { 1 } else { 3 });
        (edition != 1, edition)
    } else {
        let expansion = !explicit_classic.unwrap_or(false);
        (expansion, if expansion { 3 } else { 1 })
    };
    Ok(HostedGame {
        name: name.as_bytes().to_vec(),
        difficulty,
        hardcore: flag("hardcore")?,
        expansion,
        edition,
        terror_creator: match (native, game.get("creator")) {
            (true, Some(value)) => Some(value.as_str()
                .filter(|name| (1..=15).contains(&name.len()) && !name.chars().any(char::is_control))
                .ok_or("game.creator is a character name of 1 to 15 UTF-8 bytes")?
                .as_bytes().to_vec()),
            _ => None,
        },
        terror_zones: match (native, game.get("terror_zones")) {
            (true, Some(value)) => value.as_bool().ok_or("game.terror_zones is true or false")?,
            _ => true,
        },
    })
}

/// The host thread: reads the data, then runs each game it is given. Between games it holds
/// the next game's world, prepared on its own thread ([`Preparation`]).
fn host_games(
    data_root: &DataRoot,
    shared_stash: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    events: &Events,
    shared: &Shared,
    jobs: &mpsc::Receiver<Job>,
    notify: &mpsc::Sender<Message>,
) {
    let started = Instant::now();
    let loaded = catch_unwind(|| Preloaded::load_with_stash(data_root, shared_stash));
    let preloaded = match loaded {
        Ok(Ok(loaded)) => Arc::new(loaded),
        Ok(Err(fault)) => {
            let _ = notify.send(Message::Preloaded(Err(("data", fault.to_string()))));
            return;
        }
        Err(_) => {
            let message = "reading the data panicked".to_owned();
            let _ = notify.send(Message::Preloaded(Err(("internal", message))));
            return;
        }
    };
    let load_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    eprintln!("data read in {load_ms} ms: {}", preloaded.times());
    let report = PreloadReport {
        data_build: preloaded.data_build(),
        load_ms,
    };
    if notify.send(Message::Preloaded(Ok(report))).is_err() {
        return;
    }
    let loading = Loading::loaded(Arc::clone(&preloaded));
    let mut next = Some(Preparation::start(&preloaded, default_settings(), notify));
    for job in jobs {
        let settings = prebuilt_settings(&job.session);
        let prepared = next.take().and_then(|preparation| preparation.take(&job.session));
        host_game(
            &loading,
            data_root.is_native_d2r(),
            realm_proof.clone(),
            prepared,
            job,
            events,
            shared,
        );
        // The ended game's world is gone; the next one is prepared for the same settings.
        next = Some(Preparation::start(&preloaded, settings, notify));
    }
}

/// The settings of the game prepared before the first `host`.
fn default_settings() -> LiveGameSettings {
    prebuilt_settings(&Session {
        seats: 1,
        game_seed: None,
        hosted: None,
    })
}

/// The next game's world, built on its own thread while the host waits for its `host`: the
/// seed roll and the world a session would otherwise build when it starts. No game thread
/// runs for it until its session starts.
struct Preparation {
    // Dropping the reservation invalidates even a notification already queued for it.
    _active: Arc<()>,
    settings: LiveGameSettings,
    world: mpsc::Receiver<io::Result<PreparedWorld>>,
}

impl Preparation {
    fn start(
        preloaded: &Arc<Preloaded>,
        settings: LiveGameSettings,
        notify: &mpsc::Sender<Message>,
    ) -> Self {
        let active = Arc::new(());
        let reservation = Arc::downgrade(&active);
        let (sender, world) = mpsc::sync_channel(1);
        let preloaded = Arc::clone(preloaded);
        let notify = notify.clone();
        let spawned = thread::Builder::new()
            .name("d2-control-prepare".into())
            .spawn(move || {
                let started = Instant::now();
                let prepared = catch_unwind(AssertUnwindSafe(|| preloaded.prepare_world(settings)))
                    .unwrap_or_else(|_| Err(io::Error::other("preparing the next game panicked")));
                let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                match &prepared {
                    Ok(world) => {
                        let (difficulty, expansion, edition) = world.mode();
                        eprintln!("next game prepared in {ms} ms");
                        let _ = notify.send(Message::Prepared {
                            active: reservation,
                            difficulty,
                            classic: !expansion,
                            edition: preloaded.data_root().is_native_d2r().then_some(edition),
                            ms,
                        });
                    }
                    Err(error) => eprintln!("preparing the next game failed: {error}"),
                }
                let _ = sender.send(prepared);
            });
        if let Err(error) = spawned {
            eprintln!("preparing the next game: {error}");
        }
        Self { _active: active, settings, world }
    }

    /// Keep a matching preparation without waiting for it on the control thread.
    fn take(self, session: &Session) -> Option<mpsc::Receiver<io::Result<PreparedWorld>>> {
        if session.game_seed.is_some() || prebuilt_settings(session) != self.settings {
            return None;
        }
        Some(self.world)
    }
}

fn host_game(
    loading: &Loading<Preloaded>,
    native: bool,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    prepared: Option<mpsc::Receiver<io::Result<PreparedWorld>>>,
    job: Job,
    events: &Events,
    shared: &Shared,
) {
    let Job {
        id,
        listener,
        session,
        stop,
        debug,
        debug_commands,
    } = job;
    let reporter = Reporter {
        id: id.clone(),
        native,
        events,
        shared,
        debug: Mutex::new(debug),
        debug_commands,
    };
    let ready = |listener: &TcpListener| {
        let addr = listener.local_addr()?;
        if let Some(hosting) = shared.lock().as_mut() {
            hosting.addr = Some(addr);
        }
        eprintln!("listening {addr}");
        events.emit(Event::Listening {
            id: id.clone(),
            addr: addr.to_string(),
        });
        Ok(())
    };
    let started = Instant::now();
    let ended = catch_unwind(AssertUnwindSafe(|| {
        serve_session_with_world(
            loading,
            listener,
            session,
            &stop,
            &ready,
            None,
            &reporter,
            realm_proof,
            move || prepared?.recv().ok()?.ok(),
        )
    }));
    let reason = match ended {
        Ok(Ok(SessionEnd::Stopped)) => "stopped",
        Ok(Ok(SessionEnd::CreatorLeft)) => "creator-left",
        Ok(Ok(SessionEnd::LastPlayerLeft)) => "last-player-left",
        Ok(Err(fault)) => {
            events.emit(failure(id.clone(), "internal", fault.to_string()));
            "error"
        }
        Err(_) => {
            events.emit(failure(id.clone(), "internal", "the game panicked"));
            "error"
        }
    };
    eprintln!(
        "game ended ({reason}) after {} ms",
        started.elapsed().as_millis()
    );
    // The game is gone before its end is told, so a `host` read after `host-ended` is accepted.
    let mut hosting = shared.lock();
    hosting.take();
    // No command reaches the game once it is gone; those it did not run still get their answer.
    for job in reporter.take_debug() {
        events.emit(failure(job.id, "debug", "the game ended before the command ran"));
    }
    events.emit(Event::HostEnded { id, reason });
}

/// The events of one game, with the id of its `host` command.
struct Reporter<'a> {
    id: Id,
    native: bool,
    events: &'a Events,
    shared: &'a Shared,
    debug: Mutex<mpsc::Receiver<DebugJob>>,
    debug_commands: bool,
}

impl Reporter<'_> {
    fn take_debug(&self) -> Vec<DebugJob> {
        let inbox = self.debug.lock().unwrap_or_else(PoisonError::into_inner);
        inbox.try_iter().collect()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

impl SessionEvents for Reporter<'_> {
    fn game_created(&self, game: &GameReport) {
        self.events.emit(Event::Game {
            id: self.id.clone(),
            name: text(&game.name),
            difficulty: DIFFICULTY_NAMES
                .get(usize::from(game.difficulty))
                .copied()
                .unwrap_or("unknown"),
            hardcore: game.hardcore,
            classic: !game.expansion,
            edition: self.native.then_some(game.edition),
        });
    }

    fn player_joined(&self, player: &PlayerReport) {
        let name = text(&player.name);
        if let Some(hosting) = self.shared.lock().as_mut() {
            hosting.players.push(StatusPlayer {
                seat: player.seat,
                name: name.clone(),
            });
        }
        self.events.emit(Event::Player(PlayerEvent::Joined {
            id: self.id.clone(),
            seat: player.seat,
            name,
            class: CLASS_NAMES
                .get(usize::from(player.class_id))
                .copied()
                .unwrap_or("unknown"),
        }));
    }

    fn player_left(&self, player: &PlayerReport, cause: LeaveCause) {
        if let Some(hosting) = self.shared.lock().as_mut() {
            hosting.players.retain(|seated| seated.seat != player.seat);
        }
        self.events.emit(Event::Player(PlayerEvent::Left {
            id: self.id.clone(),
            seat: player.seat,
            name: text(&player.name),
            cause: match cause {
                LeaveCause::Left => "left",
                LeaveCause::Dropped => "dropped",
                LeaveCause::TimedOut => "timeout",
                LeaveCause::Disconnected => "disconnected",
                LeaveCause::Ended => "ended",
            },
        }));
    }

    fn save_sent(&self, name: &[u8], bytes: usize, reason: SaveReason) {
        self.events.emit(Event::Save {
            id: self.id.clone(),
            name: text(name),
            bytes,
            reason: match reason {
                SaveReason::Checkpoint => "checkpoint",
                SaveReason::Periodic => "periodic",
                SaveReason::Leave => "leave",
                SaveReason::Death => "death",
                SaveReason::Quest => "quest",
                SaveReason::End => "end",
            },
        });
    }

    fn debug_commands(&self, run: &mut DebugRun<'_>) {
        for job in self.take_debug() {
            self.events.emit(match run(&job.name, &job.command) {
                Ok(reply) => Event::Debug {
                    id: job.id,
                    ok: true,
                    fields: debug_commands::fields(reply),
                },
                Err(message) => failure(job.id, "debug", message),
            });
        }
    }

    fn dev_chat_commands(&self) -> bool {
        self.debug_commands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(line: &str) -> Result<(SocketAddr, Session), String> {
        match serde_json::from_str::<Value>(line).unwrap() {
            Value::Object(command) => parse_host(&command, &DataRoot::legacy("base")),
            _ => unreachable!(),
        }
    }

    #[test]
    fn host_commands_parse_their_defaults_and_refuse_bad_values() {
        let (listen, session) = host(r#"{"cmd":"host","listen":"127.0.0.1:0"}"#).unwrap();
        assert_eq!(listen, "127.0.0.1:0".parse().unwrap());
        assert_eq!(
            session,
            Session {
                seats: MAX_REALM_SEATS,
                game_seed: None,
                hosted: None
            }
        );
        let (listen, session) = host(
            r#"{"cmd":"host","listen":"0.0.0.0","seats":2,"game_seed":7,"extra":1,
                "game":{"name":"g 1","difficulty":"hell","hardcore":true,"classic":true}}"#,
        )
        .unwrap();
        assert_eq!(listen.port(), DEFAULT_PORT);
        assert_eq!(
            session,
            Session {
                seats: 2,
                game_seed: Some(7),
                hosted: Some(HostedGame {
                    name: b"g 1".to_vec(),
                    difficulty: 2,
                    expansion: false,
                    hardcore: true,
                    edition: 1,
                    terror_zones: true,
                    terror_creator: None,
                }),
            }
        );
        for bad in [
            r#"{"cmd":"host"}"#,
            r#"{"cmd":"host","listen":"nowhere"}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","seats":0}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","seats":9}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game_seed":4294967295}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game_seed":-1}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game":{"name":""}}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game":{"name":"sixteen-bytes-xx"}}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game":{"name":"a","difficulty":"easy"}}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game":{"name":"a","hardcore":1}}"#,
            r#"{"cmd":"host","listen":"127.0.0.1:0","game":"a"}"#,
        ] {
            assert!(host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn terror_zones_are_chosen_for_each_native_host() {
        use serde_json::json;

        let root = DataRoot::native_d2r("base");
        let host_game = |game: Value| {
            let command = json!({"cmd": "host", "listen": "127.0.0.1", "game": game});
            parse_host(command.as_object().unwrap(), &root)
                .map(|(_, session)| session.hosted.map(|game| game.terror_zones))
        };
        assert_eq!(host_game(json!({"name": "a", "terror_zones": false})), Ok(Some(false)));
        assert_eq!(host_game(json!({"name": "a"})), Ok(Some(true)));
        assert_eq!(host_game(json!({"name": "a", "terror_zones": true})), Ok(Some(true)));
        assert_eq!(host_game(Value::Null), Ok(None));
        for value in [json!(null), json!("off"), json!(0), json!([]), json!({})] {
            let error = host_game(json!({"name": "a", "terror_zones": value})).unwrap_err();
            assert_eq!(error, "game.terror_zones is true or false");
        }
    }

    #[test]
    fn native_zone_creator_uses_the_uploaded_character_name_limits() {
        use serde_json::json;

        let creator = |name: Value| {
            let game = json!({"name":"host", "creator":name, "terror_zones":true});
            parse_game(game.as_object().unwrap(), true).map(|g| g.terror_creator)
        };
        assert_eq!(creator(json!("Founder")).unwrap(), Some(b"Founder".to_vec()));
        for invalid in [json!(""), json!("1234567890123456"), json!("a\u{0}b"), json!(42), json!(null)] {
            assert!(creator(invalid).is_err());
        }
    }

    #[test]
    fn terror_zones_remain_an_unknown_game_field_for_legacy_hosts() {
        use crate::data_source::DataKind;
        use serde_json::json;

        for kind in [DataKind::Legacy, DataKind::D2r] {
            let root = DataRoot::new(kind, "base");
            for value in [json!(false), json!("off"), json!(null)] {
                let command = json!({
                    "cmd": "host", "listen": "127.0.0.1",
                    "game": {"name": "a", "terror_zones": value, "creator": 42}
                });
                let (_, session) = parse_host(command.as_object().unwrap(), &root).unwrap();
                assert!(session.hosted.unwrap().terror_zones);
            }
        }
    }

    #[test]
    fn native_edition_parses_all_three_v105_editions_and_validates_classic() {
        use serde_json::json;

        let root = DataRoot::native_d2r("base");
        let parse = |game: Value| {
            let command = json!({"cmd": "host", "listen": "127.0.0.1", "game": game});
            parse_host(command.as_object().unwrap(), &root)
                .map(|(_, session)| session.hosted.map(|g| (g.edition, g.expansion)))
        };
        assert_eq!(parse(json!({"name": "a"})), Ok(Some((3, true))));
        assert_eq!(parse(json!({"name": "a", "classic": true})), Ok(Some((1, false))));
        assert_eq!(parse(json!({"name": "a", "edition": 1})), Ok(Some((1, false))));
        assert_eq!(parse(json!({"name": "a", "edition": "classic", "classic": true})), Ok(Some((1, false))));
        assert_eq!(parse(json!({"name": "a", "edition": 2})), Ok(Some((2, true))));
        assert_eq!(parse(json!({"name": "a", "edition": "expansion", "classic": false})), Ok(Some((2, true))));
        assert_eq!(parse(json!({"name": "a", "edition": 3})), Ok(Some((3, true))));
        assert_eq!(parse(json!({"name": "a", "edition": "rotw"})), Ok(Some((3, true))));
        for bad in [
            json!({"name": "a", "edition": 0}),
            json!({"name": "a", "edition": 4}),
            json!({"name": "a", "edition": "lod"}),
            json!({"name": "a", "edition": true}),
            json!({"name": "a", "edition": 1, "classic": false}),
            json!({"name": "a", "edition": 2, "classic": true}),
            json!({"name": "a", "edition": 3, "classic": true}),
        ] {
            assert!(parse(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn native_warlock_join_reports_the_class_name() {
        let (send, receive) = mpsc::channel();
        let events = Events(send);
        let shared = Shared::default();
        let reporter = Reporter {
            id: None,
            native: true,
            events: &events,
            shared: &shared,
            debug: Mutex::new(mpsc::channel().1),
            debug_commands: false,
        };
        for (class_id, expected) in [(6, "assassin"), (7, "warlock"), (8, "unknown")] {
            reporter.player_joined(&PlayerReport { seat: 0, name: b"Hero".to_vec(), class_id });
            let Event::Player(PlayerEvent::Joined { class, .. }) = receive.try_recv().unwrap() else {
                panic!("expected player join event");
            };
            assert_eq!(class, expected);
        }
    }

    #[test]
    fn events_serialize_with_their_tag_first() {
        let line = serde_json::to_string(&Event::Player(PlayerEvent::Left {
            id: None,
            seat: 1,
            name: "a".into(),
            cause: "left",
        }))
        .unwrap();
        assert_eq!(
            line,
            r#"{"event":"player","kind":"left","id":null,"seat":1,"name":"a","cause":"left"}"#
        );
        assert_eq!(serde_json::to_string(&Event::Bye).unwrap(), r#"{"event":"bye"}"#);
        let fields = serde_json::json!({"guid": 5, "code": "hp1"});
        let Value::Object(fields) = fields else {
            unreachable!()
        };
        let line = serde_json::to_string(&Event::Debug {
            id: Some("d1".into()),
            ok: true,
            fields,
        })
        .unwrap();
        assert_eq!(
            line,
            r#"{"event":"debug","id":"d1","ok":true,"code":"hp1","guid":5}"#
        );
    }
}
