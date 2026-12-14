use std::{
    io,
    net::{TcpListener, TcpStream},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use d2_save::save_header::SaveHeader;
use d2_gs::{d2gs_messages::{ClientMessage, ServerMessage, c2s::JoinGame, s2c}, movement::{MoveCommand, ServerMotion}};

use crate::{
    host::StopHandle,
    in_game_dispatch::GameActivity,
    save_transfer::{self, DrainEnd, SaveTransfer},
    tick::{FrameEvents, NormalDispatchGate, TickGate},
    transport::{
        Compression, Connection, MAX_WRITE_FRAMES, QUEUED_PACKET_BYTES, Receive,
        SOCKET_WRITE_TIMEOUT, pack_queued_messages,
    },
};

pub(crate) mod egress_frames;

pub use egress_frames::queue_load_into;

use egress_frames::EgressFrames;

pub(crate) const SOCKET_POLL: Duration = Duration::from_millis(4);
pub(crate) const ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REALM_PRE_LOGON_PEERS: usize = 4;
const MAX_COMMANDS_PER_FRAME: usize = 128;
pub(crate) const MAX_REPLIES_PER_PEER: usize = 128;
const INITIAL_IDLE_GRACE_MILLIS: u32 = 180_000;
const ACTIVE_IDLE_MILLIS: u32 = 45_000;
const HARDCORE_IDLE_MILLIS: u32 = 10_000;
const HARDCORE_IDLE_HEARTBEATS: u8 = 11;
const SAVED_HARDCORE_STATUS: u8 = 0x04;
const HARDCORE_ARENA_FLAG: u32 = 0x0800;
const FIRST_SESSION_CONTROL_OPCODE: u8 = 0x67;
pub(crate) const PERIODIC_SAVE_FRAMES: u32 = 8_192;
const GAME_LIST_NAME_BYTES: usize = 48;
const MAX_GAME_NAME_BYTES: usize = 15;
const GAME_LIST_END_ID: u16 = u16::MAX;
// The fixed fields of the join request a client sends for a hosted character.
const JOIN_VERSION: u32 = 14;
const JOIN_PRODUCT_CONSTANT: u32 = 0xED5F_CC50;
const JOIN_CONSTANT: u32 = 0x91A5_19B6;
const JOIN_NAME_BYTES: usize = 16;

/// Expansion admission ticket with launcher-supplied profile and credentials.
pub struct JoinTicket {
    request: JoinGame,
    required_class: Option<u8>,
    game_name: Option<[u8; GAME_LIST_NAME_BYTES]>,
    hardcore: bool,
}

impl JoinTicket {
    pub fn new(game_hash: u32, game_token: u16, profile: &str) -> io::Result<Self> {
        Self::build(game_hash, game_token, profile, None, false)
    }

    /// The negotiated native open game uses UTF-8 bytes in the same fixed name field.
    pub fn for_native_open_game(game_token: u16, profile: &str) -> io::Result<Self> {
        Self::build(0, game_token, profile, None, true)
    }

    pub fn for_character(
        game_hash: u32,
        game_token: u16,
        profile: &str,
        class_id: u8,
    ) -> io::Result<Self> {
        Self::build(game_hash, game_token, profile, Some(class_id), false)
    }

    /// Use the identity and mode from a locally validated save header.
    pub fn for_saved_character(
        game_hash: u32,
        game_token: u16,
        header: &SaveHeader<'_>,
    ) -> io::Result<Self> {
        let name = std::str::from_utf8(header.name)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut ticket = Self::for_character(game_hash, game_token, name, header.class_id)?;
        ticket.hardcore = header.status & SAVED_HARDCORE_STATUS != 0;
        Ok(ticket)
    }

    /// Admit the client into a hardcore game: its readiness and idle watchdog follow the mode.
    pub fn with_hardcore(mut self, hardcore: bool) -> Self {
        self.hardcore = hardcore;
        self
    }

    /// Advertise the game associated with this ticket using its legacy name bytes.
    pub fn with_game_name(mut self, name: &[u8]) -> io::Result<Self> {
        if name.is_empty() || name.len() > MAX_GAME_NAME_BYTES || name.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "game name must contain 1 to 15 non-NUL bytes",
            ));
        }
        if self.request.game_id == GAME_LIST_END_ID {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "game token 65535 is reserved for the hosted-game list terminator",
            ));
        }
        let mut game_name = [0; GAME_LIST_NAME_BYTES];
        game_name[..name.len()].copy_from_slice(name);
        self.game_name = Some(game_name);
        Ok(self)
    }

    fn build(
        game_hash: u32,
        game_token: u16,
        profile: &str,
        required_class: Option<u8>,
        native: bool,
    ) -> io::Result<Self> {
        let name = profile.as_bytes();
        let invalid = if native {
            profile.chars().any(char::is_control)
        } else {
            !name.is_ascii() || name.contains(&0)
        };
        if name.is_empty() || name.len() > 15 || invalid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid character name",
            ));
        }
        let mut client_name = name.to_vec();
        client_name.resize(JOIN_NAME_BYTES, 0);
        Ok(Self {
            request: JoinGame {
                token: game_hash,
                game_id: game_token,
                class_id: required_class.unwrap_or_default(),
                version: JOIN_VERSION,
                product_constant: JOIN_PRODUCT_CONSTANT,
                join_constant: JOIN_CONSTANT,
                locale: 0,
                client_name,
            },
            required_class,
            game_name: None,
            hardcore: false,
        })
    }

    pub(crate) fn accepts(&self, request: &JoinGame) -> bool {
        self.matches_credentials(request) && request.client_name == self.request.client_name
    }

    /// Check the decoded login before consuming a realm vouch. Realm names use the
    /// same ASCII equivalence as the trusted saved identity, including fixed-width padding.
    pub fn matches_realm_logon(&self, request: &JoinGame) -> bool {
        self.request.token == 0
            && self.required_class.is_some()
            && self.matches_credentials(request)
            && request
                .client_name
                .eq_ignore_ascii_case(&self.request.client_name)
    }

    fn matches_credentials(&self, request: &JoinGame) -> bool {
        let expected = &self.request;
        request.token == expected.token
            && request.game_id == expected.game_id
            && request.version == expected.version
            && request.product_constant == expected.product_constant
            && request.join_constant == expected.join_constant
            && self
                .required_class
                .is_none_or(|class| request.class_id == class)
    }

    pub(crate) fn readiness(&self, mut flags: s2c::GameFlags) -> [ServerMessage; 3] {
        if self.hardcore {
            flags.arena_flags |= HARDCORE_ARENA_FLAG;
        }
        [
            ServerMessage::GameFlags(flags),
            ServerMessage::GameLoading(s2c::GameLoading {}),
            ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}),
        ]
    }

    pub(crate) fn idle_watchdog(&self, now_millis: u64) -> IdleWatchdog {
        IdleWatchdog::new(now_millis, self.hardcore)
    }
}

/// The host owns the socket and the frame clock. The application owns its state.
pub trait Application {
    fn game_flags(&self) -> s2c::GameFlags;
    /// Load application state and produce its first packets after JoinAct.
    fn load(&mut self) -> io::Result<ApplicationLoad>;
    fn advance(&mut self, frame: u32, commands: &[ClientMessage])
    -> io::Result<Vec<ServerMessage>>;
    /// Run `advance` with the client's state at frame start. `owner_ready` becomes true once an
    /// earlier frame has written LoadComplete (state 4).
    fn advance_frame(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
        _owner_ready: bool,
    ) -> io::Result<Vec<ServerMessage>> {
        self.advance(frame, commands)
    }
    /// Give voluntary leave priority over intrinsic hotkey binds pending in the same frame.
    fn leave_precedes_pending_hotkeys(&self) -> bool {
        false
    }
    /// Queue active Pong responses for normal transport dispatch.
    /// Pings received before application load keep their admission behavior.
    /// Read closure and shutdown can end the session before a pending Pong flush.
    fn queue_active_pongs(&self) -> bool {
        false
    }
    /// Whether this session's controlled player and its required nearby rooms are ready.
    fn owner_ready_for_load_complete(&self) -> bool {
        false
    }
    /// Advance the owner after successful live-frame output, even without commands.
    /// The owner's LoadComplete must have been written on an earlier frame.
    /// The frame is the absolute accepted frame. Return owner output in delivery order.
    fn advance_ready_owner(
        &mut self,
        _frame: u64,
        _commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        Ok(Vec::new())
    }
    /// Use the bounded queue to send final-frame replies and the two leave commands.
    /// Only an ordinary graceful leave uses this option.
    fn queue_graceful_leave_replies(&self) -> bool {
        false
    }
    /// Checkpoint an active session when the host reaches the save interval.
    /// Applications can skip the write if their persistent state is unchanged.
    fn save_periodic(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Read the controlled player once after loading. If present, `session::egress_frames`
    /// queues replies, Pongs and owner output. Client updates generate 0x04 in place of
    /// scripted LoadComplete and the flush adds vitals.
    fn egress_client(&mut self) -> Option<crate::egress::frame::Client> {
        None
    }
    /// Quest state installed with the egress client's placement: authored post-kill states and
    /// the timers their kill callbacks armed. Read once after `egress_client`.
    fn egress_quests(&mut self) -> Option<crate::egress::quests::QuestFixture> {
        None
    }
    /// Bootstrap index for the initial vitals update. `None` queues it after the bootstrap.
    fn egress_load_priming_at(&self) -> Option<usize> {
        None
    }
    fn save(&mut self) -> io::Result<()>;
    /// LAN and open Battle.net hosts load the client's 0x6C upload at JoinAct and return the
    /// save in 0xB3 parts on leave or shutdown.
    fn open_host(&self) -> bool {
        false
    }
    /// Install the uploaded bytes before `load`. A refusal returns `Ok(Err(code))` with the
    /// reason for 0xB4 (`s2c::SystemError`).
    fn load_network_save(&mut self, _save: &[u8]) -> io::Result<Result<(), u32>> {
        Err(io::Error::other("this application has no network save loader"))
    }
    /// Serialized player save for an open host.
    fn save_to_buffer(&mut self) -> io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    /// Read once after each frame to check whether a quest requested a save transfer. An open
    /// host then saves and sends all 0xB3 parts.
    fn take_save_file_request(&mut self) -> bool {
        false
    }
}

/// JoinAct refusal code for an open-host client with no uploaded save bytes.
pub const NO_NETWORK_SAVE: u32 = 0x0e;

/// Save the player and send all 0xB3 parts directly in mode 0. Three consecutive failures
/// discard the save and disconnect the client.
fn send_save_file(
    connection: &mut Connection<TcpStream>,
    application: &mut dyn Application,
    transfer: &mut SaveTransfer,
) -> io::Result<()> {
    if !save_to_client_buffer(application, transfer)? {
        return Ok(());
    }
    let mut failure = None;
    let end = transfer.drain(|part| {
        match connection.send(&ServerMessage::SavePart(part.clone())) {
            Ok(()) => true,
            Err(error) => {
                failure = Some(error);
                false
            }
        }
    });
    match end {
        DrainEnd::Sent { .. } => Ok(()),
        DrainEnd::Disconnect { .. } => {
            Err(failure.unwrap_or_else(|| io::Error::other("save file send failed")))
        }
    }
}

/// Replace the open client's save and start paced 0xB3 delivery. Return false without an open
/// host or a player unit.
fn save_to_client_buffer(
    application: &mut dyn Application,
    transfer: &mut SaveTransfer,
) -> io::Result<bool> {
    if !application.open_host() {
        return Ok(false);
    }
    let Some(save) = application.save_to_buffer()? else {
        return Ok(false);
    };
    transfer.save_to_buffer(&save).map_err(|fault| {
        io::Error::new(io::ErrorKind::InvalidData, format!("SaveToBuffer: {fault:?}"))
    })?;
    Ok(true)
}

/// Send one 0xB3 part directly before queued packets after five skipped calls. The third
/// consecutive send failure discards the save and ends the session.
fn flush_save_part(connection: &mut Connection<TcpStream>, transfer: &mut SaveTransfer) -> io::Result<()> {
    let mut failure = None;
    let step = transfer.send_save_part(|part| {
        match connection.send(&ServerMessage::SavePart(part.clone())) {
            Ok(()) => true,
            Err(error) => {
                failure = Some(error);
                false
            }
        }
    });
    match step {
        save_transfer::SavePartStep::Disconnect => {
            Err(failure.unwrap_or_else(|| io::Error::other("save file send failed")))
        }
        _ => Ok(()),
    }
}

pub enum ApplicationLoad {
    /// Send each packet separately, in order.
    Ready(Vec<ServerMessage>),
    /// Send one nonempty legacy queue group of at most 512 decoded bytes.
    ReadyGrouped(Vec<ServerMessage>),
    /// Pack whole commands in order into up to 130 groups of at most 512 decoded bytes each.
    /// An empty bootstrap sends no groups. A command larger than one group rejects the batch.
    ReadyQueued(Vec<ServerMessage>),
    Refused(s2c::SystemError),
}

impl ApplicationLoad {
    /// Maximum decoded size of a `ReadyGrouped` bootstrap.
    pub const GROUPED_MAX_BYTES: usize = QUEUED_PACKET_BYTES;

    /// Maximum number of equal-width decoded messages in one queued write batch.
    pub const fn queued_fixed_width_capacity(encoded_bytes: NonZeroUsize) -> usize {
        MAX_WRITE_FRAMES * (QUEUED_PACKET_BYTES / encoded_bytes.get())
    }
}

#[derive(Debug)]
pub enum SessionEnd {
    Rejected,
    Refused { code: u32 },
    Left,
    Disconnected,
    TimedOut,
    DisconnectRequested,
    HostStopped,
    HostStoppedBeforeLoad,
    /// The game went without a dispatched in-game handler for longer than
    /// `in_game_dispatch::GAME_IDLE_LIMIT_SECONDS` and was reaped.
    GameExpired,
    Transport(io::Error),
}

/// Run one session on the calling thread. Application errors propagate to the host instead
/// of being mistaken for a disconnected peer. A failed checkpoint ends the session without a retry.
pub fn run_connection(
    socket: TcpStream,
    compression: Compression,
    ticket: &JoinTicket,
    application: &mut dyn Application,
) -> io::Result<SessionEnd> {
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    run_connection_with_clock(socket, compression, ticket, application, 0, move || {
        crate::tick::scaled_elapsed_millis(started, scale)
    })
}

/// Accept Raw realm logons concurrently. Only the calling thread can redeem a matching trusted
/// ticket and run the application. Pending sockets retain their own acceptance deadlines.
pub fn run_realm_once(
    listener: &TcpListener,
    stop: &StopHandle,
    claim: impl FnMut(&JoinGame) -> Option<(JoinTicket, Box<dyn Application + Send>)>,
) -> io::Result<()> {
    run_realm_once_with_compression(listener, Compression::Raw, stop, claim)
}

/// Accept one trusted realm session with the configured server-to-client framing.
pub fn run_realm_once_with_compression(
    listener: &TcpListener,
    compression: Compression,
    stop: &StopHandle,
    mut claim: impl FnMut(&JoinGame) -> Option<(JoinTicket, Box<dyn Application + Send>)>,
) -> io::Result<()> {
    run_realm_once_with_deferred_claim(listener, compression, stop, |request, _| {
        claim(request).map_or(RealmSessionClaim::Rejected, |(ticket, application)| {
            RealmSessionClaim::Accepted(ticket, application)
        })
    })
}

/// Outcome of an owner-side claim on a decoded realm logon.
pub enum RealmSessionClaim {
    Rejected,
    /// Retry this decoded logon within its original admission deadline.
    Deferred,
    Accepted(JoinTicket, Box<dyn Application + Send>),
}

/// Accept one realm session, allowing a busy claim owner to defer an admission.
pub fn run_realm_once_with_deferred_claim(
    listener: &TcpListener,
    compression: Compression,
    stop: &StopHandle,
    claim: impl FnMut(&JoinGame, Instant) -> RealmSessionClaim,
) -> io::Result<()> {
    run_realm_once_with_frames(listener, compression, stop, claim, None, None)
}

/// Read one snapshot of up to two public realm rows in publication order.
/// The provider may be called by multiple realm connection workers.
pub type RealmCatalogue = dyn Fn() -> [Option<s2c::GameListEntry>; 2] + Send + Sync;

/// Publication and vacancy accounting for a one-seat realm generation.
pub trait RealmFrameWindow {
    fn is_published(&self) -> bool;
    fn finish_vacancy_frame(&mut self, age: u32, now: u32);
}

/// Run one realm generation on a frame clock that starts before admission.
pub fn run_realm_once_with_game_clock(
    listener: &TcpListener,
    compression: Compression,
    stop: &StopHandle,
    claim: impl FnMut(&JoinGame, Instant) -> RealmSessionClaim,
    window: &mut dyn RealmFrameWindow,
) -> io::Result<()> {
    run_realm_once_with_game_clock_and_catalogue(listener, compression, stop, claim, window, None)
}

/// Run one realm generation on a pre-admission clock with an optional public list provider.
pub fn run_realm_once_with_game_clock_and_catalogue(
    listener: &TcpListener,
    compression: Compression,
    stop: &StopHandle,
    claim: impl FnMut(&JoinGame, Instant) -> RealmSessionClaim,
    window: &mut dyn RealmFrameWindow,
    catalogue: Option<&RealmCatalogue>,
) -> io::Result<()> {
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    let elapsed = move || crate::tick::scaled_elapsed_millis(started, scale);
    let mut frames = RealmSessionFrames::new(&elapsed, window);
    run_realm_once_with_frames(
        listener,
        compression,
        stop,
        claim,
        Some(&mut frames),
        catalogue,
    )
}

fn run_realm_once_with_frames(
    listener: &TcpListener,
    compression: Compression,
    stop: &StopHandle,
    mut claim: impl FnMut(&JoinGame, Instant) -> RealmSessionClaim,
    mut frames: Option<&mut RealmSessionFrames<'_>>,
    catalogue: Option<&RealmCatalogue>,
) -> io::Result<()> {
    crate::frame_pacing::raise_priority();
    listener.set_nonblocking(true)?;
    let cancel_pending = AtomicBool::new(false);
    let (complete, completed) = mpsc::sync_channel(MAX_REALM_PRE_LOGON_PEERS);
    let winner = thread::scope(|scope| {
        let mut workers: Vec<thread::ScopedJoinHandle<'_, ()>> = Vec::new();
        let mut unclaimed = Vec::new();
        let mut handoffs = RealmPreLogonOwner::new();
        let result = (|| -> io::Result<Option<_>> {
            while !stop.is_requested() {
                while let Some(outcome) = handoffs.next(|| completed.try_recv().ok()) {
                    let handoff = match outcome {
                        RealmPreLogon::Ready(handoff) => handoff,
                        RealmPreLogon::Stopped(connection) => {
                            unclaimed.push(connection);
                            return Ok(None);
                        }
                        RealmPreLogon::Closed => continue,
                    };
                    match handoffs.claim(handoff, stop, Instant::now, &mut claim)? {
                        RealmClaimProgress::Continue => {}
                        RealmClaimProgress::Deferred => break,
                        RealmClaimProgress::Stopped(connection) => {
                            unclaimed.push(connection);
                            return Ok(None);
                        }
                        RealmClaimProgress::Accepted(connection, ticket, application) => {
                            return Ok(Some((connection, ticket, application)));
                        }
                    }
                }
                for worker in workers.extract_if(.., |worker| worker.is_finished()) {
                    worker
                        .join()
                        .map_err(|_| io::Error::other("realm pre-logon worker panicked"))?;
                }
                if let Some(frames) = frames.as_deref_mut() {
                    frames.poll_pre_logon(stop);
                }
                if !handoffs.can_accept(workers.len()) {
                    thread::sleep(crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale()));
                    continue;
                }
                let Some(accepted) = stop.while_running(|| listener.accept()) else {
                    break;
                };
                let socket = match accepted {
                    Ok((socket, _)) => socket,
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) =>
                    {
                        thread::sleep(crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale()));
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let deadline = Instant::now() + ADMISSION_TIMEOUT;
                let cancel_pending = &cancel_pending;
                let complete = complete.clone();
                workers.push(
                    thread::Builder::new()
                        .name("d2r-realm-pre-logon".into())
                        .spawn_scoped(scope, move || {
                            let outcome = await_realm_logon(
                                socket,
                                compression,
                                deadline,
                                stop,
                                cancel_pending,
                                catalogue,
                            );
                            let _ = complete.send(outcome);
                        })?,
                );
                handoffs.outstanding += 1;
            }
            Ok(None)
        })();

        // Quiesce pending writers before the owner sends shutdown or closes their sockets.
        // Each outstanding peer sends one completion, so all workers can finish without reads.
        cancel_pending.store(true, Ordering::Release);
        unclaimed.extend(handoffs.take_deferred_connection());
        let mut cleanup = Ok(());
        for worker in workers {
            if worker.join().is_err() {
                cleanup = Err(io::Error::other("realm pre-logon worker panicked"));
            }
        }
        for outcome in completed.try_iter() {
            match outcome {
                RealmPreLogon::Ready(handoff) => unclaimed.push(handoff.connection),
                RealmPreLogon::Stopped(connection) => unclaimed.push(connection),
                RealmPreLogon::Closed => {}
            }
        }
        if stop.while_running(|| unclaimed.clear()).is_none() {
            for connection in unclaimed {
                broadcast_realm_stop(connection);
            }
        }
        result.and_then(|winner| cleanup.map(|()| winner))
    })?;

    if let Some((mut connection, ticket, mut application)) = winner {
        let end = run_admitted(
            &mut connection,
            &ticket,
            application.as_mut(),
            stop,
            frames,
            catalogue,
        )?;
        if matches!(
            end,
            SessionEnd::HostStopped | SessionEnd::HostStoppedBeforeLoad
        ) {
            broadcast_realm_stop(connection);
        }
        println!("session ended: {end:?}");
    }
    Ok(())
}

struct RealmSessionFrames<'a> {
    elapsed: &'a dyn Fn() -> u64,
    window: &'a mut dyn RealmFrameWindow,
    gate: TickGate,
    age: Option<u32>,
}

impl<'a> RealmSessionFrames<'a> {
    fn new(elapsed: &'a dyn Fn() -> u64, window: &'a mut dyn RealmFrameWindow) -> Self {
        Self {
            elapsed,
            window,
            gate: TickGate::default(),
            age: None,
        }
    }

    fn poll_gate(&mut self) -> bool {
        self.gate.poll(((self.elapsed)() as u32).wrapping_add(1))
    }

    fn advance_age(&mut self) -> Option<u32> {
        if !self.window.is_published() {
            return None;
        }
        let age = self.age.unwrap_or_default().wrapping_add(1);
        self.age = Some(age);
        Some(age)
    }

    fn poll_pre_logon(&mut self, stop: &StopHandle) {
        if stop.while_running(|| self.poll_gate()) == Some(true)
            && let Some(age) = self.advance_age()
        {
            self.window
                .finish_vacancy_frame(age, (self.elapsed)() as u32);
        }
    }

    fn poll_setup(&mut self) -> bool {
        self.poll_gate() && self.advance_age().is_some()
    }
}

struct ReadyRealmPeer<C> {
    connection: C,
    request: JoinGame,
    deadline: Instant,
}

enum RealmPreLogon<C> {
    Ready(ReadyRealmPeer<C>),
    Stopped(C),
    Closed,
}

enum RealmClaimProgress<C> {
    Continue,
    Deferred,
    Stopped(C),
    Accepted(C, JoinTicket, Box<dyn Application + Send>),
}

struct RealmPreLogonOwner<C> {
    deferred: Option<ReadyRealmPeer<C>>,
    outstanding: usize,
}

impl<C> RealmPreLogonOwner<C> {
    fn new() -> Self {
        Self {
            deferred: None,
            outstanding: 0,
        }
    }

    fn next(
        &mut self,
        completed: impl FnOnce() -> Option<RealmPreLogon<C>>,
    ) -> Option<RealmPreLogon<C>> {
        if let Some(handoff) = self.deferred.take() {
            return Some(RealmPreLogon::Ready(handoff));
        }
        let outcome = completed()?;
        self.outstanding -= 1;
        Some(outcome)
    }

    fn can_accept(&self, running_workers: usize) -> bool {
        // A deferred claim keeps its place ahead of later completions.
        // A finished worker can still have a handoff in the completion queue.
        self.deferred.is_none()
            && self.outstanding < MAX_REALM_PRE_LOGON_PEERS
            && running_workers < MAX_REALM_PRE_LOGON_PEERS
    }

    fn take_deferred_connection(&mut self) -> Option<C> {
        self.deferred.take().map(|handoff| handoff.connection)
    }

    fn claim(
        &mut self,
        handoff: ReadyRealmPeer<C>,
        stop: &StopHandle,
        now: impl FnOnce() -> Instant,
        claim: impl FnOnce(&JoinGame, Instant) -> RealmSessionClaim,
    ) -> io::Result<RealmClaimProgress<C>> {
        if stop.is_requested() {
            return Ok(RealmClaimProgress::Stopped(handoff.connection));
        }
        if now() >= handoff.deadline {
            return Ok(RealmClaimProgress::Continue);
        }
        match claim(&handoff.request, handoff.deadline) {
            RealmSessionClaim::Accepted(ticket, application) => {
                if !ticket.matches_realm_logon(&handoff.request) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "realm admission claim returned a different ticket",
                    ));
                }
                Ok(RealmClaimProgress::Accepted(
                    handoff.connection,
                    ticket,
                    application,
                ))
            }
            _ if stop.is_requested() => Ok(RealmClaimProgress::Stopped(handoff.connection)),
            RealmSessionClaim::Rejected => Ok(RealmClaimProgress::Continue),
            RealmSessionClaim::Deferred => {
                self.deferred = Some(handoff);
                Ok(RealmClaimProgress::Deferred)
            }
        }
    }
}

fn await_realm_logon(
    socket: TcpStream,
    compression: Compression,
    deadline: Instant,
    stop: &StopHandle,
    cancel_pending: &AtomicBool,
    catalogue: Option<&RealmCatalogue>,
) -> RealmPreLogon<Connection<TcpStream>> {
    if socket.set_nonblocking(false).is_err() {
        return RealmPreLogon::Closed;
    }
    let Ok(mut connection) = greet_connection(socket, compression, Some(deadline)) else {
        return RealmPreLogon::Closed;
    };
    match await_request(
        &mut connection,
        None,
        || 0,
        || {
            if stop.is_requested() || cancel_pending.load(Ordering::Acquire) {
                return Err(SessionEnd::HostStopped);
            }
            check_admission_time(deadline)
        },
        Some(deadline),
        None,
        catalogue,
    ) {
        Ok(ClientMessage::JoinGame(request))
            if connection
                .restore_session_timeouts(crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale()))
                .is_ok() =>
        {
            RealmPreLogon::Ready(ReadyRealmPeer {
                connection,
                request,
                deadline,
            })
        }
        Err(SessionEnd::HostStopped) => RealmPreLogon::Stopped(connection),
        _ => RealmPreLogon::Closed,
    }
}

fn broadcast_realm_stop(connection: Connection<TcpStream>) {
    if let Err(error) = connection.shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT) {
        eprintln!("could not finish realm shutdown for a peer: {error}");
    }
}

fn run_connection_with_clock(
    socket: TcpStream,
    compression: Compression,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    initial_frame: u32,
    now_millis: impl Fn() -> u64,
) -> io::Result<SessionEnd> {
    let mut connection = match greet_connection(socket, compression, None) {
        Ok(connection) => connection,
        Err(end) => return Ok(end),
    };

    let deadline = Instant::now() + ADMISSION_TIMEOUT;
    if let Err(end) = await_logon(
        &mut connection,
        ticket,
        || 0,
        || check_admission_time(deadline),
        None,
    ) {
        return Ok(end);
    }
    run_admitted_with_clock(
        &mut connection,
        ticket,
        application,
        initial_frame,
        SessionClock::monotonic(&now_millis),
        &mut NormalDispatchGate::default(),
        None,
    )
}

pub(crate) fn greet_connection(
    socket: TcpStream,
    compression: Compression,
    deadline: Option<Instant>,
) -> Result<Connection<TcpStream>, SessionEnd> {
    let configure = || {
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale())))?;
        socket.set_write_timeout(Some(SOCKET_WRITE_TIMEOUT))?;
        match deadline {
            Some(deadline) => Connection::greet_before(socket, compression, deadline),
            None => Connection::greet(socket, compression),
        }
    };
    configure().map_err(SessionEnd::Transport)
}

pub(crate) fn await_logon(
    connection: &mut Connection<TcpStream>,
    ticket: &JoinTicket,
    client_count: impl Fn() -> u16,
    check_waiting: impl Fn() -> Result<(), SessionEnd>,
    deadline: Option<Instant>,
) -> Result<(), SessionEnd> {
    match await_request(
        connection,
        Some(ticket),
        client_count,
        check_waiting,
        deadline,
        None,
        None,
    )? {
        ClientMessage::JoinGame(request) if ticket.accepts(&request) => Ok(()),
        _ => Err(SessionEnd::Rejected),
    }
}

fn run_admitted(
    connection: &mut Connection<TcpStream>,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    stop: &StopHandle,
    frames: Option<&mut RealmSessionFrames<'_>>,
    catalogue: Option<&RealmCatalogue>,
) -> io::Result<SessionEnd> {
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    let clock = move || crate::tick::scaled_elapsed_millis(started, scale);
    run_admitted_with_frames(
        connection,
        ticket,
        application,
        0,
        SessionClock::monotonic(&clock),
        &mut NormalDispatchGate::default(),
        Some(stop),
        frames,
        catalogue,
    )
}

#[derive(Clone, Copy)]
pub(crate) struct SessionClock<'a> {
    // Simulation and maintenance use separate clocks. Egress follows maintenance.
    simulation: &'a dyn Fn() -> u64,
    wall: &'a dyn Fn() -> u64,
}

impl<'a> SessionClock<'a> {
    pub(crate) fn monotonic(now: &'a dyn Fn() -> u64) -> Self {
        Self {
            simulation: now,
            wall: now,
        }
    }
}

pub(crate) fn run_admitted_with_clock(
    connection: &mut Connection<TcpStream>,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    initial_frame: u32,
    clock: SessionClock<'_>,
    dispatch: &mut NormalDispatchGate,
    stop: Option<&StopHandle>,
) -> io::Result<SessionEnd> {
    run_admitted_with_frames(
        connection,
        ticket,
        application,
        initial_frame,
        clock,
        dispatch,
        stop,
        None,
        None,
    )
}

fn run_admitted_with_frames(
    connection: &mut Connection<TcpStream>,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    initial_frame: u32,
    clock: SessionClock<'_>,
    dispatch: &mut NormalDispatchGate,
    stop: Option<&StopHandle>,
    mut frames: Option<&mut RealmSessionFrames<'_>>,
    catalogue: Option<&RealmCatalogue>,
) -> io::Result<SessionEnd> {
    let stop_requested = || stop.is_some_and(StopHandle::is_requested);
    if stop_requested() {
        return Ok(SessionEnd::HostStoppedBeforeLoad);
    }
    let mut idle = ticket.idle_watchdog((clock.wall)());
    // This host creates the session's game when it accepts the ticket.
    let game = GameActivity::created_now((clock.wall)());

    let ready = ticket.readiness(application.game_flags());
    match send_group_until_stop(connection, &ready, stop) {
        Ok(()) => {}
        Err(SessionEnd::HostStopped) => return Ok(SessionEnd::HostStoppedBeforeLoad),
        Err(end) => return Ok(end),
    }
    let deadline = Instant::now() + ADMISSION_TIMEOUT;
    let mut setup = AdmittedSetup::new(&mut idle, clock, dispatch, frames.as_deref_mut(), game);
    match await_request(
        connection,
        Some(ticket),
        || 1,
        || {
            if stop_requested() {
                return Err(SessionEnd::HostStopped);
            }
            check_admission_time(deadline)
        },
        stop.map(|_| deadline),
        Some(&mut setup),
        catalogue,
    ) {
        Ok(ClientMessage::JoinAct(_)) => {}
        Ok(_) => return Ok(SessionEnd::Rejected),
        Err(SessionEnd::HostStopped) => return Ok(stop_after_readiness(connection)),
        Err(end @ (SessionEnd::TimedOut | SessionEnd::DisconnectRequested)) => {
            if stop_requested() {
                return Ok(stop_after_readiness(connection));
            }
            let notice = connection.send_before(
                &ServerMessage::Motion(ServerMotion::Terminated),
                deadline.min(Instant::now() + SOCKET_WRITE_TIMEOUT),
            );
            return Ok(notice.map_or_else(SessionEnd::Transport, |()| {
                // The completed game frame can still dispatch with its last client removed.
                if !stop_requested() {
                    dispatch.poll((clock.wall)() as u32);
                }
                end
            }));
        }
        Err(end) => return Ok(end),
    }
    let pending_setup_pongs = setup.pending_pongs;
    let joined_in_game = std::mem::take(&mut setup.in_game);
    let joined_undecoded = std::mem::take(&mut setup.undecoded);
    let upload = std::mem::take(&mut setup.upload);
    let game = setup.game;

    if stop_requested() {
        return Ok(stop_after_readiness(connection));
    }
    if application.open_host() {
        // Load the accumulated bytes even if the transfer is incomplete. Send any JoinAct
        // refusal code in 0xB4.
        let refusal = match upload.accumulated().filter(|save| !save.is_empty()) {
            Some(save) => application.load_network_save(save)?.err(),
            None => Some(NO_NETWORK_SAVE),
        };
        if let Some(code) = refusal {
            return Ok(
                match connection.send(&ServerMessage::SystemError(s2c::SystemError {
                    error_code: code,
                })) {
                    Ok(()) => SessionEnd::Refused { code },
                    Err(error) => SessionEnd::Transport(error),
                },
            );
        }
    }
    let load = application.load()?;
    // The loaded character now owns its save. Release the incoming parts before play.
    drop(upload);
    // JoinAct queues the bootstrap and initial vitals so they share a flush with the first
    // client update's join sequence.
    let mut egress = match &load {
        ApplicationLoad::Refused(_) => None,
        _ => application
            .egress_client()
            .map(EgressFrames::new)
            .map(|frames| frames.with_quests(application.egress_quests())),
    };
    // Keep the open client's send streak through the final shutdown save.
    let mut client_save = SaveTransfer::default();
    let bootstrap = match load {
        ApplicationLoad::Ready(bootstrap)
        | ApplicationLoad::ReadyGrouped(bootstrap)
        | ApplicationLoad::ReadyQueued(bootstrap)
            if egress.is_some() =>
        {
            let priming_at = application.egress_load_priming_at();
            egress
                .as_mut()
                .expect("egress game")
                .queue_load(&bootstrap, priming_at)?;
            Ok(())
        }
        ApplicationLoad::Ready(bootstrap) => send_until_stop(connection, &bootstrap, stop),
        ApplicationLoad::ReadyGrouped(bootstrap) => {
            send_group_until_stop(connection, &bootstrap, stop)
        }
        ApplicationLoad::ReadyQueued(bootstrap) => {
            send_queue_until_stop(connection, bootstrap, stop, &mut client_save)
        }
        ApplicationLoad::Refused(refusal) => {
            let code = refusal.error_code;
            return Ok(
                match connection.send(&ServerMessage::SystemError(refusal)) {
                    Ok(()) => SessionEnd::Refused { code },
                    Err(error) => SessionEnd::Transport(error),
                },
            );
        }
    };
    let end = match bootstrap {
        Ok(()) => run_active(
            connection,
            ticket,
            application,
            idle,
            pending_setup_pongs,
            JoinedRequests {
                commands: joined_in_game,
                undecoded: joined_undecoded,
                game,
            },
            initial_frame,
            clock,
            dispatch,
            stop,
            frames,
            catalogue,
            egress,
            &mut client_save,
        )?,
        Err(end) => end,
    };
    if matches!(end, SessionEnd::GameExpired) {
        // Send 0xB0 and 0x06 before saving the client during cleanup.
        let output = connection
            .send_before(
                &ServerMessage::Motion(ServerMotion::Terminated),
                Instant::now() + SOCKET_WRITE_TIMEOUT,
            )
            .and_then(|()| {
                connection.send_before(
                    &ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}),
                    Instant::now() + SOCKET_WRITE_TIMEOUT,
                )
            });
        application.save()?;
        return Ok(output.map_or_else(SessionEnd::Transport, |()| end));
    }
    if matches!(end, SessionEnd::HostStopped) {
        // Shutdown sends 0xB0, saves the player, drains open-host 0xB3 parts and sends 0x06.
        let termination = connection
            .send_before(
                &ServerMessage::Motion(ServerMotion::Terminated),
                Instant::now() + SOCKET_WRITE_TIMEOUT,
            )
            .and_then(|()| send_save_file(connection, application, &mut client_save));
        application.save()?;
        let output = termination.and_then(|()| {
            connection.send_before(
                &ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}),
                Instant::now() + SOCKET_WRITE_TIMEOUT,
            )
        });
        return Ok(output.map_or_else(SessionEnd::Transport, |()| end));
    }
    application.save()?;
    match end {
        SessionEnd::TimedOut | SessionEnd::DisconnectRequested => {
            if let Err(error) = connection.send(&ServerMessage::Motion(ServerMotion::Terminated)) {
                return Ok(SessionEnd::Transport(error));
            }
        }
        SessionEnd::Left => {}
        _ => return Ok(end),
    }
    // The explicit terminal write is complete. This game frame still has a normal
    // dispatch pass with an empty queue, including when another peer will join later.
    if !stop_requested() {
        dispatch.poll((clock.wall)() as u32);
    }
    Ok(end)
}

pub(crate) struct IdleWatchdog {
    activity_tick: u32,
    disconnect_requested: bool,
    hardcore: bool,
    heartbeat_samples: u8,
}

impl IdleWatchdog {
    pub(crate) fn new(now_millis: u64, hardcore: bool) -> Self {
        Self {
            activity_tick: (now_millis as u32).wrapping_add(INITIAL_IDLE_GRACE_MILLIS),
            disconnect_requested: false,
            hardcore,
            heartbeat_samples: 0,
        }
    }

    pub(crate) fn refresh(&mut self, now_millis: u64) {
        self.activity_tick = now_millis as u32;
    }

    pub(crate) fn observe_ping(&mut self, now_millis: u64) {
        self.observe_pings(now_millis, 1);
    }

    pub(crate) fn observe_pings(&mut self, now_millis: u64, count: usize) {
        self.refresh(now_millis);
        self.heartbeat_samples = (usize::from(self.heartbeat_samples) + count)
            .min(usize::from(HARDCORE_IDLE_HEARTBEATS)) as u8;
    }

    pub(crate) fn request_disconnect(&mut self) {
        self.disconnect_requested = true;
    }

    pub(crate) fn disconnect_requested(&self) -> bool {
        self.disconnect_requested
    }

    pub(crate) fn requested_disconnect_due(&self, now_millis: u64) -> bool {
        self.disconnect_requested && self.idle_millis(now_millis) != 0
    }

    pub(crate) fn refresh_for_command(
        &mut self,
        command: &ClientMessage,
        now_millis: impl FnOnce() -> u64,
    ) {
        if command.opcode() < FIRST_SESSION_CONTROL_OPCODE {
            self.refresh(now_millis());
        }
    }

    fn idle_millis(&self, now_millis: u64) -> u32 {
        // Subtract only when the raw unsigned tick exceeds the stamp.
        (now_millis as u32).saturating_sub(self.activity_tick)
    }

    pub(crate) fn termination(&self, now_millis: u64) -> Option<SessionEnd> {
        let idle_millis = self.idle_millis(now_millis);
        if idle_millis > ACTIVE_IDLE_MILLIS
            || (self.hardcore
                && self.heartbeat_samples == HARDCORE_IDLE_HEARTBEATS
                && idle_millis > HARDCORE_IDLE_MILLIS)
        {
            return Some(SessionEnd::TimedOut);
        }
        if self.requested_disconnect_due(now_millis) {
            return Some(SessionEnd::DisconnectRequested);
        }
        None
    }
}

struct AdmittedSetup<'a, 'realm> {
    idle: &'a mut IdleWatchdog,
    clock: SessionClock<'a>,
    dispatch: &'a mut NormalDispatchGate,
    gate: TickGate,
    pending_pongs: usize,
    frames: Option<&'a mut RealmSessionFrames<'realm>>,
    /// In-game commands since the last frame gate. Setup drains first, so JoinAct before the
    /// next gate runs ahead of these commands. Without JoinAct, discard them because dispatch
    /// against a roomless player is unimplemented.
    in_game: Vec<ClientMessage>,
    /// Ids of sized in-game frames the codec refused since the last gate. Their handlers
    /// only return a status, but the dispatch still refreshes the game's activity.
    undecoded: Vec<u8>,
    game: GameActivity,
    /// Save bytes uploaded by the client in 0x6C parts.
    upload: SaveTransfer,
}

impl<'a, 'realm> AdmittedSetup<'a, 'realm> {
    fn new(
        idle: &'a mut IdleWatchdog,
        clock: SessionClock<'a>,
        dispatch: &'a mut NormalDispatchGate,
        frames: Option<&'a mut RealmSessionFrames<'realm>>,
        game: GameActivity,
    ) -> Self {
        let mut gate = TickGate::default();
        if frames.is_none() {
            gate.poll(((clock.simulation)() as u32).wrapping_add(1));
        }
        Self {
            idle,
            clock,
            dispatch,
            gate,
            pending_pongs: 0,
            frames,
            in_game: Vec::new(),
            undecoded: Vec::new(),
            game,
            upload: SaveTransfer::default(),
        }
    }

    fn hold_undecoded(&mut self, id: u8) {
        self.idle.refresh((self.clock.wall)());
        self.undecoded.push(id);
    }

    fn hold_in_game(&mut self, command: ClientMessage) -> Result<(), SessionEnd> {
        let now = (self.clock.wall)();
        self.idle.refresh_for_command(&command, || now);
        if self.in_game.len() == MAX_COMMANDS_PER_FRAME {
            return Err(SessionEnd::Transport(io::Error::new(
                io::ErrorKind::InvalidData,
                "application command buffer is full",
            )));
        }
        self.in_game.push(command);
        Ok(())
    }

    fn observe_ping(&mut self) -> Result<(), SessionEnd> {
        self.idle.observe_ping((self.clock.wall)());
        if self.pending_pongs == MAX_REPLIES_PER_PEER {
            return Err(SessionEnd::Transport(io::Error::new(
                io::ErrorKind::InvalidData,
                "admitted heartbeat buffer is full",
            )));
        }
        self.pending_pongs += 1;
        Ok(())
    }

    fn pongs_ready(&mut self, join_act_buffered: bool) -> Result<usize, SessionEnd> {
        let armed = self.idle.disconnect_requested();
        let frame_due = !join_act_buffered
            && match self.frames.as_deref_mut() {
                Some(frames) => frames.poll_setup(),
                None => self
                    .gate
                    .poll(((self.clock.simulation)() as u32).wrapping_add(1)),
            };
        if frame_due {
            // The roomless dispatch still passes call_handler and refreshes the game.
            let now = (self.clock.wall)();
            for id in self.in_game.drain(..).map(|command| command.opcode()) {
                self.game.dispatch(id, now);
            }
            for id in self.undecoded.drain(..) {
                self.game.dispatch(id, now);
            }
        }
        if frame_due && let Some(end) = self.idle.termination((self.clock.wall)()) {
            return Err(end);
        }
        let dispatch_due = frame_due && self.dispatch.poll((self.clock.wall)() as u32);
        if armed && !dispatch_due {
            return Ok(0);
        }
        Ok(std::mem::take(&mut self.pending_pongs))
    }
}

pub(crate) fn check_admission_time(deadline: Instant) -> Result<(), SessionEnd> {
    if Instant::now() < deadline {
        Ok(())
    } else {
        Err(SessionEnd::Rejected)
    }
}

fn await_request(
    connection: &mut Connection<TcpStream>,
    ticket: Option<&JoinTicket>,
    client_count: impl Fn() -> u16,
    check_waiting: impl Fn() -> Result<(), SessionEnd>,
    deadline: Option<Instant>,
    mut setup: Option<&mut AdmittedSetup<'_, '_>>,
    catalogue: Option<&RealmCatalogue>,
) -> Result<ClientMessage, SessionEnd> {
    loop {
        check_waiting()?;
        match poll(connection, deadline) {
            Ok(Receive::Closed) => return Err(SessionEnd::Disconnected),
            Ok(Receive::Message(ClientMessage::Move(MoveCommand::Ping { .. }))) => {
                check_waiting()?;
                if let Some(setup) = &mut setup {
                    setup.observe_ping()?;
                }
            }
            Ok(Receive::Message(ClientMessage::JoinList(_))) => {
                for message in join_list_messages(catalogue, ticket, &client_count)
                    .iter()
                    .flatten()
                {
                    check_waiting()?;
                    match deadline {
                        Some(deadline) => connection.send_before(message, deadline),
                        None => connection.send(message),
                    }
                    .map_err(SessionEnd::Transport)?;
                }
            }
            // Neither a catalogue visitor nor a loading client can leave an active game.
            // Disconnect also has no effect before registration or with an indexed name.
            Ok(Receive::Message(ClientMessage::Disconnect(_) | ClientMessage::EndGame(_))) => {}
            Ok(Receive::Message(ClientMessage::JoinAct(_))) if setup.is_none() => {}
            Ok(Receive::Message(ClientMessage::JoinGame(_))) if setup.is_some() => {}
            // End this session if the declared total reaches 0x2000 or a part exceeds that
            // total.
            Ok(Receive::Message(ClientMessage::SaveUpload(upload))) if setup.is_some() => {
                let setup = setup.as_mut().expect("admitted setup");
                save_transfer::receive_uploaded_save(&mut setup.upload, &upload).map_err(
                    |fault| {
                        SessionEnd::Transport(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("uploaded save part: {fault:?}"),
                        ))
                    },
                )?;
            }
            Ok(Receive::Message(request @ ClientMessage::RequestDisconnect(_))) => {
                let Some(setup) = &mut setup else {
                    return Ok(request);
                };
                setup.idle.request_disconnect();
            }
            // IDs below 0x67 enter the gameplay queue. Before logon they are only logged. After
            // admission they refresh the client timeout before handler dispatch.
            Ok(Receive::Message(command)) if command.opcode() < FIRST_SESSION_CONTROL_OPCODE => {
                if let Some(setup) = &mut setup {
                    setup.hold_in_game(command)?;
                }
            }
            Ok(Receive::Undecoded(id)) => {
                if let Some(setup) = &mut setup {
                    setup.hold_undecoded(id);
                }
            }
            Ok(Receive::Message(request)) => return Ok(request),
            Ok(Receive::Pending) => {}
            Err(error) => return Err(SessionEnd::Transport(error)),
        }
        // A direct catalogue reply can pass queued Pongs from this buffered setup turn.
        // Flush before polling the socket again or handing JoinAct to the application.
        if let Some(setup) = &mut setup
            && !connection.has_buffered_setup_control(true)
        {
            check_waiting()?;
            let count = setup.pongs_ready(connection.has_buffered_join_act())?;
            let groups =
                pack_queued_messages(vec![pong(); count]).map_err(SessionEnd::Transport)?;
            for group in groups {
                check_waiting()?;
                match deadline {
                    Some(deadline) => connection.send_queued_group(
                        group,
                        deadline.min(Instant::now() + SOCKET_WRITE_TIMEOUT),
                    ),
                    None => connection.send_encoded_group(group),
                }
                .map_err(SessionEnd::Transport)?;
            }
        }
    }
}

enum ActiveEvent {
    Checkpoint,
}

fn active_frame_events(initial_frame: u32) -> io::Result<FrameEvents<ActiveEvent>> {
    let mut events = FrameEvents::new(u64::from(initial_frame));
    let first_checkpoint = PERIODIC_SAVE_FRAMES - initial_frame % PERIODIC_SAVE_FRAMES;
    events.schedule_after(u64::from(first_checkpoint), ActiveEvent::Checkpoint)?;
    Ok(events)
}

/// Due frame events and whether the periodic checkpoint ran.
fn dispatch_active_events(
    application: &mut dyn Application,
    frame_events: &mut FrameEvents<ActiveEvent>,
    due_events: Vec<ActiveEvent>,
) -> io::Result<bool> {
    let mut checkpoint = false;
    for event in due_events {
        match event {
            ActiveEvent::Checkpoint => {
                application.save_periodic()?;
                checkpoint = true;
                frame_events
                    .schedule_after(u64::from(PERIODIC_SAVE_FRAMES), ActiveEvent::Checkpoint)?;
            }
        }
    }
    Ok(checkpoint)
}

struct ActiveFrames<'a> {
    elapsed: &'a dyn Fn() -> u64,
    origin: u64,
    gate: TickGate,
    events: FrameEvents<ActiveEvent>,
}

impl<'a> ActiveFrames<'a> {
    fn local(elapsed: &'a dyn Fn() -> u64, initial_frame: u32) -> io::Result<Self> {
        let origin = elapsed();
        let mut gate = TickGate::default();
        gate.poll(1);
        Ok(Self {
            elapsed,
            origin,
            gate,
            events: active_frame_events(initial_frame)?,
        })
    }

    fn from_realm(frames: &mut RealmSessionFrames<'a>) -> io::Result<Self> {
        Ok(Self {
            elapsed: frames.elapsed,
            origin: 0,
            gate: std::mem::take(&mut frames.gate),
            // The calendar starts strictly after the last preactive frame.
            events: active_frame_events(frames.age.unwrap_or_default())?,
        })
    }

    fn poll(&mut self) -> io::Result<Option<(u64, Vec<ActiveEvent>)>> {
        let elapsed = (((self.elapsed)() - self.origin) as u32).wrapping_add(1);
        if self.gate.poll(elapsed) {
            self.events.advance().map(Some)
        } else {
            Ok(None)
        }
    }
}

fn run_active(
    connection: &mut Connection<TcpStream>,
    ticket: &JoinTicket,
    application: &mut dyn Application,
    mut idle: IdleWatchdog,
    mut pending_pongs: usize,
    joined: JoinedRequests,
    initial_frame: u32,
    clock: SessionClock<'_>,
    dispatch: &mut NormalDispatchGate,
    stop: Option<&StopHandle>,
    realm_frames: Option<&mut RealmSessionFrames<'_>>,
    catalogue: Option<&RealmCatalogue>,
    mut egress: Option<EgressFrames>,
    client_save: &mut SaveTransfer,
) -> io::Result<SessionEnd> {
    let now_millis = clock.wall;
    let mut frames = match realm_frames {
        Some(frames) => ActiveFrames::from_realm(frames)?,
        None => ActiveFrames::local(clock.simulation, initial_frame)?,
    };
    let JoinedRequests {
        commands: mut queued,
        mut undecoded,
        mut game,
    } = joined;
    let queue_active_pongs = application.queue_active_pongs();
    let mut load_complete_sent = false;
    let mut pong_received = pending_pongs != 0;
    let mut leaving = false;
    let stop_requested = || stop.is_some_and(StopHandle::is_requested);

    loop {
        if leaving {
            thread::sleep(Duration::from_millis(1));
        } else {
            if stop_requested() {
                return Ok(SessionEnd::HostStopped);
            }
            match poll(connection, None) {
                Ok(Receive::Closed) => return Ok(SessionEnd::Disconnected),
                Err(error) => return Ok(SessionEnd::Transport(error)),
                _ if stop_requested() => return Ok(SessionEnd::HostStopped),
                Ok(Receive::Message(ClientMessage::EndGame(_))) => leaving = true,
                Ok(Receive::Message(ClientMessage::Disconnect(_))) => {}
                Ok(Receive::Message(ClientMessage::RequestDisconnect(_))) => {
                    idle.request_disconnect();
                }
                Ok(Receive::Message(ClientMessage::Move(MoveCommand::Ping { .. }))) => {
                    idle.observe_ping(now_millis());
                    if queue_active_pongs {
                        if pending_pongs == MAX_COMMANDS_PER_FRAME {
                            return Ok(SessionEnd::Transport(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "active heartbeat buffer is full",
                            )));
                        }
                        pending_pongs += 1;
                        pong_received = true;
                    } else if let Err(end) = send_until_stop(connection, [&pong()], stop) {
                        return Ok(end);
                    }
                }
                Ok(Receive::Message(ClientMessage::JoinList(_))) => {
                    if let Err(end) = send_until_stop(
                        connection,
                        join_list_messages(catalogue, Some(ticket), || 1)
                            .iter()
                            .flatten(),
                        stop,
                    ) {
                        return Ok(end);
                    }
                }
                // This transport is already registered and has finished loading.
                Ok(Receive::Message(ClientMessage::JoinGame(_) | ClientMessage::JoinAct(_))) => {}
                Ok(Receive::Message(command)) => {
                    idle.refresh_for_command(&command, now_millis);
                    if queued.len() == MAX_COMMANDS_PER_FRAME {
                        return Ok(SessionEnd::Transport(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "application command buffer is full",
                        )));
                    }
                    queued.push(command);
                }
                Ok(Receive::Undecoded(id)) => {
                    idle.refresh(now_millis());
                    undecoded.push(id);
                }
                Ok(Receive::Pending) => {}
            }
        }

        if !leaving && stop_requested() {
            return Ok(SessionEnd::HostStopped);
        }
        // Finish processing packets already read with a new Pong before testing the frame gate.
        // A Pong held from an earlier frame must not keep extending this ingress turn.
        if !leaving && pong_received && connection.has_buffered_packet() {
            continue;
        }
        if let Some((frame, due_events)) = frames.poll()? {
            let owner_was_ready = egress
                .as_ref()
                .map_or(load_complete_sent, EgressFrames::in_game);
            pong_received = false;
            let dispatched_at = now_millis();
            for id in queued
                .iter()
                .map(ClientMessage::opcode)
                .chain(undecoded.drain(..))
            {
                game.dispatch(id, dispatched_at);
            }
            if leaving && application.leave_precedes_pending_hotkeys() {
                queued.retain(|command| !is_intrinsic_hotkey_bind(command));
            }
            let replies = application
                .advance_frame(frame as u32, &queued, owner_was_ready)
                .or_else(|error| {
                    application.save()?;
                    Err(error)
                })?;
            if leaving && application.open_host() {
                // On leave, save all players and send 0xB3 parts directly before 0xB0 and
                // queued leave commands.
                if let Err(error) = send_save_file(connection, application, client_save) {
                    return Ok(SessionEnd::Transport(error));
                }
            } else if application.take_save_file_request() && application.open_host() {
                // A save requested during the frame sends every 0xB3 part directly before
                // queued output.
                if let Err(error) = send_save_file(connection, application, client_save) {
                    return Ok(SessionEnd::Transport(error));
                }
            }
            if leaving && let Some(egress) = &mut egress {
                return Ok(
                    match leave_through_egress(
                        connection, egress, frame as u32, &replies, pending_pongs,
                        application.open_host().then_some(client_save),
                    ) {
                        Ok(()) => SessionEnd::Left,
                        Err(error) => SessionEnd::Transport(error),
                    },
                );
            }
            if leaving {
                return Ok(
                    match send_graceful_leave(
                        connection,
                        replies,
                        application.queue_graceful_leave_replies(),
                        vec![pong(); pending_pongs],
                    ) {
                        Ok(()) => SessionEnd::Left,
                        Err(error) => SessionEnd::Transport(error),
                    },
                );
            }
            if stop_requested() {
                return Ok(SessionEnd::HostStopped);
            }
            // Frame work precedes maintenance, which can end the session before replies go out.
            if let Some(end) = idle.termination(now_millis()) {
                return Ok(end);
            }
            // Every 8192 frames, buffer the open client's save for paced delivery during
            // flushes.
            if dispatch_active_events(application, &mut frames.events, due_events)? {
                save_to_client_buffer(application, client_save)?;
            }
            if stop_requested() {
                return Ok(SessionEnd::HostStopped);
            }
            if let Some(egress) = &mut egress {
                let frame_no = frame as u32;
                // Handler output of the incoming phase, then the game frame.
                let pongs = vec![pong(); std::mem::take(&mut pending_pongs)];
                egress.queue(frame_no, pongs.iter().chain(&replies));
                egress.begin_frame(frame_no);
                if owner_was_ready {
                    if stop_requested() {
                        return Ok(SessionEnd::HostStopped);
                    }
                    let owner_output = application
                        .advance_ready_owner(frame, &queued)
                        .or_else(|error| {
                            application.save()?;
                            Err(error)
                        })?;
                    egress.queue(frame_no, &owner_output);
                }
                egress.finish_frame(
                    application.owner_ready_for_load_complete(),
                    now_millis() as u32,
                )?;
                if egress.take_save_file_request() && application.open_host() {
                    // A post-kill quest save drains all 0xB3 parts directly before the frame
                    // flush.
                    if let Err(error) = send_save_file(connection, application, client_save) {
                        return Ok(SessionEnd::Transport(error));
                    }
                }
                if dispatch.poll(now_millis() as u32) {
                    if stop_requested() {
                        return Ok(SessionEnd::HostStopped);
                    }
                    if let Err(error) = flush_save_part(connection, client_save).and_then(|()| {
                        let transfer = application.open_host().then_some(&mut *client_save);
                        egress.flush(connection, true, transfer)
                    }) {
                        return Ok(SessionEnd::Transport(error));
                    }
                }
                queued.clear();
                if game.expired(now_millis()) {
                    return Ok(SessionEnd::GameExpired);
                }
                continue;
            }
            if dispatch.poll(now_millis() as u32) {
                if let Err(error) = flush_save_part(connection, client_save) {
                    return Ok(SessionEnd::Transport(error));
                }
                let load_complete =
                    !load_complete_sent && application.owner_ready_for_load_complete();
                if pending_pongs != 0 || load_complete {
                    let mut packets = vec![pong(); std::mem::take(&mut pending_pongs)];
                    if load_complete {
                        packets.push(ServerMessage::LoadComplete(s2c::LoadComplete {}));
                    }
                    if let Err(end) = send_queue_until_stop(connection, packets, stop, client_save) {
                        return Ok(end);
                    }
                    load_complete_sent |= load_complete;
                }
            }
            if let Err(end) = send_until_stop(connection, &replies, stop) {
                return Ok(end);
            }
            if owner_was_ready {
                if stop_requested() {
                    return Ok(SessionEnd::HostStopped);
                }
                let owner_output =
                    application
                        .advance_ready_owner(frame, &queued)
                        .or_else(|error| {
                            application.save()?;
                            Err(error)
                        })?;
                if !owner_output.is_empty()
                    && let Err(end) = send_queue_until_stop(connection, owner_output, stop, client_save)
                {
                    return Ok(end);
                }
            }
            queued.clear();
            // The reaping test follows the tick and its packet flush.
            if game.expired(now_millis()) {
                return Ok(SessionEnd::GameExpired);
            }
        }
    }
}

/// Requests that waited in the gameplay queue behind JoinAct, and the game they joined.
struct JoinedRequests {
    commands: Vec<ClientMessage>,
    undecoded: Vec<u8>,
    game: GameActivity,
}

pub(crate) fn is_intrinsic_hotkey_bind(command: &ClientMessage) -> bool {
    matches!(command, ClientMessage::BindHotkey(bind) if bind.item_id == u32::MAX)
}

pub(crate) fn hosted_games(
    ticket: Option<&JoinTicket>,
    client_count: u16,
) -> [Option<ServerMessage>; 2] {
    let advertised = ticket.and_then(|ticket| {
        let game_name = ticket.game_name?;
        Some(ServerMessage::GameListEntry(s2c::GameListEntry {
            game_name: game_name.to_vec(),
            client_count,
            game_id: ticket.request.game_id,
        }))
    });
    [advertised, Some(game_list_end())]
}

fn game_list_end() -> ServerMessage {
    ServerMessage::GameListEntry(s2c::GameListEntry {
        game_name: vec![0; GAME_LIST_NAME_BYTES],
        client_count: 0,
        game_id: GAME_LIST_END_ID,
    })
}

pub(crate) fn realm_catalogue_messages(catalogue: &RealmCatalogue) -> [Option<ServerMessage>; 3] {
    let [first, second] = catalogue().map(|row| {
        row.filter(|row| row.game_id != GAME_LIST_END_ID)
            .map(ServerMessage::GameListEntry)
    });
    [first, second, Some(game_list_end())]
}

fn join_list_messages(
    catalogue: Option<&RealmCatalogue>,
    ticket: Option<&JoinTicket>,
    client_count: impl FnOnce() -> u16,
) -> [Option<ServerMessage>; 3] {
    if let Some(catalogue) = catalogue {
        realm_catalogue_messages(catalogue)
    } else {
        let [advertised, end] = hosted_games(ticket, client_count());
        [advertised, None, end]
    }
}

pub(crate) fn pong() -> ServerMessage {
    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
}

fn poll(connection: &mut Connection<TcpStream>, deadline: Option<Instant>) -> io::Result<Receive> {
    let received = connection.poll_socket(
        deadline,
        crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale()),
    );
    match received {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) =>
        {
            Ok(Receive::Pending)
        }
        result => result,
    }
}

fn send_all(connection: &mut Connection<TcpStream>, messages: &[ServerMessage]) -> io::Result<()> {
    for message in messages {
        connection.send(message)?;
    }
    Ok(())
}

fn send_until_stop<'a>(
    connection: &mut Connection<TcpStream>,
    messages: impl IntoIterator<Item = &'a ServerMessage>,
    stop: Option<&StopHandle>,
) -> Result<(), SessionEnd> {
    let check_stop = || {
        if stop.is_some_and(StopHandle::is_requested) {
            Err(SessionEnd::HostStopped)
        } else {
            Ok(())
        }
    };
    check_stop()?;
    for message in messages {
        if stop.is_some() {
            check_stop()?;
            connection.send_before(message, Instant::now() + SOCKET_WRITE_TIMEOUT)
        } else {
            connection.send(message)
        }
        .map_err(SessionEnd::Transport)?;
    }
    Ok(())
}

pub(crate) fn fits_queue_group(messages: &[ServerMessage]) -> bool {
    !messages.is_empty()
        && messages
            .iter()
            .try_fold(QUEUED_PACKET_BYTES, |remaining, message| {
                remaining.checked_sub(message.encode().len())
            })
            .is_some()
}

fn send_group_until_stop(
    connection: &mut Connection<TcpStream>,
    messages: &[ServerMessage],
    stop: Option<&StopHandle>,
) -> Result<(), SessionEnd> {
    if stop.is_some_and(StopHandle::is_requested) {
        return Err(SessionEnd::HostStopped);
    }
    if !fits_queue_group(messages) {
        return Err(SessionEnd::Transport(io::Error::new(
            io::ErrorKind::InvalidInput,
            "legacy queue group must contain 1 to 512 decoded bytes",
        )));
    }
    if stop.is_some() {
        connection.send_group_before(messages, Instant::now() + SOCKET_WRITE_TIMEOUT)
    } else {
        connection.send_group(messages)
    }
    .map_err(SessionEnd::Transport)
}

fn send_queue_until_stop(
    connection: &mut Connection<TcpStream>,
    messages: Vec<ServerMessage>,
    stop: Option<&StopHandle>,
    client_save: &mut SaveTransfer,
) -> Result<(), SessionEnd> {
    if stop.is_some_and(StopHandle::is_requested) {
        return Err(SessionEnd::HostStopped);
    }
    let groups = pack_queued_messages(messages).map_err(SessionEnd::Transport)?;
    for group in groups {
        if stop.is_some_and(StopHandle::is_requested) {
            return Err(SessionEnd::HostStopped);
        }
        connection
            .send_queued_group(group, Instant::now() + SOCKET_WRITE_TIMEOUT)
            .map_err(SessionEnd::Transport)?;
        // This path ends on a write error. Each accepted group breaks a save failure streak.
        client_save.record_send(true);
    }
    Ok(())
}

fn stop_after_readiness(connection: &mut Connection<TcpStream>) -> SessionEnd {
    // The game has a client record by this point, but no loaded character to save.
    let deadline = Instant::now() + SOCKET_WRITE_TIMEOUT;
    connection
        .send_before(&ServerMessage::Motion(ServerMotion::Terminated), deadline)
        .and_then(|()| {
            connection.send_before(
                &ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}),
                deadline,
            )
        })
        .map_or_else(SessionEnd::Transport, |()| {
            SessionEnd::HostStoppedBeforeLoad
        })
}

fn send_graceful_leave(
    connection: &mut Connection<TcpStream>,
    mut replies: Vec<ServerMessage>,
    queued: bool,
    pongs: Vec<ServerMessage>,
) -> io::Result<()> {
    // The ordinary Battle.net leave sends the direct termination before flushing
    // queued output. The session saves after this flush and before dropping the socket.
    if queued || !pongs.is_empty() {
        let queued_replies = if queued {
            std::mem::take(&mut replies)
        } else {
            Vec::new()
        };
        let groups = pack_graceful_leave_queue(pongs, queued_replies, replies.len())?;
        connection.send(&ServerMessage::Motion(ServerMotion::Terminated))?;
        send_all(connection, &replies)?;
        for group in groups {
            connection.send_queued_group(group, Instant::now() + SOCKET_WRITE_TIMEOUT)?;
        }
        return Ok(());
    }
    connection.send(&ServerMessage::Motion(ServerMotion::Terminated))?;
    send_all(connection, &replies)?;
    connection.send_group(&graceful_leave_tail())
}

/// On ordinary leave, queue state commands 5 and 6 after Pongs and final replies. Send 0xB0
/// directly before flushing without status updates so the two commands share the last node.
fn leave_through_egress(
    connection: &mut Connection<TcpStream>,
    egress: &mut EgressFrames,
    frame: u32,
    replies: &[ServerMessage],
    pongs: usize,
    transfer: Option<&mut SaveTransfer>,
) -> io::Result<()> {
    let pongs = vec![pong(); pongs];
    let tail = graceful_leave_tail();
    egress.queue(frame, pongs.iter().chain(replies).chain(&tail));
    connection.send(&ServerMessage::Motion(ServerMotion::Terminated))?;
    egress.flush(connection, false, transfer)?;
    Ok(())
}

pub(crate) fn graceful_leave_tail() -> [ServerMessage; 2] {
    [
        ServerMessage::UnloadComplete(s2c::UnloadComplete {}),
        ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {}),
    ]
}

pub(crate) fn pack_graceful_leave_queue(
    mut pongs: Vec<ServerMessage>,
    replies: Vec<ServerMessage>,
    direct_replies: usize,
) -> io::Result<Vec<Vec<u8>>> {
    if replies.len() > MAX_REPLIES_PER_PEER {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "too many application replies for the graceful-leave queue",
        ));
    }
    pongs.extend(replies);
    pongs.extend(graceful_leave_tail());
    let groups = pack_queued_messages(pongs)?;
    // Reserve writer capacity for direct replies and the separate B0.
    if groups.len().saturating_add(direct_replies) >= MAX_WRITE_FRAMES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "graceful leave exceeds the queued writer frame limit",
        ));
    }
    Ok(groups)
}

#[cfg(test)]
#[path = "../../../tests/support/ignored_command_inputs.rs"]
mod ignored_command_inputs;

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        cell::Cell,
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddr, TcpListener},
        sync::{
            atomic::{AtomicU64, Ordering},
            mpsc,
        },
    };

    use d2_gs::{d2gs::GameLogon, d2gs_compression::{Codebook, Inbound}, d2gs_messages::c2s};

    use super::*;

    pub(crate) struct LeaveFixture {
        pub replies: Vec<ServerMessage>,
        pub groups: Vec<Vec<u8>>,
    }

    pub(crate) fn intrinsic_hotkey_bind(skill: u16) -> ClientMessage {
        ClientMessage::BindHotkey(c2s::BindHotkey {
            skill,
            left: false,
            hotkey: 4,
            item_id: u32::MAX,
        })
    }

    pub(crate) fn queued_leave_fixtures() -> [LeaveFixture; 6] {
        let pong = ServerMessage::Motion(ServerMotion::Pong { module: 0 });
        let mut pong_tail = vec![0x8f];
        pong_tail.resize(33, 0);
        pong_tail.extend([0x05, 0x06]);
        let packet = |width: usize| {
            ServerMessage::Warden(s2c::Warden {
                data: vec![0x41; width - 3],
            })
        };
        let sized = |width: usize, first: &[u8], second: &[u8]| {
            let reply = packet(width);
            let mut head = reply.encode();
            assert_eq!(head.len(), width);
            head.extend_from_slice(first);
            let mut groups = vec![vec![0xb0], head];
            if !second.is_empty() {
                groups.push(second.to_vec());
            }
            LeaveFixture {
                replies: vec![reply],
                groups,
            }
        };
        [
            LeaveFixture {
                replies: Vec::new(),
                groups: vec![vec![0xb0], vec![0x05, 0x06]],
            },
            LeaveFixture {
                replies: vec![pong],
                groups: vec![vec![0xb0], pong_tail],
            },
            sized(510, &[0x05, 0x06], &[]),
            sized(511, &[0x05], &[0x06]),
            sized(512, &[], &[0x05, 0x06]),
            LeaveFixture {
                replies: vec![
                    packet(512),
                    ServerMessage::LoadComplete(s2c::LoadComplete {}),
                    packet(513),
                ],
                groups: Vec::new(),
            },
        ]
    }

    pub(crate) fn leave_test_wire(compression: Compression, groups: &[Vec<u8>]) -> Vec<u8> {
        match compression {
            Compression::Raw => groups.concat(),
            Compression::Huffman => {
                let codebook = Codebook::default();
                groups
                    .iter()
                    .flat_map(|group| codebook.deflate_frame(group).unwrap())
                    .collect()
            }
        }
    }

    pub(crate) fn setup_pong_wire_cases()
    -> impl Iterator<Item = (Compression, Option<ClientMessage>, usize, Vec<Vec<u8>>)> {
        let mut pong = [0; 33];
        pong[0] = 0x8f;
        [Compression::Raw, Compression::Huffman]
            .into_iter()
            .flat_map(move |compression| {
                let part = c2s::SaveUpload {
                    save_size: 512,
                    data: vec![0x6a; 255],
                    pad_trailer: 0,
                };
                let cases: [(_, &[usize]); 6] = [
                    (None, &[1]),
                    (Some(ClientMessage::EndGame(c2s::EndGame {})), &[1]),
                    (Some(ClientMessage::Disconnect(c2s::Disconnect {})), &[1]),
                    (Some(ClientMessage::SaveUpload(part)), &[1]),
                    (None, &[2]),
                    (None, &[15, 1]),
                ];
                cases
                    .into_iter()
                    .map(move |(intervening, pongs_per_group)| {
                        (
                            compression,
                            intervening,
                            pongs_per_group.iter().sum(),
                            pongs_per_group
                                .iter()
                                .map(|&count| pong.repeat(count))
                                .collect(),
                        )
                    })
            })
    }

    #[test]
    fn setup_controls_respect_client_registration() {
        for (admitted, command, expected_opcode) in [
            (true, ClientMessage::Disconnect(c2s::Disconnect {}), 0x6b),
            (false, ClientMessage::Disconnect(c2s::Disconnect {}), 0x68),
            (true, ClientMessage::EndGame(c2s::EndGame {}), 0x6b),
            (false, ClientMessage::EndGame(c2s::EndGame {}), 0x68),
            (false, ClientMessage::JoinAct(c2s::JoinAct {}), 0x68),
            (
                true,
                ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}),
                0x6b,
            ),
            (
                false,
                ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}),
                0x70,
            ),
        ] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
            let mut input = command.encode();
            if admitted {
                input.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
            } else {
                input.extend(ClientMessage::JoinGame(ticket.request.clone()).encode());
            }
            let mut connection = greet_connection(socket, Compression::Raw, None)
                .unwrap()
                .with_buffered_input(input);
            let mut idle = ticket.idle_watchdog(0);
            let mut dispatch = NormalDispatchGate::default();
            let mut setup = AdmittedSetup::new(
                &mut idle,
                SessionClock::monotonic(&|| 0),
                &mut dispatch,
                None,
                GameActivity::created(0, 2),
            );
            let deadline = Instant::now() + ADMISSION_TIMEOUT;
            let request = await_request(
                &mut connection,
                Some(&ticket),
                || admitted as u16,
                || check_admission_time(deadline),
                Some(deadline),
                admitted.then_some(&mut setup),
                None,
            )
            .unwrap();
            assert_eq!(request.opcode(), expected_opcode);
            assert_eq!(idle.heartbeat_samples, 0);
            assert_eq!(
                idle.disconnect_requested,
                admitted && command.opcode() == 0x70
            );
            drop(connection);

            let mut wire = Vec::new();
            client.read_to_end(&mut wire).unwrap();
            assert_eq!(wire, [0xaf, 0x00]);
        }
    }

    #[test]
    fn armed_setup_pong_waits_for_due_scan_and_uses_strict_timestamp() {
        let now = Cell::new(0);
        let clock = || now.get();
        let mut idle = IdleWatchdog::new(clock(), false);
        let mut dispatch = NormalDispatchGate::default();
        let mut setup = AdmittedSetup::new(
            &mut idle,
            SessionClock::monotonic(&clock),
            &mut dispatch,
            None,
            GameActivity::created(0, 2),
        );
        setup.idle.request_disconnect();
        now.set(40);
        assert_eq!(setup.pongs_ready(false).unwrap(), 0);
        now.set(80);
        setup.observe_ping().unwrap();
        assert_eq!(setup.pongs_ready(false).unwrap(), 1);
        assert!(setup.idle.disconnect_requested);
        now.set(81);
        setup.observe_ping().unwrap();
        assert_eq!(setup.pongs_ready(false).unwrap(), 0);
        now.set(120);
        assert_eq!(setup.pongs_ready(true).unwrap(), 0);
        assert_eq!(setup.pending_pongs, 1);
        now.set(160);
        assert!(matches!(
            setup.pongs_ready(false),
            Err(SessionEnd::DisconnectRequested)
        ));
    }

    struct RealmFrameProbe<'a> {
        published: &'a Cell<bool>,
        vacancy_age: u32,
    }

    impl RealmFrameWindow for RealmFrameProbe<'_> {
        fn is_published(&self) -> bool {
            self.published.get()
        }

        fn finish_vacancy_frame(&mut self, age: u32, _: u32) {
            self.vacancy_age = age;
        }
    }

    #[test]
    fn scalar_realm_frame_clock_hands_off_age_backlog_and_setup_pongs() {
        let host_now = Cell::new(0);
        let published = Cell::new(false);
        let stop = StopHandle::default();
        let mut window = RealmFrameProbe {
            published: &published,
            vacancy_age: 0,
        };
        let elapsed = || host_now.get();
        let mut realm_frames = RealmSessionFrames::new(&elapsed, &mut window);
        realm_frames.poll_pre_logon(&stop);
        host_now.set(40);
        realm_frames.poll_pre_logon(&stop);
        assert_eq!(realm_frames.age, None);

        published.set(true);
        for _ in 0..78 {
            host_now.set(host_now.get() + 40);
            realm_frames.poll_pre_logon(&stop);
        }
        assert_eq!(realm_frames.age, Some(78));

        let wall_now = Cell::new(0);
        let wall = || wall_now.get();
        let clock = SessionClock {
            simulation: &|| panic!("realm setup must use the inherited simulation clock"),
            wall: &wall,
        };
        let mut idle = IdleWatchdog::new(0, false);
        let mut dispatch = NormalDispatchGate::default();
        let mut setup =
            AdmittedSetup::new(
                &mut idle,
                clock,
                &mut dispatch,
                Some(&mut realm_frames),
                GameActivity::created(0, 2),
            );
        setup.idle.request_disconnect();
        for (now, pongs) in [(39, 0), (40, 2)] {
            host_now.set(host_now.get() + 40);
            wall_now.set(now);
            setup.observe_ping().unwrap();
            assert_eq!(setup.pongs_ready(false).unwrap(), pongs);
        }
        assert_eq!(setup.frames.as_ref().unwrap().age, Some(80));

        host_now.set(host_now.get() + 400);
        setup.observe_ping().unwrap();
        assert_eq!(setup.pongs_ready(true).unwrap(), 0);
        let AdmittedSetup {
            pending_pongs,
            frames,
            ..
        } = setup;
        assert_eq!(pending_pongs, 1);
        let mut active = ActiveFrames::from_realm(frames.unwrap()).unwrap();

        for expected in [81, 82] {
            let (frame, events) = active.poll().unwrap().unwrap();
            assert_eq!(frame, expected);
            assert!(events.is_empty());
        }
        assert!(active.poll().unwrap().is_none());
        host_now.set(host_now.get() + 39);
        assert!(active.poll().unwrap().is_none());
        host_now.set(host_now.get() + 1);
        for expected in 83..=u64::from(PERIODIC_SAVE_FRAMES) {
            let (frame, events) = active.poll().unwrap().unwrap();
            assert_eq!(frame, expected);
            assert_eq!(
                events.len(),
                usize::from(frame == u64::from(PERIODIC_SAVE_FRAMES))
            );
            host_now.set(host_now.get() + 40);
        }
        assert_eq!(window.vacancy_age, 78);
    }

    #[test]
    fn scalar_realm_frame_clock_discards_a_periodic_boundary_before_load() {
        let host_now = Cell::new(0);
        let published = Cell::new(true);
        let mut window = RealmFrameProbe {
            published: &published,
            vacancy_age: 0,
        };
        let elapsed = || host_now.get();
        let mut realm_frames = RealmSessionFrames::new(&elapsed, &mut window);
        realm_frames.age = Some(PERIODIC_SAVE_FRAMES - 1);
        assert!(!realm_frames.poll_setup());
        host_now.set(40);
        assert!(realm_frames.poll_setup());
        assert_eq!(realm_frames.age, Some(PERIODIC_SAVE_FRAMES));

        let mut active = ActiveFrames::from_realm(&mut realm_frames).unwrap();
        let next_boundary = 2 * u64::from(PERIODIC_SAVE_FRAMES);
        for expected in u64::from(PERIODIC_SAVE_FRAMES) + 1..=next_boundary {
            host_now.set(host_now.get() + 40);
            let (frame, events) = active.poll().unwrap().unwrap();
            assert_eq!(frame, expected);
            assert_eq!(events.len(), usize::from(frame == next_boundary));
        }
    }

    #[test]
    fn armed_admission_sends_only_termination_without_loading_after_ping() {
        assert_unloaded_watchdog(0, true);
    }

    #[test]
    fn wrapped_initial_stamp_times_out_before_join_act_without_a_ping() {
        assert_unloaded_watchdog(0xffff_0000, false);
    }

    fn assert_unloaded_watchdog(admitted_at: u64, force: bool) {
        struct Unloaded;

        impl Application for Unloaded {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }
            fn load(&mut self) -> io::Result<ApplicationLoad> {
                panic!("loaded before JoinAct")
            }
            fn advance(&mut self, _: u32, _: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
                panic!("advanced before JoinAct")
            }
            fn save(&mut self) -> io::Result<()> {
                panic!("saved before JoinAct")
            }
        }

        for compression in [Compression::Raw, Compression::Huffman] {
            let clock = AtomicU64::new(admitted_at);
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let logon = fixture_logon();
            let ticket =
                JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name).unwrap();
            thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    let (socket, _) = listener.accept().unwrap();
                    run_connection_with_clock(
                        socket,
                        compression,
                        &ticket,
                        &mut Unloaded,
                        0,
                        || clock.load(Ordering::Relaxed),
                    )
                    .unwrap()
                });
                let mut peer = connect_test_peer(address, compression);
                peer.write_all(&logon.encode().unwrap()).unwrap();
                for expected in ticket.readiness(s2c::GameFlags::default()) {
                    expect_packet(&mut peer, expected);
                }

                if force {
                    peer.write_all(
                        &ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode(),
                    )
                    .unwrap();
                }
                // The setup clock is anchored by the time it handles this request.
                expect_catalogue_reply(&mut peer);
                if force {
                    clock.store(admitted_at + 10, Ordering::Relaxed);
                    peer.write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                        .unwrap();
                } else {
                    // The wrapped stamp already satisfies the timeout predicate, but
                    // normal catalogue traffic must still succeed before a due frame.
                    clock.store(admitted_at + 39, Ordering::Relaxed);
                }
                expect_catalogue_reply(&mut peer);
                clock.store(admitted_at + 40, Ordering::Relaxed);
                let mut wire = Vec::new();
                peer.into_inner().read_to_end(&mut wire).unwrap();
                let expected: &[u8] = match compression {
                    Compression::Raw => &[0xb0],
                    Compression::Huffman => &[0x03, 0x20, 0x80],
                };
                assert_eq!(wire, expected);
                assert!(matches!(
                    (force, worker.join().unwrap()),
                    (true, SessionEnd::DisconnectRequested) | (false, SessionEnd::TimedOut)
                ));
            });
        }
    }

    #[test]
    fn buffered_setup_catalogue_precedes_pong_before_single_host_join_act() {
        let original = setup_pong_wire_cases().map(|case| (case, false));
        let duplicate = setup_pong_wire_cases()
            .filter(|(_, intervening, ping_count, _)| intervening.is_none() && *ping_count == 1)
            .map(|case| (case, true));
        for ((compression, intervening, ping_count, pong_groups), repeat_logon) in
            original.chain(duplicate)
        {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let mut input = MoveCommand::Ping {
                tick: 234,
                delay: 0,
            }
            .encode()
            .repeat(ping_count);
            if let Some(message) = &intervening {
                input.extend(message.encode());
            }
            let ticket = JoinTicket::new(0, 1, "TestReadiness")
                .unwrap()
                .with_game_name(b"arena1")
                .unwrap();
            if repeat_logon {
                let duplicate = ClientMessage::JoinGame(ticket.request.clone()).encode();
                assert_eq!(duplicate.len(), 37);
                input.extend(duplicate);
            }
            input.extend([0x6a, 0x6b]);
            let mut connection = greet_connection(socket, compression, None)
                .unwrap()
                .with_buffered_input(input);
            let mut idle = ticket.idle_watchdog(0);
            let mut dispatch = NormalDispatchGate::default();
            let mut setup = AdmittedSetup::new(
                &mut idle,
                SessionClock::monotonic(&|| 0),
                &mut dispatch,
                None,
                GameActivity::created(0, 2),
            );
            let deadline = Instant::now() + ADMISSION_TIMEOUT;
            let ready = ticket.readiness(s2c::GameFlags::default());
            send_group_until_stop(&mut connection, &ready, None).unwrap();
            let join = await_request(
                &mut connection,
                Some(&ticket),
                || 1,
                || check_admission_time(deadline),
                // Exercise the path with only the socket write timeout as well.
                (ping_count != 2).then_some(deadline),
                Some(&mut setup),
                None,
            )
            .unwrap();
            assert!(matches!(join, ClientMessage::JoinAct(_)));
            if let Some(ClientMessage::SaveUpload(part)) = &intervening {
                assert_eq!(setup.upload.accumulated(), Some(part.data.as_slice()));
                assert!(!setup.upload.completed());
            }
            assert_eq!(
                usize::from(idle.heartbeat_samples),
                ping_count.min(usize::from(HARDCORE_IDLE_HEARTBEATS))
            );

            let ready_bytes: Vec<_> = ready.iter().flat_map(ServerMessage::encode).collect();
            let catalogue_groups: Vec<_> = hosted_games(Some(&ticket), 1)
                .into_iter()
                .flatten()
                .map(|message| message.encode())
                .collect();
            assert_eq!(ready_bytes.len(), 10);
            assert_eq!(
                catalogue_groups.iter().map(Vec::len).collect::<Vec<_>>(),
                [53, 53]
            );
            let groups: Vec<_> = std::iter::once(ready_bytes)
                .chain(catalogue_groups)
                .chain(pong_groups)
                .collect();
            let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
            expected.extend(leave_test_wire(compression, &groups));
            drop(connection);
            let mut actual = Vec::new();
            client.read_to_end(&mut actual).unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn serial_leave_window_carries_through_armed_setup_and_join_act() {
        struct Probe<'a> {
            simulation: &'a AtomicU64,
            wall: &'a AtomicU64,
            first: bool,
            loads: usize,
            saves: usize,
        }

        impl Application for Probe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }
            fn load(&mut self) -> io::Result<ApplicationLoad> {
                self.loads += 1;
                Ok(ApplicationLoad::Ready(Vec::new()))
            }
            fn advance(&mut self, _: u32, _: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
                if self.first {
                    Ok(Vec::new())
                } else {
                    Ok(vec![ServerMessage::LoadComplete(s2c::LoadComplete {})])
                }
            }
            fn queue_active_pongs(&self) -> bool {
                if self.first {
                    // The first active frame consumes the already-buffered graceful leave.
                    self.simulation.store(40, Ordering::Relaxed);
                    self.wall.store(120, Ordering::Relaxed);
                }
                true
            }
            fn save(&mut self) -> io::Result<()> {
                self.saves += 1;
                Ok(())
            }
        }

        for compression in [Compression::Raw, Compression::Huffman] {
            for join in [false, true] {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let connect = || {
                    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                    client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                    let (socket, _) = listener.accept().unwrap();
                    (client, greet_connection(socket, compression, None).unwrap())
                };
                let expect = |client: &mut TcpStream, bytes: &[u8]| {
                    let mut actual = vec![0; bytes.len()];
                    client.read_exact(&mut actual).unwrap();
                    assert_eq!(actual, bytes);
                };
                let ticket = JoinTicket::new(0, 1, "SerialDispatch").unwrap();
                let ready = ticket
                    .readiness(s2c::GameFlags::default())
                    .iter()
                    .flat_map(ServerMessage::encode)
                    .collect();
                let mut greeting = vec![0xaf, u8::from(compression == Compression::Huffman)];
                greeting.extend(leave_test_wire(compression, &[ready]));
                let catalogue = leave_test_wire(
                    compression,
                    &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                );
                let marker = ServerMessage::LoadComplete(s2c::LoadComplete {}).encode();
                let simulation = AtomicU64::new(0);
                let wall = AtomicU64::new(0);
                let sim_time = || simulation.load(Ordering::Relaxed);
                let wall_time = || wall.load(Ordering::Relaxed);
                let mut dispatch = NormalDispatchGate::default();
                let mut app = Probe {
                    simulation: &simulation,
                    wall: &wall,
                    first: true,
                    loads: 0,
                    saves: 0,
                };
                let (mut first, connection) = connect();
                let mut connection = connection.with_buffered_input(vec![0x6b, 0x69]);
                let end = run_admitted_with_clock(
                    &mut connection,
                    &ticket,
                    &mut app,
                    0,
                    SessionClock {
                        simulation: &sim_time,
                        wall: &wall_time,
                    },
                    &mut dispatch,
                    None,
                )
                .unwrap();
                assert!(matches!(end, SessionEnd::Left));
                drop(connection);
                expect(&mut first, &greeting);
                expect(
                    &mut first,
                    &leave_test_wire(compression, &[vec![0xb0], vec![5, 6]]),
                );
                assert_eq!(first.read(&mut [0]).unwrap(), 0);
                assert_eq!((app.loads, app.saves), (1, 1));

                // A second admitted connection shares the normal stamp, never the old clock origin.
                app.first = false;
                wall.store(159, Ordering::Relaxed);
                let (mut second, mut connection) = connect();
                thread::scope(|scope| {
                    let worker = scope.spawn(move || {
                        let end = run_admitted_with_clock(
                            &mut connection,
                            &ticket,
                            &mut app,
                            0,
                            SessionClock {
                                simulation: &sim_time,
                                wall: &wall_time,
                            },
                            &mut dispatch,
                            None,
                        )
                        .unwrap();
                        (end, app.loads, app.saves)
                    });
                    expect(&mut second, &greeting);
                    let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
                    second
                        .write_all(&[&[0x70][..], &ping, &[0x6a]].concat())
                        .unwrap();
                    expect(&mut second, &catalogue);
                    simulation.store(80, Ordering::Relaxed);
                    // The second catalogue fences the preceding setup turn. Its equality scan
                    // cannot emit the Pong at output tick 159, one millisecond short.
                    for _ in 0..2 {
                        second.write_all(&[0x6a]).unwrap();
                        expect(&mut second, &catalogue);
                    }
                    if join {
                        second.write_all(&[0x6b, 0x6a]).unwrap();
                        expect(&mut second, &catalogue);
                        simulation.store(120, Ordering::Relaxed);
                        expect(
                            &mut second,
                            &leave_test_wire(compression, std::slice::from_ref(&marker)),
                        );
                    }
                    wall.store(160, Ordering::Relaxed);
                    // No normal call without a new simulation frame.
                    second.write_all(&[0x6a]).unwrap();
                    expect(&mut second, &catalogue);
                    if join {
                        second
                            .write_all(&[ping.as_slice(), &[0x6a]].concat())
                            .unwrap();
                        expect(&mut second, &catalogue);
                        simulation.store(160, Ordering::Relaxed);
                        expect(
                            &mut second,
                            &leave_test_wire(compression, &[pong().encode().repeat(2), marker]),
                        );
                        second.shutdown(std::net::Shutdown::Write).unwrap();
                    } else {
                        simulation.store(120, Ordering::Relaxed);
                        expect(&mut second, &leave_test_wire(compression, &[vec![0xb0]]));
                    }
                    assert_eq!(second.read(&mut [0]).unwrap(), 0);
                    let (end, loads, saves) = worker.join().unwrap();
                    if join {
                        assert!(matches!(end, SessionEnd::Disconnected));
                        assert_eq!((loads, saves), (2, 2));
                    } else {
                        assert!(matches!(end, SessionEnd::DisconnectRequested));
                        assert_eq!((loads, saves), (1, 1));
                    }
                });
            }
        }
    }

    #[test]
    fn active_dispatch_holds_pong_behind_direct_replies_until_40() {
        enum AfterHold {
            Release,
            ForceDisconnect,
            FinishInput,
        }

        struct Probe<'a> {
            clock: &'a AtomicU64,
            saves: usize,
        }

        impl Application for Probe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn advance(
                &mut self,
                frame: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                assert!(commands.is_empty());
                if frame == 2 {
                    self.clock.store(159, Ordering::Relaxed);
                }
                Ok(vec![ServerMessage::LoadComplete(s2c::LoadComplete {})])
            }

            fn queue_active_pongs(&self) -> bool {
                self.clock.store(120, Ordering::Relaxed);
                true
            }

            fn save(&mut self) -> io::Result<()> {
                self.saves += 1;
                Ok(())
            }
        }

        for (compression, after_hold) in [
            (Compression::Raw, AfterHold::Release),
            (Compression::Raw, AfterHold::ForceDisconnect),
            (Compression::Raw, AfterHold::FinishInput),
            (Compression::Huffman, AfterHold::Release),
            (Compression::Huffman, AfterHold::ForceDisconnect),
            (Compression::Huffman, AfterHold::FinishInput),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let ticket = JoinTicket::new(0, 1, "TestDispatch").unwrap();
            let mut input = ClientMessage::JoinAct(c2s::JoinAct {}).encode();
            input.extend(ClientMessage::JoinList(c2s::JoinList {}).encode());
            input.extend(MoveCommand::Ping { tick: 1, delay: 0 }.encode());
            let ready = ticket
                .readiness(s2c::GameFlags::default())
                .iter()
                .flat_map(ServerMessage::encode)
                .collect();
            let catalogue = hosted_games(None, 0)[1].as_ref().unwrap().encode();
            let marker = ServerMessage::LoadComplete(s2c::LoadComplete {}).encode();
            let clock = AtomicU64::new(0);
            thread::scope(|scope| {
                let mut client = client;
                let worker = scope.spawn(|| {
                    let mut connection = greet_connection(socket, compression, None)
                        .unwrap()
                        .with_buffered_input(input);
                    let mut app = Probe {
                        clock: &clock,
                        saves: 0,
                    };
                    let end = run_admitted_with_clock(
                        &mut connection,
                        &ticket,
                        &mut app,
                        0,
                        SessionClock::monotonic(&|| clock.load(Ordering::Relaxed)),
                        &mut NormalDispatchGate::default(),
                        None,
                    )
                    .unwrap();
                    (end, app.saves)
                });
                let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
                // Both due frames wrote their direct marker. The empty first dispatch stamped 120;
                // the second frame's dispatch sample is 159, so no Pong precedes its marker.
                expected.extend(leave_test_wire(
                    compression,
                    &[ready, catalogue.clone(), marker.clone(), marker.clone()],
                ));
                let mut actual = vec![0; expected.len()];
                client.read_exact(&mut actual).unwrap();
                assert_eq!(actual, expected);

                match after_hold {
                    AfterHold::ForceDisconnect => {
                        client.write_all(&[0x70, 0x6a]).unwrap();
                        let expected = leave_test_wire(compression, &[catalogue]);
                        let mut actual = vec![0; expected.len()];
                        client.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, expected);
                        clock.store(160, Ordering::Relaxed);
                    }
                    AfterHold::Release => {
                        clock.store(160, Ordering::Relaxed);
                        let expected = leave_test_wire(compression, &[pong().encode(), marker]);
                        let mut actual = vec![0; expected.len()];
                        client.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, expected);
                        client.shutdown(std::net::Shutdown::Write).unwrap();
                    }
                    AfterHold::FinishInput => client.shutdown(std::net::Shutdown::Write).unwrap(),
                }
                let mut actual = Vec::new();
                client.read_to_end(&mut actual).unwrap();
                let expected = if matches!(after_hold, AfterHold::ForceDisconnect) {
                    leave_test_wire(compression, &[vec![0xb0]])
                } else {
                    Vec::new()
                };
                assert_eq!(actual, expected);
                let (end, saves) = worker.join().unwrap();
                assert_eq!(saves, 1);
                assert!(matches!(
                    (after_hold, end),
                    (AfterHold::ForceDisconnect, SessionEnd::DisconnectRequested)
                        | (
                            AfterHold::Release | AfterHold::FinishInput,
                            SessionEnd::Disconnected
                        )
                ));
            });
        }
    }

    #[test]
    fn owner_load_complete_uses_one_live_dispatch_and_skips_terminal_frames() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Outcome {
            Ready,
            ReadyWithPong,
            Leave,
            Stop,
            Watchdog,
            Fin,
            AdvanceError,
        }

        fn marker(frame: u32) -> ServerMessage {
            ServerMessage::PortalFlags(s2c::PortalFlags { flags: frame })
        }

        struct Probe<'a> {
            outcome: Outcome,
            wall: &'a Cell<u64>,
            stop: &'a StopHandle,
            frame: u32,
            saves: usize,
        }

        impl Application for Probe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn advance(
                &mut self,
                frame: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                assert!(commands.is_empty());
                self.frame = frame;
                let now = match frame {
                    1 => 120,
                    2 => 159,
                    3 if self.outcome == Outcome::Watchdog => {
                        u64::from(INITIAL_IDLE_GRACE_MILLIS) + 1
                    }
                    3 => 160,
                    4 => 200,
                    5 => 240,
                    _ => panic!("session continued past its stop frame"),
                };
                self.wall.set(now);
                if frame == 3 && self.outcome == Outcome::AdvanceError {
                    return Err(io::Error::other("fixture advance failed"));
                }
                if (frame == 3 && self.outcome == Outcome::Stop) || frame == 5 {
                    self.stop.request_stop();
                }
                Ok(vec![marker(frame)])
            }

            fn owner_ready_for_load_complete(&self) -> bool {
                // Frame 2 already satisfies readiness, but dispatch is only 39 ms old.
                assert!(
                    self.frame == 1
                        || (self.frame == 3
                            && matches!(self.outcome, Outcome::Ready | Outcome::ReadyWithPong))
                );
                self.frame >= 2
            }

            fn queue_active_pongs(&self) -> bool {
                true
            }

            fn save(&mut self) -> io::Result<()> {
                self.saves += 1;
                Ok(())
            }
        }

        for compression in [Compression::Raw, Compression::Huffman] {
            for outcome in [
                Outcome::Ready,
                Outcome::ReadyWithPong,
                Outcome::Leave,
                Outcome::Stop,
                Outcome::Watchdog,
                Outcome::Fin,
                Outcome::AdvanceError,
            ] {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                let (socket, _) = listener.accept().unwrap();
                if outcome == Outcome::Fin {
                    client.shutdown(std::net::Shutdown::Write).unwrap();
                    socket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                    assert_eq!(socket.peek(&mut [0]).unwrap(), 0);
                }
                // A buffered repeat JoinAct consumes one active iteration without a reply.
                let mut input = vec![0x6b, 0x6b];
                if outcome == Outcome::ReadyWithPong {
                    input.extend(MoveCommand::Ping { tick: 1, delay: 0 }.encode());
                } else {
                    input.push(0x6b);
                }
                match outcome {
                    Outcome::Leave => input.push(0x69),
                    Outcome::Watchdog => input.push(0x70),
                    _ => {}
                }
                let mut connection = greet_connection(socket, compression, None)
                    .unwrap()
                    .with_buffered_input(input);
                let ticket = JoinTicket::new(0, 1, "TestReady").unwrap();
                let wall = Cell::new(0);
                let simulation = Cell::new(0);
                let stop = StopHandle::default();
                let mut app = Probe {
                    outcome,
                    wall: &wall,
                    stop: &stop,
                    frame: 0,
                    saves: 0,
                };
                let result = run_admitted_with_clock(
                    &mut connection,
                    &ticket,
                    &mut app,
                    0,
                    SessionClock {
                        simulation: &|| simulation.replace(simulation.get() + 40),
                        wall: &|| wall.get(),
                    },
                    &mut NormalDispatchGate::default(),
                    Some(&stop),
                );
                drop(connection);
                assert_eq!(app.saves, 1);
                let ready = ticket
                    .readiness(s2c::GameFlags::default())
                    .iter()
                    .flat_map(ServerMessage::encode)
                    .collect();
                let mut groups = vec![ready, marker(1).encode(), marker(2).encode()];
                match (outcome, result) {
                    (Outcome::Ready | Outcome::ReadyWithPong, Ok(SessionEnd::HostStopped)) => {
                        let mut normal = if outcome == Outcome::ReadyWithPong {
                            pong().encode()
                        } else {
                            Vec::new()
                        };
                        normal.push(0x04);
                        groups.extend([
                            normal,
                            marker(3).encode(),
                            marker(4).encode(),
                            vec![0xb0],
                            vec![6],
                        ]);
                    }
                    (Outcome::Leave, Ok(SessionEnd::Left)) => {
                        groups.extend([vec![0xb0], marker(3).encode(), vec![5, 6]]);
                    }
                    (Outcome::Stop, Ok(SessionEnd::HostStopped)) => {
                        groups.extend([vec![0xb0], vec![6]]);
                    }
                    (Outcome::Watchdog, Ok(SessionEnd::DisconnectRequested)) => {
                        groups.push(vec![0xb0]);
                    }
                    (Outcome::Fin, Ok(SessionEnd::Disconnected)) => {}
                    (Outcome::AdvanceError, Err(error))
                        if error.to_string() == "fixture advance failed" => {}
                    (outcome, result) => panic!("unexpected {outcome:?} result {result:?}"),
                }
                let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
                expected.extend(leave_test_wire(compression, &groups));
                let mut actual = Vec::new();
                client.read_to_end(&mut actual).unwrap();
                assert_eq!(actual, expected, "{compression:?} {outcome:?}");
            }
        }
    }

    #[test]
    fn ready_owner_receives_only_later_live_frames_after_their_output() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Outcome {
            Live,
            Leave,
            Stop,
            Watchdog,
            Fin,
            AdvanceError,
            CheckpointError,
            WriteError,
            VisibilityStop,
            VisibilityWriteError,
        }

        fn marker(frame: u32) -> ServerMessage {
            ServerMessage::PortalFlags(s2c::PortalFlags { flags: frame })
        }

        fn crossed_rooms() -> Vec<ServerMessage> {
            vec![
                ServerMessage::RoomAdd(s2c::RoomAdd {
                    x: 21,
                    y: 1,
                    area: 2,
                }),
                ServerMessage::RoomRemove(s2c::RoomRemove {
                    x: 20,
                    y: 1,
                    area: 2,
                }),
            ]
        }

        fn walk_x(commands: &[ClientMessage]) -> Vec<u16> {
            commands
                .iter()
                .map(|command| match command {
                    ClientMessage::Move(MoveCommand::Walk(point)) => point.x,
                    _ => panic!("expected a typed Walk"),
                })
                .collect()
        }

        struct Probe<'a> {
            outcome: Outcome,
            wall: &'a Cell<u64>,
            stop: &'a StopHandle,
            client: &'a mut TcpStream,
            close_writer: Option<TcpStream>,
            live_wire: Vec<u8>,
            generic: Vec<Vec<u16>>,
            live_calls: usize,
        }

        impl Application for Probe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                unreachable!("this fixture starts in the loaded session")
            }

            fn owner_ready_for_load_complete(&self) -> bool {
                true
            }

            fn advance(
                &mut self,
                frame: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                self.generic.push(walk_x(commands));
                let pass = self.generic.len();
                if pass == 3 && self.outcome == Outcome::Live {
                    // This frame has no commands or replies, and normal dispatch is not due.
                    self.wall.set(119);
                    return Ok(Vec::new());
                }
                self.wall.set(pass as u64 * 40);
                if pass == 2 && self.outcome == Outcome::AdvanceError {
                    return Err(io::Error::other("fixture advance failed"));
                }
                if pass == 2
                    && self.outcome == Outcome::WriteError
                    && let Some(socket) = self.close_writer.take()
                {
                    socket.shutdown(std::net::Shutdown::Write)?;
                }
                if pass == 4 || (pass == 2 && self.outcome == Outcome::Stop) {
                    self.stop.request_stop();
                }
                Ok(vec![marker(frame)])
            }

            fn advance_ready_owner(
                &mut self,
                frame: u64,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                assert!(matches!(
                    self.outcome,
                    Outcome::Live | Outcome::VisibilityStop | Outcome::VisibilityWriteError
                ));
                assert_eq!(
                    frame,
                    u64::from(PERIODIC_SAVE_FRAMES) + self.live_calls as u64
                );
                if self.live_calls == 0 {
                    assert_eq!(walk_x(commands), [11, 12]);
                    let mut actual = vec![0; self.live_wire.len()];
                    self.client.read_exact(&mut actual).unwrap();
                    assert_eq!(actual, self.live_wire);
                } else {
                    assert!(commands.is_empty());
                }
                self.live_calls += 1;
                match self.outcome {
                    Outcome::Live if self.live_calls == 1 => return Ok(Vec::new()),
                    Outcome::VisibilityStop => self.stop.request_stop(),
                    Outcome::VisibilityWriteError => {
                        self.close_writer
                            .take()
                            .unwrap()
                            .shutdown(std::net::Shutdown::Write)
                            .unwrap();
                    }
                    _ => {}
                }
                Ok(crossed_rooms())
            }

            fn save_periodic(&mut self) -> io::Result<()> {
                if self.outcome == Outcome::CheckpointError {
                    return Err(io::Error::other("fixture checkpoint failed"));
                }
                Ok(())
            }

            fn save(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        for compression in [Compression::Raw, Compression::Huffman] {
            for outcome in [
                Outcome::Live,
                Outcome::Leave,
                Outcome::Stop,
                Outcome::Watchdog,
                Outcome::Fin,
                Outcome::AdvanceError,
                Outcome::CheckpointError,
                Outcome::WriteError,
                Outcome::VisibilityStop,
                Outcome::VisibilityWriteError,
            ] {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                let (socket, _) = listener.accept().unwrap();
                if outcome == Outcome::Fin {
                    client.shutdown(std::net::Shutdown::Write).unwrap();
                    socket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                    assert_eq!(socket.peek(&mut [0]).unwrap(), 0);
                }
                // Eligibility follows decoded frame inputs, even when the bytes arrived together.
                let walk =
                    |x| MoveCommand::Walk(d2_gs::d2gs::Position { x, y: 1 }).encode();
                let mut input = walk(10);
                input.extend(walk(11));
                match outcome {
                    Outcome::Leave => input.push(0x69),
                    Outcome::Watchdog => input.push(0x70),
                    Outcome::Fin => {}
                    _ => input.extend(walk(12)),
                }
                let close_writer =
                    matches!(outcome, Outcome::WriteError | Outcome::VisibilityWriteError)
                        .then(|| socket.try_clone().unwrap());
                let mut connection = greet_connection(socket, compression, None)
                    .unwrap()
                    .with_buffered_input(input);
                let mut live_wire = vec![0xaf, u8::from(compression == Compression::Huffman)];
                live_wire.extend(leave_test_wire(
                    compression,
                    &[
                        vec![0x04],
                        marker(PERIODIC_SAVE_FRAMES - 1).encode(),
                        marker(PERIODIC_SAVE_FRAMES).encode(),
                    ],
                ));
                let wall = Cell::new(0);
                let stop = StopHandle::default();
                let mut probe = Probe {
                    outcome,
                    wall: &wall,
                    stop: &stop,
                    client: &mut client,
                    close_writer,
                    live_wire,
                    generic: Vec::new(),
                    live_calls: 0,
                };
                // The first Walk shares the 04 frame. The second waits for the next due frame.
                let samples = [0_u64, 40, 40, 80, 119, 120, 160];
                let ticks = Cell::new(samples.as_slice());
                let simulation = || {
                    let (now, rest) = ticks.get().split_first().expect("unexpected gate poll");
                    ticks.set(rest);
                    *now
                };
                let result = run_active(
                    &mut connection,
                    &JoinTicket::new(0, 1, "OwnerWalk").unwrap(),
                    &mut probe,
                    IdleWatchdog::new(0, false),
                    0,
                    JoinedRequests {
                        commands: Vec::new(),
                        undecoded: Vec::new(),
                        game: GameActivity::created(0, 2),
                    },
                    PERIODIC_SAVE_FRAMES - 2,
                    SessionClock {
                        simulation: &simulation,
                        wall: &|| wall.get(),
                    },
                    &mut NormalDispatchGate::default(),
                    Some(&stop),
                    None,
                    None,
                    None,
                    &mut SaveTransfer::default(),
                );
                assert_eq!(probe.generic[0], [10]);
                assert_eq!(
                    probe.live_calls,
                    match outcome {
                        Outcome::Live => 2,
                        Outcome::VisibilityStop | Outcome::VisibilityWriteError => 1,
                        _ => 0,
                    }
                );
                if outcome != Outcome::Fin {
                    let expected: &[u16] = match outcome {
                        Outcome::Leave | Outcome::Watchdog => &[11],
                        _ => &[11, 12],
                    };
                    assert_eq!(probe.generic[1].as_slice(), expected);
                }
                match (outcome, result) {
                    (
                        Outcome::Live | Outcome::Stop | Outcome::VisibilityStop,
                        Ok(SessionEnd::HostStopped),
                    )
                    | (Outcome::Leave, Ok(SessionEnd::Left))
                    | (Outcome::Watchdog, Ok(SessionEnd::DisconnectRequested))
                    | (Outcome::Fin, Ok(SessionEnd::Disconnected))
                    | (
                        Outcome::WriteError | Outcome::VisibilityWriteError,
                        Ok(SessionEnd::Transport(_)),
                    ) => {}
                    (Outcome::AdvanceError, Err(error))
                        if error.to_string() == "fixture advance failed" => {}
                    (Outcome::CheckpointError, Err(error))
                        if error.to_string() == "fixture checkpoint failed" => {}
                    state => panic!("unexpected fixture result {state:?}"),
                }
                if matches!(
                    outcome,
                    Outcome::Live | Outcome::VisibilityStop | Outcome::VisibilityWriteError
                ) {
                    drop(connection);
                    let mut actual = Vec::new();
                    client.read_to_end(&mut actual).unwrap();
                    let expected = if outcome == Outcome::Live {
                        // The retained route crossed on the quiet frame at 119 ms.
                        leave_test_wire(
                            compression,
                            &[vec![0x07, 21, 0, 1, 0, 2, 0x08, 20, 0, 1, 0, 2]],
                        )
                    } else {
                        Vec::new()
                    };
                    assert_eq!(actual, expected);
                }
            }
        }
    }

    struct QueuedLeaveApplication<'a> {
        replies: Option<Vec<ServerMessage>>,
        queue_active_pongs: bool,
        active_clock: &'a Cell<bool>,
        saves: usize,
        saving: mpsc::Sender<()>,
        finish_save: mpsc::Receiver<()>,
    }

    impl Application for QueuedLeaveApplication<'_> {
        fn game_flags(&self) -> s2c::GameFlags {
            s2c::GameFlags::default()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            Ok(ApplicationLoad::Ready(Vec::new()))
        }

        fn advance(
            &mut self,
            frame: u32,
            commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            assert_eq!(frame, 1);
            assert!(commands.is_empty());
            Ok(self.replies.take().unwrap())
        }

        fn queue_active_pongs(&self) -> bool {
            // The active loop has sampled its frame origin before asking for its Pong policy.
            self.active_clock.set(true);
            self.queue_active_pongs
        }

        fn queue_graceful_leave_replies(&self) -> bool {
            !self.queue_active_pongs
        }

        fn save(&mut self) -> io::Result<()> {
            self.saves += 1;
            self.saving.send(()).unwrap();
            self.finish_save.recv_timeout(TEST_TIMEOUT).unwrap();
            Ok(())
        }
    }

    #[test]
    fn queued_graceful_leave_drains_final_frame_before_save_and_eof() {
        for compression in [Compression::Raw, Compression::Huffman] {
            let pong_leave = LeaveFixture {
                replies: Vec::new(),
                groups: vec![vec![0xb0], [pong().encode(), vec![0x05, 0x06]].concat()],
            };
            let fixtures = queued_leave_fixtures()
                .into_iter()
                .map(|fixture| (fixture, false))
                .chain([(pong_leave, true)]);
            for (LeaveFixture { replies, groups }, request_pong) in fixtures {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                peer.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                let (socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
                let logon = fixture_logon();
                let ticket =
                    JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name)
                        .unwrap();
                let mut burst = logon.encode().unwrap().to_vec();
                burst.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
                if request_pong {
                    burst.extend(MoveCommand::Ping { tick: 1, delay: 0 }.encode());
                }
                burst.extend(ClientMessage::EndGame(c2s::EndGame {}).encode());
                peer.write_all(&burst).unwrap();

                // Stage the full input before advancing the controlled clock to frame one.
                let deadline = Instant::now() + TEST_TIMEOUT;
                let mut peek = vec![0; burst.len()];
                while socket.peek(&mut peek).unwrap() < burst.len() {
                    assert!(Instant::now() < deadline, "session input did not arrive");
                    thread::sleep(SOCKET_POLL);
                }
                assert_eq!(peek, burst);

                let (saving, saved) = mpsc::channel();
                let (finish, finish_save) = mpsc::channel();
                let server = thread::spawn(move || {
                    let active_clock = Cell::new(false);
                    let mut app = QueuedLeaveApplication {
                        replies: Some(replies),
                        queue_active_pongs: request_pong,
                        active_clock: &active_clock,
                        saves: 0,
                        saving,
                        finish_save,
                    };
                    let end = run_connection_with_clock(
                        socket,
                        compression,
                        &ticket,
                        &mut app,
                        0,
                        || if active_clock.get() { 40 } else { 0 },
                    )
                    .unwrap();
                    assert!(app.replies.is_none());
                    (end, app.saves)
                });
                let tail = leave_test_wire(compression, &groups);
                if compression == Compression::Huffman
                    && groups.get(1).is_some_and(|g| g[0] == 0x8f)
                {
                    assert_eq!(
                        tail,
                        [
                            0x03, 0x20, 0x80, 0x08, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xd8, 0x42
                        ]
                    );
                }
                let mut expected = match compression {
                    Compression::Raw => vec![0xaf, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 2],
                    Compression::Huffman => vec![0xaf, 1, 0x04, 0x7f, 0xf5, 0xc0],
                };
                expected.extend(tail);
                let mut actual = vec![0; expected.len()];
                peer.read_exact(&mut actual).unwrap();
                assert_eq!(actual, expected);
                saved.recv_timeout(TEST_TIMEOUT).unwrap();
                peer.set_nonblocking(true).unwrap();
                assert_eq!(
                    peer.read(&mut [0]).unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                peer.set_nonblocking(false).unwrap();
                finish.send(()).unwrap();
                assert_eq!(peer.read(&mut [0]).unwrap(), 0);
                let (end, saves) = server.join().unwrap();
                assert_eq!(saves, 1);
                if groups.is_empty() {
                    assert!(
                        matches!(end, SessionEnd::Transport(error) if error.kind() == io::ErrorKind::InvalidInput)
                    );
                } else {
                    assert!(matches!(end, SessionEnd::Left));
                }
            }
        }
    }

    #[test]
    fn leave_queue_preserves_space_for_the_standalone_termination() {
        let packet = ServerMessage::Warden(s2c::Warden {
            data: vec![0; QUEUED_PACKET_BYTES - 3],
        });
        let groups =
            pack_graceful_leave_queue(Vec::new(), vec![packet.clone(); MAX_REPLIES_PER_PEER], 0)
                .unwrap();
        assert_eq!(groups.len() + 1, crate::transport::MAX_WRITE_FRAMES);
        assert_eq!(groups.last().unwrap(), &[0x05, 0x06]);
        let error =
            pack_graceful_leave_queue(Vec::new(), vec![packet; MAX_REPLIES_PER_PEER + 1], 0)
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let error = pack_graceful_leave_queue(vec![pong(); 16], Vec::new(), MAX_REPLIES_PER_PEER)
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn queue_group_capacity_counts_decoded_bytes() {
        assert!(!fits_queue_group(&[]));
        let mut packets =
            vec![ServerMessage::GameLoading(s2c::GameLoading {}); QUEUED_PACKET_BYTES - 8];
        packets.push(ServerMessage::GameFlags(s2c::GameFlags::default()));
        assert!(fits_queue_group(&packets));
        packets.push(ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}));
        assert!(!fits_queue_group(&packets));
    }

    #[test]
    fn application_output_checks_for_stop_between_complete_frames() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let mut connection = greet_connection(socket, Compression::Raw, None).unwrap();
        let stop = StopHandle::default();
        let packets = [
            ServerMessage::GameLoading(s2c::GameLoading {}),
            ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}),
        ];
        let interrupted = packets.iter().enumerate().map(|(index, packet)| {
            if index == 1 {
                stop.request_stop();
            }
            packet
        });
        assert!(matches!(
            send_until_stop(&mut connection, interrupted, Some(&stop)),
            Err(SessionEnd::HostStopped)
        ));
        drop(connection);
        let mut wire = Vec::new();
        peer.read_to_end(&mut wire).unwrap();
        assert_eq!(wire, [0xaf, 0x00, 0x00]);
    }

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    fn ready_realm_peer(connection: u8, deadline: Instant) -> ReadyRealmPeer<u8> {
        let logon = GameLogon {
            game_hash: 0,
            ..fixture_logon()
        };
        let ClientMessage::JoinGame(request) =
            ClientMessage::decode(&logon.encode().unwrap()).unwrap()
        else {
            unreachable!();
        };
        ReadyRealmPeer {
            connection,
            request,
            deadline,
        }
    }

    #[test]
    fn deferred_realm_claim_preserves_completion_order_and_budget() {
        let stop = StopHandle::default();
        let started = Instant::now();
        let deadline = started + ADMISSION_TIMEOUT;
        let mut owner = RealmPreLogonOwner::new();
        assert!(!owner.can_accept(MAX_REALM_PRE_LOGON_PEERS));
        owner.outstanding = MAX_REALM_PRE_LOGON_PEERS;
        assert!(!owner.can_accept(0));
        let mut completed = [1, 2]
            .map(|connection| RealmPreLogon::Ready(ready_realm_peer(connection, deadline)))
            .into_iter();

        let Some(RealmPreLogon::Ready(first)) = owner.next(|| completed.next()) else {
            panic!("expected first completed logon");
        };
        assert_eq!(first.connection, 1);
        assert!(matches!(
            owner
                .claim(
                    first,
                    &stop,
                    || started,
                    |_, given_deadline| {
                        assert_eq!(given_deadline, deadline);
                        RealmSessionClaim::Deferred
                    }
                )
                .unwrap(),
            RealmClaimProgress::Deferred
        ));
        assert!(!owner.can_accept(0));
        assert_eq!(owner.outstanding, MAX_REALM_PRE_LOGON_PEERS - 1);

        let Some(RealmPreLogon::Ready(first)) =
            owner.next(|| panic!("waiting logon must precede later completions"))
        else {
            panic!("expected retained logon");
        };
        assert_eq!((first.connection, first.deadline), (1, deadline));
        let accepted = owner
            .claim(
                first,
                &stop,
                || deadline - Duration::from_millis(1),
                |request, given_deadline| {
                    assert_eq!(given_deadline, deadline);
                    let logon = fixture_logon();
                    let ticket = JoinTicket::for_character(
                        0,
                        logon.game_token,
                        logon.character_name,
                        logon.character_class,
                    )
                    .unwrap();
                    assert!(ticket.matches_realm_logon(request));
                    let (saving, _) = mpsc::channel();
                    let (_, finish_save) = mpsc::channel();
                    RealmSessionClaim::Accepted(
                        ticket,
                        Box::new(RealmFixture {
                            saving,
                            finish_save,
                        }),
                    )
                },
            )
            .unwrap();
        assert!(matches!(accepted, RealmClaimProgress::Accepted(1, _, _)));
        assert!(
            matches!(completed.next(), Some(RealmPreLogon::Ready(peer)) if peer.connection == 2)
        );
    }

    #[test]
    fn deferred_realm_claim_keeps_its_deadline_and_returns_its_peer_for_stop() {
        let started = Instant::now();
        let deadline = started + ADMISSION_TIMEOUT;
        for stopping in [false, true] {
            let stop = StopHandle::default();
            let mut owner = RealmPreLogonOwner::new();
            assert!(matches!(
                owner
                    .claim(
                        ready_realm_peer(1, deadline),
                        &stop,
                        || started,
                        |_, _| { RealmSessionClaim::Deferred }
                    )
                    .unwrap(),
                RealmClaimProgress::Deferred
            ));

            if stopping {
                stop.request_stop();
                assert_eq!(owner.take_deferred_connection(), Some(1));
                assert_eq!(owner.take_deferred_connection(), None);
            } else {
                let Some(RealmPreLogon::Ready(parked)) = owner.next(|| None) else {
                    panic!("expected retained logon");
                };
                assert!(matches!(
                    owner
                        .claim(
                            parked,
                            &stop,
                            || deadline,
                            |_, _| panic!("expired admission reached claim")
                        )
                        .unwrap(),
                    RealmClaimProgress::Continue
                ));
            }
            assert!(owner.can_accept(0));
        }
    }

    #[test]
    fn realm_admission_claims_matching_logon_once_and_finishes_stop_output() {
        use std::sync::Mutex;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopHandle::until_owner_panics();
        let mut logon = fixture_logon();
        logon.game_hash = 0;
        let pending = Mutex::new(None::<JoinTicket>);
        let (saving, save_started) = mpsc::channel();
        let (finish, finish_save) = mpsc::channel();
        let mut witness = Some(RealmFixture {
            saving,
            finish_save,
        });

        thread::scope(|threads| {
            let server = threads.spawn(|| {
                run_realm_once(&listener, &stop, |request| {
                    let ticket = pending
                        .lock()
                        .unwrap()
                        .take_if(|ticket| ticket.matches_realm_logon(request))?;
                    Some((
                        ticket,
                        Box::new(witness.take().expect("realm application claimed twice")),
                    ))
                })
            });

            let mut unvouched = connect_test_peer(address, Compression::Raw);
            unvouched.write_all(&logon.encode().unwrap()).unwrap();
            assert_eq!(unvouched.read(&mut [0]).unwrap(), 0);

            *pending.lock().unwrap() = Some(
                JoinTicket::for_character(
                    0,
                    logon.game_token,
                    logon.character_name,
                    logon.character_class,
                )
                .unwrap(),
            );
            for (hash, token, class) in [
                (1, logon.game_token, logon.character_class),
                (0, logon.game_token + 1, logon.character_class),
                (0, logon.game_token, logon.character_class + 1),
            ] {
                let mut rejected = connect_test_peer(address, Compression::Raw);
                let wrong_logon = GameLogon {
                    game_hash: hash,
                    game_token: token,
                    character_class: class,
                    ..logon
                };
                rejected.write_all(&wrong_logon.encode().unwrap()).unwrap();
                assert_eq!(rejected.read(&mut [0]).unwrap(), 0);
            }
            assert!(pending.lock().unwrap().is_some());

            let mut peer = connect_test_peer(address, Compression::Raw);
            let realm_spelling = GameLogon {
                character_name: "TESTTIMEOUT",
                ..logon
            };
            let login_bytes = realm_spelling.encode().unwrap();
            let ClientMessage::JoinGame(request) = ClientMessage::decode(&login_bytes).unwrap()
            else {
                panic!("expected typed realm logon");
            };
            assert!(!pending.lock().unwrap().as_ref().unwrap().accepts(&request));
            peer.write_all(&login_bytes).unwrap();
            expect_packet(
                &mut peer,
                ServerMessage::GameFlags(s2c::GameFlags::default()),
            );
            expect_packet(&mut peer, ServerMessage::GameLoading(s2c::GameLoading {}));
            expect_packet(
                &mut peer,
                ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}),
            );
            assert!(pending.lock().unwrap().is_none());
            peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
                .unwrap();
            expect_packet(&mut peer, ServerMessage::LoadComplete(s2c::LoadComplete {}));
            stop.request_stop();
            expect_packet(&mut peer, ServerMessage::Motion(ServerMotion::Terminated));
            save_started.recv_timeout(TEST_TIMEOUT).unwrap();
            assert_socket_quiet(peer.get_ref());
            finish.send(()).unwrap();
            let mut wire = Vec::new();
            peer.into_inner().read_to_end(&mut wire).unwrap();
            assert_eq!(wire, [0x06, 0xb0]);
            server.join().unwrap().unwrap();
        });
        assert!(witness.is_none());
        assert_eq!(
            save_started.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
    }

    #[test]
    fn realm_admission_stop_drains_one_greeted_socket_before_logon() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopHandle::until_owner_panics();
        thread::scope(|threads| {
            let server = threads
                .spawn(|| run_realm_once(&listener, &stop, |_| panic!("unexpected realm logon")));
            let peer = connect_test_peer(address, Compression::Raw);
            stop.request_stop();
            let mut wire = Vec::new();
            peer.into_inner().read_to_end(&mut wire).unwrap();
            assert_eq!(wire, [0xb0]);
            server.join().unwrap().unwrap();
        });
    }

    #[test]
    fn realm_admission_stop_after_readiness_does_not_load_or_save() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopHandle::default();
        let mut logon = fixture_logon();
        logon.game_hash = 0;
        let mut ticket = Some(
            JoinTicket::for_character(
                0,
                logon.game_token,
                logon.character_name,
                logon.character_class,
            )
            .unwrap(),
        );
        let (saving, save_started) = mpsc::channel();
        let (_finish, finish_save) = mpsc::channel();
        let mut application = Some(RealmFixture {
            saving,
            finish_save,
        });
        thread::scope(|threads| {
            let server = threads.spawn(|| {
                run_realm_once(&listener, &stop, |request| {
                    let ticket = ticket.take_if(|ticket| ticket.matches_realm_logon(request))?;
                    Some((ticket, Box::new(application.take().unwrap())))
                })
            });
            let mut peer = connect_test_peer(address, Compression::Raw);
            peer.write_all(&logon.encode().unwrap()).unwrap();
            let mut readiness = [0; 10];
            peer.read_exact(&mut readiness).unwrap();
            assert_eq!(readiness, [1, 0, 0, 0, 0, 0, 0, 0, 0, 2]);
            assert_socket_quiet(peer.get_ref());
            stop.request_stop();
            let mut wire = Vec::new();
            peer.into_inner().read_to_end(&mut wire).unwrap();
            assert_eq!(wire, [0xb0, 0x06, 0xb0]);
            server.join().unwrap().unwrap();
        });
        assert!(ticket.is_none() && application.is_none());
        assert_eq!(
            save_started.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
    }

    struct RealmFixture {
        saving: mpsc::Sender<()>,
        finish_save: mpsc::Receiver<()>,
    }

    impl Application for RealmFixture {
        fn game_flags(&self) -> s2c::GameFlags {
            s2c::GameFlags::default()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
                s2c::LoadComplete {},
            )]))
        }

        fn advance(
            &mut self,
            _frame: u32,
            _commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            Ok(Vec::new())
        }

        fn save(&mut self) -> io::Result<()> {
            self.saving.send(()).map_err(io::Error::other)?;
            self.finish_save
                .recv_timeout(TEST_TIMEOUT)
                .map_err(io::Error::other)
        }
    }

    #[test]
    fn idle_watchdog_uses_raw_dword_order_across_rollover() {
        const ROLLOVER: u64 = 1 << 32;
        let admitted_at = 0xffff_0000;
        let idle = IdleWatchdog::new(admitted_at, false);
        assert_eq!(idle.activity_tick, 0x0001_bf20);
        assert!(matches!(
            idle.termination(admitted_at + 40),
            Some(SessionEnd::TimedOut)
        ));

        let prior_stamp = ROLLOVER - 16;
        let refreshed_at = ROLLOVER + 200;
        for (hardcore, armed, threshold) in [
            (false, false, 45_000),
            (true, false, 10_000),
            (false, true, 0),
        ] {
            let mut idle = IdleWatchdog::new(0, hardcore);
            if hardcore {
                idle.observe_pings(prior_stamp, 11);
            } else {
                idle.refresh(prior_stamp);
            }
            if armed {
                idle.request_disconnect();
            }

            assert!(idle.termination(prior_stamp).is_none());
            assert!(idle.termination(ROLLOVER + threshold).is_none());
            assert!(!idle.requested_disconnect_due(ROLLOVER + threshold));

            idle.refresh(refreshed_at);
            assert!(idle.termination(refreshed_at + threshold).is_none());
            assert!(matches!(
                (armed, idle.termination(refreshed_at + threshold + 1)),
                (true, Some(SessionEnd::DisconnectRequested)) | (false, Some(SessionEnd::TimedOut))
            ));
            assert_eq!(idle.requested_disconnect_due(refreshed_at + 1), armed);
        }
    }

    #[test]
    fn idle_watchdog_uses_a_future_initial_stamp_and_strict_threshold() {
        let mut idle = IdleWatchdog::new(1_000, false);
        assert!(idle.termination(180_999).is_none());
        assert!(idle.termination(226_000).is_none());
        assert!(matches!(
            idle.termination(226_001),
            Some(SessionEnd::TimedOut)
        ));

        idle.refresh(2_000);
        assert!(idle.termination(47_000).is_none());
        assert!(matches!(
            idle.termination(47_001),
            Some(SessionEnd::TimedOut)
        ));

        idle.refresh(46_999);
        assert!(idle.termination(91_999).is_none());
        assert!(matches!(
            idle.termination(92_000),
            Some(SessionEnd::TimedOut)
        ));
    }

    #[test]
    fn disconnect_request_waits_for_a_tick_after_the_activity_stamp() {
        let mut idle = IdleWatchdog::new(1_000, false);
        idle.disconnect_requested = true;
        assert!(idle.termination(180_999).is_none());
        assert!(idle.termination(181_000).is_none());
        assert!(matches!(
            idle.termination(181_001),
            Some(SessionEnd::DisconnectRequested)
        ));

        idle.refresh(5_000);
        assert!(idle.termination(5_000).is_none());
        assert!(matches!(
            idle.termination(5_001),
            Some(SessionEnd::DisconnectRequested)
        ));
        assert!(matches!(
            idle.termination(50_001),
            Some(SessionEnd::TimedOut)
        ));
    }

    #[test]
    fn hardcore_idle_gate_requires_eleven_heartbeats_and_strictly_more_than_ten_seconds() {
        let mut hardcore = IdleWatchdog::new(0, true);
        let mut softcore = IdleWatchdog::new(0, false);
        let command = ClientMessage::Chat(c2s::Chat {
            message: b"status".to_vec(),
            ..Default::default()
        });
        for _ in 0..10 {
            hardcore.observe_ping(100);
            softcore.observe_ping(100);
        }
        for _ in 0..11 {
            hardcore.refresh_for_command(&command, || 200);
        }
        assert_eq!(hardcore.heartbeat_samples, 10);
        assert!(hardcore.termination(10_201).is_none());
        assert!(hardcore.termination(45_200).is_none());
        assert!(matches!(
            hardcore.termination(45_201),
            Some(SessionEnd::TimedOut)
        ));

        hardcore.observe_ping(300);
        softcore.observe_ping(300);
        assert!(hardcore.termination(10_300).is_none());
        assert!(matches!(
            hardcore.termination(10_301),
            Some(SessionEnd::TimedOut)
        ));
        assert!(softcore.termination(10_301).is_none());
        assert!(softcore.termination(45_300).is_none());
        assert!(matches!(
            softcore.termination(45_301),
            Some(SessionEnd::TimedOut)
        ));

        for _ in 0..300 {
            hardcore.observe_ping(400);
        }
        hardcore.refresh_for_command(&command, || 500);
        assert_eq!(hardcore.heartbeat_samples, 11);
        assert!(hardcore.termination(499).is_none());
        assert!(hardcore.termination(10_500).is_none());
        assert!(matches!(
            hardcore.termination(10_501),
            Some(SessionEnd::TimedOut)
        ));
    }

    #[derive(Default)]
    struct ApplicationRecord {
        loads: usize,
        frame: u32,
        applied: usize,
        last_command_frame: u32,
        last_command_opcode: Option<u8>,
        saved: Vec<usize>,
    }

    #[test]
    fn voluntary_leave_preserves_the_last_applied_intrinsic_hotkey() {
        struct SaveProbe<'a> {
            loaded: &'a Cell<bool>,
            precedence: bool,
            binding: Option<u16>,
            saved: Vec<u16>,
            frames: Vec<(u32, usize)>,
        }

        impl Application for SaveProbe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                self.loaded.set(true);
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn leave_precedes_pending_hotkeys(&self) -> bool {
                self.precedence
            }

            fn advance(
                &mut self,
                frame: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                self.frames.push((frame, commands.len()));
                for command in commands {
                    let ClientMessage::BindHotkey(bind) = command else {
                        panic!("expected an intrinsic hotkey bind");
                    };
                    self.binding = Some(bind.skill);
                }
                Ok(Vec::new())
            }

            fn save(&mut self) -> io::Result<()> {
                self.saved.push(self.binding.unwrap());
                Ok(())
            }
        }

        for precedence in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let input = [
                ClientMessage::JoinAct(c2s::JoinAct {}),
                intrinsic_hotkey_bind(36),
                intrinsic_hotkey_bind(40),
                ClientMessage::EndGame(c2s::EndGame {}),
            ]
            .into_iter()
            .flat_map(|message| message.encode())
            .collect();
            let mut connection = greet_connection(socket, Compression::Raw, None)
                .unwrap()
                .with_buffered_input(input);
            let ticket = JoinTicket::new(0, 1, "HotkeyProbe").unwrap();
            let loaded = Cell::new(false);
            let frames = Cell::new(0);
            let mut app = SaveProbe {
                loaded: &loaded,
                precedence,
                binding: None,
                saved: Vec::new(),
                frames: Vec::new(),
            };
            let simulation = || {
                if !loaded.get() {
                    return 0;
                }
                // Start, accept the first bind's frame, hold the second bind, then
                // accept the next frame after the owner has read the voluntary leave.
                let sample = frames.get();
                frames.set(sample + 1);
                [0, 40, 40, 80][sample]
            };
            let end = run_admitted_with_clock(
                &mut connection,
                &ticket,
                &mut app,
                0,
                SessionClock {
                    simulation: &simulation,
                    wall: &|| 0,
                },
                &mut NormalDispatchGate::default(),
                None,
            )
            .unwrap();
            assert!(matches!(end, SessionEnd::Left));
            let last_frame_binds = if precedence { 0 } else { 1 };
            assert_eq!(app.frames, [(1, 1), (2, last_frame_binds)]);
            assert_eq!(app.saved, [if precedence { 36 } else { 40 }]);
            drop(connection);
            let mut wire = Vec::new();
            client.read_to_end(&mut wire).unwrap();
            let expected: Vec<_> = [0xaf, 0]
                .into_iter()
                .chain(
                    ticket
                        .readiness(s2c::GameFlags::default())
                        .iter()
                        .flat_map(ServerMessage::encode),
                )
                .chain([0xb0, 0x05, 0x06])
                .collect();
            assert_eq!(wire, expected);
        }
    }

    #[test]
    fn in_game_request_in_the_join_act_burst_runs_after_the_setup_drain() {
        // Setup drains before gameplay, so a bind sent before JoinAct in the same frame applies
        // to the loaded player.
        struct DrainProbe<'a> {
            loaded: &'a Cell<bool>,
            binding: Option<u16>,
            saved: Vec<u16>,
            frames: Vec<(u32, usize)>,
        }

        impl Application for DrainProbe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                self.loaded.set(true);
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn advance(
                &mut self,
                frame: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                self.frames.push((frame, commands.len()));
                for command in commands {
                    let ClientMessage::BindHotkey(bind) = command else {
                        panic!("expected an intrinsic hotkey bind");
                    };
                    self.binding = Some(bind.skill);
                }
                Ok(Vec::new())
            }

            fn save(&mut self) -> io::Result<()> {
                self.saved.push(self.binding.unwrap());
                Ok(())
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let input = [
            intrinsic_hotkey_bind(36),
            ClientMessage::JoinAct(c2s::JoinAct {}),
            ClientMessage::EndGame(c2s::EndGame {}),
        ]
        .into_iter()
        .flat_map(|message| message.encode())
        .collect();
        let mut connection = greet_connection(socket, Compression::Raw, None)
            .unwrap()
            .with_buffered_input(input);
        let ticket = JoinTicket::new(0, 1, "DrainProbe").unwrap();
        let loaded = Cell::new(false);
        let frames = Cell::new(0usize);
        let mut app = DrainProbe {
            loaded: &loaded,
            binding: None,
            saved: Vec::new(),
            frames: Vec::new(),
        };
        let simulation = || {
            if !loaded.get() {
                return 0;
            }
            let sample = frames.get();
            frames.set(sample + 1);
            [0, 40, 40, 80][sample.min(3)]
        };
        let end = run_admitted_with_clock(
            &mut connection,
            &ticket,
            &mut app,
            0,
            SessionClock {
                simulation: &simulation,
                wall: &|| 0,
            },
            &mut NormalDispatchGate::default(),
            None,
        )
        .unwrap();
        assert!(matches!(end, SessionEnd::Left));
        assert_eq!(app.frames.first(), Some(&(1, 1)));
        assert_eq!(app.saved, [36]);
        drop(connection);
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).unwrap();
    }

    #[test]
    fn idle_game_is_reaped_with_terminate_exit_and_save() {
        // After more than 0x708 idle seconds each client receives 0xB0 and 0x06 before cleanup
        // saves it. Only dispatched requests refresh the stamp. Ping does not.
        struct ReapProbe<'a> {
            loaded: &'a Cell<bool>,
            binds: Vec<u16>,
            saves: usize,
        }

        impl Application for ReapProbe<'_> {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                self.loaded.set(true);
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn advance(
                &mut self,
                _: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                for command in commands {
                    let ClientMessage::BindHotkey(bind) = command else {
                        panic!("expected an intrinsic hotkey bind");
                    };
                    self.binds.push(bind.skill);
                }
                Ok(Vec::new())
            }

            fn save(&mut self) -> io::Result<()> {
                self.saves += 1;
                Ok(())
            }
        }

        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 });
        let join = ClientMessage::JoinAct(c2s::JoinAct {});
        let leave = ClientMessage::EndGame(c2s::EndGame {});
        let cases = [
            (1_801_000, vec![join.clone(), ping.clone()], true),
            (1_800_999, vec![join.clone(), ping.clone(), leave.clone()], false),
            (
                1_801_000,
                vec![intrinsic_hotkey_bind(36), join, ping, leave],
                false,
            ),
        ];
        for (idle_wall, input, reaped) in cases {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let with_bind = input.len() == 4;
            let input = input.iter().flat_map(ClientMessage::encode).collect();
            let mut connection = greet_connection(socket, Compression::Raw, None)
                .unwrap()
                .with_buffered_input(input);
            let ticket = JoinTicket::new(0, 1, "ReapProbe").unwrap();
            let loaded = Cell::new(false);
            let frames = Cell::new(0usize);
            let mut app = ReapProbe {
                loaded: &loaded,
                binds: Vec::new(),
                saves: 0,
            };
            let simulation = || {
                if !loaded.get() {
                    return 0;
                }
                let sample = frames.get();
                frames.set(sample + 1);
                [0, 40, 40, 80][sample.min(3)]
            };
            let wall = || if loaded.get() { idle_wall } else { 0 };
            let end = run_admitted_with_clock(
                &mut connection,
                &ticket,
                &mut app,
                0,
                SessionClock {
                    simulation: &simulation,
                    wall: &wall,
                },
                &mut NormalDispatchGate::default(),
                None,
            )
            .unwrap();
            assert_eq!(matches!(end, SessionEnd::GameExpired), reaped, "{idle_wall}");
            assert_eq!(matches!(end, SessionEnd::Left), !reaped, "{idle_wall}");
            assert_eq!(app.saves, 1);
            assert_eq!(app.binds, if with_bind { vec![36] } else { vec![] });
            drop(connection);
            let mut wire = Vec::new();
            client.read_to_end(&mut wire).unwrap();
            if reaped {
                assert!(wire.ends_with(&[0xb0, 0x06]), "{wire:02x?}");
            }
        }
    }

    struct TimeoutApplication<'a> {
        clock_offset: &'a AtomicU64,
        terminal_clock_offset: Option<u64>,
        save_started: mpsc::Sender<()>,
        finish_save: mpsc::Receiver<()>,
        record: ApplicationRecord,
    }

    impl Application for TimeoutApplication<'_> {
        fn game_flags(&self) -> s2c::GameFlags {
            s2c::GameFlags::default()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            self.record.loads += 1;
            Ok(ApplicationLoad::Ready(vec![]))
        }

        fn advance(
            &mut self,
            frame: u32,
            commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            assert_eq!(frame, self.record.frame + 1);
            self.record.frame = frame;
            if self.terminal_clock_offset.is_some_and(|terminal_offset| {
                self.clock_offset.load(Ordering::Relaxed) >= terminal_offset
            }) {
                return Ok(vec![ServerMessage::GameLoading(s2c::GameLoading {})]);
            }
            if commands.is_empty() {
                return Ok(Vec::new());
            }
            self.record.applied += commands.len();
            self.record.last_command_frame = frame;
            self.record.last_command_opcode = commands.last().map(ClientMessage::opcode);
            Ok(vec![ServerMessage::LoadComplete(s2c::LoadComplete {})])
        }

        fn save(&mut self) -> io::Result<()> {
            self.save_started.send(()).map_err(io::Error::other)?;
            self.finish_save
                .recv_timeout(TEST_TIMEOUT)
                .map_err(io::Error::other)?;
            self.record.saved.push(self.record.applied);
            Ok(())
        }
    }

    #[test]
    fn active_idle_timeout_saves_once_before_termination_and_eof() {
        for compression in [Compression::Raw, Compression::Huffman] {
            assert_idle_timeout(
                compression,
                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                ServerMessage::Motion(ServerMotion::Pong { module: 0 }),
                0,
            );
            assert_idle_timeout(
                compression,
                ClientMessage::Chat(c2s::Chat {
                    message: b"persist".to_vec(),
                    ..Default::default()
                }),
                ServerMessage::LoadComplete(s2c::LoadComplete {}),
                1,
            );
        }
    }

    #[test]
    fn active_keepalive_refreshes_idle_and_unused_2e_is_silent() {
        #[derive(Default)]
        struct Probe {
            inputs: Vec<(u32, ClientMessage)>,
            state: usize,
            saved: Vec<usize>,
        }

        impl Application for Probe {
            fn game_flags(&self) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self) -> io::Result<ApplicationLoad> {
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn advance(
                &mut self,
                frame: u32,
                commands: &[ClientMessage],
            ) -> io::Result<Vec<ServerMessage>> {
                for command in commands {
                    self.inputs.push((frame, command.clone()));
                    if matches!(command, ClientMessage::Chat(_)) {
                        self.state += 1;
                    }
                }
                Ok(vec![checkpoint_frame_reply(frame)])
            }

            fn save(&mut self) -> io::Result<()> {
                self.saved.push(self.state);
                Ok(())
            }
        }

        for compression in [Compression::Raw, Compression::Huffman] {
            let simulation = AtomicU64::new(0);
            let wall = AtomicU64::new(1_000);
            thread::scope(|scope| {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let address = listener.local_addr().unwrap();
                let logon = fixture_logon();
                let ticket = fixture_save_ticket(&logon, true);
                let simulation_tick = || simulation.load(Ordering::Acquire);
                let wall_tick = || wall.load(Ordering::Acquire);
                let server = scope.spawn(move || {
                    let (socket, _) = listener.accept().unwrap();
                    let mut connection = greet_connection(socket, compression, None).unwrap();
                    let deadline = Instant::now() + ADMISSION_TIMEOUT;
                    await_logon(
                        &mut connection,
                        &ticket,
                        || 0,
                        || check_admission_time(deadline),
                        None,
                    )
                    .unwrap();
                    let mut app = Probe::default();
                    let end = run_admitted_with_clock(
                        &mut connection,
                        &ticket,
                        &mut app,
                        0,
                        SessionClock {
                            simulation: &simulation_tick,
                            wall: &wall_tick,
                        },
                        &mut NormalDispatchGate::default(),
                        None,
                    )
                    .unwrap();
                    (end, app)
                });
                let mut peer = enter_test_session(address, compression, &logon, true);
                for tick in 1..=10 {
                    peer.write_all(&MoveCommand::Ping { tick, delay: 0 }.encode())
                        .unwrap();
                    expect_packet(&mut peer, pong());
                }

                let send_then_list = |peer: &mut Inbound<TcpStream>, wire: &[u8]| {
                    peer.write_all(wire).unwrap();
                    peer.write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                        .unwrap();
                    // This direct reply follows parsing of the whole batch, without
                    // refreshing the idle stamp or opening the simulation gate.
                    expect_packet(
                        peer,
                        hosted_games(None, 0).into_iter().flatten().next().unwrap(),
                    );
                };
                let pulse = |peer: &mut Inbound<TcpStream>, frame: u32| {
                    simulation.store(
                        u64::from(frame) * u64::from(crate::tick::FRAME_MILLIS),
                        Ordering::Release,
                    );
                    expect_packet(peer, checkpoint_frame_reply(frame));
                };
                let chat = ClientMessage::Chat(c2s::Chat {
                    message: b"fixture state".to_vec(),
                    ..Default::default()
                });
                send_then_list(&mut peer, &chat.encode());
                pulse(&mut peer, 1);

                let unused = ClientMessage::Unused2e(c2s::Unused2e {
                    unused: vec![0x2e, 0x31],
                });
                let (commands, wire) = ignored_command_inputs::ignored_commands();
                let mut batch = unused.encode();
                batch.extend(wire);
                send_then_list(&mut peer, &batch);
                pulse(&mut peer, 2);

                wall.store(20_000, Ordering::Release);
                let keepalive = ClientMessage::SkillSignal0b(c2s::SkillSignal0b {});
                send_then_list(&mut peer, &keepalive.encode());
                pulse(&mut peer, 3);
                // Past the short cutoff from Keepalive, past the long cutoff from the prior
                // activity, and exactly at the long cutoff from Keepalive.
                for (frame, time) in [(4, 30_001), (5, 46_001), (6, 65_000)] {
                    wall.store(time, Ordering::Release);
                    pulse(&mut peer, frame);
                }
                wall.store(65_001, Ordering::Release);
                simulation.store(7 * u64::from(crate::tick::FRAME_MILLIS), Ordering::Release);
                expect_packet(&mut peer, ServerMessage::Motion(ServerMotion::Terminated));
                assert_eq!(peer.read(&mut [0]).unwrap(), 0);

                let (end, app) = server.join().unwrap();
                assert!(matches!(end, SessionEnd::TimedOut));
                let expected: Vec<_> = [(1, chat), (2, unused)]
                    .into_iter()
                    .chain(commands.map(|command| (2, command)))
                    .chain([(3, keepalive)])
                    .collect();
                assert_eq!(app.inputs, expected);
                assert_eq!(app.saved, [1]);
            });
        }
    }

    fn assert_idle_timeout(
        compression: Compression,
        input: ClientMessage,
        reply: ServerMessage,
        applied: usize,
    ) {
        let started = Instant::now();
        let (end, record) = exercise_termination(
            compression,
            Some(45_001),
            move || started.elapsed().as_millis() as u64,
            |peer, _| {
                peer.write_all(&input.encode()).unwrap();
                expect_packet(peer, reply);
            },
        );
        assert!(matches!(end, SessionEnd::TimedOut));
        assert!(record.frame > record.last_command_frame);
        assert_eq!(record.saved, [applied]);
    }

    #[test]
    fn active_disconnect_request_waits_for_a_frame_and_saves_before_termination() {
        for compression in [Compression::Raw, Compression::Huffman] {
            let (end, record) = exercise_termination(
                compression,
                Some(80),
                || 0,
                |peer, offset| {
                    peer.write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                        .unwrap();
                    expect_packet(
                        peer,
                        ServerMessage::Motion(ServerMotion::Pong { module: 0 }),
                    );

                    let command = ClientMessage::Chat(c2s::Chat {
                        message: b"persist".to_vec(),
                        ..Default::default()
                    });
                    let mut input = ClientMessage::Disconnect(c2s::Disconnect {}).encode();
                    input.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
                    input.extend(command.encode());
                    peer.write_all(&input).unwrap();
                    expect_catalogue_reply(peer);
                    offset.store(40, Ordering::Relaxed);
                    expect_packet(peer, ServerMessage::LoadComplete(s2c::LoadComplete {}));

                    peer.write_all(&[0x70]).unwrap();
                    // The ordered catalogue reply proves the request was received while the clock was frozen.
                    expect_catalogue_reply(peer);
                },
            );
            assert!(matches!(end, SessionEnd::DisconnectRequested));
            assert_eq!(record.loads, 1);
            assert_eq!(record.last_command_frame, 1);
            assert_eq!(record.last_command_opcode, Some(0x15));
            assert_eq!(record.frame, 2);
            assert_eq!(record.saved, [1]);
        }
    }

    #[test]
    fn active_graceful_leave_sends_the_reference_frames_and_saves_before_eof() {
        for compression in [Compression::Raw, Compression::Huffman] {
            let started = Instant::now();
            let (end, record) = exercise_termination(
                compression,
                None,
                move || started.elapsed().as_millis() as u64,
                |peer, _| {
                    peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                        .unwrap();
                },
            );
            assert!(matches!(end, SessionEnd::Left));
            assert_eq!(record.saved, [0]);
        }
    }

    fn expect_catalogue_reply(peer: &mut Inbound<TcpStream>) {
        peer.write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
            .unwrap();
        expect_packet(
            peer,
            ServerMessage::GameListEntry(s2c::GameListEntry {
                game_name: vec![0; GAME_LIST_NAME_BYTES],
                client_count: 0,
                game_id: GAME_LIST_END_ID,
            }),
        );
    }

    fn exercise_termination(
        compression: Compression,
        terminal_clock_offset: Option<u64>,
        elapsed_millis: impl Fn() -> u64 + Send,
        interact: impl FnOnce(&mut Inbound<TcpStream>, &AtomicU64),
    ) -> (SessionEnd, ApplicationRecord) {
        let offset = AtomicU64::new(0);
        thread::scope(|threads| {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let logon = fixture_logon();
            let ticket =
                JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name).unwrap();
            let (save_started, saving) = mpsc::channel();
            let (finish, finish_save) = mpsc::channel();
            let clock_offset = &offset;
            let server = threads.spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                let mut app = TimeoutApplication {
                    clock_offset,
                    terminal_clock_offset,
                    save_started,
                    finish_save,
                    record: ApplicationRecord::default(),
                };
                let end =
                    run_connection_with_clock(socket, compression, &ticket, &mut app, 0, || {
                        elapsed_millis() + clock_offset.load(Ordering::Relaxed)
                    });
                (end.unwrap(), app.record)
            });

            let mut peer = enter_test_session(address, compression, &logon, false);
            interact(&mut peer, &offset);

            if let Some(terminal_offset) = terminal_clock_offset {
                offset.store(terminal_offset, Ordering::Relaxed);
            }
            saving.recv_timeout(TEST_TIMEOUT).unwrap();
            let mut socket = peer.into_inner();
            let (before_save, after_save): (&[u8], &[u8]) =
                match (terminal_clock_offset, compression) {
                    (None, Compression::Raw) => (&[0xb0, 0x05, 0x06], &[]),
                    (None, Compression::Huffman) => (&[0x03, 0x20, 0x80, 0x03, 0x61, 0x08], &[]),
                    (Some(_), Compression::Raw) => (&[], &[0xb0]),
                    (Some(_), Compression::Huffman) => (&[], &[0x03, 0x20, 0x80]),
                };
            let mut terminal_wire = vec![0; before_save.len()];
            socket.read_exact(&mut terminal_wire).unwrap();
            assert_eq!(terminal_wire.as_slice(), before_save);
            assert_socket_quiet(&socket);
            finish.send(()).unwrap();

            terminal_wire.clear();
            socket.read_to_end(&mut terminal_wire).unwrap();
            assert_eq!(terminal_wire.as_slice(), after_save);
            server.join().unwrap()
        })
    }

    fn fixture_logon() -> GameLogon<'static> {
        GameLogon {
            game_hash: 52_523,
            game_token: 63,
            character_class: 0,
            locale: 0,
            character_name: "TestTimeout",
        }
    }

    fn enter_test_session(
        address: SocketAddr,
        compression: Compression,
        logon: &GameLogon<'_>,
        hardcore: bool,
    ) -> Inbound<TcpStream> {
        let mut peer = connect_test_peer(address, compression);
        peer.write_all(&logon.encode().unwrap()).unwrap();
        expect_packet(
            &mut peer,
            ServerMessage::GameFlags(s2c::GameFlags {
                arena_flags: if hardcore { HARDCORE_ARENA_FLAG } else { 0 },
                ..Default::default()
            }),
        );
        expect_packet(&mut peer, ServerMessage::GameLoading(s2c::GameLoading {}));
        expect_packet(
            &mut peer,
            ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}),
        );
        peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
            .unwrap();
        peer
    }

    fn connect_test_peer(address: SocketAddr, compression: Compression) -> Inbound<TcpStream> {
        let socket = TcpStream::connect_timeout(&address, TEST_TIMEOUT).unwrap();
        socket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(TEST_TIMEOUT)).unwrap();
        let mut peer = Inbound::new(socket);
        let mut greeting = [0; 2];
        peer.read_exact(&mut greeting).unwrap();
        assert_eq!(
            greeting,
            [0xaf, u8::from(compression == Compression::Huffman)]
        );
        peer.apply_compression_info(&greeting, &mut Vec::new());
        peer
    }

    #[track_caller]
    fn assert_socket_quiet(socket: &TcpStream) {
        socket.set_nonblocking(true).unwrap();
        let error = socket
            .peek(&mut [0])
            .expect_err("received data or EOF before persistence finished");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        socket.set_nonblocking(false).unwrap();
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum CheckpointScenario {
        Continue,
        CheckpointFailure,
        AdvanceFailure,
        Watchdog,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum FrameEvent {
        Advance(u32),
        Checkpoint(u32),
        FinalSave(u32),
    }

    struct CheckpointApplication {
        scenario: CheckpointScenario,
        flags: s2c::GameFlags,
        frame: u32,
        events: Vec<FrameEvent>,
        saving: mpsc::Sender<()>,
        finish_save: mpsc::Receiver<()>,
    }

    impl Application for CheckpointApplication {
        fn game_flags(&self) -> s2c::GameFlags {
            self.flags.clone()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            Ok(ApplicationLoad::Ready(Vec::new()))
        }

        fn advance(
            &mut self,
            frame: u32,
            commands: &[ClientMessage],
        ) -> io::Result<Vec<ServerMessage>> {
            assert!(commands.is_empty());
            self.frame = frame;
            self.events.push(FrameEvent::Advance(frame));
            if frame.is_multiple_of(PERIODIC_SAVE_FRAMES)
                && self.scenario == CheckpointScenario::AdvanceFailure
            {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "advance failed"));
            }
            Ok(vec![checkpoint_frame_reply(frame)])
        }

        fn save_periodic(&mut self) -> io::Result<()> {
            self.events.push(FrameEvent::Checkpoint(self.frame));
            if self.scenario == CheckpointScenario::CheckpointFailure {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "checkpoint failed",
                ));
            }
            self.saving.send(()).map_err(io::Error::other)?;
            self.finish_save
                .recv_timeout(TEST_TIMEOUT)
                .map_err(io::Error::other)
        }

        fn save(&mut self) -> io::Result<()> {
            self.events.push(FrameEvent::FinalSave(self.frame));
            Ok(())
        }
    }

    fn checkpoint_frame_reply(frame: u32) -> ServerMessage {
        ServerMessage::Chat(s2c::Chat {
            message: frame.to_string().into_bytes(),
            ..Default::default()
        })
    }

    #[test]
    fn authenticated_pings_count_across_join_act_and_only_hardcore_uses_short_idle() {
        for compression in [Compression::Raw, Compression::Huffman] {
            for hardcore in [false, true] {
                let clock = AtomicU64::new(0);
                thread::scope(|threads| {
                    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                    let address = listener.local_addr().unwrap();
                    let logon = fixture_logon();
                    let ticket = fixture_save_ticket(&logon, hardcore);
                    let (saving, _checkpoint_started) = mpsc::channel();
                    let (_finish, finish_save) = mpsc::channel();
                    let clock_ref = &clock;
                    let server = threads.spawn(move || {
                        let (socket, _) = listener.accept().unwrap();
                        let mut app = CheckpointApplication {
                            scenario: CheckpointScenario::Continue,
                            flags: s2c::GameFlags {
                                arena_flags: 0x0010_0004,
                                expansion: 1,
                                ..Default::default()
                            },
                            frame: 0,
                            events: Vec::new(),
                            saving,
                            finish_save,
                        };
                        let end = run_connection_with_clock(
                            socket,
                            compression,
                            &ticket,
                            &mut app,
                            0,
                            || clock_ref.load(Ordering::Relaxed),
                        );
                        (end.unwrap(), app.events)
                    });

                    let mut socket = connect_test_peer(address, compression).into_inner();
                    let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
                    // This pre-logon packet is received but never acknowledged or sampled.
                    socket
                        .write_all(&[ping.as_slice(), &logon.encode().unwrap()].concat())
                        .unwrap();
                    // Dedicated readiness sends 0x01, 0x00 and 0x02 in one group.
                    let expected: &[u8] = match (compression, hardcore) {
                        (Compression::Raw, false) => {
                            &[0x01, 0x00, 0x04, 0x00, 0x10, 0x00, 0x01, 0x00, 0x00, 0x02]
                        }
                        (Compression::Raw, true) => {
                            &[0x01, 0x00, 0x04, 0x08, 0x10, 0x00, 0x01, 0x00, 0x00, 0x02]
                        }
                        (Compression::Huffman, false) => &[0x06, 0x7a, 0x09, 0xa5, 0xf5, 0xc0],
                        (Compression::Huffman, true) => &[0x06, 0x7a, 0x04, 0x66, 0x97, 0xd7],
                    };
                    let mut ready = vec![0; expected.len()];
                    socket.read_exact(&mut ready).unwrap();
                    assert_eq!(ready, expected);

                    let mut peer = Inbound::new(socket);
                    let greeting = [0xaf, u8::from(compression == Compression::Huffman)];
                    peer.apply_compression_info(&greeting, &mut Vec::new());
                    let heartbeat = |peer: &mut Inbound<TcpStream>| {
                        peer.write_all(&ping).unwrap();
                        expect_packet(peer, pong());
                    };
                    heartbeat(&mut peer);
                    peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
                        .unwrap();
                    for _ in 0..9 {
                        heartbeat(&mut peer);
                    }

                    clock.store(10_001, Ordering::Relaxed);
                    expect_packet(&mut peer, checkpoint_frame_reply(1));
                    expect_packet(&mut peer, checkpoint_frame_reply(2));
                    heartbeat(&mut peer);

                    clock.store(20_001, Ordering::Relaxed);
                    expect_packet(&mut peer, checkpoint_frame_reply(3));
                    expect_packet(&mut peer, checkpoint_frame_reply(4));
                    clock.store(20_041, Ordering::Relaxed);
                    if hardcore {
                        let mut wire = Vec::new();
                        peer.into_inner().read_to_end(&mut wire).unwrap();
                        assert_eq!(
                            wire.as_slice(),
                            match compression {
                                Compression::Raw => &[0xb0][..],
                                Compression::Huffman => &[0x03, 0x20, 0x80][..],
                            }
                        );
                    } else {
                        expect_packet(&mut peer, checkpoint_frame_reply(5));
                        drop(peer);
                    }

                    let (end, events) = server.join().unwrap();
                    if hardcore {
                        assert!(matches!(end, SessionEnd::TimedOut));
                    } else {
                        assert!(matches!(end, SessionEnd::Disconnected));
                    }
                    assert_eq!(
                        events
                            .iter()
                            .filter(|event| matches!(event, FrameEvent::FinalSave(_)))
                            .count(),
                        1
                    );
                    assert!(matches!(events.last(), Some(FrameEvent::FinalSave(5))));
                });
            }
        }
    }

    fn fixture_save_ticket(logon: &GameLogon<'_>, hardcore: bool) -> JoinTicket {
        use d2_save::save_header::{HEADER_LEN, MAGIC, VERSION, checksum};

        let mut bytes = [0; HEADER_LEN];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..8].copy_from_slice(&VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        let name = logon.character_name.as_bytes();
        bytes[20..20 + name.len()].copy_from_slice(name);
        bytes[36] = 0x20 | if hardcore { 0x04 } else { 0 };
        bytes[40] = logon.character_class;
        let integrity = checksum(&bytes).to_le_bytes();
        bytes[12..16].copy_from_slice(&integrity);
        let header = SaveHeader::parse(&bytes).unwrap();
        JoinTicket::for_saved_character(logon.game_hash, logon.game_token, &header).unwrap()
    }

    #[test]
    fn periodic_checkpoint_runs_at_frame_boundary_before_replies() {
        use CheckpointScenario::{AdvanceFailure, CheckpointFailure, Continue, Watchdog};
        use FrameEvent::{Advance, Checkpoint, FinalSave};

        assert_checkpoint_recurs_from_aligned_frame();
        let scenarios = [Continue, CheckpointFailure, AdvanceFailure, Watchdog];
        for (checkpoint, scenario) in [PERIODIC_SAVE_FRAMES, 0]
            .into_iter()
            .flat_map(|checkpoint| scenarios.map(|scenario| (checkpoint, scenario)))
        {
            let before = checkpoint.wrapping_sub(1);
            let after = checkpoint.wrapping_add(1);
            let clock = AtomicU64::new(0);
            thread::scope(|threads| {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
                let address = listener.local_addr().unwrap();
                let logon = fixture_logon();
                let ticket =
                    JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name)
                        .unwrap();
                let (saving, checkpoint_started) = mpsc::channel();
                let (finish, finish_save) = mpsc::channel();
                let clock_ref = &clock;
                let server = threads.spawn(move || {
                    let (socket, _) = listener.accept().unwrap();
                    let mut app = CheckpointApplication {
                        scenario,
                        flags: s2c::GameFlags::default(),
                        frame: 0,
                        events: Vec::new(),
                        saving,
                        finish_save,
                    };
                    let end = run_connection_with_clock(
                        socket,
                        Compression::Raw,
                        &ticket,
                        &mut app,
                        before.wrapping_sub(1),
                        || clock_ref.load(Ordering::Relaxed),
                    );
                    (end, app.events)
                });

                let mut peer = enter_test_session(address, Compression::Raw, &logon, false);
                peer.write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                    .unwrap();
                expect_packet(
                    &mut peer,
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 }),
                );
                clock.store(40, Ordering::Relaxed);
                expect_packet(&mut peer, checkpoint_frame_reply(before));

                if scenario == Watchdog {
                    peer.write_all(&[0x70]).unwrap();
                    expect_catalogue_reply(&mut peer);
                }
                clock.store(80, Ordering::Relaxed);
                match scenario {
                    Continue => {
                        checkpoint_started.recv_timeout(TEST_TIMEOUT).unwrap();
                        assert_socket_quiet(peer.get_ref());
                        finish.send(()).unwrap();
                        expect_packet(&mut peer, checkpoint_frame_reply(checkpoint));
                        clock.store(120, Ordering::Relaxed);
                        expect_packet(&mut peer, checkpoint_frame_reply(after));
                    }
                    Watchdog => {
                        let mut terminal = Vec::new();
                        peer.read_to_end(&mut terminal).unwrap();
                        assert_eq!(terminal, [0xb0]);
                    }
                    CheckpointFailure | AdvanceFailure => {
                        assert_eq!(peer.read(&mut [0]).unwrap(), 0)
                    }
                }
                drop(peer);

                let (end, events) = server.join().unwrap();
                let expected = match scenario {
                    Continue => {
                        assert!(matches!(end.unwrap(), SessionEnd::Disconnected));
                        vec![
                            Advance(before),
                            Advance(checkpoint),
                            Checkpoint(checkpoint),
                            Advance(after),
                            FinalSave(after),
                        ]
                    }
                    CheckpointFailure => {
                        assert_eq!(end.unwrap_err().to_string(), "checkpoint failed");
                        vec![Advance(before), Advance(checkpoint), Checkpoint(checkpoint)]
                    }
                    AdvanceFailure => {
                        assert_eq!(end.unwrap_err().to_string(), "advance failed");
                        vec![Advance(before), Advance(checkpoint), FinalSave(checkpoint)]
                    }
                    Watchdog => {
                        assert!(matches!(end.unwrap(), SessionEnd::DisconnectRequested));
                        vec![Advance(before), Advance(checkpoint), FinalSave(checkpoint)]
                    }
                };
                assert_eq!(events, expected, "{scenario:?} at frame {checkpoint}");
            });
        }
    }

    /// An open host's game: the periodic checkpoint and the quest request save to the client.
    struct OpenHostApplication {
        save_len: usize,
        frame: u32,
        saves: u8,
        request_at: u32,
    }

    impl OpenHostApplication {
        fn save_bytes(&self, generation: u8) -> Vec<u8> {
            (0..self.save_len).map(|at| (at as u8).wrapping_add(generation)).collect()
        }
    }

    impl Application for OpenHostApplication {
        fn game_flags(&self) -> s2c::GameFlags {
            s2c::GameFlags::default()
        }

        fn load(&mut self) -> io::Result<ApplicationLoad> {
            Ok(ApplicationLoad::Ready(Vec::new()))
        }

        fn advance(&mut self, frame: u32, _commands: &[ClientMessage]) -> io::Result<Vec<ServerMessage>> {
            self.frame = frame;
            Ok(vec![checkpoint_frame_reply(frame)])
        }

        fn save(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn open_host(&self) -> bool {
            true
        }

        fn load_network_save(&mut self, _save: &[u8]) -> io::Result<Result<(), u32>> {
            Ok(Ok(()))
        }

        fn save_to_buffer(&mut self) -> io::Result<Option<Vec<u8>>> {
            self.saves += 1;
            Ok(Some(self.save_bytes(self.saves)))
        }

        fn take_save_file_request(&mut self) -> bool {
            self.frame == self.request_at
        }
    }

    /// Every 8192 frames an open host buffers a save and starts a five-call countdown. After
    /// five skipped flushes it sends one part of up to 0xFF bytes before queued packets. Each
    /// part carries the total and only the first sets the first-part flag. A quest request
    /// replaces the pending save and drains the new one immediately.
    #[test]
    fn open_host_trickles_the_periodic_save_and_a_quest_save_file_goes_at_once() {
        const SAVE_LEN: usize = 600;
        let initial = PERIODIC_SAVE_FRAMES - 2;
        let clock = AtomicU64::new(0);
        let part = |generation: u8, index: usize| {
            let data: Vec<u8> =
                (0..SAVE_LEN).map(|at| (at as u8).wrapping_add(generation)).collect();
            let start = index * 0xff;
            ServerMessage::SavePart(s2c::SavePart {
                first_part: u8::from(index == 0),
                save_size: SAVE_LEN as u32,
                data: data[start..(start + 0xff).min(SAVE_LEN)].to_vec(),
            })
        };
        thread::scope(|threads| {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let logon = fixture_logon();
            let ticket =
                JoinTicket::new(logon.game_hash, logon.game_token, logon.character_name).unwrap();
            let clock_ref = &clock;
            let server = threads.spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                let mut app = OpenHostApplication {
                    save_len: SAVE_LEN,
                    frame: 0,
                    saves: 0,
                    request_at: PERIODIC_SAVE_FRAMES + 8,
                };
                let end = run_connection_with_clock(
                    socket,
                    Compression::Raw,
                    &ticket,
                    &mut app,
                    initial,
                    || clock_ref.load(Ordering::Relaxed),
                );
                (end, app.saves)
            });

            let mut peer = connect_test_peer(address, Compression::Raw);
            peer.write_all(&logon.encode().unwrap()).unwrap();
            expect_packet(&mut peer, ServerMessage::GameFlags(s2c::GameFlags::default()));
            expect_packet(&mut peer, ServerMessage::GameLoading(s2c::GameLoading {}));
            expect_packet(&mut peer, ServerMessage::LoadSuccessful(s2c::LoadSuccessful {}));
            // Supply the required upload in one 0x6C part.
            let mut upload = vec![0x6c, 4];
            upload.extend_from_slice(&4_u32.to_le_bytes());
            upload.extend_from_slice(&[1, 2, 3, 4, 0]);
            peer.write_all(&upload).unwrap();
            peer.write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode()).unwrap();
            peer.write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode()).unwrap();
            expect_packet(&mut peer, ServerMessage::Motion(ServerMotion::Pong { module: 0 }));

            let frame_at = |frame: u32| u64::from(frame - initial) * u64::from(crate::tick::FRAME_MILLIS);
            let checkpoint = PERIODIC_SAVE_FRAMES;
            for frame in initial + 1..checkpoint + 8 {
                clock.store(frame_at(frame), Ordering::Relaxed);
                // Paced calls on frames 8192..8196, part 0 on 8197 and part 1 on 8203.
                match frame - checkpoint {
                    5 => expect_packet(&mut peer, part(1, 0)),
                    _ => {}
                }
                expect_packet(&mut peer, checkpoint_frame_reply(frame));
            }
            // The quest frame: a new save replaces the trickled one and leaves at once, ahead
            // of the frame's queued output.
            let request = checkpoint + 8;
            clock.store(frame_at(request), Ordering::Relaxed);
            for index in 0..3 {
                expect_packet(&mut peer, part(2, index));
            }
            expect_packet(&mut peer, checkpoint_frame_reply(request));
            // Nothing is left to trickle.
            for frame in request + 1..request + 8 {
                clock.store(frame_at(frame), Ordering::Relaxed);
                expect_packet(&mut peer, checkpoint_frame_reply(frame));
            }
            drop(peer);
            let (end, saves) = server.join().unwrap();
            assert!(matches!(end.unwrap(), SessionEnd::Disconnected));
            assert_eq!(saves, 2);
        });
    }

    fn assert_checkpoint_recurs_from_aligned_frame() {
        let (saving, checkpoint_started) = mpsc::channel();
        let (finish, finish_save) = mpsc::channel();
        for _ in 0..2 {
            finish.send(()).unwrap();
        }
        drop(finish);
        let mut application = CheckpointApplication {
            scenario: CheckpointScenario::Continue,
            flags: s2c::GameFlags::default(),
            frame: 8_192,
            events: Vec::new(),
            saving,
            finish_save,
        };
        let mut events = active_frame_events(application.frame).unwrap();
        let mut gate = TickGate::default();
        let mut now = 1;
        assert!(!gate.poll(now));
        // Advance both checkpoint intervals with injected tick samples.
        for expected_frame in 8_193_u64..=24_577 {
            now += crate::tick::FRAME_MILLIS;
            assert!(gate.poll(now));
            let (frame, due_events) = events.advance().unwrap();
            assert_eq!(frame, expected_frame);
            application.frame = frame as u32;
            dispatch_active_events(&mut application, &mut events, due_events).unwrap();
            assert!(!gate.poll(now));
        }
        assert_eq!(
            application.events,
            [
                FrameEvent::Checkpoint(16_384),
                FrameEvent::Checkpoint(24_576)
            ]
        );
        assert_eq!(checkpoint_started.try_iter().count(), 2);
    }

    #[track_caller]
    fn expect_packet(peer: &mut Inbound<TcpStream>, expected: ServerMessage) {
        let mut bytes = vec![0; expected.encode().len()];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(ServerMessage::decode(&bytes).unwrap(), expected);
    }
}
