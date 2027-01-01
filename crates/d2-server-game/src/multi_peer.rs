//! Library runner for authorized transport peers sharing one application and frame clock.
//!
//! The caller owns persistence. This runner loads each admitted peer once and finalizes each
//! successful load once. A failed application callback stops the host and drains remaining
//! eligible peers before returning the error. A failed or saturated transport ends its session.
//! Two configured tickets can be used directly, with optional hosted-game catalogue metadata.
//! A trusted realm application can supply tickets after the transport decodes a logon.

mod egress_game;
mod negotiation;
mod peer;

#[cfg(feature = "test-support")]
pub mod queued_leave;

use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::{TcpListener, TcpStream},
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicU16, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, Scope, ScopedJoinHandle},
    time::{Duration, Instant},
};

use d2_gs::{d2gs::Position, d2gs_messages::{ClientMessage, ServerMessage, c2s::{self, JoinGame}, s2c}, movement::{MoveCommand, ServerMotion, UnitUpdate}};

use crate::{
    host::StopHandle,
    in_game_dispatch::{FIRST_SETUP_ID, GameActivity},
    session::{
        ADMISSION_TIMEOUT, ApplicationLoad, IdleWatchdog, JoinTicket, MAX_REPLIES_PER_PEER,
        RealmCatalogue, SOCKET_POLL, SessionEnd, graceful_leave_tail, greet_connection,
        hosted_games, is_intrinsic_hotkey_bind, pack_graceful_leave_queue, pong,
        realm_catalogue_messages,
    },
    tick::{NormalDispatchGate, TickGate},
    transport::{Compression, Connection, Receive, SOCKET_WRITE_TIMEOUT, TimedWrite},
};
use peer::{FRAME_INPUTS, Frame, Input, PeerIo, WriterQueueError};

const BASE_PENDING_LIMIT: usize = 4;

/// Maximum seats in one dedicated realm game.
pub const MAX_REALM_SEATS: usize = 8;

/// Game frames between periodic checkpoints.
pub const PERIODIC_SAVE_FRAMES: u32 = crate::session::PERIODIC_SAVE_FRAMES;

/// Stable identity supplied with the authorized ticket.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PeerIdentity(pub u16);

/// An address for the lifetime of one accepted connection.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ConnectionId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Peer {
    pub identity: PeerIdentity,
    pub connection: ConnectionId,
}

pub struct AuthorizedPeer {
    pub identity: PeerIdentity,
    pub ticket: JoinTicket,
}

pub enum RealmClaim {
    Rejected,
    /// Revisit the same decoded logon within its original admission deadline.
    Deferred,
    Accepted(AuthorizedPeer),
}

/// The logon of an open (TCP/IP) game host: the first client creates the game, the others
/// join it.
pub enum OpenLogon {
    /// 0x67: create the game and join it.
    Create(c2s::NewGame),
    /// 0x68: join the existing game.
    Join(JoinGame),
}

/// The application's answer to an [`OpenLogon`].
pub enum OpenClaim {
    Accepted(AuthorizedPeer),
    /// Send this 0xB4 refusal code, then close the connection.
    Refused(u32),
    /// Close the connection without a reply.
    Closed,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HostOptions {
    /// Counts accepted sockets, including rejected logons and catalogue visitors.
    /// Reaching the limit allows existing sockets to finish normally.
    pub session_limit: Option<NonZeroUsize>,
    /// Use this authorized peer's ticket to advertise one game. If configured tickets have
    /// different game names or tokens, only this ticket's metadata is advertised.
    /// Admission still checks both tickets. Without a selection or name, send only the terminator.
    pub advertise: Option<PeerIdentity>,
}

/// Scripted clients step the game with 0x6D. A client with a deferred Pong stays ready
/// until dispatch (see [`Lockstep`]). The normal host leaves this unset.
pub const LOCKSTEP_ENV: &str = "D2_SERVER_LOCKSTEP_FRAMES";

pub struct PeerInput {
    pub peer: Peer,
    pub message: ClientMessage,
    /// The received bytes of `message`, as the game's command handlers read them.
    pub frame: Vec<u8>,
    /// Whether the writer had sent 04 when it read this packet.
    pub load_complete_written: bool,
}

#[cfg(test)]
impl PeerInput {
    /// A command with the bytes the client sends for it.
    pub(crate) fn sent(peer: Peer, message: ClientMessage, load_complete_written: bool) -> Self {
        let frame = message.encode();
        Self { peer, message, frame, load_complete_written }
    }
}

pub struct PeerReply {
    pub to: ConnectionId,
    pub message: ServerMessage,
}

/// One optional position record for the primary's existing resident-clear group.
pub struct ResidentClearPosition {
    pub recipient: Peer,
    pub sibling: Peer,
    pub clear: s2c::EndState,
    pub position: UnitUpdate,
}

struct ReadyOutput {
    messages: Vec<ServerMessage>,
    position: Option<ResidentClearPosition>,
}

impl From<Vec<ServerMessage>> for ReadyOutput {
    fn from(messages: Vec<ServerMessage>) -> Self {
        Self {
            messages,
            position: None,
        }
    }
}

/// A ready owner's walk accepted on the frame that collected its input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReadyOwnerWalk {
    Point(Position),
    /// A target identified by an application-supplied publication token.
    Target {
        unit_type: u32,
        unit_id: u32,
        publication: u64,
    },
}

/// How an admitted connection left the fixed host.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum DepartureCause {
    /// The EndGame terminal write and final save attempt completed successfully.
    Graceful,
    /// Maintenance selected an idle expiry while the loaded peer was ready and connected.
    Watchdog,
    /// The client sent EndGame, but the terminal write or the final save did not complete.
    LeaveIncomplete,
    /// A command or client request disconnected a loaded player. The value identifies the event
    /// sent to other players with the account name before cleanup.
    Disconnected(u8),
    /// The connection ended without a leave request (or the host closed it).
    #[default]
    Other,
}

/// How a client left a live world, which selects the leave event the remaining players get.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LiveDeparture {
    /// The connection ended without a leave request: the type 0 event without an account
    /// before the cleanup.
    #[default]
    Dropped,
    /// The client sent EndGame: the "left our world" event after the cleanup.
    Left,
    /// A quest requested graceful removal without a leave event.
    Quest,
    /// The server disconnected the client: the event of this message type before the cleanup.
    /// The idle watchdog and failed sends use [`DISCONNECT_TIMED_OUT`].
    Disconnected(u8),
}

/// The disconnect reason of a timed-out client and of one whose sends keep failing: the
/// "timed out" event.
pub const DISCONNECT_TIMED_OUT: u8 = 0;

/// Quest requests can supply several complete snapshots of one peer in the same frame.
pub enum NativeSaveDelivery {
    Buffered,
    Quest(usize),
}

/// A realm can separate a possible sale from commands that would spend its proceeds.
/// Deferred sessions still service heartbeats while holding up to one batch of commands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputBatch {
    Normal,
    ThroughSale,
    Deferred,
}

impl InputBatch {
    fn ends_batch(self, message: &ClientMessage) -> bool {
        self == Self::ThroughSale && matches!(message, ClientMessage::NpcSell(_))
    }
}

/// Queues a load bootstrap on a client, with its initial vitals at the given position.
pub type QueueLoad<'a> =
    &'a dyn Fn(&mut crate::egress::frame::Client, &[ServerMessage], Option<usize>) -> io::Result<()>;

/// Why a loaded player could not enter the world.
#[derive(Debug)]
pub enum AdmitError {
    /// The player's own save cannot be placed. The application has undone the entry; only this session ends.
    Rejected(io::Error),
    /// The host itself failed.
    Host(io::Error),
}

impl From<io::Error> for AdmitError {
    fn from(error: io::Error) -> Self {
        Self::Host(error)
    }
}

pub trait MultiPeerApplication {
    fn input_batch(&self, _peer: Peer) -> InputBatch {
        InputBatch::Normal
    }

    /// Only open listeners consult this once, before accepting sockets. A profile requires
    /// negotiation before the greeting, including for game-list visitors.
    fn open_d2r_profile(&self) -> Option<d2_gs::d2r::Profile> {
        None
    }

    /// Optional TLS 1.3 + `bnet-crypt-vm` realm proof gate for open (TCP/IP) listeners.
    /// When `Some`, every accepted connection must authenticate with `CAP_REALM_PROOF`.
    fn open_realm_proof(&self) -> Option<Arc<crate::realm_proof::RealmProofGate>> {
        None
    }

    /// An invalid native checkpoint permanently disqualifies this connection's old buffer.
    fn native_save_failed(&self, _peer: Peer) -> bool {
        false
    }

    /// The connection accepted a native save job or a part of a paced return.
    fn native_save_queued(&mut self, _peer: Peer, _delivery: NativeSaveDelivery) {}

    /// Supply an owned catalogue snapshot for direct game-list queries on a realm listener.
    /// Socket workers may request it concurrently, including before logon.
    fn realm_catalogue(&self) -> Option<Arc<RealmCatalogue>> {
        None
    }

    /// A realm claim runs on the frame owner. Check freshness and transfer a matching
    /// prepared grant into the selected free identity, keyed by this connection.
    /// Defer while a control reply is in progress. Only an acceptance may consume a grant.
    fn claim_realm(
        &mut self,
        _connection: ConnectionId,
        _request: &JoinGame,
        _available: &[PeerIdentity],
    ) -> io::Result<RealmClaim> {
        Ok(RealmClaim::Rejected)
    }

    /// Like [`Self::claim_realm`], additionally supplying the verified `bnet-crypt-vm` login when
    /// `CAP_REALM_PROOF` authenticated the connection.
    fn claim_realm_verified(
        &mut self,
        connection: ConnectionId,
        request: &JoinGame,
        available: &[PeerIdentity],
        _login: Option<&crate::realm_proof::VerifiedLogin>,
    ) -> io::Result<RealmClaim> {
        self.claim_realm(connection, request, available)
    }

    /// An open host's logon runs on the frame owner. `available` holds the free identities
    /// (possibly none: the application then refuses a join as the game is full).
    fn claim_open(
        &mut self,
        _connection: ConnectionId,
        _logon: &OpenLogon,
        _available: &[PeerIdentity],
    ) -> io::Result<OpenClaim> {
        Ok(OpenClaim::Closed)
    }

    /// Like [`Self::claim_open`], additionally supplying the verified `bnet-crypt-vm` login when
    /// `CAP_REALM_PROOF` authenticated the connection.
    fn claim_open_verified(
        &mut self,
        connection: ConnectionId,
        logon: &OpenLogon,
        available: &[PeerIdentity],
        _login: Option<&crate::realm_proof::VerifiedLogin>,
    ) -> io::Result<OpenClaim> {
        self.claim_open(connection, logon, available)
    }

    /// A complete negotiated native save, delivered once before JoinAct. A refusal closes
    /// just this connection.
    fn receive_d2r_upload(&mut self, _peer: Peer, _save: &[u8]) -> io::Result<bool> {
        Ok(false)
    }

    /// One complete negotiated character and stash pair before an open JoinAct.
    fn receive_stash_upload(
        &mut self, peer: Peer, snapshot: d2_gs::stash::Snapshot,
    ) -> io::Result<()> {
        let _ = (peer, snapshot);
        Err(io::Error::other("shared upload unsupported"))
    }

    /// The next owner request, after all preceding gameplay commands have run.
    fn stash_request(&mut self, peer: Peer, request: d2_gs::stash::Request) -> io::Result<()> {
        let _ = (peer, request);
        Err(io::Error::other("shared request unsupported"))
    }

    /// Apply a native D2R difficulty scaling request (`None` = Auto, `Some(1..=8)` = Custom).
    fn difficulty_scaling_request(&mut self, _peer: Peer, _custom: Option<u8>) -> io::Result<()> {
        Ok(())
    }

    /// Route an inbound `0xEC` mod-channel message from `peer`.
    fn mod_message_request(
        &mut self,
        _peer: Peer,
        _channel_id: u16,
        _payload: Vec<u8>,
    ) -> io::Result<()> {
        Ok(())
    }

    /// Drain outbound `0xEC` mod-channel frames queued for `peer` during this frame.
    fn take_mod_messages(&mut self, _peer: Peer) -> Vec<Vec<u8>> {
        Vec::new()
    }

    /// Drain outbound D2GS packets injected for `peer` via `send_packet` during this frame.
    fn take_injected_packets(&mut self, _peer: Peer) -> Vec<Vec<u8>> {
        Vec::new()
    }

    /// Optional live player unit GUID for `peer` (passed as `peer_id` to on-demand C2S packet hooks).
    fn peer_unit_id(&self, peer: Peer) -> u32 {
        u32::from(peer.identity.0)
    }

    /// Only this connection receives the batch. A final checkpoint is mandatory.
    fn stash_output(&mut self, peer: Peer, final_save: bool) -> io::Result<Vec<Vec<u8>>> {
        let _ = (peer, final_save);
        Ok(Vec::new())
    }

    /// A classic 0x6C part of the save an admitted client uploads before its JoinAct. `false` ends
    /// the session.
    fn receive_save_upload(
        &mut self,
        _peer: Peer,
        _upload: &c2s::SaveUpload,
    ) -> io::Result<bool> {
        Ok(false)
    }

    /// The 0xB3 step of this peer's flush: at most one paced save part goes to `send`, which
    /// reports whether the socket took it. `true` is the third consecutive failed send, which
    /// disconnects the client.
    fn flush_save_part(
        &mut self,
        _peer: Peer,
        _send: &mut dyn FnMut(&s2c::SavePart) -> bool,
    ) -> bool {
        false
    }

    /// A graceful leave of an open host's client: save every player, and return all of the
    /// leaver's save parts, sent direct before its 0xB0.
    fn leave_save_parts(&mut self, _peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        Ok(Vec::new())
    }

    /// The last frame requested every player's save file at once: each peer's save parts,
    /// sent direct before the frame's flush.
    fn take_save_file_drains(&mut self) -> io::Result<Vec<(Peer, Vec<s2c::SavePart>)>> {
        Ok(Vec::new())
    }

    /// The client selected for a graceful exit by this frame's quest timers.
    fn take_quest_leave(&mut self) -> Option<Peer> {
        None
    }

    /// The clients the last frame's commands disconnect, each with the message type of the
    /// event the other players get. The host broadcasts the event, removes the client with its
    /// save, sends it 0xB0 and closes the connection; its later commands are not run.
    fn take_disconnect_requests(&mut self) -> Vec<(Peer, u8)> {
        Vec::new()
    }

    /// The departure of this peer ends the open game for every other client.
    fn departure_ends_game(&self, _peer: Peer) -> bool {
        false
    }

    /// An ending open game saves this remaining peer: its save parts, sent direct after 0xB0.
    fn shutdown_save_parts(&mut self, _peer: Peer) -> io::Result<Vec<s2c::SavePart>> {
        Ok(Vec::new())
    }

    /// A host stop ends the open game as its creator's departure does: every client gets
    /// 0xB0, its save in 0xB3 parts ([`Self::shutdown_save_parts`]) and 0x06.
    fn stop_ends_open_game(&self) -> bool {
        false
    }

    /// Releases an accepted realm claim after its writer and any final save have finished.
    /// This also runs when a claim never reached JoinAct or a writer could not be started.
    fn retire(&mut self, _peer: Peer) -> io::Result<()> {
        Ok(())
    }

    /// The fixed host removed this admitted connection, attempted its final save,
    /// and joined its writer. Its seat can be admitted again after this callback.
    fn fixed_peer_unlinked(&mut self, _peer: Peer) {}

    /// Reports the fixed-host unlink after the save attempt and writer have finished.
    fn fixed_peer_departed(&mut self, peer: Peer, _cause: DepartureCause) {
        self.fixed_peer_unlinked(peer);
    }

    /// A fixed connection's input ended without a leave request, reported before the
    /// observation that first leaves it out. It is reported again on later frames until
    /// its departure.
    fn fixed_peer_lost(&mut self, _peer: Peer) {}

    fn game_flags(&self, peer: Peer) -> s2c::GameFlags;
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad>;
    /// Keep sampling one frame gate across intervals without peers.
    fn clock_announced_games(&self) -> bool {
        false
    }
    /// Report frame 0 at game creation, before the first JoinAct. Count each 40 ms tick from
    /// creation, including ticks without clients.
    fn game_frame(&mut self, _game_frame: u32) {}
    /// Release game-owned state when the empty game expires. The listener and its
    /// authorized characters can continue serving a new game.
    fn dispose_empty_game(&mut self) {}
    /// Step the announced game generations after admission and before the peer frame.
    fn begin_announced_frame(&mut self) -> io::Result<()> {
        Ok(())
    }
    /// Finish an announced frame after the peer frame and its ordinary dispatch.
    fn finish_announced_frame(&mut self, _now: u32) {}
    /// Advance an existing world on a tick with no active sessions, including while
    /// a returning player waits for JoinAct.
    fn advance_vacant_world(&mut self, _frame: u32) -> io::Result<()> {
        Ok(())
    }
    /// Peers active at the start of this simulation frame, in connection ID order.
    /// A host with multiple games can advance each represented game's frame once.
    fn frame_started(&mut self, _frame: u32, _peers: &mut dyn Iterator<Item = Peer>) {}
    /// The host calls this once per due frame while at least one peer is active.
    /// Inputs are ordered by connection ID and then by wire order within each connection.
    /// Replies to a connection outside the active set are discarded.
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>>;
    /// An application with millisecond-gated operations can sample the injected
    /// host clock at the operation itself, independently of the 25 Hz frame.
    fn advance_with_clock(
        &mut self,
        frame: u32,
        inputs: &[PeerInput],
        _elapsed_millis: &dyn Fn() -> u64,
    ) -> io::Result<Vec<PeerReply>> {
        self.advance(frame, inputs)
    }
    /// Route this connection's in-game output through `multi_peer::egress_game`. Supply the
    /// egress client and the bootstrap index for the initial vitals update.
    fn egress_client(
        &mut self,
        _peer: Peer,
    ) -> Option<(crate::egress::frame::Client, Option<usize>)> {
        None
    }
    /// Queue per-recipient join, party and 0x5A event packets immediately after the entrant's
    /// 0x04 on the transition from state 3 to 4. Clients later in the list receive them before
    /// their own room output. By default the application publishes membership from its roster
    /// afterward.
    fn egress_entered_membership(
        &mut self,
        _entrant: ConnectionId,
    ) -> Vec<(ConnectionId, ServerMessage)> {
        Vec::new()
    }
    /// The application owns the hosted game's egress `Game` (a live world): the host hands
    /// each egress step to the `live_*` hooks below instead of running its own `EgressGame`.
    /// Read when the hosted game's egress game is created.
    fn owns_egress_game(&self) -> bool {
        false
    }
    /// Defer JoinAct while the live world or the act selected by the save is being created
    /// outside the frame loop. Retry the parked request on each pass while serving other
    /// clients. The parked client receives nothing before loading. An error fails the host as a
    /// failed JoinAct would.
    fn join_act_pending(&mut self, _peer: Peer) -> io::Result<bool> {
        Ok(false)
    }
    /// Queue the live world's load and place the unit. `queue_load` accepts a rewritten
    /// bootstrap and inserts initial vitals at `priming_at`.
    fn live_admit(
        &mut self,
        _peer: Peer,
        _client: crate::egress::frame::Client,
        _bootstrap: &[ServerMessage],
        _priming_at: Option<usize>,
        _queue_load: &dyn Fn(&mut crate::egress::frame::Client, &[ServerMessage], Option<usize>) -> io::Result<()>,
    ) -> Result<(), AdmitError> {
        Err(io::Error::other("the application owns no egress game").into())
    }
    /// A service may force a disconnect on read EOF for an admitted live client.
    fn live_eof_reason(&self, _peer: Peer) -> Option<u8> {
        None
    }
    /// Remove the live client and publish the leave event selected by `departure`.
    fn live_remove(&mut self, _peer: Peer, _departure: LiveDeparture) {}
    /// Queue live output generated by incoming requests.
    fn live_queue(&mut self, _peer: Peer, _messages: &[ServerMessage]) {}
    /// The scripted clock keeps stepping while a live queue still owes the peer a Pong.
    fn live_pong_pending(&self, _peer: Peer) -> bool {
        false
    }
    /// Run the live world's `game_frame` with per-recipient observations from `room_output`.
    /// Return peers that entered state 4 and queued 0x04.
    fn live_frame(
        &mut self,
        _game_frame: u32,
        _room_output: BTreeMap<Peer, Vec<ServerMessage>>,
    ) -> io::Result<Vec<Peer>> {
        Ok(Vec::new())
    }
    /// Flush the live client's nodes in order through `send`. Zero indicates a failed send. The
    /// third consecutive failure sets `disconnect`.
    fn live_flush(
        &mut self,
        _peer: Peer,
        _send_status_updates: bool,
        _send: &mut dyn FnMut(&[u8]) -> usize,
    ) -> crate::egress::flush::FlushOutcome {
        crate::egress::flush::FlushOutcome::default()
    }
    /// Path position and walk target after movement, reported with vitals at flush time.
    fn egress_position(&self, _peer: Peer) -> Option<((u32, u32), (u32, u32))> {
        None
    }
    /// Updated gold to report with vitals when the application changes it after loading.
    fn egress_gold(&self, _peer: Peer) -> Option<u32> {
        None
    }
    /// Whether this connection's controlled owner and nearby rooms are ready for LoadComplete.
    fn owner_ready_for_load_complete(&self, _peer: Peer) -> bool {
        false
    }
    /// Inspect this ready owner's commands in wire order, on the frame that collected
    /// them and before any route wait. Err excludes a command from the ready-owner
    /// route and may queue a correction to this exact connection.
    fn admit_ready_owner_command(
        &mut self,
        _peer: Peer,
        _frame: u32,
        _command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        Ok(())
    }
    /// A realized ordinary owner consumes coordinate Walk in the validated ingress callback.
    fn uses_ordinary_walk_timer(&self, _peer: Peer) -> bool {
        false
    }

    /// The accepted game frame drives player timers independently of writer receipts.
    fn tick_ready_owner(&mut self, _peer: Peer, _frame: u32) {}

    /// Advance a ready owner once on a live frame after its ordinary output has completed.
    /// Walks are one accepted batch in wire order. An empty slice advances an existing route.
    fn advance_ready_owner(&mut self, _peer: Peer, _frame: u32, _walks: &[ClientMessage]) {}
    /// Bind a ready owner's target after staging this frame and before any writer wait.
    /// Return the current publication token if this peer may target the unit.
    fn bind_ready_walk_target(
        &self,
        _peer: Peer,
        _frame: u32,
        _unit_type: u32,
        _unit_id: u32,
    ) -> Option<u64> {
        None
    }
    /// Advance a ready owner by one live frame with at most one accepted batch.
    /// The application validates that a bound target's publication is still current.
    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        let points: Vec<_> = walks
            .iter()
            .filter_map(|walk| match *walk {
                ReadyOwnerWalk::Point(point) => Some(ClientMessage::Move(MoveCommand::Walk(point))),
                ReadyOwnerWalk::Target { .. } => None,
            })
            .collect();
        self.advance_ready_owner(peer, frame, &points);
    }
    /// Observe the surviving ready connections after their movement on this frame.
    /// Replies go to the recipient's ordinary FIFO in the returned order.
    fn observe_ready_peers(
        &mut self,
        _frame: u32,
        _peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        Vec::new()
    }
    /// Observe with the actual reply capacity after ordinary output and corrections.
    /// The budget is per exact ready connection and includes the deferred queue limit
    /// when this frame's observations must wait behind a Pong.
    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        _remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        self.observe_ready_peers(frame, peers)
    }
    /// Consume this frame's optional record separately from the ordinary replies.
    fn take_resident_clear_position(&mut self, _frame: u32) -> Option<ResidentClearPosition> {
        None
    }
    /// False for an expiring observation. A deferred one is discarded, and a
    /// batch made entirely of them may also be dropped if the writer queue is
    /// full. Such a batch does not use an application write receipt.
    fn can_defer_ready_observation(&self, _message: &ServerMessage) -> bool {
        true
    }
    /// Attach an application receipt to this connection's batch. In host-managed egress
    /// the receipt follows the batch's final node until a writer accepts the flush.
    /// Skipped and deferred observations do not reach this hook until they are queued.
    fn ready_output_receipt(
        &mut self,
        _peer: Peer,
        _messages: &[ServerMessage],
    ) -> Option<mpsc::Sender<()>> {
        None
    }
    /// Give voluntary leave priority over that peer's pending intrinsic hotkey binds.
    fn leave_precedes_pending_hotkeys(&self) -> bool {
        false
    }
    /// Require the writer's load-complete marker before accepting overhead text.
    fn overhead_requires_load_complete(&self) -> bool {
        false
    }
    /// Queue this peer's active Pong responses for normal transport dispatch.
    /// Read closure and shutdown can end the session before a pending Pong flush.
    fn queue_active_pongs(&self, _peer: Peer) -> bool {
        false
    }
    /// Use the bounded queue for this peer's final-frame replies and two leave commands.
    /// Only an ordinary graceful leave uses this option.
    fn queue_graceful_leave_replies(&self, _peer: Peer) -> bool {
        false
    }
    /// A single game uses the host frame. A pool can select its own games' checkpoint frames.
    fn checkpoint_due(&self, frame: u32) -> bool {
        frame.is_multiple_of(PERIODIC_SAVE_FRAMES)
    }
    /// Called when a checkpoint is due with the peers still active after maintenance.
    fn save_periodic(&mut self, _frame: u32, _peers: &[Peer]) -> io::Result<()> {
        Ok(())
    }
    /// Checkpoint surviving peers after a timeout disconnect. This replaces any 8192-frame save
    /// due in the same frame. Realm hosts may select games whose watchdog expired for a ready
    /// or loaded peer.
    fn save_frame_checkpoints(
        &mut self,
        frame: u32,
        survivors: &mut dyn Iterator<Item = Peer>,
        watchdog_expiries: &[Peer],
    ) -> io::Result<()> {
        if !watchdog_expiries.is_empty() || self.checkpoint_due(frame) {
            let peers: Vec<_> = survivors.collect();
            if !peers.is_empty() {
                self.save_periodic(frame, &peers)?;
            }
        }
        Ok(())
    }
    fn save(&mut self, peer: Peer) -> io::Result<()>;

    /// An individual disconnect can also save the other players. Timeouts and
    /// shutdown already have their own game-wide save passes.
    fn save_on_cleanup(&mut self, peer: Peer) -> io::Result<()> {
        self.save(peer)
    }
}

/// Run until the host is stopped or an application callback fails.
pub fn run(
    listener: TcpListener,
    compression: Compression,
    authorized: &[AuthorizedPeer; 2],
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    run_with_options(
        listener,
        compression,
        authorized,
        application,
        stop,
        HostOptions::default(),
    )
}

/// Run the shared-frame host with an optional accept limit and catalogue advertisement.
pub fn run_with_options(
    listener: TcpListener,
    compression: Compression,
    authorized: &[AuthorizedPeer; 2],
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
    options: HostOptions,
) -> io::Result<()> {
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    run_configured(
        Intake::Listener(listener),
        compression,
        AdmissionPolicy::Fixed(authorized),
        application,
        stop,
        options,
        move || crate::tick::scaled_elapsed_millis(started, scale),
    )
}

/// The clock supplies monotonic elapsed milliseconds and may be sampled by socket workers.
/// Application callbacks run on the caller. Each active interval starts a fresh 40 ms
/// cadence, and the frame counter continues across empty intervals.
pub fn run_with_clock(
    listener: TcpListener,
    compression: Compression,
    authorized: &[AuthorizedPeer; 2],
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
    elapsed_millis: impl Fn() -> u64 + Sync,
) -> io::Result<()> {
    run_configured(
        Intake::Listener(listener),
        compression,
        AdmissionPolicy::Fixed(authorized),
        application,
        stop,
        HostOptions::default(),
        elapsed_millis,
    )
}

/// Run a Raw realm data listener with two to eight reusable identities and one application clock.
/// The caller configures the listener and owns trusted realm control and game lifetime.
pub fn run_realm(
    listener: TcpListener,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    run_realm_with_compression(listener, Compression::Raw, identities, application, stop)
}

/// Run one shared realm game with the configured server-to-client framing.
pub fn run_realm_with_compression(
    listener: TcpListener,
    compression: Compression,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    run_realm_with_limit(
        listener,
        compression,
        identities.as_ref(),
        application,
        stop,
        MAX_REALM_SEATS,
    )
}

/// Run two realm game slots on one Raw listener and one simulation and dispatch clock.
/// The application assigns each game a distinct set of at most eight seat identities.
pub fn run_realm_pool(
    listener: TcpListener,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    run_realm_pool_with_compression(listener, Compression::Raw, identities, application, stop)
}

/// Run two realm game slots with the configured server-to-client framing.
pub fn run_realm_pool_with_compression(
    listener: TcpListener,
    compression: Compression,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    run_realm_with_limit(
        listener,
        compression,
        identities.as_ref(),
        application,
        stop,
        2 * MAX_REALM_SEATS,
    )
}

/// The connections a realm host admits at once for `identities` seats.
pub fn realm_pending_limit(identities: usize) -> usize {
    BASE_PENDING_LIMIT.max(identities)
}

/// A decoded realm logon admitted on a shared game listener, on its way to the game it names.
/// Dropping it closes the connection.
pub struct RealmLogon {
    id: ConnectionId,
    deadline: Instant,
    request: JoinGame,
    connection: Connection<TcpStream>,
}

impl RealmLogon {
    /// The game the logon asks to join.
    pub fn game_id(&self) -> u16 {
        self.request.game_id
    }
}

/// Accept the connections of a listener shared by several realm games, admit each one up to its
/// logon (answering game-list queries from `catalogue` on the way), and hand every logon to
/// `route`, which returns it when no game takes it; that connection is closed. At most
/// `pending_limit` connections are in admission at once. Runs until `stop`; connections still
/// in admission then receive the shutdown broadcast.
pub fn route_realm_logons(
    listener: TcpListener,
    compression: Compression,
    catalogue: Option<Arc<RealmCatalogue>>,
    pending_limit: usize,
    stop: &StopHandle,
    route: &mut dyn FnMut(RealmLogon) -> Result<(), RealmLogon>,
) -> io::Result<()> {
    route_logons(
        listener, compression, catalogue, pending_limit, stop, None, None, route,
    )
}

/// Run a separate realm listener that requires an exact native profile before the
/// greeting, including for catalogue queries. Character ownership stays with the realm.
pub fn route_native_realm_logons(
    listener: TcpListener,
    compression: Compression,
    catalogue: Option<Arc<RealmCatalogue>>,
    pending_limit: usize,
    stop: &StopHandle,
    profile: d2_gs::d2r::Profile,
    route: &mut dyn FnMut(RealmLogon) -> Result<(), RealmLogon>,
) -> io::Result<()> {
    route_realm_logons_with_proof(
        listener,
        compression,
        catalogue,
        pending_limit,
        stop,
        Some(profile),
        None,
        route,
    )
}

/// Run a realm listener with an optional negotiated profile (`D2RX`) and optional TLS 1.3 +
/// `bnet-crypt-vm` realm proof gate (`CAP_REALM_PROOF`).
#[allow(clippy::too_many_arguments)]
pub fn route_realm_logons_with_proof(
    listener: TcpListener,
    compression: Compression,
    catalogue: Option<Arc<RealmCatalogue>>,
    pending_limit: usize,
    stop: &StopHandle,
    profile: Option<d2_gs::d2r::Profile>,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    route: &mut dyn FnMut(RealmLogon) -> Result<(), RealmLogon>,
) -> io::Result<()> {
    if let Some(profile) = profile {
        profile.validate()?;
        let wants_proof = profile.supports(d2_gs::d2r::CAP_REALM_PROOF);
        if wants_proof != realm_proof.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "CAP_REALM_PROOF requires a configured RealmProofGate",
            ));
        }
        let base_caps = profile.capabilities & !d2_gs::d2r::CAP_REALM_PROOF;
        if !profile.is_extended_114d_proof()
            && !profile.shared_stash()
            && (profile.layout != 2 || base_caps != d2_gs::d2r::ALL_CAPABILITIES)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native realm requires a complete ordinary or shared profile",
            ));
        }
    } else if realm_proof.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "RealmProofGate requires a profile with CAP_REALM_PROOF",
        ));
    }
    route_logons(
        listener,
        compression,
        catalogue,
        pending_limit,
        stop,
        profile,
        realm_proof,
        route,
    )
}

#[allow(clippy::too_many_arguments)]
fn route_logons(
    listener: TcpListener,
    compression: Compression,
    catalogue: Option<Arc<RealmCatalogue>>,
    pending_limit: usize,
    stop: &StopHandle,
    realm_d2r_profile: Option<d2_gs::d2r::Profile>,
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    route: &mut dyn FnMut(RealmLogon) -> Result<(), RealmLogon>,
) -> io::Result<()> {
    let catalogue = Catalogue {
        realm_catalogue: catalogue,
        realm_d2r_profile,
        realm_proof,
        ..Catalogue::default()
    };
    listener.set_nonblocking(true)?;
    let policy = AdmissionPolicy::Realm(&[]);
    let mut survivors = Vec::new();
    let mut error = None;
    thread::scope(|scope| {
        let mut pending: Vec<Pending<'_>> = Vec::new();
        let mut next_id = 1_u64;
        loop {
            for completed in pending.extract_if(.., |pending| pending.handler.is_finished()) {
                match completed.handler.join() {
                    Ok(Admission::Realm(request, connection)) => {
                        if stop.is_requested() {
                            survivors.push(connection);
                            continue;
                        }
                        let logon = RealmLogon {
                            id: completed.id,
                            deadline: completed.deadline,
                            request,
                            connection,
                        };
                        // An unrouted logon names no game of this host: it closes.
                        let _ = route(logon);
                    }
                    Ok(Admission::Stopped(connection)) => survivors.push(connection),
                    Ok(Admission::Fixed(..) | Admission::Open(..) | Admission::Closed) => {}
                    Err(_) => {
                        error.get_or_insert(io::Error::other("admission worker panicked"));
                        stop.request_stop();
                    }
                }
            }
            if stop.is_requested() {
                if pending.is_empty() {
                    break;
                }
            } else if pending.len() < pending_limit.max(1) {
                match accept_pending(
                    scope,
                    &listener,
                    compression,
                    policy,
                    stop,
                    &mut next_id,
                    &catalogue,
                ) {
                    Ok(Some(admission)) => pending.push(admission),
                    Ok(None) => {}
                    Err(accept_error) => {
                        error.get_or_insert(accept_error);
                        stop.request_stop();
                    }
                }
            }
            thread::sleep(SOCKET_POLL);
        }
    });
    drop(listener);
    for connection in survivors {
        if let Err(error) = connection.shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT) {
            eprintln!("could not finish realm router shutdown for a peer: {error}");
        }
    }
    error.map_or(Ok(()), Err)
}

/// Run one game fed by [`route_realm_logons`] or [`route_native_realm_logons`],
/// with one to eight reusable identities and the game's own frame clock.
pub fn run_realm_routed(
    logons: Receiver<RealmLogon>,
    compression: Compression,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    let identities = identities.as_ref();
    if !(1..=MAX_REALM_SEATS).contains(&identities.len())
        || identities
            .iter()
            .enumerate()
            .any(|(index, identity)| identities[..index].contains(identity))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a routed realm game requires 1 to {MAX_REALM_SEATS} distinct identities"),
        ));
    }
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    run_configured(
        Intake::Routed(logons),
        compression,
        AdmissionPolicy::Realm(identities),
        application,
        stop,
        HostOptions::default(),
        move || crate::tick::scaled_elapsed_millis(started, scale),
    )
}

/// Run one open (TCP/IP) game on `listener` with one to eight seat identities: the first
/// client creates the game (0x67), later clients join it (0x68) and every client uploads its
/// save. Returns once the game ended and its clients are gone, or the host stopped.
pub fn run_open(
    listener: TcpListener,
    compression: Compression,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
) -> io::Result<()> {
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    run_open_with_clock(listener, compression, identities, application, stop, move || {
        crate::tick::scaled_elapsed_millis(started, scale)
    })
}

/// [`run_open`] on the given millisecond clock.
pub fn run_open_with_clock(
    listener: TcpListener,
    compression: Compression,
    identities: impl AsRef<[PeerIdentity]>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
    elapsed_millis: impl Fn() -> u64 + Sync,
) -> io::Result<()> {
    let identities = identities.as_ref();
    if !(1..=MAX_REALM_SEATS).contains(&identities.len())
        || identities
            .iter()
            .enumerate()
            .any(|(index, identity)| identities[..index].contains(identity))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("an open game requires 1 to {MAX_REALM_SEATS} distinct identities"),
        ));
    }
    run_configured(
        Intake::Listener(listener),
        compression,
        AdmissionPolicy::Open(identities),
        application,
        stop,
        HostOptions::default(),
        elapsed_millis,
    )
}

fn run_realm_with_limit(
    listener: TcpListener,
    compression: Compression,
    identities: &[PeerIdentity],
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
    max_seats: usize,
) -> io::Result<()> {
    if !(2..=max_seats).contains(&identities.len())
        || identities
            .iter()
            .enumerate()
            .any(|(index, identity)| identities[..index].contains(identity))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("realm host requires 2 to {max_seats} distinct identities"),
        ));
    }
    let started = Instant::now();
    let scale = crate::tick::time_scale();
    run_configured(
        Intake::Listener(listener),
        compression,
        AdmissionPolicy::Realm(identities),
        application,
        stop,
        HostOptions::default(),
        move || crate::tick::scaled_elapsed_millis(started, scale),
    )
}

#[derive(Clone, Copy)]
enum AdmissionPolicy<'a> {
    Fixed(&'a [AuthorizedPeer; 2]),
    Realm(&'a [PeerIdentity]),
    Open(&'a [PeerIdentity]),
}

/// Where a host's connections come from.
enum Intake {
    /// The host accepts and admits its own connections.
    Listener(TcpListener),
    /// A router admitted the connections up to their logons (`route_realm_logons`).
    Routed(Receiver<RealmLogon>),
}

fn run_configured(
    intake: Intake,
    compression: Compression,
    policy: AdmissionPolicy<'_>,
    application: &mut dyn MultiPeerApplication,
    stop: &StopHandle,
    options: HostOptions,
    elapsed_millis: impl Fn() -> u64 + Sync,
) -> io::Result<()> {
    let (ticket, realm_catalogue) = match policy {
        AdmissionPolicy::Fixed(authorized) => {
            let Intake::Listener(listener) = &intake else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "configured tickets require a listener",
                ));
            };
            if !listener.local_addr()?.ip().is_loopback()
                || authorized[0].identity == authorized[1].identity
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "two distinct identities and a loopback listener are required",
                ));
            }
            let ticket = options
                .advertise
                .map(|identity| {
                    authorized
                        .iter()
                        .find(|peer| peer.identity == identity)
                        .map(|peer| &peer.ticket)
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "catalogue advertisement requires a configured peer identity",
                            )
                        })
                })
                .transpose()?;
            (ticket, None)
        }
        AdmissionPolicy::Realm(_) | AdmissionPolicy::Open(_) => {
            (None, application.realm_catalogue())
        }
    };
    let (open_d2r_profile, realm_proof) = match policy {
        AdmissionPolicy::Open(_) => (application.open_d2r_profile(), application.open_realm_proof()),
        _ => (None, None),
    };
    if let Some(profile) = open_d2r_profile {
        profile.validate()?;
        if profile.supports(d2_gs::d2r::CAP_REALM_PROOF) != realm_proof.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "CAP_REALM_PROOF requires a configured RealmProofGate",
            ));
        }
    } else if realm_proof.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "RealmProofGate requires a profile with CAP_REALM_PROOF",
        ));
    }
    let catalogue = Catalogue {
        ticket,
        realm_catalogue,
        open_d2r_profile,
        realm_proof,
        ..Catalogue::default()
    };
    crate::frame_pacing::raise_priority();
    if let Intake::Listener(listener) = &intake {
        listener.set_nonblocking(true)?;
    }
    let mut outcome = thread::scope(|scope| {
        run_loop(
            scope,
            &intake,
            compression,
            policy,
            application,
            stop,
            &elapsed_millis,
            &catalogue,
            options.session_limit,
            std::env::var_os(LOCKSTEP_ENV).is_some(),
        )
    });
    if let Intake::Routed(logons) = &intake {
        // Logons routed while the game stopped.
        outcome
            .survivors
            .extend(logons.try_iter().map(|logon| logon.connection));
    }
    drop(intake);
    for connection in outcome.survivors {
        if let Err(error) = connection.shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT) {
            eprintln!("could not finish multi-peer shutdown for a peer: {error}");
        }
    }
    outcome.error.map_or(Ok(()), Err)
}

#[derive(Default)]
struct Catalogue<'a> {
    /// Only the router negotiates this profile. Routed games use server-owned saves.
    realm_d2r_profile: Option<d2_gs::d2r::Profile>,
    /// The listener advertises the same profile to every visitor. Admission and the
    /// subsequent peer worker must agree on the upload format for the entire connection.
    open_d2r_profile: Option<d2_gs::d2r::Profile>,
    /// Optional TLS 1.3 + `bnet-crypt-vm` realm proof gate.
    realm_proof: Option<Arc<crate::realm_proof::RealmProofGate>>,
    ticket: Option<&'a JoinTicket>,
    realm_catalogue: Option<Arc<RealmCatalogue>>,
    occupied: AtomicU16,
}

impl Catalogue<'_> {
    fn publish(&self, occupied: usize) {
        self.occupied.store(occupied as u16, Ordering::Release);
    }

    fn send(
        &self,
        connection: &mut Connection<impl io::Read + TimedWrite>,
        stop: &StopHandle,
        deadline: Instant,
    ) -> io::Result<()> {
        if stop.is_requested() {
            return Ok(());
        }
        let games = if let Some(realm_catalogue) = self.realm_catalogue.as_deref() {
            realm_catalogue_messages(realm_catalogue)
        } else {
            let [game, terminal] = hosted_games(self.ticket, self.occupied.load(Ordering::Acquire));
            [game, None, terminal]
        };
        for message in games.iter().flatten() {
            if stop.is_requested() {
                break;
            }
            connection.send_before(message, deadline)?;
        }
        Ok(())
    }
}

struct Pending<'scope> {
    id: ConnectionId,
    deadline: Instant,
    handler: ScopedJoinHandle<'scope, Admission>,
}

enum Admission {
    Fixed(usize, Connection<TcpStream>),
    Realm(JoinGame, Connection<TcpStream>),
    Open(OpenLogon, Connection<TcpStream>),
    Stopped(Connection<TcpStream>),
    Closed,
}

struct Handoff {
    id: ConnectionId,
    deadline: Instant,
    admission: Admission,
}

enum Approved<'a> {
    Fixed(&'a AuthorizedPeer),
    Realm(AuthorizedPeer),
}

impl Approved<'_> {
    fn authorization(&self) -> &AuthorizedPeer {
        match self {
            Self::Fixed(authorized) => authorized,
            Self::Realm(authorized) => authorized,
        }
    }
}

struct Session<'scope> {
    peer: Peer,
    /// Order of successful logons, independent of socket acceptance and JoinAct.
    registration: u64,
    io: PeerIo<'scope>,
    phase: Phase,
    idle: IdleWatchdog,
    setup_pongs: usize,
    active_pongs: usize,
    loaded: bool,
    queue_active_pongs: bool,
    load_complete: OwnerLoadComplete,
    movement: OwnerMovement,
    // In-game requests received before JoinAct in this pass. Setup drains first, so a JoinAct
    // in the same pass loads the player before these requests enter its first active frame.
    held: Vec<peer::Packet>,
    /// Already stamped on arrival. Dispatch these after JoinAct's requests and before fresh input.
    deferred_inputs: VecDeque<Input>,
    /// The connection's output runs through the host's egress game.
    egress: Option<SessionEgress>,
    /// The client's EndGame started the leave terminal.
    leave_requested: bool,
}

enum SessionEgress {
    /// JoinAct loaded the player; the host adds the client before the next frame.
    Admitting {
        client: Box<crate::egress::frame::Client>,
        bootstrap: Vec<ServerMessage>,
        priming_at: Option<usize>,
    },
    /// The first flush completes the writer's bootstrap.
    Bootstrap,
    Live,
}

#[derive(Default)]
struct OwnerMovement {
    latest_write: Option<Receiver<()>>,
    walks: VecDeque<Vec<ReadyOwnerWalk>>,
    deferred_output: Vec<ServerMessage>,
}

enum OwnerLoadComplete {
    Unsent,
    Pending(Receiver<()>),
    Written,
}

enum Phase {
    Joining(Instant),
    /// JoinAct arrived while the application could not run it yet
    /// ([`MultiPeerApplication::join_act_pending`]). The JoinAct counts as received: the
    /// join deadline and the joining watchdog no longer apply, the connection's later input
    /// stays unread, and no setup Pong is dispatched until the join runs.
    JoinParked,
    Active,
    Writing {
        step: Terminal,
        ack: Receiver<()>,
    },
    Closing {
        broadcast: bool,
        cause: DepartureCause,
    },
}

#[derive(Clone, Copy)]
enum Terminal {
    Leave,
    Disconnect(DepartureCause),
    StopBeforeLoad,
    StopNotice,
    StopExit,
    CloseAfterWrite,
}

impl Terminal {
    fn disconnect_cause(self) -> DepartureCause {
        match self {
            Self::Disconnect(cause) => cause,
            _ => DepartureCause::Other,
        }
    }
}

enum Departure {
    Leave,
    ReadClosed,
    Rejected,
}

#[derive(Default)]
struct Drain {
    survivors: Vec<Connection<TcpStream>>,
    error: Option<io::Error>,
}

impl Drain {
    fn fail(&mut self, error: io::Error, stop: &StopHandle) {
        eprintln!("live world: stopping the host: {error}");
        self.error.get_or_insert(error);
        stop.request_stop();
    }
}

/// The host loop gap reported on standard error.
const STALL_REPORT_MILLIS: u64 = 1_000;

/// The `host loop stalled` report: the gap between two pass starts, split into the previous
/// pass's own work (frames, sessions, admissions: what holds every client) and the rest (the
/// `SOCKET_POLL` sleep and the wait to be scheduled again, which a loaded host stretches).
/// `cpu` is the loop thread's CPU time in that pass where the platform reports it: a pass
/// stretched by preemption or paging has a long wall time but little CPU time. `sleep` is the
/// wall time of the poll sleep itself, and `process cpu` the CPU time every thread of the
/// process used over the gap: a loop that waited while other threads worked shows a large
/// share there, a process that did not run at all shows none.
fn stall_report(gap: u64, work: u64, cpu: Option<u64>, frame: u32, waits: GapWaits) -> String {
    let idle = gap.saturating_sub(work);
    let mut line = format!("host loop stalled for {gap} ms at frame {frame} (pass {work} ms");
    if let Some(cpu) = cpu {
        line.push_str(&format!(", cpu {cpu} ms"));
    }
    line.push_str(&format!(", idle {idle} ms"));
    if let Some(sleep) = waits.sleep {
        line.push_str(&format!(", sleep {sleep} ms"));
    }
    if let Some(process) = waits.process_cpu {
        line.push_str(&format!(", process cpu {process} ms"));
    }
    line.push(')');
    line
}

/// What the stall report knows of a gap besides the pass: the poll sleep's wall time and the
/// process's CPU time.
#[derive(Clone, Copy, Debug, Default)]
struct GapWaits {
    sleep: Option<u64>,
    process_cpu: Option<u64>,
}

/// A frame clock for scripted clients that step the game with 0x6D/0x8F round trips.
///
/// The host keeps its 40 ms gate and never runs a frame sooner. While clients step, a due frame
/// is held until every client whose 0x6D the previous frame took has sent its next one, or
/// still waits for a pong the host deferred. Each round trip then spans the same frames however
/// long the client took between two of them, and frames stay one period apart without the
/// gate's backlog frame. A client that stops sending 0x6D is dropped from the set after
/// [`Self::SETTLE`]; when no client has sent one for [`Self::IDLE`], frames run on the plain
/// clock until the next 0x6D.
struct Lockstep {
    /// Sessions that stepped the last frame with a Ping or a pending Pong.
    stepping: Vec<ConnectionId>,
    /// When a 0x6D first waited for the held frame.
    waiting_since: Option<Instant>,
    last_frame: Instant,
    /// The sessions that step the frame about to run.
    released: Vec<ConnectionId>,
}

impl Lockstep {
    /// A little over one frame period, so the output dispatch gate is due on every frame.
    const SPACING: Duration = Duration::from_millis(42);
    const SETTLE: Duration = Duration::from_millis(250);
    const IDLE: Duration = Duration::from_secs(2);

    fn new() -> Self {
        Self {
            stepping: Vec::new(),
            waiting_since: None,
            last_frame: Instant::now(),
            released: Vec::new(),
        }
    }

    /// Whether a due frame waits for a client's next 0x6D.
    fn hold(
        &mut self,
        now: Instant,
        sessions: &BTreeMap<ConnectionId, Session<'_>>,
        egress: Option<&egress_game::EgressGame>,
        application: &dyn MultiPeerApplication,
    ) -> bool {
        let waiting: Vec<ConnectionId> = sessions
            .iter()
            .filter(|(_, session)| session.active())
            .filter_map(|(&id, session)| {
                (session.io.ping_waiting()
                    || session.pongs_pending()
                    || egress.is_some_and(|game| game.pong_pending(application, id)))
                .then_some(id)
            })
            .collect();
        let ended = sessions.values().any(|session| session.active() && session.io.input_has_ended());
        self.hold_at(now, &waiting, ended, |id| sessions.get(&id).is_some_and(Session::active))
    }

    fn hold_at(&mut self, now: Instant, waiting: &[ConnectionId], ended: bool, active: impl Fn(ConnectionId) -> bool) -> bool {
        // The frame gate keeps one frame of backlog, and a backlog frame right after a held one
        // finds the output dispatch not yet due: its pongs would wait for a further frame.
        let spacing = Duration::from_micros(
            (Self::SPACING.as_micros() as u64 / u64::from(crate::tick::time_scale())).max(100),
        );
        if !self.stepping.is_empty() && now.duration_since(self.last_frame) < spacing {
            return true;
        }
        self.released.clear();
        // A leave or a closed socket is taken by the next frame without a 0x6D after it.
        if ended {
            self.released = waiting.to_vec();
            return false;
        }
        if waiting.is_empty() {
            self.waiting_since = None;
            if self.stepping.is_empty() {
                return false;
            }
            if now.duration_since(self.last_frame) >= Self::IDLE {
                self.stepping.clear();
                return false;
            }
            return true;
        }
        let since = *self.waiting_since.get_or_insert(now);
        let complete = self.stepping.iter().all(|&id| waiting.contains(&id) || !active(id));
        if complete || now.duration_since(since) >= Self::SETTLE {
            self.released = waiting.to_vec();
            return false;
        }
        true
    }

    /// Keep the released sessions in the set for the next frame.
    fn ran(&mut self, now: Instant) {
        self.stepping = std::mem::take(&mut self.released);
        self.waiting_since = None;
        self.last_frame = now;
    }
}

#[derive(Default)]
struct HostFrameGates {
    active: Option<TickGate>,
    joining: TickGate,
    announced: Option<TickGate>,
    /// The hosted game keeps ticking while it has no clients.
    empty: Option<TickGate>,
}

impl HostFrameGates {
    fn finish_active(&mut self, joining_survives: bool) {
        if let Some(active) = self.active.take() {
            // The waiter was scanned on the active gate's last frame.
            self.joining = if joining_survives {
                active
            } else {
                TickGate::default()
            };
        }
    }

    fn poll_active(&mut self, now: u64) -> bool {
        self.active
            .get_or_insert_with(TickGate::default)
            .poll((now as u32).wrapping_add(1))
    }

    fn poll_joining(&mut self, now: u64) -> bool {
        self.joining.poll((now as u32).wrapping_add(1))
    }

    fn poll_empty(&mut self, now: u64) -> bool {
        self.empty
            .get_or_insert_with(TickGate::default)
            .poll((now as u32).wrapping_add(1))
    }

    fn poll_due(
        &mut self,
        active: bool,
        joining: bool,
        elapsed_millis: &dyn Fn() -> u64,
        stop: &StopHandle,
    ) -> bool {
        if let Some(gate) = &mut self.announced {
            let now = elapsed_millis();
            return stop.while_running(|| gate.poll((now as u32).wrapping_add(1))) == Some(true);
        }
        if active {
            let now = elapsed_millis();
            return stop.while_running(|| self.poll_active(now)) == Some(true);
        }
        joining && self.poll_joining(elapsed_millis())
    }
}

fn run_loop<'scope, 'env: 'scope>(
    scope: &'scope Scope<'scope, 'env>,
    intake: &Intake,
    compression: Compression,
    policy: AdmissionPolicy<'env>,
    application: &mut dyn MultiPeerApplication,
    stop: &'env StopHandle,
    elapsed_millis: &'env (dyn Fn() -> u64 + Sync),
    catalogue: &'env Catalogue<'env>,
    session_limit: Option<NonZeroUsize>,
    lockstep: bool,
) -> Drain {
    let mut pending: Vec<Pending<'scope>> = Vec::new();
    let mut deferred = Vec::new();
    let mut handoffs = Vec::new();
    let mut sessions: BTreeMap<ConnectionId, Session<'scope>> = BTreeMap::new();
    let mut drain = Drain::default();
    let mut next_id = 1_u64;
    let mut registration = 0_u64;
    let mut attempts = 0_usize;
    let announced_clock = application.clock_announced_games();
    let mut gates = HostFrameGates {
        announced: announced_clock.then(TickGate::default),
        ..HostFrameGates::default()
    };
    let mut dispatch = NormalDispatchGate::default();
    let mut lockstep = lockstep.then(Lockstep::new);
    let mut frame = 0_u32;
    // Game activity stamp for `reap_idle_game` and the current frame.
    let mut game: Option<HostedGame> = None;
    let mut egress: Option<egress_game::EgressGame> = None;
    let realm = matches!(policy, AdmissionPolicy::Realm(_) | AdmissionPolicy::Open(_));
    let pending_limit = match policy {
        AdmissionPolicy::Fixed(_) => BASE_PENDING_LIMIT,
        AdmissionPolicy::Realm(identities) | AdmissionPolicy::Open(identities) => {
            realm_pending_limit(identities.len())
        }
    };
    // An open game ended with the departure of its creator: the host admits nobody and
    // returns once the remaining clients are gone.
    let mut game_over = false;
    let mut last_pass = Instant::now();
    let mut pass_work = 0_u64;
    let mut pass_cpu = None;
    let mut pass_sleep = None;
    let mut process_at_pass = crate::frame_pacing::process_cpu_millis();
    let poll_sleep = crate::tick::scaled_poll_sleep(SOCKET_POLL, crate::tick::time_scale());

    loop {
        // A pass normally takes milliseconds. A long gap with a short pass means the process
        // itself was not running (descheduled or paging), not that a frame was skipped by the
        // gate; a long pass is work on the loop that held every client.
        let pass = Instant::now();
        let gap = u64::try_from(pass.saturating_duration_since(last_pass).as_millis()).unwrap_or(u64::MAX);
        let process_now = crate::frame_pacing::process_cpu_millis();
        if gap >= STALL_REPORT_MILLIS {
            let waits = GapWaits {
                sleep: pass_sleep,
                process_cpu: process_at_pass.zip(process_now).map(|(start, end)| end.saturating_sub(start)),
            };
            eprintln!("{}", stall_report(gap, pass_work, pass_cpu, frame, waits));
        }
        process_at_pass = process_now;
        let cpu_at_pass = crate::frame_pacing::thread_cpu_millis();
        last_pass = pass;
        // A pass that takes `SLOW_FRAME_MILLIS` or more prints where its time went.
        let _pass = crate::stall_profile::Frame::open("host pass", u64::from(frame));
        let retire = crate::stall_profile::span("retire");
        // If the writer gives up on an unread socket, end the session as for repeated flush
        // failures. Send the reason-0 event and omit 0xB0.
        if let Some(game) = egress.as_mut() {
            for (id, session) in &sessions {
                if session.io.handler.is_finished() && session.io.send_timed_out() && session.egress_member() {
                    game.default_departure(*id, LiveDeparture::Disconnected(DISCONNECT_TIMED_OUT));
                }
            }
        }
        let retired = retire_finished(
            &mut sessions,
            application,
            &mut drain,
            stop,
            catalogue,
            realm,
        );
        if !game_over
            && retired
                .iter()
                .any(|&peer| application.departure_ends_game(peer))
        {
            game_over = true;
            if let Err(error) = shutdown_open_game(&mut sessions, application) {
                drain.fail(error, stop);
            }
        }
        if !sessions.values().any(Session::active) {
            gates.finish_active(sessions.values().any(Session::joining));
        }
        // The game continues ticking every 40 ms after its last client leaves until the
        // empty-game timeout applies.
        if sessions.is_empty() && !announced_clock && game.is_some() {
            let now = elapsed_millis();
            if stop.while_running(|| gates.poll_empty(now)) == Some(true) {
                let hosted = game.as_mut().unwrap();
                if let Err(error) = hosted.tick(application, false) {
                    drain.fail(error, stop);
                }
                if hosted.after_tick(0, elapsed_millis()) {
                    application.dispose_empty_game();
                    egress = None;
                    game = None;
                }
            }
        } else {
            gates.empty = None;
        }
        drop(retire);
        let admissions = crate::stall_profile::span("admissions");
        std::mem::swap(&mut handoffs, &mut deferred);
        for completed in pending.extract_if(.., |pending| pending.handler.is_finished()) {
            let admission = match completed.handler.join() {
                Ok(admission) => admission,
                Err(_) => {
                    drain.fail(io::Error::other("admission worker panicked"), stop);
                    continue;
                }
            };
            handoffs.push(Handoff {
                id: completed.id,
                deadline: completed.deadline,
                admission,
            });
        }
        for Handoff {
            id,
            deadline,
            admission,
        } in handoffs.drain(..)
        {
            let occupied = |identity| {
                sessions
                    .values()
                    .any(|session| session.peer.identity == identity)
            };
            let (approved, connection) = match admission {
                Admission::Closed => continue,
                Admission::Stopped(connection) => {
                    drain.survivors.push(connection);
                    continue;
                }
                Admission::Fixed(_, connection)
                | Admission::Realm(_, connection)
                | Admission::Open(_, connection)
                    if stop.is_requested() =>
                {
                    drain.survivors.push(connection);
                    continue;
                }
                // The ended open game's server is gone: the connection closes.
                Admission::Open(..) if game_over => continue,
                Admission::Open(logon, mut connection) => {
                    let AdmissionPolicy::Open(identities) = policy else {
                        unreachable!()
                    };
                    if Instant::now() >= deadline {
                        continue;
                    }
                    let available: Vec<_> = identities
                        .iter()
                        .copied()
                        .filter(|&identity| !occupied(identity))
                        .collect();
                    match application.claim_open_verified(
                        id,
                        &logon,
                        &available,
                        connection.verified_login(),
                    ) {
                        Ok(OpenClaim::Accepted(authorized)) => {
                            if !available.contains(&authorized.identity) {
                                let peer = Peer {
                                    identity: authorized.identity,
                                    connection: id,
                                };
                                drain.fail(
                                    io::Error::new(
                                        io::ErrorKind::InvalidInput,
                                        "open claim returned an occupied identity",
                                    ),
                                    stop,
                                );
                                retire_realm(application, peer, &mut drain, stop);
                                continue;
                            }
                            (Approved::Realm(authorized), connection)
                        }
                        Ok(OpenClaim::Refused(error_code)) => {
                            let refusal = ServerMessage::SystemError(s2c::SystemError { error_code });
                            let _ = connection.send_before(&refusal, deadline);
                            continue;
                        }
                        Ok(OpenClaim::Closed) => continue,
                        Err(error) => {
                            drain.fail(error, stop);
                            continue;
                        }
                    }
                }
                Admission::Fixed(index, connection) => {
                    let AdmissionPolicy::Fixed(authorized) = policy else {
                        unreachable!()
                    };
                    let admitted = &authorized[index];
                    if occupied(admitted.identity) {
                        continue;
                    }
                    (Approved::Fixed(admitted), connection)
                }
                Admission::Realm(request, connection) => {
                    let AdmissionPolicy::Realm(identities) = policy else {
                        unreachable!()
                    };
                    if Instant::now() >= deadline {
                        continue;
                    }
                    let available: Vec<_> = identities
                        .iter()
                        .copied()
                        .filter(|&identity| !occupied(identity))
                        .collect();
                    if available.is_empty() {
                        continue;
                    }
                    match application.claim_realm_verified(
                        id,
                        &request,
                        &available,
                        connection.verified_login(),
                    ) {
                        Ok(RealmClaim::Accepted(authorized)) => {
                            let peer = Peer {
                                identity: authorized.identity,
                                connection: id,
                            };
                            if !available.contains(&authorized.identity)
                                || !authorized.ticket.matches_realm_logon(&request)
                            {
                                drain.fail(io::Error::new(io::ErrorKind::InvalidInput, "realm claim returned mismatched credentials or an occupied identity"), stop);
                                retire_realm(application, peer, &mut drain, stop);
                                continue;
                            }
                            if stop.is_requested() || Instant::now() >= deadline {
                                retire_realm(application, peer, &mut drain, stop);
                                if stop.is_requested() {
                                    drain.survivors.push(connection);
                                }
                                continue;
                            }
                            (Approved::Realm(authorized), connection)
                        }
                        Ok(RealmClaim::Deferred) => {
                            deferred.push(Handoff {
                                id,
                                deadline,
                                admission: Admission::Realm(request, connection),
                            });
                            continue;
                        }
                        Ok(RealmClaim::Rejected) => continue,
                        Err(error) => {
                            drain.fail(error, stop);
                            continue;
                        }
                    }
                }
            };
            let admitted = approved.authorization();
            let peer = Peer {
                identity: admitted.identity,
                connection: id,
            };
            catalogue.publish(sessions.len() + 1);
            let ready = admitted.ticket.readiness(application.game_flags(peer));
            let idle = admitted.ticket.idle_watchdog(elapsed_millis());
            let join_deadline = Instant::now() + ADMISSION_TIMEOUT;
            match peer::spawn(
                scope,
                connection,
                stop,
                Some(Frame::Group(Box::new(ready))),
                elapsed_millis,
                catalogue,
                join_deadline,
            ) {
                Ok(io) => {
                    // Initialize game activity when the first client joins.
                    if game.is_none() {
                        game = Some(HostedGame {
                            activity: GameActivity::created_now(elapsed_millis()),
                            frame: 0,
                        });
                        application.game_frame(0);
                    }
                    registration += 1;
                    sessions.insert(
                        id,
                        Session {
                            peer,
                            registration,
                            io,
                            phase: Phase::Joining(join_deadline),
                            idle,
                            setup_pongs: 0,
                            active_pongs: 0,
                            loaded: false,
                            queue_active_pongs: false,
                            load_complete: OwnerLoadComplete::Unsent,
                            movement: OwnerMovement::default(),
                            held: Vec::new(),
                            deferred_inputs: VecDeque::new(),
                            leave_requested: false,
                            egress: None,
                        },
                    );
                }
                Err(error) => {
                    catalogue.publish(sessions.len());
                    drain.fail(error, stop);
                    if realm {
                        retire_realm(application, peer, &mut drain, stop);
                    }
                }
            }
        }

        drop(admissions);
        if !game_over && stop.is_requested() && application.stop_ends_open_game() {
            let _end = crate::stall_profile::span("game end");
            game_over = true;
            if let Err(error) = shutdown_open_game(&mut sessions, application) {
                drain.fail(error, stop);
            }
        }
        let service = crate::stall_profile::span("session service");
        for session in sessions.values_mut() {
            // Retiring another player may have checkpointed this seat.
            if session.active() && application.native_save_failed(session.peer) {
                session.close(false);
                continue;
            }
            if let Err(error) = session.service(application, stop) {
                session.close(false);
                drain.fail(error, stop);
            }
        }
        drop(service);
        if game.is_none() {
            egress = None;
        }
        let game_frame = game.as_ref().map_or(0, |hosted| hosted.frame);
        let egress_admit = crate::stall_profile::span("egress admit");
        sync_egress_game(
            &mut egress,
            game_frame,
            &mut sessions,
            application,
            &mut drain,
            stop,
        );
        drop(egress_admit);
        let accept_limit_reached =
            game_over || session_limit.is_some_and(|limit| attempts >= limit.get());
        if (stop.is_requested() || accept_limit_reached)
            && sessions.is_empty()
            && pending.is_empty()
            && deferred.is_empty()
        {
            break;
        }
        if !stop.is_requested() {
            if !accept_limit_reached && pending.len() + deferred.len() < pending_limit {
                let _accept = crate::stall_profile::span("accept");
                match intake {
                    Intake::Listener(listener) => match accept_pending(
                        scope,
                        listener,
                        compression,
                        policy,
                        stop,
                        &mut next_id,
                        catalogue,
                    ) {
                        Ok(Some(peer)) => {
                            attempts = attempts.saturating_add(1);
                            pending.push(peer);
                        }
                        Ok(None) => {}
                        Err(error) => drain.fail(error, stop),
                    },
                    // A routed logon takes the claim path of an admission completed here.
                    Intake::Routed(logons) => {
                        if let Ok(logon) = logons.try_recv() {
                            attempts = attempts.saturating_add(1);
                            deferred.push(Handoff {
                                id: logon.id,
                                deadline: logon.deadline,
                                admission: Admission::Realm(logon.request, logon.connection),
                            });
                        }
                    }
                }
            }
            let active = sessions.values().any(Session::active);
            let joining = !active && sessions.values().any(Session::joining);
            let gate = crate::stall_profile::span("frame gate");
            let held = lockstep.as_mut().is_some_and(|lockstep| {
                lockstep.hold(Instant::now(), &sessions, egress.as_ref(), application)
            });
            let due = !held && gates.poll_due(active, joining, elapsed_millis, stop);
            drop(gate);
            if due {
                if let Some(lockstep) = &mut lockstep {
                    lockstep.ran(Instant::now());
                }
                let _frame = crate::stall_profile::span("frame");
                let result = (|| {
                    if let Some(hosted) = &mut game {
                        hosted.tick(application, active)?;
                    }
                    if announced_clock {
                        application.begin_announced_frame()?;
                    }
                    if active {
                        frame = frame.wrapping_add(1);
                        let game_frame = game.as_ref().map_or(frame, |hosted| hosted.frame);
                        let dispatched = advance_frame_with(
                            &mut sessions,
                            application,
                            frame,
                            elapsed_millis,
                            stop,
                            &mut dispatch,
                            egress.as_mut().map(|egress| (egress, game_frame)),
                        )?;
                        if let Some(game) = &mut game {
                            let now = elapsed_millis();
                            for id in dispatched {
                                game.activity.dispatch(id, now);
                            }
                        }
                    } else if joining {
                        advance_joining_frame(&mut sessions, elapsed_millis, stop, &mut dispatch);
                    }
                    if !stop.is_requested() {
                        reap_idle_game(&mut game, &mut sessions, application, elapsed_millis())?;
                    }
                    if let Some(hosted) = &mut game
                        && hosted.after_tick(sessions.len(), elapsed_millis())
                    {
                        application.dispose_empty_game();
                        egress = None;
                        game = None;
                    }
                    if announced_clock && !stop.is_requested() {
                        application.finish_announced_frame(elapsed_millis() as u32);
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    drain.fail(error, stop);
                }
            }
        }
        // The profiled pass ends before the poll sleep, so an oversleep is not reported as work.
        drop(_pass);
        pass_work = u64::try_from(pass.elapsed().as_millis()).unwrap_or(u64::MAX);
        pass_cpu = cpu_at_pass.zip(crate::frame_pacing::thread_cpu_millis()).map(|(start, end)| end.saturating_sub(start));
        let sleep_started = Instant::now();
        thread::sleep(poll_sleep);
        pass_sleep = u64::try_from(sleep_started.elapsed().as_millis()).ok();
    }
    drain
}

fn accept_pending<'scope, 'env: 'scope>(
    scope: &'scope Scope<'scope, 'env>,
    listener: &TcpListener,
    compression: Compression,
    policy: AdmissionPolicy<'env>,
    stop: &'env StopHandle,
    next_id: &mut u64,
    catalogue: &'env Catalogue<'env>,
) -> io::Result<Option<Pending<'scope>>> {
    let socket = match stop.while_running(|| listener.accept()) {
        Some(Ok((socket, _))) => socket,
        Some(Err(error))
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            return Ok(None);
        }
        Some(Err(error)) => return Err(error),
        None => return Ok(None),
    };
    let id = ConnectionId(*next_id);
    *next_id = next_id
        .checked_add(1)
        .ok_or_else(|| io::Error::other("connection IDs exhausted"))?;
    let deadline = Instant::now() + ADMISSION_TIMEOUT;
    let handler = thread::Builder::new()
        .name("d2r-multi-admission".into())
        .spawn_scoped(scope, move || {
            admit(socket, compression, policy, stop, deadline, catalogue)
        })?;
    Ok(Some(Pending {
        id,
        deadline,
        handler,
    }))
}

fn admit(
    socket: TcpStream,
    compression: Compression,
    policy: AdmissionPolicy<'_>,
    stop: &StopHandle,
    deadline: Instant,
    catalogue: &Catalogue<'_>,
) -> Admission {
    let profile = match policy {
        AdmissionPolicy::Realm(_) => catalogue.realm_d2r_profile,
        AdmissionPolicy::Open(_) => catalogue.open_d2r_profile,
        AdmissionPolicy::Fixed(_) => None,
    };
    let (socket, verified_login, session_guard) = if let Some(gate) = catalogue.realm_proof.as_deref() {
        let Some(profile) = profile else {
            return Admission::Closed;
        };
        let manifest = crate::mods::active_mod_manifest();
        let Ok((bridged, login, guard)) =
            gate.authenticate_and_bridge(socket, profile, &manifest, stop, deadline)
        else {
            return Admission::Closed;
        };
        (bridged, Some(login), Some(guard))
    } else {
        if let Some(profile) = profile
            && negotiation::negotiate(&socket, profile, stop, deadline).is_err()
        {
            return Admission::Closed;
        }
        (socket, None, None)
    };
    if socket.set_nonblocking(false).is_err() {
        return Admission::Closed;
    }
    let Ok(mut connection) = greet_connection(socket, compression, Some(deadline)) else {
        return Admission::Closed;
    };
    connection.verified_login = verified_login;
    connection._session_guard = session_guard;
    connection.shared_stash = profile.is_some_and(d2_gs::d2r::Profile::shared_stash);
    connection.difficulty_scaling =
        profile.is_some_and(|p| p.supports(d2_gs::d2r::CAP_DIFFICULTY_SCALING));
    connection.mod_protocol =
        profile.is_some_and(|p| p.supports(d2_gs::d2r::CAP_MOD_PROTOCOL));
    while Instant::now() < deadline {
        if stop.is_requested() {
            return Admission::Stopped(connection);
        }
        match connection.poll_socket(Some(deadline), SOCKET_POLL) {
            Ok(Receive::Message(ClientMessage::JoinGame(request))) => {
                match policy {
                    AdmissionPolicy::Fixed(authorized) => {
                        let mut candidates = authorized
                            .iter()
                            .enumerate()
                            .filter(|(_, peer)| peer.ticket.accepts(&request));
                        if let Some((ticket_index, _)) = candidates.next()
                            && candidates.next().is_none()
                            && connection.restore_session_timeouts(SOCKET_POLL).is_ok()
                        {
                            return Admission::Fixed(ticket_index, connection);
                        }
                    }
                    AdmissionPolicy::Realm(_) => {
                        if connection.restore_session_timeouts(SOCKET_POLL).is_ok() {
                            return Admission::Realm(request, connection);
                        }
                    }
                    AdmissionPolicy::Open(_) => {
                        if connection.restore_session_timeouts(SOCKET_POLL).is_ok() {
                            return Admission::Open(OpenLogon::Join(request), connection);
                        }
                    }
                }
                return Admission::Closed;
            }
            Ok(Receive::Message(ClientMessage::NewGame(request)))
                if matches!(policy, AdmissionPolicy::Open(_)) =>
            {
                if connection.restore_session_timeouts(SOCKET_POLL).is_ok() {
                    return Admission::Open(OpenLogon::Create(request), connection);
                }
                return Admission::Closed;
            }
            // Before logon there is no registered client to ping, join an act or leave.
            Ok(
                Receive::Message(
                    ClientMessage::Move(MoveCommand::Ping { .. })
                    | ClientMessage::JoinAct(_)
                    | ClientMessage::EndGame(_)
                    | ClientMessage::Disconnect(_),
                )
                | Receive::Pending,
            ) => {}
            // Outside a game the packet is only logged.
            Ok(Receive::Message(message)) if message.opcode() < FIRST_SETUP_ID => {}
            Ok(Receive::Undecoded(_)) => {}
            Ok(Receive::Message(ClientMessage::JoinList(_))) => {
                if catalogue.send(&mut connection, stop, deadline).is_err() {
                    return Admission::Closed;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            _ => return Admission::Closed,
        }
    }
    Admission::Closed
}

fn retire_finished(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    drain: &mut Drain,
    stop: &StopHandle,
    catalogue: &Catalogue<'_>,
    realm: bool,
) -> Vec<Peer> {
    let mut retired = Vec::new();
    // An open-game leave is committed once the terminal write is acknowledged and the
    // save succeeds. The peer may keep its sending side open after seeing EOF. Its
    // socket drain must not reserve the character or seat against immediate readmission.
    let saved_leave = |session: &Session<'_>| {
        realm
            && matches!(session.phase, Phase::Closing { cause: DepartureCause::Graceful, .. })
            && session.io.save_drain_armed()
    };
    while let Some(id) = sessions
        .iter()
        .find(|(_, session)| session.io.handler.is_finished() || saved_leave(session))
        .map(|(id, _)| *id)
    {
        let mut session = sessions.remove(&id).expect("finished session disappeared");
        retired.push(session.peer);
        if saved_leave(&session) && !session.io.handler.is_finished() {
            debug_assert!(!session.loaded);
            // The closed writer has no further application work. Its scoped thread
            // owns the socket until EOF or its deadline and joins at host shutdown.
            retire_realm(application, session.peer, drain, stop);
            catalogue.publish(sessions.len());
            continue;
        }
        let saved = match session.save_on_cleanup(application) {
            Ok(()) => true,
            Err(error) if session.leave_requested => {
                // The writer can exit before acknowledging the leave.
                eprintln!("live world: the leave save failed, the game goes on: {error}");
                false
            }
            Err(error) => {
                drain.fail(error, stop);
                false
            }
        };
        let exit = session.io.handler.join();
        if realm {
            retire_realm(application, session.peer, drain, stop);
        } else {
            // A selected watchdog survives a failed terminal write. Graceful leave
            // still requires a successful terminal acknowledgement and writer exit.
            let cause = match (&session.phase, &exit) {
                (
                    Phase::Writing {
                        step: Terminal::Disconnect(DepartureCause::Watchdog),
                        ..
                    }
                    | Phase::Closing {
                        cause: DepartureCause::Watchdog,
                        ..
                    },
                    _,
                ) => DepartureCause::Watchdog,
                // The disconnect event goes out ahead of the cleanup, whatever the terminal
                // write does.
                (
                    Phase::Writing {
                        step: Terminal::Disconnect(cause @ DepartureCause::Disconnected(_)),
                        ..
                    }
                    | Phase::Closing {
                        cause: cause @ DepartureCause::Disconnected(_),
                        ..
                    },
                    _,
                ) => *cause,
                (
                    Phase::Closing {
                        cause: DepartureCause::Graceful,
                        ..
                    },
                    Ok(writer),
                ) if saved && writer.live => DepartureCause::Graceful,
                _ if session.leave_requested => DepartureCause::LeaveIncomplete,
                (Phase::Closing { cause, .. }, Ok(writer)) if saved && writer.live => *cause,
                _ => DepartureCause::Other,
            };
            application.fixed_peer_departed(session.peer, cause);
        }
        catalogue.publish(sessions.len());
        match exit {
            Ok(exit)
                if saved
                    && matches!(
                        session.phase,
                        Phase::Closing {
                            broadcast: true,
                            ..
                        }
                    )
                    && exit.live =>
            {
                drain.survivors.push(exit.connection);
            }
            Ok(_) => {}
            Err(_) => drain.fail(io::Error::other("peer writer panicked"), stop),
        }
    }
    retired
}

/// At open-game shutdown a failed native save closes that connection without an exit byte.
/// The other clients still receive termination, their forced save and the exit byte.
fn shutdown_open_game(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
) -> io::Result<()> {
    let mut failure = None;
    for session in sessions.values_mut() {
        if !(session.active() || session.joining()) {
            continue;
        }
        if session.loaded && session.io.shared_stash {
            let Some(mut frames) = session.final_stash(application) else { continue };
            session.loaded = false;
            session.io.drain_after_save();
            frames.push(Frame::Packet(terminated()));
            frames.push(Frame::Packet(exit_successful()));
            session.write_terminal(Terminal::Disconnect(DepartureCause::Other), frames);
            continue;
        }
        let loaded = std::mem::take(&mut session.loaded);
        let parts = if loaded {
            match application.shutdown_save_parts(session.peer) {
                Ok(parts) if session.io.native_d2r && parts.is_empty() => {
                    session.close(false);
                    continue;
                }
                Ok(parts) => parts,
                Err(error) if session.io.native_d2r => {
                    eprintln!("peer {:?}: shutdown save failed: {error}", session.peer.connection);
                    session.close(false);
                    continue;
                }
                Err(error) => {
                    failure.get_or_insert(error);
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        // The 0xB0 goes first; the save parts and the exit byte follow it.
        let mut frames = vec![Frame::Packet(terminated())];
        if let Some(save) = session.io.terminal_save(parts, 2) {
            if !save.is_empty() {
                session.io.drain_after_save();
            }
            frames.extend(save);
        } else if session.io.native_d2r {
            session.close(false);
            continue;
        } else {
            failure.get_or_insert(io::Error::other("save exceeds one terminal write"));
        }
        frames.push(Frame::Packet(exit_successful()));
        session.write_terminal(Terminal::Disconnect(DepartureCause::Other), frames);
        if loaded && session.io.native_d2r && matches!(session.phase, Phase::Writing { .. }) {
            application.native_save_queued(session.peer, NativeSaveDelivery::Buffered);
        }
    }
    failure.map_or(Ok(()), Err)
}

fn retire_realm(
    application: &mut dyn MultiPeerApplication,
    peer: Peer,
    drain: &mut Drain,
    stop: &StopHandle,
) {
    if let Err(error) = application.retire(peer) {
        drain.fail(error, stop);
    }
}

impl Session<'_> {
    fn active(&self) -> bool {
        matches!(self.phase, Phase::Active)
    }

    fn joining(&self) -> bool {
        matches!(self.phase, Phase::Joining(_) | Phase::JoinParked)
    }

    fn save(&mut self, application: &mut dyn MultiPeerApplication) -> io::Result<()> {
        if std::mem::take(&mut self.loaded) {
            application.save(self.peer)?;
        }
        Ok(())
    }

    fn save_on_cleanup(&mut self, application: &mut dyn MultiPeerApplication) -> io::Result<()> {
        if std::mem::take(&mut self.loaded) {
            application.save_on_cleanup(self.peer)?;
        }
        Ok(())
    }

    #[track_caller]
    fn close(&mut self, broadcast: bool) {
        self.close_with_cause(broadcast, DepartureCause::Other);
    }

    /// Every session end names its call site on stderr: several ends (a saturated reply
    /// frame, deferred output past the reply bound, a rejected input) send no packet first.
    #[track_caller]
    fn close_with_cause(&mut self, broadcast: bool, cause: DepartureCause) {
        if !matches!(self.phase, Phase::Closing { .. }) {
            eprintln!("session {} closes ({cause:?}) at {}", self.peer.connection.0, std::panic::Location::caller());
        }
        self.phase = Phase::Closing { broadcast, cause };
        self.io.close();
    }

    /// Build before cleanup removes the owner. The checkpoint shares the terminal
    /// job so a concurrent stop cannot discard it while still sending success.
    fn final_stash(&mut self, application: &mut dyn MultiPeerApplication) -> Option<Vec<Frame>> {
        if !self.io.shared_stash || !self.loaded {
            return Some(Vec::new());
        }
        match application.stash_output(self.peer, true) {
            Ok(batch) if !batch.is_empty() => return Some(vec![Frame::Stash(batch)]),
            Ok(_) => eprintln!("peer {:?}: missing final shared checkpoint", self.peer.connection),
            Err(error) => eprintln!("peer {:?}: final shared checkpoint failed: {error}", self.peer.connection),
        }
        self.close(false);
        None
    }

    fn stop_notice(&mut self, application: &mut dyn MultiPeerApplication) {
        if let Some(mut frames) = self.final_stash(application) {
            frames.push(Frame::Packet(terminated()));
            self.write_terminal(Terminal::StopNotice, frames);
        }
    }

    fn write_terminal(&mut self, step: Terminal, frames: Vec<Frame>) {
        self.write_terminal_with_receipts(step, frames, Vec::new());
    }

    fn write_terminal_with_receipts(
        &mut self,
        step: Terminal,
        frames: Vec<Frame>,
        receipts: Vec<mpsc::Sender<()>>,
    ) {
        self.leave_requested |= matches!(step, Terminal::Leave);
        let after_readiness = matches!(step, Terminal::StopBeforeLoad)
            || (matches!(step, Terminal::Disconnect(_)) && self.joining());
        if let Some(ack) = self.io.terminal(frames, after_readiness, receipts) {
            self.phase = Phase::Writing { step, ack };
        } else {
            self.close_with_cause(false, step.disconnect_cause());
        }
    }

    fn stop_before_load(&mut self) {
        self.write_terminal(
            Terminal::StopBeforeLoad,
            vec![
                Frame::Packet(terminated()),
                Frame::Packet(exit_successful()),
            ],
        );
    }

    fn check_joining_watchdog(&mut self, now: u64) -> bool {
        let Phase::Joining(deadline) = self.phase else {
            return false;
        };
        if Instant::now() >= deadline {
            self.close(false);
        } else if self.idle.termination(now).is_some() {
            let registered = self.io.readiness_written();
            self.write_terminal(
                Terminal::Disconnect(DepartureCause::Other),
                vec![Frame::Packet(terminated())],
            );
            return registered;
        }
        false
    }

    /// A drain before JoinAct would run these requests against a roomless player. Those effects
    /// are unimplemented here, so discard the requests before application dispatch.
    fn discard_roomless_requests(&mut self) {
        // Keep requests behind a parked JoinAct because the join precedes the next drain.
        if matches!(self.phase, Phase::Joining(_)) {
            self.held.clear();
        }
    }

    fn dispatch_setup_pongs(&mut self) {
        if let Phase::Joining(deadline) = self.phase
            && self.setup_pongs != 0
            && !self
                .io
                .send_setup_pongs(std::mem::take(&mut self.setup_pongs), deadline)
        {
            self.close(false);
        }
    }

    /// JoinAct: run the join now, or park it while the application's game is not ready.
    fn join_act(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        stop: &StopHandle,
    ) -> io::Result<()> {
        if !stop.is_requested() && application.join_act_pending(self.peer)? {
            self.phase = Phase::JoinParked;
            return Ok(());
        }
        self.join(application, stop)
    }

    /// A parked JoinAct runs once the application's game is ready. A stop first ends the
    /// session as one stopped before its load.
    fn service_parked(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        stop: &StopHandle,
    ) -> io::Result<()> {
        if stop.is_requested() {
            self.stop_before_load();
            return Ok(());
        }
        // A closed socket removes the client regardless of join state. Cancel any parked
        // JoinAct before it can load.
        if self.io.input_has_ended() || self.io.socket_ended() || self.io.writer_has_ended() {
            self.close(false);
            return Ok(());
        }
        if application.join_act_pending(self.peer)? {
            return Ok(());
        }
        self.join(application, stop)
    }

    fn join(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        stop: &StopHandle,
    ) -> io::Result<()> {
        // A stop can arrive while checking the world or act, including on a parked
        // retry. Leave the client on the open game's shutdown list without a player.
        if stop.is_requested() && application.stop_ends_open_game() {
            return Ok(());
        }
        let bootstrap = application.load(self.peer)?;
        if let ApplicationLoad::Refused(error) = bootstrap {
            self.write_terminal(
                Terminal::CloseAfterWrite,
                vec![Frame::Packet(ServerMessage::SystemError(error))],
            );
            return Ok(());
        }
        self.loaded = true;
        // Finish placing a loaded open-game player before shutdown takes its snapshot.
        // The frame loop admits the player even on stop, but skips the gameplay tick.
        if stop.is_requested() && !application.stop_ends_open_game() {
            self.stop_notice(application);
        } else if let Some((mut client, priming_at)) = application.egress_client(self.peer) {
            client.registration = self.registration;
            self.queue_active_pongs = application.queue_active_pongs(self.peer);
            let bootstrap = match bootstrap {
                ApplicationLoad::Ready(packets)
                | ApplicationLoad::ReadyGrouped(packets)
                | ApplicationLoad::ReadyQueued(packets) => packets,
                ApplicationLoad::Refused(_) => unreachable!("refusal handled above"),
            };
            self.egress = Some(SessionEgress::Admitting {
                client: Box::new(client),
                bootstrap,
                priming_at,
            });
            self.phase = Phase::Active;
        } else {
            self.queue_active_pongs = application.queue_active_pongs(self.peer);
            if self.io.bootstrap(bootstrap, self.queue_active_pongs) {
                self.phase = Phase::Active;
            } else {
                self.close(false);
            }
        }
        Ok(())
    }

    fn service_joining(
        &mut self,
        deadline: Instant,
        application: &mut dyn MultiPeerApplication,
        stop: &StopHandle,
    ) -> io::Result<()> {
        for _ in 0..FRAME_INPUTS {
            if stop.is_requested() {
                self.stop_before_load();
                break;
            }
            if Instant::now() >= deadline {
                self.close(false);
                break;
            }
            match self.io.try_input() {
                Input::SetupTurn(turn) => {
                    if self.setup_pongs + turn.pongs > MAX_REPLIES_PER_PEER {
                        self.close(false);
                        break;
                    }
                    self.setup_pongs += turn.pongs;
                    if turn.force_disconnect {
                        self.idle.request_disconnect();
                    }
                    if let Some((received_at, count)) = turn.pings {
                        self.idle.observe_pings(received_at, count);
                    }
                    if turn.join_act {
                        if let Some(snapshot) = turn.stash_upload
                            && let Err(error) = application.receive_stash_upload(self.peer, snapshot)
                        {
                            eprintln!("peer {:?}: shared upload failed: {error}", self.peer.connection);
                            self.close(false);
                            break;
                        }
                        if let Some(upload) = turn.d2r_upload
                            && !application.receive_d2r_upload(self.peer, upload.received())?
                        {
                            self.close(false);
                            break;
                        }
                        return self.join_act(application, stop);
                    }
                }
                Input::Packet(peer::Packet {
                    message: ClientMessage::Move(MoveCommand::Ping { .. }),
                    received_at,
                    ..
                }) => self.idle.observe_ping(received_at),
                Input::Packet(peer::Packet {
                    message: ClientMessage::JoinAct(_),
                    ..
                }) => {
                    return self.join_act(application, stop);
                }
                Input::Packet(peer::Packet {
                    message: ClientMessage::Disconnect(_),
                    ..
                }) => {}
                // A direct client sends its character before it joins the act.
                Input::Packet(peer::Packet {
                    message: ClientMessage::SaveUpload(upload),
                    ..
                }) => {
                    if !application.receive_save_upload(self.peer, &upload)? {
                        self.close(false);
                        break;
                    }
                }
                // An admitted client's in-game packet stamps its activity (see in_game_dispatch)
                // and waits in the gameplay queue behind this pass's setup requests.
                Input::Packet(packet) if packet.message.opcode() < FIRST_SETUP_ID => {
                    self.idle
                        .refresh_for_command(&packet.message, || packet.received_at);
                    if self.held.len() == FRAME_INPUTS {
                        self.close(false);
                        break;
                    }
                    self.held.push(packet);
                }
                Input::Stamp(received_at, _) => self.idle.refresh(received_at),
                Input::Pending => break,
                Input::Closed
                | Input::Packet(_)
                | Input::Stash(..)
                | Input::DifficultyScaling(..)
                | Input::ModMessage(..) => {
                    self.close(false);
                    break;
                }
            }
            if !self.idle.disconnect_requested() {
                break;
            }
        }
        Ok(())
    }

    fn service(
        &mut self,
        application: &mut dyn MultiPeerApplication,
        stop: &StopHandle,
    ) -> io::Result<()> {
        match &self.phase {
            Phase::Joining(deadline) => self.service_joining(*deadline, application, stop)?,
            Phase::JoinParked => self.service_parked(application, stop)?,
            // An open game's stop waits for the next pass, which ends the game for everyone.
            Phase::Active if stop.is_requested() && !application.stop_ends_open_game() => {
                self.stop_notice(application);
            }
            Phase::Writing { step, ack } => match ack.try_recv() {
                Ok(()) => match step {
                    // A failed leave save ends only this session: the game goes on and the
                    // departure retires as an unfinished leave.
                    Terminal::Leave => match self.save_on_cleanup(application) {
                        Ok(()) => self.close_with_cause(false, DepartureCause::Graceful),
                        Err(error) => {
                            eprintln!("live world: the leave save failed, the game goes on: {error}");
                            self.close_with_cause(false, DepartureCause::Other);
                        }
                    },
                    Terminal::StopNotice => {
                        self.save(application)?;
                        self.write_terminal(
                            Terminal::StopExit,
                            vec![Frame::Packet(exit_successful())],
                        );
                    }
                    Terminal::StopBeforeLoad | Terminal::StopExit => self.close(true),
                    Terminal::Disconnect(cause) => self.close_with_cause(false, *cause),
                    Terminal::CloseAfterWrite => self.close(false),
                },
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.close_with_cause(false, step.disconnect_cause());
                }
            },
            Phase::Active | Phase::Closing { .. } => {}
        }
        Ok(())
    }

    fn take_pongs(&mut self) -> Vec<ServerMessage> {
        let setup = std::mem::take(&mut self.setup_pongs);
        let active = std::mem::take(&mut self.active_pongs);
        vec![pong(); setup + active]
    }

    fn pongs_pending(&self) -> bool {
        self.setup_pongs != 0 || self.active_pongs != 0
    }

    /// The host chose the idle disconnect (`DepartureCause::Watchdog`) for this session.
    fn watchdog_selected(&self) -> bool {
        matches!(
            self.phase,
            Phase::Writing {
                step: Terminal::Disconnect(DepartureCause::Watchdog),
                ..
            } | Phase::Closing {
                cause: DepartureCause::Watchdog,
                ..
            }
        )
    }

    fn ready_observer(&self) -> bool {
        self.active()
            && matches!(self.load_complete, OwnerLoadComplete::Written)
            && !self.io.input_has_ended()
            && !self.io.handler.is_finished()
    }

    fn send_ready_output(
        &mut self,
        output: impl Into<ReadyOutput>,
        application: &mut dyn MultiPeerApplication,
    ) -> bool {
        let output = output.into();
        let optional = output
            .messages
            .iter()
            .all(|message| !application.can_defer_ready_observation(message));
        let observation_written = if optional {
            None
        } else {
            application.ready_output_receipt(self.peer, &output.messages)
        };
        let (written, receipt) = mpsc::channel();
        match self
            .io
            .send_observations(output, written, observation_written)
        {
            Ok(()) => {
                self.movement.latest_write = Some(receipt);
                true
            }
            Err(WriterQueueError::Full) if optional => true,
            Err(_) => false,
        }
    }

    fn dispatch(
        &mut self,
        packets: Vec<ServerMessage>,
        due: bool,
        application: &dyn MultiPeerApplication,
    ) {
        let mut queued = if due { self.take_pongs() } else { Vec::new() };
        let (written, latest_write) = if due
            && matches!(self.load_complete, OwnerLoadComplete::Unsent)
            && application.owner_ready_for_load_complete(self.peer)
        {
            queued.push(ServerMessage::LoadComplete(s2c::LoadComplete {}));
            let (written, receipt) = mpsc::channel();
            self.load_complete = OwnerLoadComplete::Pending(receipt);
            (Some(written), None)
        } else if !matches!(self.load_complete, OwnerLoadComplete::Unsent)
            && !(packets.is_empty() && queued.is_empty())
        {
            let (written, receipt) = mpsc::channel();
            (Some(written), Some(receipt))
        } else {
            (None, None)
        };
        if !(packets.is_empty() && queued.is_empty()) {
            if self.io.send(packets, queued, written) {
                // The newest admitted write covers all earlier jobs in this FIFO.
                if let Some(receipt) = latest_write {
                    self.movement.latest_write = Some(receipt);
                }
            } else {
                self.close(false);
            }
        }
    }

    fn dispatch_ready_output(
        &mut self,
        output: impl Into<ReadyOutput>,
        has_correction: bool,
        application: &mut dyn MultiPeerApplication,
    ) {
        let ReadyOutput {
            mut messages,
            position,
        } = output.into();
        let pongs_pending = self.pongs_pending();
        let position = position.filter(|position| {
            position.recipient == self.peer
                && !pongs_pending
                && !has_correction
                && self.movement.deferred_output.is_empty()
                && self.ready_observer()
        });
        let deferred = &mut self.movement.deferred_output;
        if pongs_pending && (has_correction || !deferred.is_empty()) {
            // Hold the observations that follow a correction behind the same Pong.
            messages.retain(|message| application.can_defer_ready_observation(message));
            if deferred.len() + messages.len() > MAX_REPLIES_PER_PEER {
                self.close(false);
            } else {
                deferred.extend(messages);
            }
            return;
        }
        let earlier = std::mem::take(deferred);
        for batch in [earlier.into(), ReadyOutput { messages, position }] {
            if !batch.messages.is_empty() && !self.send_ready_output(batch, application) {
                self.close(false);
                return;
            }
        }
    }

    fn advance_ready_owner(
        &mut self,
        frame: u32,
        inputs: &[PeerInput],
        application: &mut dyn MultiPeerApplication,
        stop: &StopHandle,
    ) -> Vec<PeerReply> {
        if stop.is_requested() || self.io.input_has_ended() || self.io.handler.is_finished() {
            return Vec::new();
        }
        let mut current = Vec::new();
        let mut corrections = Vec::new();
        for input in inputs
            .iter()
            .filter(|input| input.peer == self.peer && input.load_complete_written)
        {
            if let Err(correction) =
                application.admit_ready_owner_command(self.peer, frame, &input.message)
            {
                if let Some(packet) = correction {
                    corrections.push(PeerReply {
                        to: self.peer.connection,
                        message: ServerMessage::Reassign(packet),
                    });
                }
                continue;
            }

            match input.message {
                ClientMessage::Move(MoveCommand::Walk(point))
                    if !application.uses_ordinary_walk_timer(self.peer) =>
                {
                    current.push(ReadyOwnerWalk::Point(point));
                }
                ClientMessage::Move(MoveCommand::WalkToUnit { unit_type, unit_id }) => {
                    if let Some(publication) =
                        application.bind_ready_walk_target(self.peer, frame, unit_type, unit_id)
                    {
                        current.push(ReadyOwnerWalk::Target {
                            unit_type,
                            unit_id,
                            publication,
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(receipt) = &self.movement.latest_write
            && receipt.try_recv().is_ok()
        {
            self.movement.latest_write = None;
        }
        // A Pong receipt cannot cover an earlier batch that has yet to reach the writer.
        let output_complete = self.movement.latest_write.is_none()
            && self.movement.deferred_output.is_empty()
            && !self.pongs_pending();
        // A slow writer pauses this route. Remember commands, but never bank quiet steps.
        let step = output_complete.then(|| {
            self.movement
                .walks
                .pop_front()
                .unwrap_or_else(|| std::mem::take(&mut current))
        });
        if !current.is_empty() {
            let retained: usize = self.movement.walks.iter().map(Vec::len).sum();
            if retained + current.len() > FRAME_INPUTS {
                self.close(false);
                return Vec::new();
            }
            self.movement.walks.push_back(current);
        }
        if let Some(walks) = step
            && !stop.is_requested()
            && !self.io.input_has_ended()
            && !self.io.handler.is_finished()
        {
            application.advance_bound_ready_owner(self.peer, frame, &walks);
        }
        corrections
    }

    fn collect_inputs(
        &mut self,
        inputs: &mut Vec<PeerInput>,
        undecoded: &mut Vec<u8>,
        overhead_requires_load_complete: bool,
        policy: InputBatch,
    ) -> Option<Departure> {
        #[cfg(feature = "test-support")]
        let batch = if policy == InputBatch::Deferred {
            None
        } else {
            queued_leave::pause(&self.io, inputs.len())
        };
        let mut dispatch = |packet: peer::Packet| {
            if overhead_requires_load_complete
                && !packet.load_complete_written
                && matches!(&packet.message, ClientMessage::OverheadMessage(_))
            {
                return;
            }
            inputs.push(PeerInput {
                peer: self.peer,
                message: packet.message,
                frame: packet.frame,
                load_complete_written: packet.load_complete_written,
            });
        };
        if policy != InputBatch::Deferred {
            // Requests held behind JoinAct were stamped when they were read.
            let mut held = std::mem::take(&mut self.held).into_iter();
            while let Some(packet) = held.next() {
                let last = policy.ends_batch(&packet.message);
                dispatch(packet);
                if last {
                    self.held.extend(held);
                    return None;
                }
            }
        }
        let mut stash = None;
        let mut difficulty_scaling = None;
        let mut mod_messages = Vec::new();
        let departure = drain_active_inputs(
            policy,
            &mut self.deferred_inputs,
            &mut self.idle,
            self.queue_active_pongs.then_some(&mut self.active_pongs),
            || self.io.try_input(),
            undecoded,
            &mut stash,
            &mut difficulty_scaling,
            &mut mod_messages,
            dispatch,
        );
        self.io.pending_stash = stash;
        self.io.pending_difficulty_scaling = difficulty_scaling;
        self.io.pending_mod_messages = mod_messages;
        #[cfg(feature = "test-support")]
        if matches!(departure, Some(Departure::Leave))
            && let Some((start, report)) = batch
        {
            let commands = inputs[start..].iter().map(|input| input.message.clone()).collect();
            report.send(commands).unwrap();
        }
        if departure.is_some() || policy == InputBatch::Deferred {
            return departure;
        }
        // Sample after the drain so a completed 04 can enable this frame's observations.
        // Each input's writer stamp remains independent of when this receipt is sampled.
        if let OwnerLoadComplete::Pending(receipt) = &self.load_complete
            && receipt.try_recv().is_ok()
        {
            self.load_complete = OwnerLoadComplete::Written;
        }
        None
    }
}

fn drain_active_inputs(
    policy: InputBatch,
    deferred: &mut VecDeque<Input>,
    idle: &mut IdleWatchdog,
    mut pongs: Option<&mut usize>,
    mut read: impl FnMut() -> Input,
    undecoded: &mut Vec<u8>,
    stash: &mut Option<d2_gs::stash::Request>,
    difficulty_scaling: &mut Option<Option<u8>>,
    mod_messages: &mut Vec<(u16, Vec<u8>)>,
    mut dispatch: impl FnMut(peer::Packet),
) -> Option<Departure> {
    for _ in 0..FRAME_INPUTS {
        // Account for activity exactly once, in receive order. Replaying a held command
        // must not move the watchdog back behind a newer heartbeat.
        let held = if policy == InputBatch::Deferred {
            None
        } else {
            deferred.pop_front()
        };
        let fresh = held.is_none();
        let input = held.unwrap_or_else(&mut read);
        match &input {
            Input::Pending => break,
            // The reader keeps returning Closed after its last packet.
            Input::Closed if policy == InputBatch::Deferred => break,
            Input::Closed => return Some(Departure::ReadClosed),
            Input::SetupTurn(_) => return Some(Departure::Rejected),
            Input::Packet(peer::Packet {
                message: ClientMessage::Move(MoveCommand::Ping { .. }),
                received_at,
                ..
            }) => {
                idle.observe_ping(*received_at);
                if let Some(count) = pongs.as_deref_mut() {
                    if *count == MAX_REPLIES_PER_PEER {
                        return Some(Departure::Rejected);
                    }
                    *count += 1;
                }
                continue;
            }
            Input::Packet(packet) if fresh => {
                idle.refresh_for_command(&packet.message, || packet.received_at);
            }
            Input::Stamp(received_at, _)
            | Input::Stash(received_at, _)
            | Input::DifficultyScaling(received_at, _)
            | Input::ModMessage(received_at, ..)
                if fresh =>
            {
                idle.refresh(*received_at);
            }
            _ => {}
        }
        if policy == InputBatch::Deferred {
            if deferred.len() == FRAME_INPUTS {
                return Some(Departure::Rejected);
            }
            deferred.push_back(input);
            continue;
        }
        // Stop here so later commands cannot pass the post-advance request.
        if let Input::Stash(_, request) = input {
            *stash = Some(request);
            break;
        }
        if let Input::DifficultyScaling(_, custom) = input {
            *difficulty_scaling = Some(custom);
            continue;
        }
        if let Input::ModMessage(_, channel_id, payload) = input {
            mod_messages.push((channel_id, payload));
            continue;
        }
        if let Input::Stamp(_, id) = input {
            undecoded.push(id);
        } else if let Input::Packet(packet) = input {
            match packet.message {
                ClientMessage::EndGame(_) => return Some(Departure::Leave),
                ClientMessage::RequestDisconnect(_) => idle.request_disconnect(),
                ClientMessage::JoinGame(_) | ClientMessage::JoinAct(_) => {
                    return Some(Departure::Rejected);
                }
                _ => {
                    let last = policy.ends_batch(&packet.message);
                    dispatch(packet);
                    if last {
                        break;
                    }
                }
            }
        }
    }
    None
}

fn poll_normal_dispatch(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    dispatch: &mut NormalDispatchGate,
    now: u64,
) -> bool {
    if !dispatch.poll(now as u32) {
        return false;
    }
    for session in sessions.values_mut() {
        session.dispatch_setup_pongs();
    }
    true
}

fn advance_joining_frame(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    elapsed_millis: &dyn Fn() -> u64,
    stop: &StopHandle,
    dispatch: &mut NormalDispatchGate,
) {
    if stop.is_requested() {
        return;
    }
    let now = elapsed_millis();
    for session in sessions.values_mut() {
        session.discard_roomless_requests();
        session.check_joining_watchdog(now);
    }
    if !stop.is_requested() {
        poll_normal_dispatch(sessions, dispatch, elapsed_millis());
    }
}

#[cfg(test)]
fn advance_frame(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    frame: u32,
    elapsed_millis: &dyn Fn() -> u64,
    stop: &StopHandle,
    dispatch: &mut NormalDispatchGate,
) -> io::Result<Vec<u8>> {
    advance_frame_with(
        sessions,
        application,
        frame,
        elapsed_millis,
        stop,
        dispatch,
        None,
    )
}

/// Add JoinAct loads to the egress game and drop clients whose session left the active phase.
/// The egress game lives as long as the hosted game.
fn sync_egress_game(
    egress: &mut Option<egress_game::EgressGame>,
    game_frame: u32,
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    drain: &mut Drain,
    stop: &StopHandle,
) {
    if let Some(game) = egress {
        let gone: Vec<_> = game
            .members()
            .iter()
            .copied()
            .filter(|id| {
                !sessions
                    .get(id)
                    .is_some_and(|session| session.active() && session.egress.is_some())
            })
            .collect();
        for id in gone {
            game.remove(application, id);
        }
    }
    for session in sessions.values_mut() {
        if !matches!(session.egress, Some(SessionEgress::Admitting { .. })) {
            continue;
        }
        let Some(SessionEgress::Admitting {
            client,
            bootstrap,
            priming_at,
        }) = session.egress.take()
        else {
            unreachable!()
        };
        let game = egress.get_or_insert_with(|| {
            if application.owns_egress_game() {
                egress_game::EgressGame::live(game_frame)
            } else {
                egress_game::EgressGame::new(game_frame)
            }
        });
        match game.admit(application, session.peer, *client, &bootstrap, priming_at) {
            Ok(()) => session.egress = Some(SessionEgress::Bootstrap),
            Err(AdmitError::Rejected(error)) => {
                eprintln!("live world: peer {:?} turned away: {error}", session.peer.connection);
                // The player never entered, so the stored save stays as it is.
                session.loaded = false;
                session.close(false);
            }
            Err(AdmitError::Host(error)) => {
                session.close(false);
                drain.fail(error, stop);
            }
        }
    }
}

impl Session<'_> {
    fn egress_member(&self) -> bool {
        matches!(
            self.egress,
            Some(SessionEgress::Bootstrap | SessionEgress::Live)
        )
    }

    /// Close without 0xB0 when the socket has stopped accepting writes.
    fn disconnect_after_failed_sends(&mut self, game: &mut egress_game::EgressGame) {
        game.set_departure(
            self.peer.connection,
            LiveDeparture::Disconnected(DISCONNECT_TIMED_OUT),
        );
        self.close(false);
    }

    /// Publish the timeout and removal before the next client's flush. The application
    /// retains the departing character's save until the writer retires.
    fn disconnect_during_flush(
        &mut self,
        game: &mut egress_game::EgressGame,
        application: &mut dyn MultiPeerApplication,
    ) {
        self.disconnect_after_failed_sends(game);
        game.remove(application, self.peer.connection);
    }

    /// Send an open host's save before termination, then flush pending output and the two
    /// state commands without status updates. Both client and quest exits use this path.
    fn leave_egress(
        &mut self,
        game: &mut egress_game::EgressGame,
        application: &mut dyn MultiPeerApplication,
        departure: LiveDeparture,
        mut queued: Vec<ServerMessage>,
    ) -> io::Result<()> {
        let id = self.peer.connection;
        game.set_departure(id, departure);
        queued.extend(graceful_leave_tail());
        game.queue(application, id, &queued);
        if self.io.shared_stash {
            self.leave_requested = true;
            let Some(mut frames) = self.final_stash(application) else {
                game.set_departure(id, LiveDeparture::Dropped);
                game.remove(application, id);
                return Ok(());
            };
            let (nodes, receipts) = game.flush(application, id, false);
            game.remove(application, id);
            self.io.drain_after_save();
            frames.push(Frame::Packet(terminated()));
            frames.extend(nodes.into_iter().map(Frame::QueuedGroup));
            self.write_terminal_with_receipts(Terminal::Leave, frames, receipts);
            return Ok(());
        }
        let parts = match application.leave_save_parts(self.peer) {
            Ok(parts) if !self.io.native_d2r || !parts.is_empty() => parts,
            Err(error) if !self.io.native_d2r => return Err(error),
            failure => {
                if let Err(error) = failure {
                    eprintln!("peer {id:?}: leave save failed: {error}");
                }
                game.set_departure(id, LiveDeparture::Dropped);
                game.remove(application, id);
                self.leave_requested = true;
                self.close(false);
                return Ok(());
            }
        };
        let (nodes, receipts) = game.flush(application, id, false);
        game.remove(application, id);

        // A stop skips ordinary writes and won't save a peer already leaving. Keep the
        // entire save, termination and queued tail under one terminal acknowledgement.
        let Some(mut frames) = self.io.terminal_save(parts, 1 + nodes.len()) else {
            self.leave_requested = true;
            self.close(false);
            return Ok(());
        };
        if !frames.is_empty() {
            self.io.drain_after_save();
        }
        frames.push(Frame::Packet(terminated()));
        frames.extend(nodes.into_iter().map(Frame::QueuedGroup));
        self.write_terminal_with_receipts(Terminal::Leave, frames, receipts);
        if self.io.native_d2r && matches!(self.phase, Phase::Writing { .. }) {
            application.native_save_queued(self.peer, NativeSaveDelivery::Buffered);
        }
        Ok(())
    }

    fn flush_egress(
        &mut self,
        game: &mut egress_game::EgressGame,
        application: &mut dyn MultiPeerApplication,
    ) {
        // A blocked socket leaves the node with the writer for retry. Count every flush that
        // still finds the bytes refused and disconnect on the third consecutive failure. A full
        // send buffer of unwritten bytes also counts as a failed send.
        let refused_flushes = self.io.count_refused_flush();
        if refused_flushes >= crate::egress::flush::MAX_FAILED_SENDS {
            eprintln!(
                "peer {:?}: the socket refused three consecutive flushes, {} bytes unwritten",
                self.peer.connection,
                self.io.backlog()
            );
            self.disconnect_during_flush(game, application);
            return;
        }
        let full = refused_flushes > 0 || self.io.backlog() >= peer::SOCKET_SEND_BUFFER_BYTES;
        // An open host sends one pending save part directly ahead of the queued nodes.
        let mut direct = Vec::new();
        if !self.io.shared_stash && application.flush_save_part(self.peer, &mut |part| {
            if full {
                return false;
            }
            direct.push(ServerMessage::SavePart(part.clone()));
            true
        }) {
            eprintln!(
                "peer {:?}: third consecutive failed send on a save part, {} bytes unwritten",
                self.peer.connection,
                self.io.backlog()
            );
            self.disconnect_during_flush(game, application);
            return;
        }
        if !direct.is_empty() {
            if self.io.send_direct(direct).is_err() {
                self.close(false);
                return;
            }
            if self.io.native_d2r {
                application.native_save_queued(self.peer, NativeSaveDelivery::Buffered);
            }
        }
        let mut nodes = Vec::new();
        let mut send = |bytes: &[u8]| {
            if full {
                return 0;
            }
            nodes.push(bytes.to_vec());
            bytes.len().max(1)
        };
        let (outcome, mut receipts) =
            game.flush_with(application, self.peer.connection, true, &mut send);
        if outcome.disconnect {
            eprintln!(
                "peer {:?}: three consecutive failed sends, {} bytes unwritten",
                self.peer.connection,
                self.io.backlog()
            );
            self.disconnect_during_flush(game, application);
            return;
        }
        if full {
            return;
        }
        match self.egress {
            Some(SessionEgress::Bootstrap) => {
                if self.io.bootstrap_flushed(
                    nodes,
                    self.queue_active_pongs,
                    outcome.load_complete,
                    receipts,
                ) {
                    self.egress = Some(SessionEgress::Live);
                } else {
                    self.close(false);
                }
            }
            Some(SessionEgress::Live) if !nodes.is_empty() => {
                let (written, receipt) = mpsc::channel();
                receipts.push(written);
                if self
                    .io
                    .send_flushed(nodes, receipts, outcome.load_complete)
                    .is_ok()
                {
                    self.movement.latest_write = Some(receipt);
                } else {
                    self.close(false);
                }
            }
            _ => {}
        }
    }
}

/// `pack_observations` as queued messages: a resident clear position frames the batch.
fn egress_observations(
    mut messages: Vec<ServerMessage>,
    position: Option<ResidentClearPosition>,
) -> Vec<ServerMessage> {
    let Some(position) = position else {
        return messages;
    };
    if messages.iter().any(|message| {
        matches!(message, ServerMessage::Motion(ServerMotion::UnitUpdates(units))
            if units.iter().any(|unit| unit.unit_type == position.position.unit_type
                && unit.unit_id == position.position.unit_id))
    }) {
        return messages;
    }
    messages.insert(0, ServerMessage::EndState(position.clear));
    messages.push(ServerMessage::Motion(ServerMotion::UnitUpdates(vec![
        position.position,
    ])));
    messages
}

/// Run `advance_frame` with the egress game and its current frame number.
fn advance_frame_with(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    frame: u32,
    elapsed_millis: &dyn Fn() -> u64,
    stop: &StopHandle,
    dispatch: &mut NormalDispatchGate,
    mut egress: Option<(&mut egress_game::EgressGame, u32)>,
) -> io::Result<Vec<u8>> {
    application.frame_started(
        frame,
        &mut sessions
            .values()
            .filter(|session| session.active())
            .map(|session| session.peer),
    );
    for session in sessions.values_mut() {
        session.discard_roomless_requests();
    }
    let mut inputs = Vec::new();
    let mut undecoded = Vec::new();
    let mut departures = BTreeMap::new();
    let overhead_requires_load_complete = application.overhead_requires_load_complete();
    for session in sessions.values_mut().filter(|session| session.active()) {
        if let Some(departure) = session.collect_inputs(
            &mut inputs,
            &mut undecoded,
            overhead_requires_load_complete,
            application.input_batch(session.peer),
        ) {
            departures.insert(session.peer.connection, departure);
        }
    }
    // Refresh game activity on dispatch before the leave filter drops pending binds. Even a
    // sized frame rejected by the typed codec reaches a status-only handler.
    let dispatched: Vec<u8> = inputs
        .iter()
        .map(|input| input.message.opcode())
        .chain(undecoded)
        .collect();
    if !departures.is_empty() && application.leave_precedes_pending_hotkeys() {
        inputs.retain(|input| {
            !matches!(
                departures.get(&input.peer.connection),
                Some(Departure::Leave)
            ) || !is_intrinsic_hotkey_bind(&input.message)
        });
    }
    let mut addressed: BTreeMap<ConnectionId, Vec<ServerMessage>> = BTreeMap::new();
    let mut saturated = Vec::new();
    let advance = crate::stall_profile::span("advance");
    for session in sessions.values_mut().filter(|s| s.active() && s.loaded) {
        if let Some(custom) = session.io.pending_difficulty_scaling.take() {
            application.difficulty_scaling_request(session.peer, custom)?;
        }
        for (channel_id, payload) in session.io.pending_mod_messages.drain(..) {
            application.mod_message_request(session.peer, channel_id, payload)?;
        }
    }
    if crate::mods::has_any_c2s_packet_hooks() {
        let mut filtered = Vec::with_capacity(inputs.len());
        for mut input in inputs {
            let Some(&op) = input.frame.first() else {
                filtered.push(input);
                continue;
            };
            if !crate::mods::has_c2s_packet_hook(op) {
                filtered.push(input);
                continue;
            }
            let peer_id = application.peer_unit_id(input.peer);
            match crate::mods::intercept_c2s_frame(peer_id, &input.frame) {
                crate::mods::InterceptedPacket::Allow => filtered.push(input),
                crate::mods::InterceptedPacket::Block => {}
                crate::mods::InterceptedPacket::Modify(new_bytes) => {
                    match ClientMessage::decode(&new_bytes) {
                        Ok(new_msg) => {
                            input.message = new_msg;
                            input.frame = new_bytes;
                            filtered.push(input);
                        }
                        Err(err) => {
                            eprintln!(
                                "d2-mod: modified C2S 0x{op:02X} failed decode ({err}); keeping original"
                            );
                            filtered.push(input);
                        }
                    }
                }
            }
        }
        inputs = filtered;
    }
    let replies = application.advance_with_clock(frame, &inputs, elapsed_millis)?;
    drop(advance);
    for session in sessions.values_mut().filter(|s| s.active() && s.loaded && s.io.shared_stash) {
        let result = session.io.pending_stash.take()
            .map_or(Ok(()), |request| application.stash_request(session.peer, request))
            .and_then(|()| application.stash_output(session.peer, false));
        match result {
            Ok(batch) if batch.is_empty() => {}
            Ok(batch) => {
                if !session.io.send_stash(batch) {
                    session.close(false);
                }
            }
            Err(error) => {
                eprintln!("peer {:?}: shared session failed: {error}", session.peer.connection);
                session.close(false);
            }
        }
    }
    for reply in replies {
        if sessions.get(&reply.to).is_some_and(Session::active) {
            let packets = addressed.entry(reply.to).or_default();
            if packets.len() < MAX_REPLIES_PER_PEER {
                packets.push(reply.message);
            } else if !saturated.contains(&reply.to) {
                saturated.push(reply.to);
            }
        }
    }
    let mut disconnects = BTreeMap::new();
    for (peer, reason) in application.take_disconnect_requests() {
        disconnects.entry(peer.connection).or_insert((peer, reason));
    }
    let now = elapsed_millis();
    let mut watchdog_expiries = Vec::new();
    if !stop.is_requested() {
        watchdog_expiries.extend(
            sessions
                .values_mut()
                .filter_map(|session| session.check_joining_watchdog(now).then_some(session.peer)),
        );
    }
    let mut save_error = None;
    for session in sessions.values_mut().filter(|session| session.active()) {
        let id = session.peer.connection;
        let departure = departures.remove(&id);
        // A command disconnected the client while it ran: the event, the removal with its save,
        // then 0xB0. The client's queued output and its leave request go with it.
        if let Some((_, reason)) = disconnects
            .remove(&id)
            .filter(|(peer, _)| *peer == session.peer && !stop.is_requested())
        {
            addressed.remove(&id);
            if session.egress_member()
                && let Some((game, _)) = egress.as_mut()
            {
                game.set_departure(id, LiveDeparture::Disconnected(reason));
            }
            let Some(mut frames) = session.final_stash(application) else { continue };
            frames.push(Frame::Packet(terminated()));
            if let Err(error) = session.save_on_cleanup(application) {
                session.close_with_cause(false, DepartureCause::Disconnected(reason));
                save_error.get_or_insert(error);
                stop.request_stop();
            } else {
                session.write_terminal(Terminal::Disconnect(DepartureCause::Disconnected(reason)), frames);
            }
            continue;
        }
        if matches!(departure, Some(Departure::Leave))
            && session.egress_member()
            && let Some((game, _)) = egress.as_mut()
        {
            if saturated.contains(&id) {
                session.close(false);
                continue;
            }
            let mut queued = session.take_pongs();
            queued.extend(addressed.remove(&id).unwrap_or_default());
            session.leave_egress(game, application, LiveDeparture::Left, queued)?;
            continue;
        }
        if matches!(departure, Some(Departure::Leave)) {
            if saturated.contains(&id) {
                session.close(false);
                continue;
            }
            let Some(mut frames) = session.final_stash(application) else { continue };
            if session.io.shared_stash {
                session.io.drain_after_save();
            }
            frames.push(Frame::Packet(terminated()));
            let mut packets = addressed.remove(&id).unwrap_or_default();
            let pongs = session.take_pongs();
            let queue_replies = application.queue_graceful_leave_replies(session.peer);
            if queue_replies || !pongs.is_empty() {
                let queued_replies = if queue_replies {
                    std::mem::take(&mut packets)
                } else {
                    Vec::new()
                };
                let Ok(groups) = pack_graceful_leave_queue(pongs, queued_replies, packets.len())
                else {
                    session.close(false);
                    continue;
                };
                frames.extend(packets.into_iter().map(Frame::Packet));
                frames.extend(groups.into_iter().map(Frame::QueuedGroup));
            } else {
                frames.extend(packets.into_iter().map(Frame::Packet));
                frames.push(Frame::Group(Box::new(graceful_leave_tail())));
            }
            session.write_terminal(Terminal::Leave, frames);
            continue;
        }
        if stop.is_requested() {
            continue;
        }
        if matches!(departure, Some(Departure::Rejected)) || saturated.contains(&id) {
            session.close(false);
        } else if let Some(end) = session.idle.termination(now) {
            let checkpoint_survivors = session.loaded && departure.is_none();
            // Preserve the existing terminal path when a FIN or a client request
            // coincides with expiry. Only the host-owned idle selection adds a cause.
            let cause = if matches!(end, SessionEnd::TimedOut)
                && !session.idle.disconnect_requested()
                && checkpoint_survivors
                && session.ready_observer()
                && !session.io.writer_has_ended()
            {
                DepartureCause::Watchdog
            } else if matches!(end, SessionEnd::DisconnectRequested) && checkpoint_survivors {
                DepartureCause::Disconnected(DISCONNECT_TIMED_OUT)
            } else {
                DepartureCause::Other
            };
            // Idle and requested disconnects both use reason 0.
            if session.egress_member()
                && let Some((game, _)) = egress.as_mut()
            {
                game.set_departure(id, LiveDeparture::Disconnected(DISCONNECT_TIMED_OUT));
            }
            let Some(mut frames) = session.final_stash(application) else { continue };
            frames.push(Frame::Packet(terminated()));
            if let Err(error) = session.save(application) {
                session.close_with_cause(false, cause);
                save_error.get_or_insert(error);
                stop.request_stop();
            } else {
                session.write_terminal(Terminal::Disconnect(cause), frames);
                if checkpoint_survivors {
                    watchdog_expiries.push(session.peer);
                }
            }
        } else if matches!(departure, Some(Departure::ReadClosed))
            && session.io.send_timed_out()
            && session.egress_member()
            && let Some((game, _)) = egress.as_mut()
        {
            // A missed write deadline means the client stopped reading. Disconnect with reason
            // 0 and stop sending, as for repeated flush failures.
            addressed.remove(&id);
            session.disconnect_after_failed_sends(game);
        } else if matches!(departure, Some(Departure::ReadClosed)) {
            // A failed writer also closes the input channel. Only a reader cutoff
            // after admission can select the service's EOF reason here.
            if session.egress_member()
                && session.io.input_has_ended()
                && let Some((game, _)) = egress.as_mut()
                && let Some(reason) = application.live_eof_reason(session.peer)
            {
                game.default_departure(id, LiveDeparture::Disconnected(reason));
            }
            if let Some(packets) = addressed.remove(&id) {
                session.write_terminal(
                    Terminal::CloseAfterWrite,
                    packets.into_iter().map(Frame::Packet).collect(),
                );
            } else {
                session.close(false);
            }
        }
    }
    if let Some(error) = save_error {
        return Err(error);
    }
    if stop.is_requested() {
        return Ok(dispatched);
    }
    let checkpoints = crate::stall_profile::span("checkpoints");
    application.save_frame_checkpoints(
        frame,
        &mut sessions
            .values()
            .filter(|session| session.active())
            .map(|session| session.peer),
        &watchdog_expiries,
    )?;
    drop(checkpoints);
    if stop.is_requested() {
        return Ok(dispatched);
    }
    let dispatch_due = poll_normal_dispatch(sessions, dispatch, elapsed_millis());
    let mut normal_reply_counts = BTreeMap::new();
    let mut corrections = Vec::new();
    if let Some((game, game_frame)) = egress.as_mut() {
        // The ingress handlers queued their output and Pongs before the game frame.
        for session in sessions
            .values_mut()
            .filter(|session| session.active() && session.egress_member())
        {
            let id = session.peer.connection;
            let mut queued = session.take_pongs();
            let packets = addressed.remove(&id).unwrap_or_default();
            if !packets.is_empty() && matches!(session.load_complete, OwnerLoadComplete::Written)
            {
                normal_reply_counts.insert(id, packets.len());
            }
            queued.extend(packets);
            game.queue(application, id, &queued);
            if let Some(gold) = application.egress_gold(session.peer) {
                game.set_gold(id, gold);
            }
        }
        game.begin_frame(*game_frame);
    }
    for session in sessions.values_mut().filter(|session| session.active()) {
        let id = session.peer.connection;
        if !session.egress_member() {
            let packets = addressed.remove(&id).unwrap_or_default();
            if !packets.is_empty()
                && matches!(session.load_complete, OwnerLoadComplete::Written)
            {
                normal_reply_counts.insert(id, packets.len());
            }
            session.dispatch(packets, dispatch_due, application);
        }
        if matches!(session.load_complete, OwnerLoadComplete::Written) && session.active() {
            corrections.extend(session.advance_ready_owner(frame, &inputs, application, stop));
        }
    }
    if !stop.is_requested() {
        for session in sessions.values().filter(|session| session.ready_observer()) {
            application.tick_ready_owner(session.peer, frame);
        }
    }
    let mut room_output = BTreeMap::new();
    dispatch_observations_with(
        sessions,
        application,
        frame,
        corrections,
        &normal_reply_counts,
        stop,
        &mut room_output,
    );
    if let Some((game, _)) = egress
        && !stop.is_requested()
    {
        let peers: BTreeMap<_, _> = sessions
            .values()
            .map(|session| (session.peer.connection, session.peer))
            .collect();
        let game_frame = crate::stall_profile::span("game frame");
        let entered = game.finish_frame(
            application,
            &|application, id| {
                peers
                    .get(&id)
                    .is_some_and(|&peer| application.owner_ready_for_load_complete(peer))
            },
            room_output,
        )?;
        drop(game_frame);
        for id in entered {
            if let Some(session) = sessions.get_mut(&id) {
                // The owner observes from the next frame. The writer stamps input only
                // after the flush carrying the load-complete node reaches the socket.
                session.load_complete = OwnerLoadComplete::Written;
            }
        }
        // Saves the frame's quests sent in full go out before the frame's flush.
        let drains = application.take_save_file_drains()?;
        // Select against the quest's roster. Removing a failed seat first could redirect
        // its forced leave to the next healthy player.
        let quest_leave = application.take_quest_leave();
        // Check the whole batch before dispatch. A quest can request a second snapshot
        // of a peer that already had a pending return earlier in this frame.
        for session in sessions.values_mut().filter(|session| session.active()) {
            if application.native_save_failed(session.peer) {
                game.remove(application, session.peer.connection);
                session.close(false);
            }
        }
        for (peer, parts) in drains {
            if let Some(session) = sessions
                .get_mut(&peer.connection)
                .filter(|session| session.active() && session.peer == peer)
            {
                if session.io.shared_stash {
                    continue;
                }
                let bytes = parts.first().map_or(0, |part| part.save_size as usize);
                if session.io.send_quest_save(parts).is_err() {
                    session.close(false);
                } else if session.io.native_d2r {
                    application.native_save_queued(peer, NativeSaveDelivery::Quest(bytes));
                }
            }
        }
        if let Some(peer) = quest_leave
            && let Some(session) = sessions.get_mut(&peer.connection)
            && session.peer == peer
            && session.active()
            && session.egress_member()
        {
            session.leave_egress(game, application, LiveDeparture::Quest, Vec::new())?;
        }
        // Read path position and SP1 at flush time, after this frame's movement.
        for session in sessions
            .values()
            .filter(|session| session.active() && session.egress_member())
        {
            if let Some((position, target)) = application.egress_position(session.peer) {
                game.set_position(session.peer.connection, position, target);
            }
        }
        if dispatch_due {
            let _flush = crate::stall_profile::span("flush");
            // A failed send can unlink the current member. Keep visiting the remaining
            // clients in game-list order, including those just queued a departure notice.
            for id in game.members().to_vec() {
                if let Some(session) = sessions.get_mut(&id)
                    && session.active() && session.egress_member()
                {
                    session.flush_egress(game, application);
                }
            }
        }
    }
    for session in sessions.values_mut().filter(|s| s.active() && s.loaded) {
        if session.io.mod_protocol {
            let batch = application.take_mod_messages(session.peer);
            if !batch.is_empty() && !session.io.send_mod_messages(batch) {
                session.close(false);
                continue;
            }
        }
        let injected = application.take_injected_packets(session.peer);
        if !injected.is_empty() && !session.io.send_injected_packets(injected) {
            session.close(false);
        }
    }
    Ok(dispatched)
}

#[cfg(test)]
fn dispatch_observations(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    frame: u32,
    corrections: Vec<PeerReply>,
    normal_reply_counts: &BTreeMap<ConnectionId, usize>,
    stop: &StopHandle,
) {
    dispatch_observations_with(
        sessions,
        application,
        frame,
        corrections,
        normal_reply_counts,
        stop,
        &mut BTreeMap::new(),
    );
}

/// Collect the member's observations in `egress_output` for its client update instead of
/// dispatching immediately.
fn dispatch_observations_with(
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    frame: u32,
    corrections: Vec<PeerReply>,
    normal_reply_counts: &BTreeMap<ConnectionId, usize>,
    stop: &StopHandle,
    egress_output: &mut BTreeMap<ConnectionId, egress_game::RoomOutput>,
) {
    if stop.is_requested() {
        return;
    }
    let mut correction_counts = BTreeMap::<ConnectionId, usize>::new();
    for reply in &corrections {
        *correction_counts.entry(reply.to).or_default() += 1;
    }
    let remaining = |id| {
        let Some(session) = sessions.get(&id).filter(|session| session.ready_observer()) else {
            return 0;
        };
        let corrections = correction_counts.get(&id).copied().unwrap_or(0);
        let ordinary = normal_reply_counts.get(&id).copied().unwrap_or(0);
        let frame_remaining = MAX_REPLIES_PER_PEER.saturating_sub(ordinary + corrections);
        let deferred = session.movement.deferred_output.len();
        if session.pongs_pending() && (corrections != 0 || deferred != 0) {
            frame_remaining.min(MAX_REPLIES_PER_PEER.saturating_sub(deferred + corrections))
        } else {
            frame_remaining
        }
    };
    let ready: Vec<Peer> = sessions
        .values()
        .filter(|s| s.ready_observer())
        .map(|s| s.peer)
        .collect();
    // A connection that ended without a leave request is lost before the observation
    // withdraws its unit. The input flag never clears, so a session left out of `ready`
    // for it is reported here.
    for session in sessions.values() {
        if session.io.input_has_ended() && !session.leave_requested && !session.watchdog_selected() {
            application.fixed_peer_lost(session.peer);
        }
    }
    let replies =
        application.observe_ready_peers_with_budget(frame, &mut ready.into_iter(), &remaining);
    let position = application.take_resident_clear_position(frame);
    let mut batches: BTreeMap<ConnectionId, (Vec<ServerMessage>, bool)> = BTreeMap::new();
    // Corrections describe the accepted frame's position before its route step.
    // Queue them with observations once the step has had its ordinary writer check.
    let output = corrections
        .into_iter()
        .map(|reply| (reply, true))
        .chain(replies.into_iter().map(|reply| (reply, false)));
    for (reply, correction) in output {
        if stop.is_requested() {
            return;
        }
        let Some(recipient) = sessions.get_mut(&reply.to).filter(|s| s.ready_observer()) else {
            continue;
        };
        let (batch, has_correction) = batches.entry(reply.to).or_default();
        let used = normal_reply_counts.get(&reply.to).copied().unwrap_or(0);
        if used + batch.len() >= MAX_REPLIES_PER_PEER {
            recipient.close(false);
        } else {
            batch.push(reply.message);
            *has_correction |= correction;
        }
    }
    let mut dispatch = |recipient: &mut Session<'_>, position: Option<ResidentClearPosition>| {
        if stop.is_requested() {
            return false;
        }
        let (messages, has_correction) = batches
            .remove(&recipient.peer.connection)
            .unwrap_or_default();
        let position = position.filter(|_| {
            let used = normal_reply_counts
                .get(&recipient.peer.connection)
                .copied()
                .unwrap_or(0);
            used + messages.len() < MAX_REPLIES_PER_PEER
        });
        if recipient.egress_member() {
            if messages.is_empty() && position.is_none() {
                return true;
            }
            let optional = messages
                .iter()
                .all(|message| !application.can_defer_ready_observation(message));
            let receipt = if optional {
                None
            } else {
                application.ready_output_receipt(recipient.peer, &messages)
            };
            egress_output.insert(
                recipient.peer.connection,
                egress_game::RoomOutput {
                    messages: egress_observations(messages, position),
                    receipt,
                },
            );
            return true;
        }
        recipient.dispatch_ready_output(
            ReadyOutput { messages, position },
            has_correction,
            application,
        );
        true
    };
    if position.is_some() {
        let mut position = position;
        // Keep the usual connection order, including a sibling that may close
        // while dispatching its own earlier batch.
        let connections: Vec<_> = sessions.keys().copied().collect();
        for id in connections {
            let cue = position
                .take_if(|cue| cue.recipient.connection == id)
                .filter(|cue| {
                    sessions
                        .get(&cue.sibling.connection)
                        .is_some_and(|sibling| {
                            sibling.peer == cue.sibling
                                && sibling.ready_observer()
                                && !sibling.io.writer_has_ended()
                        })
                });
            if let Some(recipient) = sessions.get_mut(&id).filter(|s| s.ready_observer())
                && !dispatch(recipient, cue)
            {
                return;
            }
        }
    } else {
        for recipient in sessions.values_mut().filter(|s| s.ready_observer()) {
            if !dispatch(recipient, None) {
                return;
            }
        }
    }
}

/// After each tick, reap the game if the activity stamp is 1 or its age exceeds
/// `GAME_IDLE_LIMIT_SECONDS`. Send 0xB0 and 0x06 to every admitted client, including those
/// waiting for JoinAct. Save clients during cleanup and release the game.
struct HostedGame {
    activity: GameActivity,
    /// Start at zero and increment at the beginning of each game frame.
    frame: u32,
}

impl HostedGame {
    fn tick(&mut self, application: &mut dyn MultiPeerApplication, active: bool) -> io::Result<()> {
        self.frame = self.frame.wrapping_add(1);
        application.game_frame(self.frame);
        if !active {
            application.advance_vacant_world(self.frame)?;
        }
        Ok(())
    }

    /// Check for an empty game after ticking. The idle timeout in `reap_idle_game` also applies
    /// without clients.
    fn after_tick(&mut self, clients: usize, now: u64) -> bool {
        let frame = self.frame;
        self.activity.tick_clients(clients, now as u32, |_| frame)
            || (clients == 0 && self.activity.expired(now))
    }
}

fn reap_idle_game(
    game: &mut Option<HostedGame>,
    sessions: &mut BTreeMap<ConnectionId, Session<'_>>,
    application: &mut dyn MultiPeerApplication,
    now: u64,
) -> io::Result<()> {
    if !game.as_ref().is_some_and(|game| game.activity.expired(now)) {
        return Ok(());
    }
    *game = None;
    // The ordinary idle cleanup only checkpoints survivors. Native clients need their
    // own final image before a successful exit, just as on an explicit host stop.
    if sessions.values().any(|session| session.io.native_d2r) {
        return shutdown_open_game(sessions, application);
    }
    let mut save_error = None;
    for session in sessions
        .values_mut()
        .filter(|session| session.active() || session.joining())
    {
        if let Err(error) = session.save(application) {
            session.close(false);
            save_error.get_or_insert(error);
            continue;
        }
        session.write_terminal(
            Terminal::Disconnect(DepartureCause::Other),
            vec![Frame::Packet(terminated()), Frame::Packet(exit_successful())],
        );
    }
    save_error.map_or(Ok(()), Err)
}

fn terminated() -> ServerMessage {
    ServerMessage::Motion(ServerMotion::Terminated)
}

fn exit_successful() -> ServerMessage {
    ServerMessage::GameExitSuccessful(s2c::GameExitSuccessful {})
}

#[cfg(test)]
mod tests {
    mod d2r_tests;
    mod deferred_heartbeat;
    mod latch_sound_full_writer_tests;
    mod lockstep_pong_tests;
    mod native_realm_tests;
    mod resident_clear_position_tests;
    mod open_flush_tests;
    mod open_leave_tests;
    mod open_stop_tests;
    mod rejected_join_tests;
    use std::{
        io::{Read, Write},
        time::Duration,
    };

    use d2_gs::d2gs_messages::c2s;

    use crate::session::tests::{
        LeaveFixture, intrinsic_hotkey_bind, leave_test_wire, queued_leave_fixtures,
    };

    use super::*;

    const TIMEOUT: Duration = Duration::from_secs(3);

    /// The stall report keeps its `host loop stalled for {gap} ms` prefix and names the share
    /// of the gap spent in the previous pass and its CPU time (the acttravel TCP case parses it).
    #[test]
    fn stall_report_splits_the_gap_into_pass_work_and_idle() {
        assert_eq!(
            stall_report(1_468, 3, Some(0), 812, GapWaits { sleep: Some(1_464), process_cpu: Some(1_380) }),
            "host loop stalled for 1468 ms at frame 812 (pass 3 ms, cpu 0 ms, idle 1465 ms, sleep 1464 ms, process cpu 1380 ms)"
        );
        assert_eq!(
            stall_report(2_100, 2_095, Some(2_031), 9, GapWaits::default()),
            "host loop stalled for 2100 ms at frame 9 (pass 2095 ms, cpu 2031 ms, idle 5 ms)"
        );
        assert_eq!(stall_report(1_224, 1_037, None, 191, GapWaits::default()), "host loop stalled for 1224 ms at frame 191 (pass 1037 ms, idle 187 ms)");
    }

    /// A stepping client holds each due frame until its next 0x6D, however late; a client that
    /// stops stepping is dropped after the settle time and the clock runs free once all are idle.
    #[test]
    fn lockstep_holds_frames_for_the_stepping_clients() {
        let ms = Duration::from_millis;
        let (a, b) = (ConnectionId(1), ConnectionId(2));
        let start = Instant::now();
        let mut lockstep = Lockstep::new();
        let all = |_| true;

        // No client steps yet: frames run on the plain clock.
        assert!(!lockstep.hold_at(start, &[], false, all));
        lockstep.ran(start);
        // Both 0x6D wait: the frame runs and both step the next one.
        assert!(!lockstep.hold_at(start + ms(40), &[a, b], false, all));
        lockstep.ran(start + ms(40));
        // The backlog frame right after waits for the spacing.
        assert!(lockstep.hold_at(start + ms(60), &[a, b], false, all));
        // A frame waits for both stepping clients, however long the first one is alone.
        assert!(lockstep.hold_at(start + ms(90), &[], false, all));
        assert!(lockstep.hold_at(start + ms(1_500), &[], false, all));
        assert!(lockstep.hold_at(start + ms(1_510), &[a], false, all));
        assert!(lockstep.hold_at(start + ms(1_700), &[a], false, all));
        assert!(!lockstep.hold_at(start + ms(1_710), &[a, b], false, all));
        lockstep.ran(start + ms(1_710));
        // A client that left the game no longer holds the frame.
        assert!(!lockstep.hold_at(start + ms(1_760), &[a], false, |id| id == a));
        lockstep.ran(start + ms(1_760));
        // A client that stops stepping is dropped after the settle time.
        lockstep.released = vec![a, b];
        lockstep.ran(start + ms(1_800));
        assert!(lockstep.hold_at(start + ms(1_850), &[a], false, all));
        assert!(lockstep.hold_at(start + ms(1_850) + Lockstep::SETTLE - ms(1), &[a], false, all));
        assert!(!lockstep.hold_at(start + ms(1_850) + Lockstep::SETTLE, &[a], false, all));
        lockstep.ran(start + ms(2_200));
        assert_eq!(lockstep.stepping, [a]);
        // An ended input releases the frame at once.
        assert!(!lockstep.hold_at(start + ms(2_250), &[], true, all));
        lockstep.ran(start + ms(2_250));
        // Idle: no 0x6D for the idle time frees the clock.
        lockstep.released = vec![a];
        lockstep.ran(start + ms(2_300));
        assert!(lockstep.hold_at(start + ms(2_300) + Lockstep::IDLE - ms(1), &[], false, all));
        assert!(!lockstep.hold_at(start + ms(2_300) + Lockstep::IDLE, &[], false, all));
        lockstep.ran(start + ms(4_400));
        assert!(lockstep.stepping.is_empty());
        assert!(!lockstep.hold_at(start + ms(4_410), &[], false, all));
    }

    /// The loop thread's CPU clock counts this thread's work and not a sleep.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn thread_cpu_millis_counts_work_and_not_sleep() {
        let start = crate::frame_pacing::thread_cpu_millis().expect("thread CPU clock");
        std::thread::sleep(Duration::from_millis(300));
        let slept = crate::frame_pacing::thread_cpu_millis().unwrap() - start;
        assert!(slept < 100, "a 300 ms sleep used {slept} ms of thread CPU");
        // On a loaded host the spin gets the CPU in slices; it ends when the clock advanced.
        let spin = std::time::Instant::now();
        let mut x = 0_u64;
        let worked = loop {
            for _ in 0..100_000 {
                x = std::hint::black_box(x.wrapping_add(1));
            }
            let worked = crate::frame_pacing::thread_cpu_millis().unwrap() - start - slept;
            if worked >= 100 || spin.elapsed() > Duration::from_secs(60) {
                break worked;
            }
        };
        assert!(worked >= 100, "a spin of {:?} used only {worked} ms of thread CPU", spin.elapsed());
    }

    #[test]
    fn fixed_unlink_follows_final_save_attempt_and_only_applies_to_admitted_sessions() {
        #[derive(Debug, PartialEq, Eq)]
        enum Event {
            Save(Peer),
            FixedUnlink(Peer),
            RealmRetire(Peer),
        }

        #[derive(Default)]
        struct Recorder {
            events: Vec<Event>,
            fail_save: bool,
        }

        impl MultiPeerApplication for Recorder {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }
            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }
            fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                unreachable!()
            }
            fn save(&mut self, peer: Peer) -> io::Result<()> {
                self.events.push(Event::Save(peer));
                if self.fail_save {
                    Err(io::Error::other("fixture save failed"))
                } else {
                    Ok(())
                }
            }
            fn fixed_peer_unlinked(&mut self, peer: Peer) {
                self.events.push(Event::FixedUnlink(peer));
            }
            fn retire(&mut self, peer: Peer) -> io::Result<()> {
                self.events.push(Event::RealmRetire(peer));
                Ok(())
            }
        }

        // A pre-logon catalogue visitor consumes one accept and never enters the session map.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut visitor = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        visitor
            .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
            .unwrap();
        visitor.shutdown(std::net::Shutdown::Write).unwrap();
        let authorized = [(1, "First"), (2, "Second")].map(|(id, name)| AuthorizedPeer {
            identity: PeerIdentity(id),
            ticket: JoinTicket::new(0, id, name).unwrap(),
        });
        let mut app = Recorder::default();
        run_with_options(
            listener,
            Compression::Raw,
            &authorized,
            &mut app,
            &StopHandle::default(),
            HostOptions {
                session_limit: NonZeroUsize::new(1),
                ..Default::default()
            },
        )
        .unwrap();
        let mut wire = Vec::new();
        visitor.read_to_end(&mut wire).unwrap();
        assert_eq!(
            wire,
            [
                vec![0xaf, 0],
                hosted_games(None, 0)[1].as_ref().unwrap().encode()
            ]
            .concat()
        );
        assert!(app.events.is_empty());

        for (realm, loaded, fail_save) in [
            (false, true, false),
            (false, false, false),
            (false, true, true),
            (true, true, false),
        ] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let mut app = Recorder {
                fail_save,
                ..Default::default()
            };
            thread::scope(|scope| {
                let (mut session, _client) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
                session.peer.connection = ConnectionId(41);
                session.loaded = loaded;
                let peer = session.peer;
                let mut sessions = BTreeMap::from([(peer.connection, session)]);
                let mut drain = Drain::default();
                retire_finished(
                    &mut sessions,
                    &mut app,
                    &mut drain,
                    &stop,
                    &catalogue,
                    realm,
                );
                assert!(app.events.is_empty());
                sessions.get_mut(&peer.connection).unwrap().close(false);
                wait_until(|| {
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        realm,
                    );
                    sessions.is_empty()
                });
                retire_finished(
                    &mut sessions,
                    &mut app,
                    &mut drain,
                    &stop,
                    &catalogue,
                    realm,
                );
                let mut expected = Vec::new();
                if loaded {
                    expected.push(Event::Save(peer));
                }
                expected.push(if realm {
                    Event::RealmRetire(peer)
                } else {
                    Event::FixedUnlink(peer)
                });
                assert_eq!(app.events, expected);
                assert_eq!(drain.error.is_some(), fail_save);
                assert_eq!(stop.is_requested(), fail_save);
            });
        }
    }

    #[test]
    fn fixed_departure_requires_completed_graceful_terminal_and_save() {
        #[derive(Debug, PartialEq, Eq)]
        enum Event {
            Save(Peer),
            Departed(Peer, DepartureCause),
        }

        struct Recorder {
            events: Vec<Event>,
            fail_save: bool,
        }

        impl MultiPeerApplication for Recorder {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }

            fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                Ok(Vec::new())
            }

            fn save(&mut self, peer: Peer) -> io::Result<()> {
                self.events.push(Event::Save(peer));
                if self.fail_save {
                    Err(io::Error::other("fixture save failed"))
                } else {
                    Ok(())
                }
            }

            fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
                self.events.push(Event::Departed(peer, cause));
            }
        }

        for (writer_completes, fail_save, expected) in [
            (true, false, DepartureCause::Graceful),
            (false, false, DepartureCause::LeaveIncomplete),
            (true, true, DepartureCause::LeaveIncomplete),
            (false, true, DepartureCause::LeaveIncomplete),
        ] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (owner, mut client) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
                let peer = owner.peer;
                let mut sessions = BTreeMap::from([(peer.connection, owner)]);
                let mut app = Recorder {
                    events: Vec::new(),
                    fail_save,
                };
                if writer_completes {
                    client
                        .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                        .unwrap();
                    wait_until(|| sessions[&peer.connection].io.input_has_ended());
                    advance_frame(
                        &mut sessions,
                        &mut app,
                        1,
                        &|| 0,
                        &stop,
                        &mut NormalDispatchGate::default(),
                    )
                    .unwrap();
                    let mut terminal = [0; 3];
                    client.read_exact(&mut terminal).unwrap();
                    assert_eq!(terminal, [0xb0, 0x05, 0x06]);
                } else {
                    // Simulate cancellation before the terminal writer could acknowledge.
                    let (writer, ack) = mpsc::channel();
                    drop(writer);
                    let session = sessions.get_mut(&peer.connection).unwrap();
                    session.phase = Phase::Writing {
                        step: Terminal::Leave,
                        ack,
                    };
                    session.leave_requested = true;
                }
                assert!(app.events.is_empty());

                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&peer.connection)
                        && let Err(error) = session.service(&mut app, &stop)
                    {
                        session.close(false);
                        drain.fail(error, &stop);
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    sessions.is_empty()
                });
                assert_eq!(
                    app.events,
                    [Event::Save(peer), Event::Departed(peer, expected)]
                );
                // A failed leave save does not stop the host.
                assert!(drain.error.is_none());
                assert_eq!(client.read(&mut [0]).unwrap(), 0);
            });
        }
    }

    /// A command disconnect saves the player, sends 0xB0 and records the departure message type
    /// even if the terminal write goes unacknowledged.
    #[test]
    fn a_commanded_disconnect_departs_with_its_event_type() {
        #[derive(Debug, PartialEq, Eq)]
        enum Event {
            Save(Peer),
            Departed(Peer, DepartureCause),
        }

        struct Disconnector {
            events: Vec<Event>,
            requests: Vec<(Peer, u8)>,
        }

        impl MultiPeerApplication for Disconnector {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }

            fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                Ok(Vec::new())
            }

            fn take_disconnect_requests(&mut self) -> Vec<(Peer, u8)> {
                std::mem::take(&mut self.requests)
            }

            fn save(&mut self, peer: Peer) -> io::Result<()> {
                self.events.push(Event::Save(peer));
                Ok(())
            }

            fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
                self.events.push(Event::Departed(peer, cause));
            }
        }

        for acknowledged in [true, false] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (owner, mut client) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
                let peer = owner.peer;
                let mut sessions = BTreeMap::from([(peer.connection, owner)]);
                let mut app = Disconnector {
                    events: Vec::new(),
                    requests: vec![(peer, 3)],
                };
                advance_frame(
                    &mut sessions,
                    &mut app,
                    1,
                    &|| 0,
                    &stop,
                    &mut NormalDispatchGate::default(),
                )
                .unwrap();
                assert_eq!(app.events, [Event::Save(peer)]);
                let session = sessions.get_mut(&peer.connection).unwrap();
                let Phase::Writing { step, ack } = &mut session.phase else {
                    panic!("the disconnect writes its terminal");
                };
                assert!(matches!(
                    step,
                    Terminal::Disconnect(DepartureCause::Disconnected(3))
                ));
                if !acknowledged {
                    let (writer, lost) = mpsc::channel();
                    drop(writer);
                    *ack = lost;
                }
                let mut terminal = [0; 1];
                client.read_exact(&mut terminal).unwrap();
                assert_eq!(terminal, [0xb0]);

                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&peer.connection)
                        && let Err(error) = session.service(&mut app, &stop)
                    {
                        session.close(false);
                        drain.fail(error, &stop);
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    sessions.is_empty()
                });
                assert_eq!(
                    app.events,
                    [
                        Event::Save(peer),
                        Event::Departed(peer, DepartureCause::Disconnected(3))
                    ],
                    "acknowledged: {acknowledged}"
                );
                assert!(drain.error.is_none());
            });
        }
    }

    struct PickupProbe {
        staged: Option<PeerReply>,
        written: Option<mpsc::Sender<()>>,
        receipt: Receiver<()>,
        departed: Option<(Peer, DepartureCause, Result<(), TryRecvError>)>,
    }

    impl MultiPeerApplication for PickupProbe {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            Ok(Vec::new())
        }

        fn observe_ready_peers(
            &mut self,
            _: u32,
            _: &mut dyn Iterator<Item = Peer>,
        ) -> Vec<PeerReply> {
            self.staged.take().into_iter().collect()
        }

        fn ready_output_receipt(
            &mut self,
            _: Peer,
            messages: &[ServerMessage],
        ) -> Option<mpsc::Sender<()>> {
            assert_eq!(messages, &[pickup_reply()]);
            self.written.take()
        }

        fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
            self.departed = Some((peer, cause, self.receipt.try_recv()));
        }

        fn save(&mut self, _: Peer) -> io::Result<()> {
            Ok(())
        }
    }

    fn pickup_reply() -> ServerMessage {
        ServerMessage::ItemWorld(s2c::ItemWorld {
            action: 4,
            component: 16,
            item_id: 37,
            bits: vec![
                0x10, 0, 0xa0, 0, 0x65, 0, 0x24, 0x82, 0x17, 0xa7, 0x07, 0x02,
            ],
        })
    }

    #[test]
    fn skipped_pickup_write_stays_unacknowledged_through_graceful_terminal() {
        let pickup = pickup_reply();
        for pickup_written in [false, true] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (mut owner, mut client) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
                owner.load_complete = OwnerLoadComplete::Written;
                assert!(owner.ready_observer());
                let peer = owner.peer;
                let mut sessions = BTreeMap::from([(peer.connection, owner)]);
                let (written, receipt) = mpsc::channel();
                let mut app = PickupProbe {
                    // This update was prepared while the winner was ready.
                    staged: Some(PeerReply {
                        to: peer.connection,
                        message: pickup.clone(),
                    }),
                    written: Some(written),
                    receipt,
                    departed: None,
                };
                let leave = ClientMessage::EndGame(c2s::EndGame {}).encode();
                if !pickup_written {
                    // Cut off ready output before dispatch, while EndGame is still pending.
                    client.write_all(&leave).unwrap();
                    wait_until(|| sessions[&peer.connection].io.input_has_ended());
                }
                dispatch_observations(
                    &mut sessions,
                    &mut app,
                    1,
                    Vec::new(),
                    &BTreeMap::new(),
                    &stop,
                );
                assert!(app.staged.is_none());
                if pickup_written {
                    let mut wire = [0; 20];
                    client.read_exact(&mut wire).unwrap();
                    assert_eq!(wire.as_slice(), pickup.encode().as_slice());
                    client.write_all(&leave).unwrap();
                    wait_until(|| sessions[&peer.connection].io.input_has_ended());
                }
                advance_frame(
                    &mut sessions,
                    &mut app,
                    2,
                    &|| 0,
                    &stop,
                    &mut NormalDispatchGate::default(),
                )
                .unwrap();
                let mut terminal = [0; 3];
                client.read_exact(&mut terminal).unwrap();
                assert_eq!(terminal, [0xb0, 0x05, 0x06]);

                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&peer.connection) {
                        session.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    sessions.is_empty()
                });
                assert!(drain.error.is_none());
                assert_eq!(app.written.is_none(), pickup_written);
                let expected = if pickup_written {
                    Ok(())
                } else {
                    Err(TryRecvError::Empty)
                };
                assert_eq!(
                    app.departed,
                    Some((peer, DepartureCause::Graceful, expected))
                );
                assert_eq!(client.read(&mut [0]).unwrap(), 0);
            });
        }
    }

    #[test]
    fn paired_pickup_receipt_follows_the_reply_through_closed_egress() {
        use crate::egress::{frame::Client, queue::NODE_BYTES};

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum Case {
            Success,
            Detached,
            Orphaned,
            Retry,
            Leave,
        }
        use Case::*;

        for case in [Success, Detached, Orphaned, Retry, Leave] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (mut owner, mut client) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
                let peer = owner.peer;
                let id = peer.connection;
                let (written, receipt) = mpsc::channel();
                let mut app = PickupProbe {
                    staged: Some(PeerReply { to: id, message: pickup_reply() }),
                    written: Some(written),
                    receipt,
                    departed: None,
                };
                let mut game = egress_game::EgressGame::new(0);
                let mut entrant = Client::default();
                // Also exercise the fallback for a client without a control unit.
                if case != Orphaned {
                    entrant.unit = Some(Default::default());
                }
                game.admit(&mut app, peer, entrant, &[], None).unwrap();
                game.finish_frame(&mut app, &|_, _| true, BTreeMap::new())
                    .unwrap();
                game.flush(&mut app, id, true);
                owner.egress = Some(SessionEgress::Live);
                owner.load_complete = OwnerLoadComplete::Written;
                let pongs = if matches!(case, Success | Detached) {
                    16
                } else {
                    0
                };
                owner.active_pongs = pongs;
                let mut sessions = BTreeMap::from([(id, owner)]);
                let mut dispatch = NormalDispatchGate::default();
                // Queue input and the winner's observation in the same dispatch window.
                advance_frame_with(
                    &mut sessions,
                    &mut app,
                    1,
                    &|| 0,
                    &stop,
                    &mut dispatch,
                    Some((&mut game, 1)),
                )
                .unwrap();
                assert!(app.written.is_none());
                assert_eq!(app.receipt.try_recv(), Err(TryRecvError::Empty));
                let session = sessions.get_mut(&id).unwrap();
                let pong_bytes = pong().encode();
                let mut expected = pong_bytes.repeat(pongs);
                expected.extend(pickup_reply().encode());
                if matches!(case, Detached | Orphaned | Retry) {
                    session.io.set_flush_pressure_for_test(65_536, false);
                    session.flush_egress(&mut game, &mut app);
                    assert!(session.movement.latest_write.is_none());
                    session.io.set_flush_pressure_for_test(0, false);
                    if case == Detached {
                        assert!(expected.len() > NODE_BYTES);
                        expected = pong_bytes.repeat(NODE_BYTES / pong_bytes.len());
                    } else {
                        assert_eq!(app.receipt.try_recv(), Err(TryRecvError::Empty));
                        if case == Orphaned {
                            game.queue(&mut app, id, &[pong()]);
                            expected = pong_bytes;
                        }
                    }
                }
                let lost = matches!(case, Detached | Orphaned);
                if lost {
                    assert_eq!(app.receipt.try_recv(), Err(TryRecvError::Disconnected));
                }
                if case == Leave {
                    // Pending output follows termination in the final, status-free flush.
                    expected.insert(0, 0xb0);
                } else {
                    session.flush_egress(&mut game, &mut app);
                    let written = session.movement.latest_write.take().unwrap();
                    written.recv_timeout(TIMEOUT).unwrap();
                    expected.push(0xb0);
                }
                expected.extend([0x05, 0x06]);
                client
                    .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                    .unwrap();
                wait_until(|| session.io.input_has_ended());
                advance_frame_with(
                    &mut sessions,
                    &mut app,
                    2,
                    &|| 40,
                    &stop,
                    &mut dispatch,
                    Some((&mut game, 2)),
                )
                .unwrap();
                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&id) {
                        session.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(&mut sessions, &mut app, &mut drain, &stop, &catalogue, false);
                    sessions.is_empty()
                });
                assert!(drain.error.is_none());
                let mut actual = Vec::new();
                client.read_to_end(&mut actual).unwrap();
                assert_eq!(actual, expected, "{case:?}");
                let result = if lost {
                    Err(TryRecvError::Disconnected)
                } else {
                    Ok(())
                };
                assert_eq!(
                    app.departed,
                    Some((peer, DepartureCause::Graceful, result)),
                    "{case:?}"
                );
            });
        }
    }

    #[test]
    fn deferred_pickup_receipt_requires_fifo_drain_before_graceful_leave() {
        struct PickupProbe {
            winner: Peer,
            correction: s2c::Reassign,
            pickup: ServerMessage,
            staged: bool,
            written: Option<mpsc::Sender<()>>,
            receipt: Receiver<()>,
            departed: Option<(Peer, DepartureCause, Result<(), TryRecvError>)>,
        }

        impl MultiPeerApplication for PickupProbe {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }

            fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                Ok(Vec::new())
            }

            fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
                peer == self.winner
            }

            fn admit_ready_owner_command(
                &mut self,
                peer: Peer,
                frame: u32,
                command: &ClientMessage,
            ) -> Result<(), Option<s2c::Reassign>> {
                assert_eq!((peer, frame, command), (self.winner, 2, &route_walk(500)));
                Err(Some(self.correction.clone()))
            }

            fn observe_ready_peers(
                &mut self,
                frame: u32,
                peers: &mut dyn Iterator<Item = Peer>,
            ) -> Vec<PeerReply> {
                if !std::mem::take(&mut self.staged) {
                    return Vec::new();
                }
                assert_eq!((frame, peers.next()), (2, Some(self.winner)));
                vec![PeerReply {
                    to: self.winner.connection,
                    message: self.pickup.clone(),
                }]
            }

            fn ready_output_receipt(
                &mut self,
                peer: Peer,
                messages: &[ServerMessage],
            ) -> Option<mpsc::Sender<()>> {
                assert_eq!(peer, self.winner);
                assert_eq!(
                    messages,
                    &[
                        ServerMessage::Reassign(self.correction.clone()),
                        self.pickup.clone(),
                    ]
                );
                Some(self.written.take().expect("pickup receipt armed twice"))
            }

            fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
                self.departed = Some((peer, cause, self.receipt.try_recv()));
            }

            fn save(&mut self, _: Peer) -> io::Result<()> {
                Ok(())
            }
        }

        let pickup = pickup_reply();
        let expect = |client: &mut TcpStream, wire: &[u8]| {
            let mut actual = vec![0; wire.len()];
            client.read_exact(&mut actual).unwrap();
            assert_eq!(actual.as_slice(), wire);
        };

        for drain_pickup in [true, false] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (mut owner, mut client) = active_peer_with_pongs(
                    scope,
                    1,
                    &stop,
                    &|| 0,
                    &catalogue,
                    Compression::Raw,
                    true,
                );
                owner.peer.connection = ConnectionId(41);
                let winner = owner.peer;
                let id = winner.connection;
                let correction = s2c::Reassign {
                    unit_type: 0,
                    unit_id: 1,
                    x: 2,
                    y: 1,
                    reassign: 1,
                };
                let batch = [ServerMessage::Reassign(correction.clone()), pickup.clone()];
                let (written, receipt) = mpsc::channel();
                let mut app = PickupProbe {
                    winner,
                    correction,
                    pickup: pickup.clone(),
                    staged: false,
                    written: Some(written),
                    receipt,
                    departed: None,
                };
                let mut sessions = BTreeMap::from([(id, owner)]);
                let mut dispatch = NormalDispatchGate::default();
                let mut tick =
                    |frame, now, sessions: &mut BTreeMap<_, _>, app: &mut PickupProbe| {
                        advance_frame(sessions, app, frame, &|| now, &stop, &mut dispatch).unwrap();
                    };

                tick(1, 40, &mut sessions, &mut app);
                expect(&mut client, &[0x04]);
                client
                    .write_all(&MoveCommand::Ping { tick: 2, delay: 0 }.encode())
                    .unwrap();
                client.write_all(&route_walk(500).encode()).unwrap();
                client
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                // The catalogue reply fences both inputs and the writer's earlier 04.
                let fence = hosted_games(None, 0)[1].as_ref().unwrap().encode();
                expect(&mut client, &fence);

                // Reuse the consumed dispatch window so the Pong holds the entire batch.
                app.staged = true;
                tick(2, 40, &mut sessions, &mut app);
                assert_eq!(sessions[&id].active_pongs, 1);
                assert_eq!(sessions[&id].movement.deferred_output.as_slice(), &batch);
                assert!(!app.staged);
                assert!(app.written.is_some());
                assert_eq!(app.receipt.try_recv(), Err(TryRecvError::Empty));

                if drain_pickup {
                    // There is no fresh observation in this frame.
                    tick(3, 80, &mut sessions, &mut app);
                    assert!(sessions[&id].movement.deferred_output.is_empty());
                    assert!(app.written.is_none());
                    let mut wire = pong().encode();
                    wire.extend(batch.iter().flat_map(ServerMessage::encode));
                    expect(&mut client, &wire);
                }

                client
                    .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                    .unwrap();
                wait_until(|| sessions[&id].io.input_has_ended());
                let (frame, now) = if drain_pickup { (4, 120) } else { (3, 80) };
                tick(frame, now, &mut sessions, &mut app);

                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&id) {
                        session.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    sessions.is_empty()
                });
                assert!(drain.error.is_none());
                assert_eq!(app.written.is_none(), drain_pickup);
                let receipt = if drain_pickup {
                    Ok(())
                } else {
                    Err(TryRecvError::Empty)
                };
                assert_eq!(
                    app.departed,
                    Some((winner, DepartureCause::Graceful, receipt))
                );

                let mut terminal = vec![0xb0];
                if !drain_pickup {
                    terminal.extend(pong().encode());
                }
                terminal.extend([0x05, 0x06]);
                let mut actual = Vec::new();
                client.read_to_end(&mut actual).unwrap();
                assert_eq!(actual, terminal);
            });
        }
    }

    #[test]
    fn realm_pool_has_a_separate_identity_limit() {
        let identities: Vec<_> = (1..=17).map(PeerIdentity).collect();
        let stop = StopHandle::default();
        stop.request_stop();
        let listener = || TcpListener::bind("127.0.0.1:0").unwrap();
        let mut app = PongProbe::default();
        run_realm(listener(), &identities[..8], &mut app, &stop).unwrap();
        let error = run_realm(listener(), &identities[..9], &mut app, &stop).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        run_realm_pool(listener(), &identities[..16], &mut app, &stop).unwrap();
        for invalid in [&identities[..1], &identities[..], &[PeerIdentity(1); 2][..]] {
            let error = run_realm_pool(listener(), invalid, &mut app, &stop).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn announced_gate_keeps_its_anchor_across_idle_joining_and_active_passes() {
        let stop = StopHandle::default();
        let mut gates = HostFrameGates {
            announced: Some(TickGate::default()),
            ..HostFrameGates::default()
        };
        for (now, active, joining, due) in [
            (0, false, false, false),
            (39, false, false, false),
            (40, false, true, true),
            (41, false, false, false),
            (80, true, false, true),
            (480, false, false, true),
            (480, false, false, true),
            (480, false, false, false),
            (519, false, false, false),
            (520, false, false, true),
        ] {
            if !active {
                gates.finish_active(joining);
            }
            assert_eq!(gates.poll_due(active, joining, &|| now, &stop), due);
        }
        stop.request_stop();
        assert!(!gates.poll_due(false, false, &|| 560, &stop));
    }

    #[test]
    fn joining_gate_keeps_the_last_active_anchor_and_retained_frame() {
        for last_active_frame in [111, 140] {
            let mut gates = HostFrameGates::default();
            assert!(!gates.poll_joining(0));
            assert!(!gates.poll_active(60));
            assert!(gates.poll_active(last_active_frame));
            gates.finish_active(true);

            if last_active_frame == 111 {
                assert!(!gates.poll_joining(112));
                assert!(!gates.poll_joining(139));
            }
            assert!(gates.poll_joining(140));
            assert!(!gates.poll_joining(140));

            assert!(!gates.poll_active(141));
            assert!(!gates.poll_active(180));
            assert!(gates.poll_active(181));
            gates.finish_active(false);
            assert!(!gates.poll_joining(300));
        }
    }

    #[test]
    fn joining_owner_releases_equal_tick_pong_then_terminates_without_save() {
        use std::sync::atomic::{AtomicU64, Ordering};

        for (compression, equal_tick) in [
            (Compression::Raw, false),
            (Compression::Raw, true),
            (Compression::Huffman, false),
            (Compression::Huffman, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let request = ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode();
            let connection = greet_connection(socket, compression, None)
                .unwrap()
                .with_buffered_input(request);
            let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
            let peer = Peer {
                identity: PeerIdentity(1),
                connection: ConnectionId(1),
            };
            let ready = ticket.readiness(s2c::GameFlags::default());
            let ready_bytes = ready.iter().flat_map(ServerMessage::encode).collect();
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let elapsed = AtomicU64::new(0);
            let clock = || elapsed.load(Ordering::Relaxed);
            let deadline = Instant::now() + ADMISSION_TIMEOUT;
            thread::scope(|scope| {
                let io = peer::spawn(
                    scope,
                    connection,
                    &stop,
                    Some(Frame::Group(Box::new(ready))),
                    &clock,
                    &catalogue,
                    deadline,
                )
                .unwrap();
                let session = Session {
                    registration: 0,
                    peer,
                    io,
                    phase: Phase::Joining(deadline),
                    idle: IdleWatchdog::new(0, false),
                    setup_pongs: 0,
                    active_pongs: 0,
                    loaded: false,
                    queue_active_pongs: false,
                    load_complete: OwnerLoadComplete::Unsent,
                    movement: OwnerMovement::default(),
                    held: Vec::new(),
                    deferred_inputs: VecDeque::new(),
                    leave_requested: false,
                    egress: None,
                };
                let mut app = PongProbe::default();
                let mut sessions = BTreeMap::from([(peer.connection, session)]);
                let mut dispatch = NormalDispatchGate::default();
                let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
                expected.extend(leave_test_wire(compression, &[ready_bytes]));
                let mut wire = vec![0; expected.len()];
                client.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);
                wait_until(|| {
                    let session = sessions.get_mut(&peer.connection).unwrap();
                    session.service(&mut app, &stop).unwrap();
                    session.idle.requested_disconnect_due(180_001)
                });
                let mut gates = HostFrameGates::default();
                assert!(!gates.poll_joining(0));
                elapsed.store(40, Ordering::Relaxed);
                assert!(gates.poll_joining(40));
                advance_joining_frame(&mut sessions, &clock, &stop, &mut dispatch);
                assert!(sessions[&peer.connection].joining());
                assert!(
                    !dispatch.poll(79),
                    "the empty joining pass stamped dispatch at 40"
                );
                assert!(!gates.poll_active(40));

                let received_at = if equal_tick { 80 } else { 79 };
                elapsed.store(received_at, Ordering::Relaxed);
                client
                    .write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                    .unwrap();
                wait_until(|| {
                    let session = sessions.get_mut(&peer.connection).unwrap();
                    session.service(&mut app, &stop).unwrap();
                    session.setup_pongs == 1
                });
                assert!(
                    !sessions[&peer.connection]
                        .idle
                        .requested_disconnect_due(received_at)
                );
                assert!(
                    sessions[&peer.connection]
                        .idle
                        .requested_disconnect_due(received_at + 1)
                );
                elapsed.store(80, Ordering::Relaxed);
                assert!(gates.poll_active(80));
                advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch).unwrap();
                if equal_tick {
                    let expected = leave_test_wire(compression, &[pong().encode()]);
                    let mut wire = vec![0; expected.len()];
                    client.read_exact(&mut wire).unwrap();
                    assert_eq!(wire, expected);
                    assert!(sessions[&peer.connection].joining());
                    gates.finish_active(true);
                    assert!(!gates.poll_joining(81));
                    assert!(!gates.poll_joining(119));
                    assert!(gates.poll_joining(120));
                    elapsed.store(120, Ordering::Relaxed);
                    advance_joining_frame(&mut sessions, &clock, &stop, &mut dispatch);
                }
                let mut session = sessions.remove(&peer.connection).unwrap();
                wait_until(|| {
                    session.service(&mut app, &stop).unwrap();
                    matches!(
                        session.phase,
                        Phase::Closing {
                            broadcast: false,
                            ..
                        }
                    )
                });
                session.save(&mut app).unwrap();
                assert!(!session.loaded && app.saves.is_empty());
                assert!(session.io.handler.join().unwrap().live);
                let mut wire = Vec::new();
                client.read_to_end(&mut wire).unwrap();
                assert_eq!(wire, leave_test_wire(compression, &[terminated().encode()]));
            });
        }
    }

    #[test]
    fn joining_watchdog_checks_unarmed_timeout_before_normal_dispatch() {
        #[derive(Clone, Copy)]
        enum HostState {
            JoiningOnly,
            ActiveSibling,
            ArmedWithSibling,
            AdmissionDeadline,
            ReadinessSkipped,
        }

        const ADMITTED_AT: u64 = 0xffff_0000;
        for compression in [Compression::Raw, Compression::Huffman] {
            for state in [
                HostState::JoiningOnly,
                HostState::ActiveSibling,
                HostState::ArmedWithSibling,
                HostState::AdmissionDeadline,
                HostState::ReadinessSkipped,
            ] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
                client.set_read_timeout(Some(TIMEOUT)).unwrap();
                let (socket, _) = listener.accept().unwrap();
                let connection = greet_connection(socket, compression, None).unwrap();
                let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
                let ready = ticket.readiness(s2c::GameFlags::default());
                let ready_bytes = ready.iter().flat_map(ServerMessage::encode).collect();
                let waiter = Peer {
                    identity: PeerIdentity(2),
                    connection: ConnectionId(2),
                };
                let sibling = Peer {
                    identity: PeerIdentity(1),
                    connection: ConnectionId(1),
                };
                let deadline = Instant::now() + ADMISSION_TIMEOUT;
                let stop = StopHandle::default();
                let skip_ready = matches!(state, HostState::ReadinessSkipped);
                if skip_ready {
                    stop.request_stop();
                }
                let catalogue = Catalogue::default();
                let clock = || ADMITTED_AT + 40;
                let receive_clock = || ADMITTED_AT + 39;
                thread::scope(|scope| {
                    let io = peer::spawn(
                        scope,
                        connection,
                        &stop,
                        Some(Frame::Group(Box::new(ready))),
                        &receive_clock,
                        &catalogue,
                        deadline,
                    )
                    .unwrap();
                    let session = Session {
                        registration: 0,
                        peer: waiter,
                        io,
                        phase: Phase::Joining(deadline),
                        idle: IdleWatchdog::new(ADMITTED_AT, false),
                        setup_pongs: 0,
                        active_pongs: 0,
                        loaded: false,
                        queue_active_pongs: false,
                        load_complete: OwnerLoadComplete::Unsent,
                        movement: OwnerMovement::default(),
                        held: Vec::new(),
                        deferred_inputs: VecDeque::new(),
                        leave_requested: false,
                        egress: None,
                    };
                    let mut sessions = BTreeMap::from([(waiter.connection, session)]);
                    let mut app = CheckpointProbe {
                        inner: Probe {
                            events: Vec::new(),
                            replies: [waiter, sibling],
                            stop_during_advance: None,
                            watch_checkpoint: None,
                        },
                    };
                    let mut dispatch = NormalDispatchGate::default();
                    let mut gates = HostFrameGates::default();
                    let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
                    if !skip_ready {
                        expected.extend(leave_test_wire(compression, &[ready_bytes]));
                    }
                    let mut wire = vec![0; expected.len()];
                    client.read_exact(&mut wire).unwrap();
                    assert_eq!(wire, expected);
                    if !skip_ready {
                        wait_until(|| sessions[&waiter.connection].io.readiness_written());
                    }
                    if matches!(state, HostState::ArmedWithSibling) {
                        let mut requests =
                            ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode();
                        requests.extend(MoveCommand::Ping { tick: 1, delay: 0 }.encode());
                        client.write_all(&requests).unwrap();
                        wait_until(|| {
                            let session = sessions.get_mut(&waiter.connection).unwrap();
                            session.service(&mut app, &stop).unwrap();
                            session.idle.requested_disconnect_due(clock())
                                && session.setup_pongs == 1
                        });
                    }
                    let sibling_socket = match state {
                        HostState::JoiningOnly => {
                            assert!(!gates.poll_joining(ADMITTED_AT));
                            assert!(!gates.poll_joining(ADMITTED_AT + 39));
                            assert!(gates.poll_joining(clock()));
                            advance_joining_frame(&mut sessions, &clock, &stop, &mut dispatch);
                            None
                        }
                        HostState::ActiveSibling
                        | HostState::ArmedWithSibling
                        | HostState::AdmissionDeadline => {
                            if matches!(state, HostState::AdmissionDeadline) {
                                sessions.get_mut(&waiter.connection).unwrap().phase =
                                    Phase::Joining(Instant::now());
                            }
                            let (mut active, mut socket) = active_peer_with_compression(
                                scope,
                                1,
                                &stop,
                                &clock,
                                &catalogue,
                                compression,
                            );
                            active.idle.observe_ping(ADMITTED_AT);
                            sessions.insert(sibling.connection, active);
                            assert!(!gates.poll_active(ADMITTED_AT));
                            assert!(!gates.poll_active(ADMITTED_AT + 39));
                            assert!(gates.poll_active(clock()));
                            advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch)
                                .unwrap();
                            let marker = ServerMessage::LoadComplete(s2c::LoadComplete {}).encode();
                            let expected = leave_test_wire(compression, &[marker]);
                            let mut wire = vec![0; expected.len()];
                            socket.read_exact(&mut wire).unwrap();
                            assert_eq!(wire, expected);
                            Some(socket)
                        }
                        HostState::ReadinessSkipped => {
                            // Stage an already-selected watchdog job against a writer whose
                            // readiness was suppressed by stop. The writer owns that decision.
                            assert!(
                                !sessions
                                    .get_mut(&waiter.connection)
                                    .unwrap()
                                    .check_joining_watchdog(clock())
                            );
                            None
                        }
                    };
                    assert!(!sessions[&waiter.connection].loaded);
                    let mut drain = Drain::default();
                    wait_until(|| {
                        sessions
                            .get_mut(&waiter.connection)
                            .unwrap()
                            .service(&mut app, &stop)
                            .unwrap();
                        retire_finished(
                            &mut sessions,
                            &mut app,
                            &mut drain,
                            &stop,
                            &catalogue,
                            false,
                        );
                        !sessions.contains_key(&waiter.connection)
                    });
                    assert!(drain.survivors.is_empty() && drain.error.is_none());
                    let mut tail = Vec::new();
                    client.read_to_end(&mut tail).unwrap();
                    if skip_ready || matches!(state, HostState::AdmissionDeadline) {
                        assert!(tail.is_empty());
                    } else {
                        assert_eq!(tail, leave_test_wire(compression, &[terminated().encode()]));
                    }
                    let mut expected = Vec::new();
                    if sibling_socket.is_some() {
                        assert!(sessions[&sibling.connection].active());
                        expected.push(Event::Advance(1));
                    }
                    if matches!(
                        state,
                        HostState::ActiveSibling | HostState::ArmedWithSibling
                    ) {
                        expected.push(Event::WatchdogCheckpoint(1, vec![sibling], vec![waiter]));
                    }
                    assert_eq!(app.inner.events, expected);
                });
            }
        }
    }

    #[test]
    fn armed_setup_pong_inherits_normal_stamp_after_last_active_peer_leaves() {
        use std::sync::atomic::{AtomicU64, Ordering};

        for compression in [Compression::Raw, Compression::Huffman] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut waiter_socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            waiter_socket.set_read_timeout(Some(TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let request = ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}).encode();
            let connection = greet_connection(socket, compression, None)
                .unwrap()
                .with_buffered_input(request);
            let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
            let peer = Peer {
                identity: PeerIdentity(2),
                connection: ConnectionId(2),
            };
            let ready = ticket.readiness(s2c::GameFlags::default());
            let ready_bytes = ready.iter().flat_map(ServerMessage::encode).collect();
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let elapsed = AtomicU64::new(0);
            let clock = || elapsed.load(Ordering::Relaxed);
            let deadline = Instant::now() + ADMISSION_TIMEOUT;
            let expect = |socket: &mut TcpStream, expected: &[u8]| {
                let mut actual = vec![0; expected.len()];
                socket.read_exact(&mut actual).unwrap();
                assert_eq!(actual, expected);
            };
            thread::scope(|scope| {
                let (active, mut active_socket) =
                    active_peer_with_compression(scope, 1, &stop, &clock, &catalogue, compression);
                let active_peer = active.peer;
                let io = peer::spawn(
                    scope,
                    connection,
                    &stop,
                    Some(Frame::Group(Box::new(ready))),
                    &clock,
                    &catalogue,
                    deadline,
                )
                .unwrap();
                let waiter = Session {
                    registration: 0,
                    peer,
                    io,
                    phase: Phase::Joining(deadline),
                    idle: IdleWatchdog::new(0, false),
                    setup_pongs: 0,
                    active_pongs: 0,
                    loaded: false,
                    queue_active_pongs: false,
                    load_complete: OwnerLoadComplete::Unsent,
                    movement: OwnerMovement::default(),
                    held: Vec::new(),
                    deferred_inputs: VecDeque::new(),
                    leave_requested: false,
                    egress: None,
                };
                let mut sessions =
                    BTreeMap::from([(active_peer.connection, active), (peer.connection, waiter)]);
                let mut app = PongProbe::default();
                let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
                expected.extend(leave_test_wire(compression, &[ready_bytes]));
                expect(&mut waiter_socket, &expected);
                wait_until(|| {
                    let waiter = sessions.get_mut(&peer.connection).unwrap();
                    waiter.service(&mut app, &stop).unwrap();
                    waiter.idle.disconnect_requested()
                });

                let mut gates = HostFrameGates::default();
                let mut dispatch = NormalDispatchGate::default();
                assert!(!gates.poll_active(79));
                assert!(gates.poll_active(119));
                elapsed.store(120, Ordering::Relaxed);
                advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch).unwrap();

                elapsed.store(159, Ordering::Relaxed);
                waiter_socket
                    .write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                    .unwrap();
                wait_until(|| {
                    let waiter = sessions.get_mut(&peer.connection).unwrap();
                    waiter.service(&mut app, &stop).unwrap();
                    waiter.setup_pongs == 1
                });
                active_socket
                    .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                    .unwrap();
                wait_until(|| sessions[&active_peer.connection].io.input_has_ended());
                assert!(gates.poll_active(159));
                advance_frame(&mut sessions, &mut app, 2, &clock, &stop, &mut dispatch).unwrap();
                expect(
                    &mut active_socket,
                    &leave_test_wire(compression, &[vec![0xb0], vec![0x05, 0x06]]),
                );
                assert!(!sessions.values().any(Session::active));
                assert_eq!(sessions[&peer.connection].setup_pongs, 1);

                gates.finish_active(true);
                elapsed.store(160, Ordering::Relaxed);
                assert!(!gates.poll_joining(160));
                // The same writer sees this marker after any earlier Pong job.
                let marker = ServerMessage::LoadComplete(s2c::LoadComplete {});
                let expected = leave_test_wire(compression, &[marker.encode()]);
                assert!(
                    sessions[&peer.connection]
                        .io
                        .send(vec![marker], Vec::new(), None)
                );
                expect(&mut waiter_socket, &expected);

                elapsed.store(199, Ordering::Relaxed);
                assert!(gates.poll_joining(199));
                advance_joining_frame(&mut sessions, &clock, &stop, &mut dispatch);
                let mut drain = Drain::default();
                wait_until(|| {
                    for session in sessions.values_mut() {
                        session.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    sessions.is_empty()
                });
                let mut terminal = Vec::new();
                waiter_socket.read_to_end(&mut terminal).unwrap();
                assert_eq!(
                    terminal,
                    leave_test_wire(compression, &[terminated().encode()])
                );
                assert_eq!(app.saves, [active_peer]);
                assert!(drain.error.is_none());
            });
        }
    }

    #[test]
    fn admitted_peer_can_join_after_disconnect() {
        assert_admitted_peer_can_join(
            ClientMessage::Disconnect(c2s::Disconnect {}),
            false,
            Compression::Raw,
        );
    }

    #[test]
    fn armed_setup_hands_request_to_pipelined_join_act() {
        for compression in [Compression::Raw, Compression::Huffman] {
            assert_admitted_peer_can_join(
                ClientMessage::RequestDisconnect(c2s::RequestDisconnect {}),
                true,
                compression,
            );
        }
    }

    fn assert_admitted_peer_can_join(
        command: ClientMessage,
        force_disconnect: bool,
        compression: Compression,
    ) {
        use std::sync::atomic::{AtomicU64, Ordering};

        struct JoinProbe(bool);

        impl MultiPeerApplication for JoinProbe {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                assert!(!self.0);
                self.0 = true;
                Ok(ApplicationLoad::Ready(vec![ServerMessage::LoadComplete(
                    s2c::LoadComplete {},
                )]))
            }

            fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                assert!(inputs.is_empty());
                Ok(Vec::new())
            }

            fn queue_active_pongs(&self, _: Peer) -> bool {
                true
            }

            fn save(&mut self, _: Peer) -> io::Result<()> {
                unreachable!()
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let mut input = command.encode();
        let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
        if force_disconnect {
            input.extend_from_slice(&ping);
        }
        input.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
        let connection = greet_connection(socket, compression, None)
            .unwrap()
            .with_buffered_input(input);
        let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
        let peer = Peer {
            identity: PeerIdentity(1),
            connection: ConnectionId(1),
        };
        let mut application = JoinProbe(false);
        let readiness = ticket.readiness(application.game_flags(peer));
        let ready_bytes = readiness.iter().flat_map(ServerMessage::encode).collect();
        let mut expected = vec![0xaf, u8::from(compression == Compression::Huffman)];
        expected.extend(leave_test_wire(compression, &[ready_bytes, vec![0x04]]));
        let stop = StopHandle::default();
        let catalogue = Catalogue::default();
        let elapsed = AtomicU64::new(80);
        let clock = || elapsed.load(Ordering::Relaxed);
        let deadline = Instant::now() + ADMISSION_TIMEOUT;
        thread::scope(|scope| {
            let io = peer::spawn(
                scope,
                connection,
                &stop,
                Some(Frame::Group(Box::new(readiness))),
                &clock,
                &catalogue,
                deadline,
            )
            .unwrap();
            let mut session = Session {
                registration: 0,
                peer,
                io,
                phase: Phase::Joining(deadline),
                idle: IdleWatchdog::new(0, false),
                setup_pongs: 0,
                active_pongs: 0,
                loaded: false,
                queue_active_pongs: false,
                load_complete: OwnerLoadComplete::Unsent,
                movement: OwnerMovement::default(),
                held: Vec::new(),
                deferred_inputs: VecDeque::new(),
                leave_requested: false,
                egress: None,
            };
            wait_until(|| {
                session.service(&mut application, &stop).unwrap();
                !matches!(session.phase, Phase::Joining(_))
            });
            assert!(session.active() && application.0);
            assert_eq!(session.idle.disconnect_requested(), force_disconnect);
            let mut wire = vec![0; expected.len()];
            client.read_exact(&mut wire).unwrap();
            assert_eq!(wire, expected);
            if force_disconnect {
                let mut sessions = BTreeMap::from([(peer.connection, session)]);
                let mut dispatch = NormalDispatchGate::default();
                assert!(dispatch.poll(41));
                assert_eq!(sessions[&peer.connection].setup_pongs, 1);
                advance_frame(
                    &mut sessions,
                    &mut application,
                    1,
                    &clock,
                    &stop,
                    &mut dispatch,
                )
                .unwrap();
                assert_eq!(sessions[&peer.connection].setup_pongs, 1);

                let marker = ServerMessage::LoadComplete(s2c::LoadComplete {});
                let expected = leave_test_wire(compression, &[marker.encode()]);
                assert!(
                    sessions[&peer.connection]
                        .io
                        .send(vec![marker], Vec::new(), None)
                );
                let mut wire = vec![0; expected.len()];
                client.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);

                elapsed.store(120, Ordering::Relaxed);
                client.write_all(&ping).unwrap();
                client
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                let expected = leave_test_wire(
                    compression,
                    &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                );
                let mut wire = vec![0; expected.len()];
                client.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);
                advance_frame(
                    &mut sessions,
                    &mut application,
                    2,
                    &clock,
                    &stop,
                    &mut dispatch,
                )
                .unwrap();
                let expected = leave_test_wire(compression, &[pong().encode().repeat(2)]);
                let mut wire = vec![0; expected.len()];
                client.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);
                session = sessions.remove(&peer.connection).unwrap();
                assert!(session.active());
                assert_eq!(session.setup_pongs, 0);
            }
            session.close(false);
            assert!(session.io.handler.join().unwrap().live);
        });
    }

    #[test]
    fn writer_holds_the_preload_stop_frames_when_readiness_was_skipped() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let connection = greet_connection(socket, Compression::Huffman, None).unwrap();
        let stop = StopHandle::default();
        let clock = || 0;
        let catalogue = Catalogue::default();
        let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
        let readiness = ticket.readiness(s2c::GameFlags::default());
        stop.request_stop();

        thread::scope(|scope| {
            let mut io = peer::spawn(
                scope,
                connection,
                &stop,
                Some(Frame::Group(Box::new(readiness))),
                &clock,
                &catalogue,
                Instant::now() + ADMISSION_TIMEOUT,
            )
            .unwrap();
            let ack = io
                .terminal(
                    vec![
                        Frame::Packet(terminated()),
                        Frame::Packet(exit_successful()),
                    ],
                    true,
                    Vec::new(),
                )
                .unwrap();
            ack.recv_timeout(TIMEOUT).unwrap();
            io.close();
            let exit = io.handler.join().unwrap();
            assert!(exit.live);
            exit.connection
                .shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT)
                .unwrap();
        });

        let mut wire = Vec::new();
        client.read_to_end(&mut wire).unwrap();
        assert_eq!(wire, [0xaf, 0x01, 0xb0]);
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Advance(u32),
        Checkpoint(u32, Vec<Peer>),
        WatchdogCheckpoint(u32, Vec<Peer>, Vec<Peer>),
        Save(Peer),
    }

    struct Probe<'a> {
        events: Vec<Event>,
        replies: [Peer; 2],
        stop_during_advance: Option<&'a StopHandle>,
        watch_checkpoint: Option<&'a TcpStream>,
    }

    impl MultiPeerApplication for Probe<'_> {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn advance(&mut self, frame: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            self.events.push(Event::Advance(frame));
            if let Some(stop) = self.stop_during_advance {
                stop.request_stop();
            }
            Ok(self
                .replies
                .iter()
                .map(|peer| PeerReply {
                    to: peer.connection,
                    message: ServerMessage::LoadComplete(s2c::LoadComplete {}),
                })
                .collect())
        }

        fn save_periodic(&mut self, frame: u32, peers: &[Peer]) -> io::Result<()> {
            if let Some(socket) = self.watch_checkpoint {
                socket.set_nonblocking(true)?;
                assert!(
                    matches!((&*socket).read(&mut [0]), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
                );
                socket.set_nonblocking(false)?;
            }
            self.events.push(Event::Checkpoint(frame, peers.to_vec()));
            Ok(())
        }

        fn save(&mut self, peer: Peer) -> io::Result<()> {
            self.events.push(Event::Save(peer));
            Ok(())
        }
    }

    struct CheckpointProbe {
        inner: Probe<'static>,
    }

    impl MultiPeerApplication for CheckpointProbe {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            self.inner.advance(frame, inputs)
        }

        fn save_frame_checkpoints(
            &mut self,
            frame: u32,
            survivors: &mut dyn Iterator<Item = Peer>,
            watchdog_expiries: &[Peer],
        ) -> io::Result<()> {
            if !watchdog_expiries.is_empty() {
                self.inner.events.push(Event::WatchdogCheckpoint(
                    frame,
                    survivors.collect(),
                    watchdog_expiries.to_vec(),
                ));
            }
            Ok(())
        }

        fn save(&mut self, peer: Peer) -> io::Result<()> {
            self.inner.save(peer)
        }
    }

    #[test]
    fn seller_input_keeps_the_next_sale_and_leave_in_order_while_waiting() {
        let stop = StopHandle::default();
        let clock = || 0;
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (mut client, mut socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
            let sale = |item_id| ClientMessage::NpcSell(c2s::NpcSell {
                npc_id: 10,
                item_id,
                item_mode: 0,
                zero_0b: 0,
                cost: 0,
            });
            // Include the requests held behind JoinAct as well as a fresh socket input.
            for item in [1, 2] {
                let message = sale(item);
                client.held.push(peer::Packet {
                    frame: message.encode(),
                    message,
                    received_at: 0,
                    load_complete_written: true,
                });
            }
            socket.write_all(&sale(3).encode()).unwrap();
            // The catalogue is answered by the same reader after the third command is queued.
            socket.write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode()).unwrap();
            let reply = hosted_games(None, 0)[1].as_ref().unwrap().encode();
            socket.read_exact(&mut vec![0; reply.len()]).unwrap();
            for item in 1..=3 {
                let mut inputs = Vec::new();
                assert!(client.collect_inputs(&mut inputs, &mut Vec::new(), false, InputBatch::ThroughSale).is_none());
                assert_eq!(inputs.len(), 1);
                assert_eq!(inputs[0].frame, sale(item).encode());
                assert!(client.collect_inputs(&mut inputs, &mut Vec::new(), false, InputBatch::Deferred).is_none());
                assert_eq!(inputs.len(), 1);
            }
            socket.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode()).unwrap();
            let deadline = Instant::now() + TIMEOUT;
            loop {
                let mut inputs = Vec::new();
                let end = client.collect_inputs(&mut inputs, &mut Vec::new(), false, InputBatch::ThroughSale);
                assert!(inputs.is_empty());
                if let Some(departure) = end {
                    assert!(matches!(departure, Departure::Leave));
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
        });
    }

    #[test]
    fn active_catalogue_is_not_frame_input_or_idle_activity() {
        let stop = StopHandle::default();
        let clock = || 45_001;
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (mut alpha, mut socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
            alpha.idle.refresh(0);
            socket
                .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                .unwrap();
            let expected = hosted_games(None, 0)[1].as_ref().unwrap().encode();
            let mut reply = vec![0; expected.len()];
            socket.read_exact(&mut reply).unwrap();
            assert_eq!(reply, expected);
            let mut inputs = Vec::new();
            assert!(alpha.collect_inputs(&mut inputs, &mut Vec::new(), false, InputBatch::Normal).is_none());
            assert!(inputs.is_empty());
            assert!(matches!(
                alpha.idle.termination(clock()),
                Some(crate::session::SessionEnd::TimedOut)
            ));
        });
    }

    #[test]
    fn shared_checkpoint_runs_after_idle_maintenance_and_before_addressed_writes() {
        for expire_alpha in [false, true] {
            let stop = StopHandle::default();
            let now = 45_001;
            let clock = || now;
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (mut alpha, mut alpha_socket) =
                    active_peer(scope, 1, &stop, &clock, &catalogue);
                let (beta, mut beta_socket) = active_peer(scope, 2, &stop, &clock, &catalogue);
                let identities = [alpha.peer, beta.peer];
                if expire_alpha {
                    alpha.idle.refresh(0);
                }
                let mut sessions =
                    BTreeMap::from([(alpha.peer.connection, alpha), (beta.peer.connection, beta)]);
                let mut application = Probe {
                    events: Vec::new(),
                    replies: identities,
                    stop_during_advance: None,
                    watch_checkpoint: Some(&beta_socket),
                };
                advance_frame(
                    &mut sessions,
                    &mut application,
                    PERIODIC_SAVE_FRAMES,
                    &clock,
                    &stop,
                    &mut NormalDispatchGate::default(),
                )
                .unwrap();
                let mut expected = vec![Event::Advance(PERIODIC_SAVE_FRAMES)];
                let eligible = if expire_alpha {
                    expected.push(Event::Save(identities[0]));
                    vec![identities[1]]
                } else {
                    identities.to_vec()
                };
                expected.push(Event::Checkpoint(PERIODIC_SAVE_FRAMES, eligible));
                assert_eq!(application.events, expected);
                assert_eq!(
                    one_byte(&mut alpha_socket),
                    if expire_alpha { 0xb0 } else { 0x04 }
                );
                assert_eq!(one_byte(&mut beta_socket), 0x04);
            });
        }
    }

    #[test]
    fn a_timeout_disconnect_saves_every_survivor_outside_the_periodic_frame() {
        // Save and disconnect the timed-out player, then save survivors regardless of the frame
        // number.
        const FRAME: u32 = 2_048;
        for expire_alpha in [false, true] {
            let stop = StopHandle::default();
            let clock = || 45_001;
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (mut alpha, mut alpha_socket) =
                    active_peer(scope, 1, &stop, &clock, &catalogue);
                let (beta, mut beta_socket) = active_peer(scope, 2, &stop, &clock, &catalogue);
                let identities = [alpha.peer, beta.peer];
                if expire_alpha {
                    alpha.idle.refresh(0);
                }
                let mut sessions =
                    BTreeMap::from([(alpha.peer.connection, alpha), (beta.peer.connection, beta)]);
                let mut application = Probe {
                    events: Vec::new(),
                    replies: identities,
                    stop_during_advance: None,
                    watch_checkpoint: None,
                };
                advance_frame(
                    &mut sessions,
                    &mut application,
                    FRAME,
                    &clock,
                    &stop,
                    &mut NormalDispatchGate::default(),
                )
                .unwrap();
                let mut expected = vec![Event::Advance(FRAME)];
                if expire_alpha {
                    expected.push(Event::Save(identities[0]));
                    expected.push(Event::Checkpoint(FRAME, vec![identities[1]]));
                }
                assert_eq!(application.events, expected);
                assert_eq!(
                    one_byte(&mut alpha_socket),
                    if expire_alpha { 0xb0 } else { 0x04 }
                );
                assert_eq!(one_byte(&mut beta_socket), 0x04);
            });
        }
    }

    #[test]
    fn active_watchdog_checkpoints_survivors_only_after_a_due_strict_expiry() {
        use std::sync::atomic::{AtomicU64, Ordering};

        const STAMP: u64 = 400_000;
        const EQUALITY: u64 = STAMP + 45_000;
        for (frame, read_closed) in [(2_048, false), (PERIODIC_SAVE_FRAMES, false), (2_048, true)] {
            let stop = StopHandle::default();
            let elapsed = AtomicU64::new(EQUALITY - 40);
            let clock = || elapsed.load(Ordering::Relaxed);
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (mut alpha, mut alpha_socket) =
                    active_peer(scope, 1, &stop, &clock, &catalogue);
                let (mut beta, mut beta_socket) = active_peer(scope, 2, &stop, &clock, &catalogue);
                let peers = [alpha.peer, beta.peer];
                alpha.idle.refresh(STAMP);
                beta.idle.refresh(clock());
                let mut sessions =
                    BTreeMap::from([(peers[0].connection, alpha), (peers[1].connection, beta)]);
                let mut app = CheckpointProbe {
                    inner: Probe {
                        events: Vec::new(),
                        replies: peers,
                        stop_during_advance: None,
                        watch_checkpoint: None,
                    },
                };
                let mut gates = HostFrameGates::default();
                let mut dispatch = NormalDispatchGate::default();
                assert!(!gates.poll_active(clock()));
                elapsed.store(EQUALITY, Ordering::Relaxed);
                assert!(gates.poll_active(clock()));
                advance_frame(
                    &mut sessions,
                    &mut app,
                    frame - 1,
                    &clock,
                    &stop,
                    &mut dispatch,
                )
                .unwrap();
                assert_eq!(app.inner.events, [Event::Advance(frame - 1)]);
                assert_eq!(one_byte(&mut alpha_socket), 0x04);
                assert_eq!(one_byte(&mut beta_socket), 0x04);

                if read_closed {
                    alpha_socket.shutdown(std::net::Shutdown::Write).unwrap();
                    wait_until(|| sessions[&peers[0].connection].io.input_has_ended());
                }
                assert!(!gates.poll_active(EQUALITY + 39));
                elapsed.store(EQUALITY + 40, Ordering::Relaxed);
                assert!(gates.poll_active(clock()));
                advance_frame(&mut sessions, &mut app, frame, &clock, &stop, &mut dispatch)
                    .unwrap();

                let mut expected = vec![
                    Event::Advance(frame - 1),
                    Event::Advance(frame),
                    Event::Save(peers[0]),
                ];
                if !read_closed {
                    expected.push(Event::WatchdogCheckpoint(
                        frame,
                        vec![peers[1]],
                        vec![peers[0]],
                    ));
                }
                assert_eq!(app.inner.events, expected);
                assert_eq!(one_byte(&mut alpha_socket), 0xb0);
                assert_eq!(one_byte(&mut beta_socket), 0x04);
            });
        }
    }

    #[test]
    fn game_checkpoint_receives_surviving_peers_after_the_frame_started() {
        #[derive(Default)]
        struct GameCheckpoint {
            started: Vec<Peer>,
            saved: Vec<Peer>,
        }
        impl MultiPeerApplication for GameCheckpoint {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }
            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }
            fn frame_started(&mut self, _: u32, peers: &mut dyn Iterator<Item = Peer>) {
                self.started.extend(peers);
            }
            fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                assert_eq!(self.started.len(), 2);
                Ok(Vec::new())
            }
            fn checkpoint_due(&self, frame: u32) -> bool {
                frame == 41
            }
            fn save_periodic(&mut self, _: u32, peers: &[Peer]) -> io::Result<()> {
                self.saved.extend_from_slice(peers);
                Ok(())
            }
            fn save(&mut self, _: Peer) -> io::Result<()> {
                Ok(())
            }
        }
        let stop = StopHandle::default();
        let clock = || 45_001;
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (mut first, _first_socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
            let (second, _second_socket) = active_peer(scope, 9, &stop, &clock, &catalogue);
            first.idle.refresh(0);
            let peers = [first.peer, second.peer];
            let mut sessions =
                BTreeMap::from([(peers[0].connection, first), (peers[1].connection, second)]);
            let mut app = GameCheckpoint::default();
            advance_frame(
                &mut sessions,
                &mut app,
                41,
                &clock,
                &stop,
                &mut NormalDispatchGate::default(),
            )
            .unwrap();
            assert_eq!(app.started, peers);
            assert_eq!(app.saved, [peers[1]]);
        });
    }

    #[test]
    fn voluntary_leave_discards_only_the_departing_peers_pending_intrinsic_hotkey() {
        #[derive(Default)]
        struct SaveProbe {
            bindings: BTreeMap<ConnectionId, u16>,
            saved: Vec<(Peer, u16)>,
        }

        impl MultiPeerApplication for SaveProbe {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }

            fn leave_precedes_pending_hotkeys(&self) -> bool {
                true
            }

            fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                for input in inputs {
                    let ClientMessage::BindHotkey(bind) = &input.message else {
                        panic!("expected an intrinsic hotkey bind");
                    };
                    self.bindings.insert(input.peer.connection, bind.skill);
                }
                Ok(Vec::new())
            }

            fn save(&mut self, peer: Peer) -> io::Result<()> {
                self.saved.push((peer, self.bindings[&peer.connection]));
                Ok(())
            }
        }

        let stop = StopHandle::default();
        let clock = || 80;
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (first, mut departing) = active_peer(scope, 1, &stop, &clock, &catalogue);
            let (second, mut surviving) = active_peer(scope, 2, &stop, &clock, &catalogue);
            let [first_peer, second_peer] = [first.peer, second.peer];
            let mut sessions = BTreeMap::from([
                (first_peer.connection, first),
                (second_peer.connection, second),
            ]);
            let mut app = SaveProbe::default();
            let mut dispatch = NormalDispatchGate::default();
            let stage_bind = |peer: &mut TcpStream, skill| {
                let mut input = intrinsic_hotkey_bind(skill).encode();
                input.extend(MoveCommand::Ping { tick: 1, delay: 0 }.encode());
                peer.write_all(&input).unwrap();
                // The direct Pong acknowledges the Ping after the earlier bind
                // has been published to the owner by this writer.
                let expected = pong().encode();
                let mut wire = vec![0; expected.len()];
                peer.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);
            };
            let mut gate = HostFrameGates::default();
            assert!(!gate.poll_active(0));
            stage_bind(&mut departing, 36);
            assert!(gate.poll_active(40));
            advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch).unwrap();
            assert_eq!(app.bindings[&first_peer.connection], 36);

            stage_bind(&mut surviving, 103);
            let mut input = intrinsic_hotkey_bind(40).encode();
            input.extend(ClientMessage::EndGame(c2s::EndGame {}).encode());
            departing.write_all(&input).unwrap();
            // EndGame's owner input is queued before the writer publishes this cutoff.
            wait_until(|| sessions[&first_peer.connection].io.input_has_ended());
            assert!(gate.poll_active(80));
            advance_frame(&mut sessions, &mut app, 2, &clock, &stop, &mut dispatch).unwrap();
            let mut terminal = [0; 3];
            departing.read_exact(&mut terminal).unwrap();
            assert_eq!(terminal, [0xb0, 0x05, 0x06]);
            assert_eq!(app.bindings[&second_peer.connection], 103);

            let mut drain = Drain::default();
            wait_until(|| {
                sessions
                    .get_mut(&first_peer.connection)
                    .unwrap()
                    .service(&mut app, &stop)
                    .unwrap();
                retire_finished(
                    &mut sessions,
                    &mut app,
                    &mut drain,
                    &stop,
                    &catalogue,
                    false,
                );
                !sessions.contains_key(&first_peer.connection)
            });
            assert_eq!(departing.read(&mut [0]).unwrap(), 0);
            assert!(sessions[&second_peer.connection].active());
            assert!(drain.error.is_none());
            assert_eq!(app.saved, [(first_peer, 36)]);
        });
    }

    #[test]
    fn committed_half_closed_leave_finishes_when_advance_requests_host_stop() {
        let stop = StopHandle::default();
        let clock = || 40;
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (alpha, mut alpha_socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
            let (beta, mut beta_socket) = active_peer(scope, 2, &stop, &clock, &catalogue);
            let identities = [alpha.peer, beta.peer];
            alpha_socket
                .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                .unwrap();
            alpha_socket.shutdown(std::net::Shutdown::Write).unwrap();
            wait_until(|| alpha.io.input_has_ended());
            let mut sessions =
                BTreeMap::from([(alpha.peer.connection, alpha), (beta.peer.connection, beta)]);
            let mut application = Probe {
                events: Vec::new(),
                replies: identities,
                stop_during_advance: Some(&stop),
                watch_checkpoint: None,
            };
            advance_frame(
                &mut sessions,
                &mut application,
                1,
                &clock,
                &stop,
                &mut NormalDispatchGate::default(),
            )
            .unwrap();
            let mut graceful = [0; 4];
            alpha_socket.read_exact(&mut graceful).unwrap();
            assert_eq!(graceful, [0xb0, 0x04, 0x05, 0x06]);

            let mut drain = Drain::default();
            wait_until(|| {
                for session in sessions.values_mut() {
                    session.service(&mut application, &stop).unwrap();
                }
                retire_finished(
                    &mut sessions,
                    &mut application,
                    &mut drain,
                    &stop,
                    &catalogue,
                    false,
                );
                sessions.is_empty()
            });
            assert_eq!(alpha_socket.read(&mut [0]).unwrap(), 0);
            assert_eq!(one_byte(&mut beta_socket), 0xb0);
            assert_eq!(one_byte(&mut beta_socket), 0x06);
            assert_eq!(drain.survivors.len(), 1);
            assert!(drain.error.is_none());
            assert_eq!(application.events.first(), Some(&Event::Advance(1)));
            assert_eq!(application.events.len(), 3);
            for peer in identities {
                assert!(application.events.contains(&Event::Save(peer)));
            }
        });
    }

    struct LeaveQueueProbe {
        alpha: Peer,
        beta: Peer,
        replies: Option<Vec<ServerMessage>>,
        saves: Vec<Peer>,
        alpha_socket: TcpStream,
    }

    impl MultiPeerApplication for LeaveQueueProbe {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            assert_eq!(frame, 1);
            assert!(inputs.is_empty());
            let mut replies: Vec<_> = self
                .replies
                .take()
                .unwrap()
                .into_iter()
                .map(|message| PeerReply {
                    to: self.alpha.connection,
                    message,
                })
                .collect();
            replies.push(PeerReply {
                to: self.beta.connection,
                message: ServerMessage::LoadComplete(s2c::LoadComplete {}),
            });
            Ok(replies)
        }

        fn queue_graceful_leave_replies(&self, peer: Peer) -> bool {
            peer == self.alpha
        }

        fn save(&mut self, peer: Peer) -> io::Result<()> {
            if peer == self.alpha {
                self.alpha_socket.set_nonblocking(true)?;
                assert_eq!(
                    (&self.alpha_socket).read(&mut [0]).unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                self.alpha_socket.set_nonblocking(false)?;
            }
            self.saves.push(peer);
            Ok(())
        }
    }

    #[test]
    fn queued_graceful_leave_is_atomic_for_validation_and_local_to_its_peer() {
        for compression in [Compression::Raw, Compression::Huffman] {
            for LeaveFixture { replies, groups } in queued_leave_fixtures() {
                let stop = StopHandle::default();
                let clock = || 40;
                let catalogue = Catalogue::default();
                thread::scope(|scope| {
                    let (alpha, mut alpha_socket) = active_peer_with_compression(
                        scope,
                        1,
                        &stop,
                        &clock,
                        &catalogue,
                        compression,
                    );
                    let (beta, mut beta_socket) = active_peer_with_compression(
                        scope,
                        2,
                        &stop,
                        &clock,
                        &catalogue,
                        compression,
                    );
                    alpha_socket
                        .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                        .unwrap();
                    alpha_socket.shutdown(std::net::Shutdown::Write).unwrap();
                    wait_until(|| alpha.io.input_has_ended());
                    let mut application = LeaveQueueProbe {
                        alpha: alpha.peer,
                        beta: beta.peer,
                        replies: Some(replies),
                        saves: Vec::new(),
                        alpha_socket: alpha_socket.try_clone().unwrap(),
                    };
                    let alpha_id = alpha.peer.connection;
                    let mut sessions =
                        BTreeMap::from([(alpha_id, alpha), (beta.peer.connection, beta)]);
                    advance_frame(
                        &mut sessions,
                        &mut application,
                        1,
                        &clock,
                        &stop,
                        &mut NormalDispatchGate::default(),
                    )
                    .unwrap();

                    let expected = leave_test_wire(compression, &groups);
                    let mut wire = vec![0; expected.len()];
                    alpha_socket.read_exact(&mut wire).unwrap();
                    assert_eq!(wire, expected);

                    let mut drain = Drain::default();
                    wait_until(|| {
                        if let Some(session) = sessions.get_mut(&alpha_id) {
                            session.service(&mut application, &stop).unwrap();
                        }
                        retire_finished(
                            &mut sessions,
                            &mut application,
                            &mut drain,
                            &stop,
                            &catalogue,
                            false,
                        );
                        !sessions.contains_key(&alpha_id)
                    });
                    assert_eq!(application.saves, [application.alpha]);
                    assert_eq!(alpha_socket.read(&mut [0]).unwrap(), 0);
                    assert!(sessions.values().all(Session::active));

                    // Read the frame reply before asking the socket worker for an inline pong.
                    let expected = leave_test_wire(compression, &[vec![0x04]]);
                    let mut wire = vec![0; expected.len()];
                    beta_socket.read_exact(&mut wire).unwrap();
                    assert_eq!(wire, expected);

                    beta_socket
                        .write_all(
                            &ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }).encode(),
                        )
                        .unwrap();
                    let pong = ServerMessage::Motion(ServerMotion::Pong { module: 0 });
                    let expected = leave_test_wire(compression, &[pong.encode()]);
                    let mut wire = vec![0; expected.len()];
                    beta_socket.read_exact(&mut wire).unwrap();
                    assert_eq!(wire, expected);

                    sessions
                        .values_mut()
                        .for_each(|session| session.close(false));
                    wait_until(|| {
                        retire_finished(
                            &mut sessions,
                            &mut application,
                            &mut drain,
                            &stop,
                            &catalogue,
                            false,
                        );
                        sessions.is_empty()
                    });
                    assert_eq!(application.saves, [application.alpha, application.beta]);
                    assert!(drain.error.is_none());
                });
            }
        }
    }

    #[derive(Default)]
    struct PongProbe {
        saves: Vec<Peer>,
        ready: Option<Peer>,
        markers: Vec<Peer>,
    }

    impl MultiPeerApplication for PongProbe {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            assert!(inputs.is_empty(), "heartbeat reached the application");
            Ok(self
                .markers
                .iter()
                .map(|peer| PeerReply {
                    to: peer.connection,
                    message: exit_successful(),
                })
                .collect())
        }

        fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
            self.ready == Some(peer)
        }

        fn save(&mut self, peer: Peer) -> io::Result<()> {
            self.saves.push(peer);
            Ok(())
        }
    }

    #[derive(Default)]
    struct RouteProbe {
        reply: Option<Peer>,
        correction: Option<(Peer, u16)>,
        before_admit: Option<Box<dyn FnOnce()>>,
        observations: Vec<PeerReply>,
        cohorts: Vec<(u32, Vec<Peer>, usize)>,
        steps: Vec<(Peer, u32, Vec<u16>)>,
        inputs: Vec<(u32, Peer, u16)>,
    }

    impl MultiPeerApplication for RouteProbe {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }
        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }
        fn save(&mut self, _: Peer) -> io::Result<()> {
            Ok(())
        }
        fn owner_ready_for_load_complete(&self, _: Peer) -> bool {
            true
        }

        fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            for input in inputs {
                let ClientMessage::Move(MoveCommand::Walk(point)) = &input.message else {
                    panic!("expected an ordinary Walk");
                };
                self.inputs.push((frame, input.peer, point.x));
            }
            Ok(self
                .reply
                .take()
                .into_iter()
                .map(|peer| PeerReply {
                    to: peer.connection,
                    message: exit_successful(),
                })
                .collect())
        }

        fn observe_ready_peers(
            &mut self,
            frame: u32,
            peers: &mut dyn Iterator<Item = Peer>,
        ) -> Vec<PeerReply> {
            self.cohorts
                .push((frame, peers.collect(), self.steps.len()));
            std::mem::take(&mut self.observations)
        }

        fn admit_ready_owner_command(
            &mut self,
            peer: Peer,
            frame: u32,
            command: &ClientMessage,
        ) -> Result<(), Option<s2c::Reassign>> {
            if let Some(before_admit) = self.before_admit.take() {
                before_admit();
            }
            if let ClientMessage::Move(MoveCommand::Walk(point)) = command
                && self.correction == Some((peer, point.x))
            {
                return Err(Some(s2c::Reassign {
                    unit_type: 0,
                    unit_id: u32::from(peer.identity.0),
                    x: frame as u16,
                    y: point.y,
                    reassign: 1,
                }));
            }
            Ok(())
        }

        fn advance_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ClientMessage]) {
            let targets = walks
                .iter()
                .map(|command| {
                    let ClientMessage::Move(MoveCommand::Walk(point)) = command else {
                        panic!("expected an ordinary Walk");
                    };
                    point.x
                })
                .collect();
            self.steps.push((peer, frame, targets));
        }
    }

    fn route_walk(x: u16) -> ClientMessage {
        ClientMessage::Move(MoveCommand::Walk(d2_gs::d2gs::Position {
            x,
            y: 1,
        }))
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    struct DisplayExpiry {
        owner: Peer,
        unit: (u8, u32),
        revision: u64,
    }

    struct DisplayRequest {
        owner: Peer,
        recipient: Peer,
        unit: (u8, u32),
        text: &'static [u8],
        lifetime: u64,
    }

    struct DeadlineEgressProbe {
        events: crate::tick::FrameEvents<DisplayExpiry>,
        revision: u64,
        requests: Vec<DisplayRequest>,
        actors: Vec<Peer>,
        ready: (u32, Vec<Peer>),
        current: BTreeMap<(ConnectionId, u8, u32), (DisplayExpiry, Peer)>,
    }

    impl MultiPeerApplication for DeadlineEgressProbe {
        fn game_flags(&self, _: Peer) -> s2c::GameFlags {
            unreachable!()
        }

        fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
            unreachable!()
        }

        fn save(&mut self, _: Peer) -> io::Result<()> {
            Ok(())
        }

        fn owner_ready_for_load_complete(&self, _: Peer) -> bool {
            true
        }

        fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
            self.actors = inputs
                .iter()
                .filter_map(|input| match &input.message {
                    ClientMessage::Chat(chat) if chat.message.as_slice() == b"fixture display" => {
                        Some(input.peer)
                    }
                    _ => None,
                })
                .collect();
            Ok(Vec::new())
        }

        fn observe_ready_peers(
            &mut self,
            frame: u32,
            peers: &mut dyn Iterator<Item = Peer>,
        ) -> Vec<PeerReply> {
            let (absolute, due) = self.events.advance().unwrap();
            assert_eq!(absolute as u32, frame);
            self.ready = (frame, peers.collect());
            let ready = &self.ready.1;
            let mut replies = Vec::new();
            for request in self.requests.drain(..) {
                if !self.actors.contains(&request.owner)
                    || !ready.contains(&request.owner)
                    || !ready.contains(&request.recipient)
                {
                    continue;
                }
                self.revision += 1;
                let expiry = DisplayExpiry {
                    owner: request.owner,
                    unit: request.unit,
                    revision: self.revision,
                };
                let (unit_type, unit_id) = expiry.unit;
                self.current.insert(
                    (expiry.owner.connection, unit_type, unit_id),
                    (expiry, request.recipient),
                );
                // Inject both same-frame and late attempts for the same revision.
                for delay in [request.lifetime, request.lifetime, request.lifetime + 1] {
                    self.events.schedule_after(delay, expiry).unwrap();
                }
                replies.push(PeerReply {
                    to: request.recipient.connection,
                    message: fixture_display(request.unit, request.text),
                });
            }
            for expiry in due {
                let (unit_type, unit_id) = expiry.unit;
                let key = (expiry.owner.connection, unit_type, unit_id);
                let Some(&(current, recipient)) = self.current.get(&key) else {
                    continue;
                };
                if current != expiry {
                    continue;
                }
                self.current.remove(&key);
                if ready.contains(&expiry.owner) && ready.contains(&recipient) {
                    replies.push(PeerReply {
                        to: recipient.connection,
                        message: fixture_clear(expiry.unit),
                    });
                }
            }
            replies
        }
    }

    fn fixture_display((unit_type, unit_id): (u8, u32), text: &[u8]) -> ServerMessage {
        ServerMessage::Chat(s2c::Chat {
            chat_type: 5,
            unit_type,
            unit_id,
            message: text.to_vec(),
            ..Default::default()
        })
    }

    fn fixture_clear((unit_type, unit_id): (u8, u32)) -> ServerMessage {
        ServerMessage::PlayerInProximity(s2c::PlayerInProximity { unit_type, unit_id })
    }

    #[test]
    fn replaceable_deadline_egress_uses_ready_connection_fences() {
        use std::{cell::Cell, net::Shutdown};

        const FIRST: (u8, u32) = (1, 0x1122_3344);
        const OTHER: (u8, u32) = (2, FIRST.1);
        const OLD_OWNER: (u8, u32) = (1, FIRST.1 + 1);
        const OLD_RECIPIENT: (u8, u32) = (2, FIRST.1 + 1);
        const STOP_UNIT: (u8, u32) = (1, FIRST.1 + 2);
        let start = u32::MAX - 2;

        for compression in [Compression::Raw, Compression::Huffman] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let marker = hosted_games(None, 0)[1].as_ref().unwrap().encode();
            let marker_request = ClientMessage::JoinList(c2s::JoinList {}).encode();
            let arm = ClientMessage::Chat(c2s::Chat {
                message: b"fixture display".to_vec(),
                ..Default::default()
            })
            .encode();
            let expect_wire = |socket: &mut TcpStream, groups: &[Vec<u8>]| {
                let expected = leave_test_wire(compression, groups);
                let mut actual = vec![0; expected.len()];
                socket.read_exact(&mut actual).unwrap();
                assert_eq!(actual, expected);
            };
            let fence_input = |socket: &mut TcpStream| {
                socket.write_all(&marker_request).unwrap();
                expect_wire(socket, std::slice::from_ref(&marker));
            };
            let expect_output =
                |session: &Session<'_>, socket: &mut TcpStream, output: &[ServerMessage]| {
                    // A catalogue read can overtake queued writes. Queue the output marker
                    // behind application jobs on the same writer instead.
                    assert!(session.io.send(vec![pong()], Vec::new(), None));
                    let mut groups = Vec::new();
                    if !output.is_empty() {
                        groups.push(output.iter().flat_map(ServerMessage::encode).collect());
                    }
                    groups.push(pong().encode());
                    expect_wire(socket, &groups);
                };
            let wait_for = |condition: &mut dyn FnMut() -> bool| {
                let deadline = Instant::now() + TIMEOUT;
                while !condition() {
                    assert!(
                        Instant::now() < deadline,
                        "peer did not reach the expected cutoff"
                    );
                    thread::yield_now();
                }
            };

            thread::scope(|scope| {
                let (alpha, mut alpha_socket) =
                    active_peer_with_compression(scope, 1, &stop, &|| 0, &catalogue, compression);
                let (beta, mut beta_socket) =
                    active_peer_with_compression(scope, 2, &stop, &|| 0, &catalogue, compression);
                let (a, b) = (alpha.peer, beta.peer);
                let mut sessions = BTreeMap::from([(a.connection, alpha), (b.connection, beta)]);
                let retire =
                    |sessions: &mut BTreeMap<_, _>, app: &mut DeadlineEgressProbe, peer: Peer| {
                        let mut drain = Drain::default();
                        wait_for(&mut || {
                            retire_finished(sessions, app, &mut drain, &stop, &catalogue, false);
                            !sessions.contains_key(&peer.connection)
                        });
                        assert!(drain.error.is_none());
                        drain.survivors
                    };
                let mut app = DeadlineEgressProbe {
                    events: crate::tick::FrameEvents::new(u64::from(start) - 1),
                    revision: 0,
                    requests: Vec::new(),
                    actors: Vec::new(),
                    ready: (0, Vec::new()),
                    current: BTreeMap::new(),
                };
                let now = Cell::new(40);
                let mut gate = NormalDispatchGate::default();
                let mut tick = |sessions: &mut BTreeMap<_, _>,
                                app: &mut DeadlineEgressProbe,
                                frame| {
                    advance_frame(sessions, app, frame, &|| now.get(), &stop, &mut gate).unwrap();
                };
                let request = |owner, recipient, unit, text, lifetime| DisplayRequest {
                    owner,
                    recipient,
                    unit,
                    text,
                    lifetime,
                };

                tick(&mut sessions, &mut app, start);
                assert_eq!(app.ready, (start, vec![]));
                for socket in [&mut alpha_socket, &mut beta_socket] {
                    expect_wire(socket, &[vec![0x04]]);
                    fence_input(socket);
                }

                app.requests = vec![
                    request(a, b, FIRST, b"First", 2),
                    request(a, b, OTHER, b"Other type", 5),
                    request(b, a, FIRST, b"Wrong actor", 1),
                ];
                alpha_socket.write_all(&arm).unwrap();
                fence_input(&mut alpha_socket);
                tick(&mut sessions, &mut app, start + 1);
                assert_eq!(app.actors, [a]);
                expect_output(
                    &sessions[&b.connection],
                    &mut beta_socket,
                    &[
                        fixture_display(FIRST, b"First"),
                        fixture_display(OTHER, b"Other type"),
                    ],
                );
                expect_output(&sessions[&a.connection], &mut alpha_socket, &[]);

                tick(&mut sessions, &mut app, u32::MAX);
                expect_output(&sessions[&b.connection], &mut beta_socket, &[]);
                app.requests = vec![request(a, b, FIRST, b"Replacement", 1)];
                alpha_socket.write_all(&arm).unwrap();
                fence_input(&mut alpha_socket);
                tick(&mut sessions, &mut app, 0);
                expect_output(
                    &sessions[&b.connection],
                    &mut beta_socket,
                    &[fixture_display(FIRST, b"Replacement")],
                );
                tick(&mut sessions, &mut app, 1);
                expect_output(
                    &sessions[&b.connection],
                    &mut beta_socket,
                    &[fixture_clear(FIRST)],
                );
                assert!(app.current.contains_key(&(a.connection, OTHER.0, OTHER.1)));

                app.requests = vec![
                    request(b, a, OLD_OWNER, b"Old owner", 3),
                    request(a, b, OLD_RECIPIENT, b"Old recipient", 3),
                ];
                for socket in [&mut alpha_socket, &mut beta_socket] {
                    socket.write_all(&arm).unwrap();
                    fence_input(socket);
                }
                tick(&mut sessions, &mut app, 2);
                expect_output(
                    &sessions[&a.connection],
                    &mut alpha_socket,
                    &[fixture_display(OLD_OWNER, b"Old owner")],
                );
                expect_output(
                    &sessions[&b.connection],
                    &mut beta_socket,
                    &[fixture_display(OLD_RECIPIENT, b"Old recipient")],
                );

                // The old recipient leaves on the other unit type's deadline.
                app.requests = vec![request(b, a, FIRST, b"Leaving actor", 1)];
                let leave = ClientMessage::EndGame(c2s::EndGame {}).encode();
                beta_socket.write_all(&[&arm[..], &leave].concat()).unwrap();
                wait_for(&mut || sessions[&b.connection].io.input_has_ended());
                tick(&mut sessions, &mut app, 3);
                assert_eq!(app.actors, [b]);
                assert_eq!(app.ready, (3, vec![a]));
                expect_wire(&mut beta_socket, &[terminated().encode(), vec![5, 6]]);
                expect_output(&sessions[&a.connection], &mut alpha_socket, &[]);
                let departed = sessions.get_mut(&b.connection).unwrap();
                wait_for(&mut || {
                    departed.service(&mut app, &stop).unwrap();
                    matches!(departed.phase, Phase::Closing { .. })
                });
                assert!(retire(&mut sessions, &mut app, b).is_empty());
                assert_eq!(beta_socket.read(&mut [0]).unwrap(), 0);

                let (mut replacement, mut replacement_socket) =
                    active_peer_with_compression(scope, 3, &stop, &|| 0, &catalogue, compression);
                replacement.peer.identity = b.identity;
                let fresh = replacement.peer;
                sessions.insert(fresh.connection, replacement);
                now.set(80);
                app.requests = vec![request(a, fresh, FIRST, b"Before load receipt", 1)];
                alpha_socket.write_all(&arm).unwrap();
                fence_input(&mut alpha_socket);
                tick(&mut sessions, &mut app, 4);
                assert_eq!(app.ready, (4, vec![a]));
                expect_wire(&mut replacement_socket, &[vec![0x04]]);
                expect_output(&sessions[&fresh.connection], &mut replacement_socket, &[]);
                fence_input(&mut replacement_socket);

                // Reusing an identity grants neither the previous owner's expiry nor
                // the previous recipient's queued work.
                app.requests = vec![request(a, fresh, FIRST, b"New recipient", 1)];
                alpha_socket.write_all(&arm).unwrap();
                fence_input(&mut alpha_socket);
                tick(&mut sessions, &mut app, 5);
                assert_eq!(app.ready, (5, vec![a, fresh]));
                expect_output(&sessions[&a.connection], &mut alpha_socket, &[]);
                expect_output(
                    &sessions[&fresh.connection],
                    &mut replacement_socket,
                    &[fixture_display(FIRST, b"New recipient")],
                );
                let fin_key = (a.connection, FIRST.0, FIRST.1);
                assert_eq!(
                    app.current.get(&fin_key).map(|&(_, peer)| peer),
                    Some(fresh)
                );

                replacement_socket.shutdown(Shutdown::Write).unwrap();
                wait_for(&mut || sessions[&fresh.connection].io.input_has_ended());
                app.requests = vec![request(a, a, STOP_UNIT, b"Stop pending", 1)];
                alpha_socket.write_all(&arm).unwrap();
                fence_input(&mut alpha_socket);
                tick(&mut sessions, &mut app, 6);
                assert_eq!(app.ready, (6, vec![a]));
                assert!(!app.current.contains_key(&fin_key));
                assert!(matches!(
                    sessions[&fresh.connection].phase,
                    Phase::Closing { .. }
                ));
                assert!(retire(&mut sessions, &mut app, fresh).is_empty());
                assert_eq!(replacement_socket.read(&mut [0]).unwrap(), 0);
                expect_output(
                    &sessions[&a.connection],
                    &mut alpha_socket,
                    &[fixture_display(STOP_UNIT, b"Stop pending")],
                );

                advance_frame(
                    &mut sessions,
                    &mut app,
                    7,
                    &|| {
                        stop.request_stop();
                        now.get()
                    },
                    &stop,
                    &mut gate,
                )
                .unwrap();
                assert_eq!(app.ready, (6, vec![a]));
                assert_eq!(app.current.len(), 1);
                assert!(
                    app.current
                        .contains_key(&(a.connection, STOP_UNIT.0, STOP_UNIT.1))
                );
                let alpha = sessions.get_mut(&a.connection).unwrap();
                alpha.service(&mut app, &stop).unwrap();
                expect_wire(&mut alpha_socket, &[terminated().encode()]);
                wait_for(&mut || {
                    alpha.service(&mut app, &stop).unwrap();
                    matches!(alpha.phase, Phase::Closing { .. })
                });
                expect_wire(&mut alpha_socket, &[exit_successful().encode()]);
                let mut survivors = retire(&mut sessions, &mut app, a);
                assert_eq!(survivors.len(), 1);
                survivors
                    .pop()
                    .unwrap()
                    .shutdown_broadcast(Instant::now() + SOCKET_WRITE_TIMEOUT)
                    .unwrap();
                assert_eq!(one_byte(&mut alpha_socket), 0xb0);
                assert_eq!(alpha_socket.read(&mut [0]).unwrap(), 0);
            });
        }
    }

    #[test]
    fn observations_follow_ready_movement_and_stay_with_the_recipient_connection() {
        use d2_gs::{d2gs::Position, movement::UnitUpdate};
        use std::sync::{Mutex, atomic::AtomicBool};

        let create = || {
            ServerMessage::CreatePlayer(s2c::CreatePlayer {
                unit_id: 2,
                class_id: 1,
                name: b"Sibling".to_vec(),
                x: 88,
                y: 119,
            })
        };
        let snapshot = || {
            ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                unit_type: 0,
                unit_id: 2,
                position: Position { x: 87, y: 119 },
            }]))
        };
        let remove = || {
            ServerMessage::RemoveUnit(s2c::RemoveUnit {
                unit_type: 0,
                unit_id: 2,
            })
        };
        let to = |peer: Peer, message| PeerReply {
            to: peer.connection,
            message,
        };
        for compression in [Compression::Raw, Compression::Huffman] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let pause_next = AtomicBool::new(false);
            let (entered, waiting) = mpsc::channel();
            let (release, permit) = mpsc::channel();
            let permit = Mutex::new(permit);
            let alpha_clock = || {
                if pause_next.swap(false, Ordering::Relaxed) {
                    entered.send(()).unwrap();
                    permit.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                }
                0
            };
            let expect = |socket: &mut TcpStream, groups: &[Vec<u8>]| {
                let wire = leave_test_wire(compression, groups);
                let mut actual = vec![0; wire.len()];
                socket.read_exact(&mut actual).unwrap();
                assert_eq!(actual, wire);
            };
            let fence_writer = |socket: &mut TcpStream| {
                socket
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                expect(
                    socket,
                    &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                );
            };
            thread::scope(|scope| {
                let (alpha, mut alpha_socket) = active_peer_with_compression(
                    scope,
                    1,
                    &stop,
                    &alpha_clock,
                    &catalogue,
                    compression,
                );
                let (beta, mut beta_socket) =
                    active_peer_with_compression(scope, 2, &stop, &|| 0, &catalogue, compression);
                let (a, b) = (alpha.peer, beta.peer);
                let mut sessions = BTreeMap::from([(a.connection, alpha), (b.connection, beta)]);
                let mut app = RouteProbe::default();
                let mut gate = NormalDispatchGate::default();
                let mut tick = |sessions: &mut BTreeMap<_, _>, app: &mut RouteProbe, frame: u32| {
                    advance_frame(
                        sessions,
                        app,
                        frame,
                        &|| u64::from(frame) * 40,
                        &stop,
                        &mut gate,
                    )
                    .unwrap();
                };
                app.observations.push(to(a, create()));
                tick(&mut sessions, &mut app, 1);
                assert_eq!(app.cohorts, [(1, vec![], 0)]);
                for socket in [&mut alpha_socket, &mut beta_socket] {
                    expect(socket, &[vec![0x04]]);
                    fence_writer(socket);
                }

                pause_next.store(true, Ordering::Relaxed);
                alpha_socket.write_all(&route_walk(86).encode()).unwrap();
                waiting.recv_timeout(TIMEOUT).unwrap();
                beta_socket.write_all(&route_walk(87).encode()).unwrap();
                fence_writer(&mut beta_socket);
                app.observations = vec![to(a, create()), to(a, snapshot())];
                tick(&mut sessions, &mut app, 2);
                assert_eq!(app.cohorts.last(), Some(&(2, vec![a, b], 2)));
                assert_eq!(app.steps, [(a, 2, vec![]), (b, 2, vec![87])]);
                assert!(sessions[&a.connection].movement.latest_write.is_some());
                assert!(sessions[&b.connection].movement.latest_write.is_none());

                // A's observer job is held. B can still step, and A's next ordinary
                // reply must be written between its two observer jobs.
                app.reply = Some(a);
                app.observations = vec![to(a, snapshot())];
                tick(&mut sessions, &mut app, 3);
                assert_eq!(app.cohorts.last(), Some(&(3, vec![a, b], 3)));
                assert_eq!(app.steps.last(), Some(&(b, 3, vec![])));
                release.send(()).unwrap();
                expect(
                    &mut alpha_socket,
                    &[
                        [create().encode(), snapshot().encode()].concat(),
                        exit_successful().encode(),
                        snapshot().encode(),
                    ],
                );
                fence_writer(&mut alpha_socket);

                beta_socket
                    .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                    .unwrap();
                wait_until(|| sessions[&b.connection].io.input_has_ended());
                app.observations = vec![to(b, snapshot()), to(a, remove())];
                tick(&mut sessions, &mut app, 4);
                assert_eq!(app.cohorts.last(), Some(&(4, vec![a], 4)));
                assert_eq!(app.steps.last(), Some(&(a, 4, vec![86])));
                expect(&mut alpha_socket, &[remove().encode()]);
                expect(&mut beta_socket, &[terminated().encode(), vec![5, 6]]);
                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(session) = sessions.get_mut(&b.connection) {
                        session.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    !sessions.contains_key(&b.connection)
                });
                assert_eq!(beta_socket.read(&mut [0]).unwrap(), 0);

                let (mut replacement, mut replacement_socket) =
                    active_peer_with_compression(scope, 3, &stop, &|| 0, &catalogue, compression);
                replacement.peer.identity = b.identity;
                let fresh = replacement.peer;
                sessions.insert(fresh.connection, replacement);
                tick(&mut sessions, &mut app, 5);
                expect(&mut replacement_socket, &[vec![0x04]]);
                fence_writer(&mut replacement_socket);
                app.observations = vec![to(b, remove()), to(fresh, create())];
                tick(&mut sessions, &mut app, 6);
                assert_eq!(app.cohorts.last().unwrap().1, [a, fresh]);
                expect(&mut replacement_socket, &[create().encode()]);
                fence_writer(&mut replacement_socket);

                stop.request_stop();
                app.observations = vec![to(fresh, snapshot())];
                tick(&mut sessions, &mut app, 7);
                assert_eq!(app.cohorts.last().unwrap().0, 6);
                assert_eq!(app.observations.len(), 1);
                for session in sessions.values_mut() {
                    session.close(false);
                }
            });
        }
    }

    #[test]
    fn queued_quest_notices_stay_with_their_recipient() {
        use d2_gs::{d2gs_compression::inflate_server_stream, d2gs_messages::{FrameLen, s2c_frame_len}};

        let status = ServerMessage::QuestItemState(s2c::QuestItemState {
            quest: 0x17,
            flags: 1,
            state: 0,
            value: 0,
        });
        assert_eq!(status.encode(), [0x5d, 0x17, 1, 0, 0, 0]);

        // The twelve payload bytes are authored fixture data. Some look like
        // packet headers to verify the length keeps them inside this record.
        let payload = [
            0x5d, 0x50, 0x8f, 0x04, 0x17, 0x42, 0xb0, 0x01, 0x26, 0x76, 0x07, 0x59,
        ];
        let values = ServerMessage::QuestSpecial(s2c::QuestSpecial {
            quest: 0x17,
            payload: payload.to_vec(),
        });
        assert_eq!(values.encode(), [&[0x50, 0x17, 0][..], &payload].concat());

        let to = |peer: Peer, message| PeerReply {
            to: peer.connection,
            message,
        };
        let marker = |module| ServerMessage::Motion(ServerMotion::Pong { module });
        let ready = ServerMessage::LoadComplete(s2c::LoadComplete {});
        let catalogue_marker = hosted_games(None, 0)[1].clone().unwrap();
        let catalogue_request = ClientMessage::JoinList(c2s::JoinList {}).encode();

        for compression in [Compression::Raw, Compression::Huffman] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let expect_batch = |socket: &mut TcpStream, messages: &[ServerMessage]| {
                let expected = messages.iter().flat_map(ServerMessage::encode).collect();
                let expected_wire = leave_test_wire(compression, &[expected]);
                let mut wire = vec![0; expected_wire.len()];
                socket.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected_wire);

                let inflated;
                let mut payload = match compression {
                    Compression::Raw => wire.as_slice(),
                    Compression::Huffman => {
                        let stream = [&[0xaf, 1][..], &wire].concat();
                        inflated = inflate_server_stream(&stream).unwrap().unwrap();
                        assert_eq!((inflated.frames, inflated.dropped, inflated.rest), (1, 0, 0));
                        &inflated.bytes[2..]
                    }
                };
                for message in messages {
                    let width = message.encode().len();
                    assert_eq!(s2c_frame_len(payload), FrameLen::Complete(width));
                    let (frame, remaining) = payload.split_at(width);
                    assert_eq!(&ServerMessage::decode(frame).unwrap(), message);
                    payload = remaining;
                }
                assert!(payload.is_empty());
            };

            thread::scope(|scope| {
                let (alpha, mut alpha_socket) =
                    active_peer_with_compression(scope, 1, &stop, &|| 0, &catalogue, compression);
                let (beta, mut beta_socket) =
                    active_peer_with_compression(scope, 2, &stop, &|| 0, &catalogue, compression);
                let (a, b) = (alpha.peer, beta.peer);
                let mut sessions = BTreeMap::from([(a.connection, alpha), (b.connection, beta)]);
                let mut app = RouteProbe::default();
                let mut gate = NormalDispatchGate::default();
                let mut tick = |sessions: &mut BTreeMap<_, _>, app: &mut RouteProbe, frame: u32| {
                    advance_frame(
                        sessions,
                        app,
                        frame,
                        &|| u64::from(frame) * 40,
                        &stop,
                        &mut gate,
                    )
                    .unwrap();
                };

                tick(&mut sessions, &mut app, 1);
                for socket in [&mut alpha_socket, &mut beta_socket] {
                    expect_batch(socket, std::slice::from_ref(&ready));
                    // Fence the completed ready receipt before starting observations.
                    socket.write_all(&catalogue_request).unwrap();
                    expect_batch(socket, std::slice::from_ref(&catalogue_marker));
                }

                app.observations = vec![
                    to(a, status.clone()),
                    to(b, values.clone()),
                    to(b, marker(0xb1)),
                    to(a, marker(0xa1)),
                ];
                tick(&mut sessions, &mut app, 2);
                assert_eq!(app.cohorts.last().unwrap().1, [a, b]);
                expect_batch(&mut alpha_socket, &[status.clone(), marker(0xa1)]);
                expect_batch(&mut beta_socket, &[values.clone(), marker(0xb1)]);

                // The next frame queues only markers through the same per-peer FIFO.
                app.observations = vec![to(b, marker(0xb2)), to(a, marker(0xa2))];
                tick(&mut sessions, &mut app, 3);
                expect_batch(&mut alpha_socket, &[marker(0xa2)]);
                expect_batch(&mut beta_socket, &[marker(0xb2)]);

                for (peer, socket, module) in [
                    (a, &mut alpha_socket, 0xa3),
                    (b, &mut beta_socket, 0xb3),
                ] {
                    let marker = marker(module);
                    let session = sessions.get_mut(&peer.connection).unwrap();
                    // A final FIFO write detects any trailing duplicate in Raw mode.
                    assert!(session.io.send(vec![marker.clone()], Vec::new(), None));
                    expect_batch(socket, &[marker]);
                    session.close(false);
                }
            });
        }
    }

    #[test]
    fn catch_up_frame_defers_owner_correction_behind_pending_pong() {
        use std::sync::{Mutex, atomic::AtomicBool};

        for compression in [Compression::Raw, Compression::Huffman] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let pause_next = Arc::new(AtomicBool::new(false));
            let (entered, waiting) = mpsc::channel();
            let (release, permit) = mpsc::channel();
            let permit = Mutex::new(permit);
            let owner_clock = || {
                if pause_next.swap(false, Ordering::AcqRel) {
                    entered.send(()).unwrap();
                    permit.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                }
                0
            };
            let expect = move |socket: &mut TcpStream, groups: &[Vec<u8>]| {
                let wire = leave_test_wire(compression, groups);
                let mut actual = vec![0; wire.len()];
                socket.read_exact(&mut actual).unwrap();
                assert_eq!(actual, wire);
            };
            let fence = move |socket: &mut TcpStream| {
                socket
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                expect(
                    socket,
                    &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                );
            };
            thread::scope(|scope| {
                let (alpha, mut alpha_socket) = active_peer_with_pongs(
                    scope,
                    1,
                    &stop,
                    &owner_clock,
                    &catalogue,
                    compression,
                    true,
                );
                let (beta, mut beta_socket) =
                    active_peer_with_compression(scope, 2, &stop, &|| 0, &catalogue, compression);
                let (a, b) = (alpha.peer, beta.peer);
                let mut sessions = BTreeMap::from([(a.connection, alpha), (b.connection, beta)]);
                let mut app = RouteProbe {
                    correction: Some((a, 500)),
                    ..Default::default()
                };
                let marker = |unit_id| {
                    ServerMessage::RemoveUnit(s2c::RemoveUnit {
                        unit_type: 0,
                        unit_id,
                    })
                };
                let mut frame_gate = TickGate::default();
                let mut dispatch_gate = NormalDispatchGate::default();
                let mut frame = 0;
                assert!(!frame_gate.poll(1));
                let mut tick = |sample, sessions: &mut BTreeMap<_, _>, app: &mut RouteProbe| {
                    assert!(frame_gate.poll(sample));
                    frame += 1;
                    advance_frame(
                        sessions,
                        app,
                        frame,
                        &|| u64::from(sample),
                        &stop,
                        &mut dispatch_gate,
                    )
                    .unwrap();
                    frame
                };

                assert_eq!(tick(41, &mut sessions, &mut app), 1);
                for socket in [&mut alpha_socket, &mut beta_socket] {
                    expect(socket, &[vec![0x04]]);
                    fence(socket);
                }

                // Both frame gates see the same wall sample twice. The Ping and
                // both Walks arrive after the ordinary output window was used.
                assert_eq!(tick(121, &mut sessions, &mut app), 2);
                alpha_socket
                    .write_all(&MoveCommand::Ping { tick: 2, delay: 0 }.encode())
                    .unwrap();
                for x in [500, 501] {
                    alpha_socket.write_all(&route_walk(x).encode()).unwrap();
                }
                fence(&mut alpha_socket);
                app.observations = vec![
                    PeerReply {
                        to: a.connection,
                        message: marker(3),
                    },
                    PeerReply {
                        to: b.connection,
                        message: marker(4),
                    },
                ];
                assert_eq!(tick(121, &mut sessions, &mut app), 3);
                assert_eq!(app.inputs, [(3, a, 500), (3, a, 501)]);
                assert_eq!(app.steps.last(), Some(&(b, 3, Vec::new())));
                assert_eq!(sessions[&a.connection].movement.deferred_output.len(), 2);
                assert_eq!(sessions[&a.connection].movement.walks.len(), 1);
                expect(&mut beta_socket, &[marker(4).encode()]);
                fence(&mut alpha_socket);
                fence(&mut beta_socket);

                alpha_socket.write_all(&route_walk(502).encode()).unwrap();
                fence(&mut alpha_socket);
                let mut recovery_socket = alpha_socket.try_clone().unwrap();
                let pause_for_correction = Arc::clone(&pause_next);
                app.before_admit = Some(Box::new(move || {
                    // This callback runs after the host queues the Pong and before it
                    // samples the route's writer receipt. The fence proves the Pong ACK.
                    expect(&mut recovery_socket, &[pong().encode()]);
                    fence(&mut recovery_socket);
                    // Hold the writer across the next frame before it can ACK the correction.
                    pause_for_correction.store(true, Ordering::Release);
                    recovery_socket
                        .write_all(&route_walk(503).encode())
                        .unwrap();
                    waiting.recv_timeout(TIMEOUT).unwrap();
                }));
                beta_socket.write_all(&route_walk(601).encode()).unwrap();
                fence(&mut beta_socket);
                let steps = app.steps.len();
                assert_eq!(tick(161, &mut sessions, &mut app), 4);
                assert_eq!(&app.steps[steps..], &[(b, 4, vec![601])]);
                assert_eq!(sessions[&a.connection].movement.walks.len(), 2);
                assert!(sessions[&a.connection].movement.deferred_output.is_empty());
                beta_socket.write_all(&route_walk(602).encode()).unwrap();
                fence(&mut beta_socket);
                assert_eq!(tick(201, &mut sessions, &mut app), 5);
                assert_eq!(&app.steps[steps..], &[(b, 4, vec![601]), (b, 5, vec![602])]);
                assert_eq!(sessions[&a.connection].movement.walks.len(), 2);

                release.send(()).unwrap();
                let mut accepted_frame_reply = vec![0x15, 0, 1, 0, 0, 0, 3, 0, 1, 0, 1];
                accepted_frame_reply.extend(marker(3).encode());
                expect(&mut alpha_socket, &[accepted_frame_reply]);
                fence(&mut alpha_socket);
                assert_eq!(tick(241, &mut sessions, &mut app), 6);
                assert_eq!(
                    &app.steps[steps..],
                    &[
                        (b, 4, vec![601]),
                        (b, 5, vec![602]),
                        (a, 6, vec![501]),
                        (b, 6, vec![])
                    ],
                );
                assert_eq!(sessions[&a.connection].movement.walks.len(), 2);
                fence(&mut alpha_socket);
                fence(&mut beta_socket);
                for session in sessions.values_mut() {
                    session.close(false);
                }
            });
        }
    }

    #[test]
    fn corrections_and_observations_share_the_recipients_normal_reply_budget() {
        for count in [MAX_REPLIES_PER_PEER - 2, MAX_REPLIES_PER_PEER - 1] {
            let removal = ServerMessage::RemoveUnit(s2c::RemoveUnit {
                unit_type: 0,
                unit_id: 2,
            });
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (alpha, mut alpha_socket) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
                let (beta, mut beta_socket) = active_peer(scope, 2, &stop, &|| 0, &catalogue);
                let (a, b) = (alpha.peer, beta.peer);
                let mut sessions = BTreeMap::from([(a.connection, alpha), (b.connection, beta)]);
                let mut app = RouteProbe::default();
                let mut dispatch = NormalDispatchGate::default();
                advance_frame(&mut sessions, &mut app, 1, &|| 40, &stop, &mut dispatch).unwrap();
                assert_eq!(one_byte(&mut alpha_socket), 0x04);
                assert_eq!(one_byte(&mut beta_socket), 0x04);
                alpha_socket.write_all(&route_walk(500).encode()).unwrap();
                alpha_socket
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                let fence = hosted_games(None, 0)[1].as_ref().unwrap().encode();
                let mut wire = vec![0; fence.len()];
                alpha_socket.read_exact(&mut wire).unwrap();
                assert_eq!(wire, fence);
                beta_socket
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                beta_socket.read_exact(&mut wire).unwrap();
                assert_eq!(wire, fence);

                app.reply = Some(a);
                app.correction = Some((a, 500));
                app.observations = (0..count)
                    .map(|_| PeerReply {
                        to: a.connection,
                        message: removal.clone(),
                    })
                    .collect();
                app.observations.push(PeerReply {
                    to: b.connection,
                    message: removal.clone(),
                });
                advance_frame(&mut sessions, &mut app, 2, &|| 80, &stop, &mut dispatch).unwrap();
                assert_eq!(app.inputs, [(2, a, 500)]);
                assert!(sessions[&b.connection].active());
                let expected = removal.encode();
                let mut wire = vec![0; expected.len()];
                beta_socket.read_exact(&mut wire).unwrap();
                assert_eq!(wire, expected);
                if count + 2 == MAX_REPLIES_PER_PEER {
                    assert!(sessions[&a.connection].active());
                    assert_eq!(one_byte(&mut alpha_socket), 6);
                    let mut owner_output = vec![0x15, 0, 1, 0, 0, 0, 2, 0, 1, 0, 1];
                    owner_output.extend(expected.repeat(count));
                    let mut batch = vec![0; owner_output.len()];
                    alpha_socket.read_exact(&mut batch).unwrap();
                    assert_eq!(batch, owner_output);
                } else {
                    assert!(!sessions[&a.connection].active());
                    // The preceding ordinary job may already have completed.
                    drop(
                        sessions
                            .remove(&a.connection)
                            .unwrap()
                            .io
                            .handler
                            .join()
                            .unwrap(),
                    );
                    let mut wire = Vec::new();
                    alpha_socket.read_to_end(&mut wire).unwrap();
                    assert!([6].starts_with(&wire));
                }
                for session in sessions.values_mut() {
                    session.close(false);
                }
            });
        }
    }

    #[test]
    fn ready_routes_keep_walk_batches_but_do_not_catch_up_quiet_frames() {
        use std::sync::{Mutex, atomic::AtomicBool};

        for compression in [Compression::Raw, Compression::Huffman] {
            for leave_before_step in [false, true] {
                let stop = StopHandle::default();
                let catalogue = Catalogue::default();
                let pause_next = AtomicBool::new(false);
                let (entered, waiting) = mpsc::channel();
                let (release, permit) = mpsc::channel();
                let permit = Mutex::new(permit);
                let alpha_clock = || {
                    if pause_next.swap(false, Ordering::Relaxed) {
                        entered.send(()).unwrap();
                        permit.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                    }
                    0
                };
                let expect = |socket: &mut TcpStream, group: &[u8]| {
                    let wire = leave_test_wire(compression, &[group.to_vec()]);
                    let mut actual = vec![0; wire.len()];
                    socket.read_exact(&mut actual).unwrap();
                    assert_eq!(actual, wire);
                };
                let accept_walks = |socket: &mut TcpStream, targets: &[u16]| {
                    let mut wire: Vec<_> = targets
                        .iter()
                        .flat_map(|&x| route_walk(x).encode())
                        .collect();
                    wire.extend(ClientMessage::JoinList(c2s::JoinList {}).encode());
                    socket.write_all(&wire).unwrap();
                    expect(socket, &hosted_games(None, 0)[1].as_ref().unwrap().encode());
                };
                thread::scope(|scope| {
                    let (alpha, mut alpha_socket) = active_peer_with_compression(
                        scope,
                        1,
                        &stop,
                        &alpha_clock,
                        &catalogue,
                        compression,
                    );
                    let (beta, mut beta_socket) = active_peer_with_compression(
                        scope,
                        2,
                        &stop,
                        &|| 0,
                        &catalogue,
                        compression,
                    );
                    let (a, b) = (alpha.peer, beta.peer);
                    let mut sessions =
                        BTreeMap::from([(a.connection, alpha), (b.connection, beta)]);
                    let mut app = RouteProbe::default();
                    let mut gate = NormalDispatchGate::default();
                    let mut tick =
                        |sessions: &mut BTreeMap<_, _>, app: &mut RouteProbe, frame: u32| {
                            advance_frame(
                                sessions,
                                app,
                                frame,
                                &|| u64::from(frame) * 40,
                                &stop,
                                &mut gate,
                            )
                            .unwrap();
                        };

                    accept_walks(&mut alpha_socket, &[10]);
                    tick(&mut sessions, &mut app, 1);
                    expect(&mut alpha_socket, &[0x04]);
                    expect(&mut beta_socket, &[0x04]);
                    assert!(app.steps.is_empty());
                    // Both first Walks follow 04 on the wire without a quiet host frame.
                    // The following catalogue replies fence input publication and the 04 job.
                    accept_walks(&mut alpha_socket, &[11]);
                    accept_walks(&mut beta_socket, &[12]);
                    pause_next.store(true, Ordering::Relaxed);
                    alpha_socket.write_all(&route_walk(21).encode()).unwrap();
                    waiting.recv_timeout(TIMEOUT).unwrap();
                    app.reply = Some(a);
                    tick(&mut sessions, &mut app, 2);
                    assert_eq!(app.steps, [(b, 2, vec![12])]);
                    assert_eq!(sessions[&a.connection].movement.walks.len(), 1);
                    // The 04 receipt is now observed, but this connection's newer
                    // normal job is still pending. Even a quiet frame must wait.
                    tick(&mut sessions, &mut app, 3);
                    assert_eq!(app.steps, [(b, 2, vec![12]), (b, 3, vec![])]);
                    release.send(()).unwrap();
                    expect(&mut alpha_socket, &exit_successful().encode());

                    accept_walks(&mut alpha_socket, &[30, 31]);
                    accept_walks(&mut beta_socket, &[32]);
                    pause_next.store(true, Ordering::Relaxed);
                    alpha_socket.write_all(&route_walk(50).encode()).unwrap();
                    waiting.recv_timeout(TIMEOUT).unwrap();
                    app.reply = Some(a);
                    tick(&mut sessions, &mut app, 4);
                    app.reply = Some(a);
                    tick(&mut sessions, &mut app, 5);
                    assert_eq!(
                        app.steps,
                        [
                            (b, 2, vec![12]),
                            (b, 3, vec![]),
                            (b, 4, vec![32]),
                            (b, 5, vec![])
                        ]
                    );
                    assert_eq!(sessions[&a.connection].movement.walks.len(), 2);
                    release.send(()).unwrap();
                    expect(&mut alpha_socket, &exit_successful().encode());
                    expect(&mut alpha_socket, &exit_successful().encode());
                    accept_walks(&mut alpha_socket, &[]);
                    if leave_before_step {
                        alpha_socket
                            .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                            .unwrap();
                        wait_until(|| sessions[&a.connection].io.input_has_ended());
                    }
                    tick(&mut sessions, &mut app, 6);
                    assert_eq!(
                        app.inputs,
                        [
                            (1, a, 10),
                            (2, a, 11),
                            (2, b, 12),
                            (4, a, 21),
                            (4, a, 30),
                            (4, a, 31),
                            (4, b, 32),
                            (6, a, 50)
                        ]
                    );
                    if leave_before_step {
                        assert_eq!(
                            app.steps,
                            [
                                (b, 2, vec![12]),
                                (b, 3, vec![]),
                                (b, 4, vec![32]),
                                (b, 5, vec![]),
                                (b, 6, vec![])
                            ]
                        );
                    } else {
                        tick(&mut sessions, &mut app, 7);
                        tick(&mut sessions, &mut app, 8);
                        tick(&mut sessions, &mut app, 9);
                        assert_eq!(
                            app.steps,
                            [
                                (b, 2, vec![12]),
                                (b, 3, vec![]),
                                (b, 4, vec![32]),
                                (b, 5, vec![]),
                                (a, 6, vec![11]),
                                (b, 6, vec![]),
                                (a, 7, vec![21, 30, 31]),
                                (b, 7, vec![]),
                                (a, 8, vec![50]),
                                (b, 8, vec![]),
                                (a, 9, vec![]),
                                (b, 9, vec![]),
                            ]
                        );
                    }
                    for session in sessions.values_mut() {
                        session.close(false);
                    }
                });
            }
        }
    }

    #[test]
    fn ready_owner_targets_bind_before_writer_wait_and_keep_batch_order() {
        use std::{
            cell::RefCell,
            sync::{Mutex, atomic::AtomicBool},
        };

        #[derive(Default)]
        struct TargetProbe {
            frame: u32,
            reply: Option<Peer>,
            bindings: RefCell<Vec<(Peer, u32, u32, Option<u64>)>>,
            steps: Vec<(Peer, u32, Vec<ReadyOwnerWalk>)>,
        }

        impl MultiPeerApplication for TargetProbe {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                unreachable!()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }

            fn save(&mut self, _: Peer) -> io::Result<()> {
                Ok(())
            }

            fn owner_ready_for_load_complete(&self, _: Peer) -> bool {
                true
            }

            fn advance(&mut self, frame: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                self.frame = frame;
                Ok(self
                    .reply
                    .take()
                    .into_iter()
                    .map(|peer| PeerReply {
                        to: peer.connection,
                        message: exit_successful(),
                    })
                    .collect())
            }

            fn bind_ready_walk_target(
                &self,
                peer: Peer,
                frame: u32,
                unit_type: u32,
                unit_id: u32,
            ) -> Option<u64> {
                assert_eq!(frame, self.frame);
                assert_eq!(unit_type, 1);
                let publication = match (frame, unit_id) {
                    (2, 7) => Some(101),
                    (3.., 7) => Some(102),
                    (3.., 8) => Some(201),
                    _ => None,
                };
                self.bindings
                    .borrow_mut()
                    .push((peer, frame, unit_id, publication));
                publication
            }

            fn advance_bound_ready_owner(
                &mut self,
                peer: Peer,
                frame: u32,
                walks: &[ReadyOwnerWalk],
            ) {
                self.steps.push((peer, frame, walks.to_vec()));
            }
        }

        let walk_to = |unit_id| {
            ClientMessage::Move(MoveCommand::WalkToUnit {
                unit_type: 1,
                unit_id,
            })
        };
        let point = |x| ReadyOwnerWalk::Point(Position { x, y: 1 });
        let target = |publication| ReadyOwnerWalk::Target {
            unit_type: 1,
            unit_id: 7,
            publication,
        };

        for compression in [Compression::Raw, Compression::Huffman] {
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let pause_next = AtomicBool::new(false);
            let (entered, waiting) = mpsc::channel();
            let (release, permit) = mpsc::channel();
            let permit = Mutex::new(permit);
            let clock = || {
                if pause_next.swap(false, Ordering::Relaxed) {
                    entered.send(()).unwrap();
                    permit.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                }
                0
            };
            let expect = |socket: &mut TcpStream, group: &[u8]| {
                let wire = leave_test_wire(compression, &[group.to_vec()]);
                let mut actual = vec![0; wire.len()];
                socket.read_exact(&mut actual).unwrap();
                assert_eq!(actual, wire);
            };
            let send_inputs = |socket: &mut TcpStream, commands: &[ClientMessage]| {
                let mut wire: Vec<_> = commands.iter().flat_map(ClientMessage::encode).collect();
                wire.extend(ClientMessage::JoinList(c2s::JoinList {}).encode());
                socket.write_all(&wire).unwrap();
                expect(socket, &hosted_games(None, 0)[1].as_ref().unwrap().encode());
            };
            thread::scope(|scope| {
                let (owner, mut socket) =
                    active_peer_with_compression(scope, 1, &stop, &clock, &catalogue, compression);
                let peer = owner.peer;
                let mut sessions = BTreeMap::from([(peer.connection, owner)]);
                let mut app = TargetProbe::default();
                let mut gate = NormalDispatchGate::default();
                let mut tick = |app: &mut TargetProbe, frame: u32| {
                    advance_frame(
                        &mut sessions,
                        app,
                        frame,
                        &|| u64::from(frame) * 40,
                        &stop,
                        &mut gate,
                    )
                    .unwrap();
                };

                send_inputs(&mut socket, &[walk_to(7)]);
                tick(&mut app, 1);
                expect(&mut socket, &[0x04]);
                assert!(app.bindings.get_mut().is_empty());

                send_inputs(
                    &mut socket,
                    &[route_walk(11), walk_to(7), walk_to(8), route_walk(12)],
                );
                pause_next.store(true, Ordering::Relaxed);
                // Pause the connection pump once the preceding inputs and 04 are fenced.
                socket
                    .write_all(&MoveCommand::Run(Position { x: 1, y: 1 }).encode())
                    .unwrap();
                waiting.recv_timeout(TIMEOUT).unwrap();
                app.reply = Some(peer);
                tick(&mut app, 2);
                tick(&mut app, 3);
                tick(&mut app, 4);
                assert!(app.steps.is_empty());
                assert_eq!(
                    *app.bindings.get_mut(),
                    [(peer, 2, 7, Some(101)), (peer, 2, 8, None)]
                );

                release.send(()).unwrap();
                expect(&mut socket, &exit_successful().encode());
                send_inputs(&mut socket, &[walk_to(7), route_walk(13)]);
                tick(&mut app, 5);
                tick(&mut app, 6);
                tick(&mut app, 7);
                assert_eq!(
                    *app.bindings.get_mut(),
                    [
                        (peer, 2, 7, Some(101)),
                        (peer, 2, 8, None),
                        (peer, 5, 7, Some(102)),
                    ]
                );
                assert_eq!(
                    app.steps,
                    [
                        (peer, 5, vec![point(11), target(101), point(12)]),
                        (peer, 6, vec![target(102), point(13)]),
                        (peer, 7, vec![]),
                    ]
                );
                sessions.get_mut(&peer.connection).unwrap().close(false);
            });
        }
    }

    #[test]
    fn unfinished_route_output_preserves_the_per_peer_command_bound() {
        let stop = StopHandle::default();
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (mut owner, _socket) = active_peer(scope, 1, &stop, &|| 0, &catalogue);
            let mut app = RouteProbe::default();
            let (written, receipt) = mpsc::channel();
            owner.movement.latest_write = Some(receipt);
            let inputs: Vec<_> = (0..FRAME_INPUTS)
                .map(|x| PeerInput::sent(owner.peer, route_walk(x as u16), true))
                .collect();
            owner.advance_ready_owner(1, &inputs, &mut app, &stop);
            assert!(owner.active());
            assert_eq!(owner.movement.walks[0].len(), FRAME_INPUTS);
            drop(written);
            owner.advance_ready_owner(2, &[], &mut app, &stop);
            assert!(owner.active() && app.steps.is_empty());
            owner.advance_ready_owner(3, &inputs[..1], &mut app, &stop);
            assert!(!owner.active() && app.steps.is_empty());
        });
    }

    #[test]
    fn owner_load_complete_waits_for_its_writer_while_sibling_frames_continue() {
        use std::sync::{Mutex, atomic::AtomicBool};

        for compression in [Compression::Raw, Compression::Huffman] {
            for stop_while_pending in [false, true] {
                let stop = StopHandle::default();
                let catalogue = Catalogue::default();
                let pause_next = AtomicBool::new(false);
                let (entered, waiting) = mpsc::channel();
                let (release, permit) = mpsc::channel();
                let permit = Mutex::new(permit);
                let alpha_clock = || {
                    if pause_next.swap(false, Ordering::Relaxed) {
                        entered.send(()).unwrap();
                        permit.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
                    }
                    0
                };
                thread::scope(|scope| {
                    let (alpha, mut alpha_socket) = active_peer_with_pongs(
                        scope,
                        1,
                        &stop,
                        &alpha_clock,
                        &catalogue,
                        compression,
                        true,
                    );
                    let (beta, mut beta_socket) = active_peer_with_compression(
                        scope,
                        2,
                        &stop,
                        &|| 0,
                        &catalogue,
                        compression,
                    );
                    let peers = [alpha.peer, beta.peer];
                    let alpha_id = alpha.peer.connection;
                    let mut sessions =
                        BTreeMap::from([(alpha_id, alpha), (beta.peer.connection, beta)]);
                    let mut app = PongProbe {
                        ready: Some(peers[0]),
                        markers: peers.to_vec(),
                        ..Default::default()
                    };
                    let mut gate = NormalDispatchGate::default();
                    let expect = |socket: &mut TcpStream, groups: &[Vec<u8>]| {
                        let wire = leave_test_wire(compression, groups);
                        let mut actual = vec![0; wire.len()];
                        socket.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, wire);
                    };
                    let marker = exit_successful().encode();
                    let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
                    let list = ClientMessage::JoinList(c2s::JoinList {}).encode();
                    alpha_socket
                        .write_all(&[ping.clone(), list].concat())
                        .unwrap();
                    expect(
                        &mut alpha_socket,
                        &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                    );

                    advance_frame(&mut sessions, &mut app, 1, &|| 39, &stop, &mut gate).unwrap();
                    expect(&mut alpha_socket, std::slice::from_ref(&marker));
                    expect(&mut beta_socket, std::slice::from_ref(&marker));
                    assert!(matches!(
                        sessions[&alpha_id].load_complete,
                        OwnerLoadComplete::Unsent
                    ));
                    assert_eq!(sessions[&alpha_id].active_pongs, 1);

                    // Hold only this writer at the next typed Ping, before it publishes the input.
                    pause_next.store(true, Ordering::Relaxed);
                    alpha_socket.write_all(&ping).unwrap();
                    waiting.recv_timeout(TIMEOUT).unwrap();
                    for (frame, now) in [(2, 40), (3, 80)] {
                        advance_frame(&mut sessions, &mut app, frame, &|| now, &stop, &mut gate)
                            .unwrap();
                        expect(&mut beta_socket, std::slice::from_ref(&marker));
                        assert!(matches!(&sessions[&alpha_id].load_complete,
                            OwnerLoadComplete::Pending(receipt) if receipt.try_recv() == Err(TryRecvError::Empty)
                        ));
                    }
                    if stop_while_pending {
                        stop.request_stop();
                        for session in sessions.values_mut() {
                            session.service(&mut app, &stop).unwrap();
                        }
                    }
                    release.send(()).unwrap();

                    if stop_while_pending {
                        expect(&mut alpha_socket, &[terminated().encode()]);
                        assert!(matches!(&sessions[&alpha_id].load_complete,
                            OwnerLoadComplete::Pending(receipt) if receipt.try_recv() == Err(TryRecvError::Disconnected)
                        ));
                    } else {
                        let mut queued = pong().encode();
                        queued.extend(ServerMessage::LoadComplete(s2c::LoadComplete {}).encode());
                        // The third frame's marker follows the receipt for the second frame.
                        expect(&mut alpha_socket, &[queued, marker.clone(), marker.clone()]);
                        advance_frame(&mut sessions, &mut app, 4, &|| 120, &stop, &mut gate)
                            .unwrap();
                        expect(&mut alpha_socket, &[pong().encode(), marker.clone()]);
                        expect(&mut beta_socket, std::slice::from_ref(&marker));
                        assert!(matches!(
                            sessions[&alpha_id].load_complete,
                            OwnerLoadComplete::Written
                        ));

                        app.ready = Some(peers[1]);
                        beta_socket
                            .write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
                            .unwrap();
                        wait_until(|| sessions[&peers[1].connection].io.input_has_ended());
                        advance_frame(&mut sessions, &mut app, 5, &|| 160, &stop, &mut gate)
                            .unwrap();
                        expect(
                            &mut beta_socket,
                            &[terminated().encode(), marker, vec![0x05, 0x06]],
                        );
                        assert!(matches!(
                            sessions[&peers[1].connection].load_complete,
                            OwnerLoadComplete::Unsent
                        ));
                    }
                    for session in sessions.values_mut() {
                        session.close(false);
                    }
                });
            }
        }
    }

    #[test]
    fn active_dispatch_holds_sibling_pong_across_graceful_leave() {
        use std::sync::atomic::{AtomicU64, Ordering};

        for compression in [Compression::Raw, Compression::Huffman] {
            let stop = StopHandle::default();
            let elapsed = AtomicU64::new(0);
            let clock = || elapsed.load(Ordering::Relaxed);
            let catalogue = Catalogue::default();
            thread::scope(|scope| {
                let (alpha, mut alpha_socket) =
                    active_peer_with_pongs(scope, 1, &stop, &clock, &catalogue, compression, true);
                let (beta, mut beta_socket) =
                    active_peer_with_pongs(scope, 2, &stop, &clock, &catalogue, compression, true);
                let peers = [alpha.peer, beta.peer];
                let mut sessions =
                    BTreeMap::from([(alpha.peer.connection, alpha), (beta.peer.connection, beta)]);
                let mut app = Probe {
                    events: Vec::new(),
                    replies: peers,
                    stop_during_advance: None,
                    watch_checkpoint: None,
                };
                let mut gates = HostFrameGates::default();
                let mut dispatch = NormalDispatchGate::default();
                let marker = ServerMessage::LoadComplete(s2c::LoadComplete {}).encode();
                let expect = |socket: &mut TcpStream, groups: &[Vec<u8>]| {
                    let wire = leave_test_wire(compression, groups);
                    let mut actual = vec![0; wire.len()];
                    socket.read_exact(&mut actual).unwrap();
                    assert_eq!(actual, wire);
                };

                assert!(!gates.poll_active(clock()));
                elapsed.store(120, Ordering::Relaxed);
                assert!(gates.poll_active(clock()));
                advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch).unwrap();
                expect(&mut alpha_socket, std::slice::from_ref(&marker));
                expect(&mut beta_socket, std::slice::from_ref(&marker));

                elapsed.store(159, Ordering::Relaxed);
                let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
                let mut leave = ping.clone();
                leave.extend(ClientMessage::EndGame(c2s::EndGame {}).encode());
                alpha_socket.write_all(&leave).unwrap();
                wait_until(|| sessions[&peers[0].connection].io.input_has_ended());
                beta_socket.write_all(&ping).unwrap();
                beta_socket
                    .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                    .unwrap();
                expect(
                    &mut beta_socket,
                    &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                );

                assert!(gates.poll_active(clock()));
                advance_frame(&mut sessions, &mut app, 2, &clock, &stop, &mut dispatch).unwrap();
                let tail = [pong().encode(), vec![0x05, 0x06]].concat();
                expect(&mut alpha_socket, &[vec![0xb0], marker.clone(), tail]);
                expect(&mut beta_socket, std::slice::from_ref(&marker));
                assert_eq!(sessions[&peers[1].connection].active_pongs, 1);

                elapsed.store(160, Ordering::Relaxed);
                assert!(gates.poll_active(clock()));
                advance_frame(&mut sessions, &mut app, 3, &clock, &stop, &mut dispatch).unwrap();
                expect(&mut beta_socket, &[pong().encode(), marker]);
                assert_eq!(sessions[&peers[1].connection].active_pongs, 0);

                let mut drain = Drain::default();
                wait_until(|| {
                    if let Some(alpha) = sessions.get_mut(&peers[0].connection) {
                        alpha.service(&mut app, &stop).unwrap();
                    }
                    retire_finished(
                        &mut sessions,
                        &mut app,
                        &mut drain,
                        &stop,
                        &catalogue,
                        false,
                    );
                    !sessions.contains_key(&peers[0].connection)
                });
                assert_eq!(alpha_socket.read(&mut [0]).unwrap(), 0);
                assert_eq!(
                    app.events,
                    [
                        Event::Advance(1),
                        Event::Advance(2),
                        Event::Advance(3),
                        Event::Save(peers[0])
                    ]
                );
                assert!(sessions[&peers[1].connection].active() && drain.error.is_none());
                sessions.get_mut(&peers[1].connection).unwrap().close(false);
            });
        }
    }

    #[test]
    fn active_pongs_flush_on_their_own_peer_and_frame() {
        for compression in [Compression::Raw, Compression::Huffman] {
            for prior_frame in [false, true] {
                let stop = StopHandle::default();
                let clock = || 40;
                let catalogue = Catalogue::default();
                thread::scope(|scope| {
                    let (alpha, mut alpha_socket) = active_peer_with_pongs(
                        scope,
                        1,
                        &stop,
                        &clock,
                        &catalogue,
                        compression,
                        true,
                    );
                    let (beta, mut beta_socket) = active_peer_with_compression(
                        scope,
                        2,
                        &stop,
                        &clock,
                        &catalogue,
                        compression,
                    );
                    let alpha_peer = alpha.peer;
                    let mut sessions = BTreeMap::from([
                        (alpha_peer.connection, alpha),
                        (beta.peer.connection, beta),
                    ]);
                    let mut application = PongProbe::default();
                    let mut dispatch = NormalDispatchGate::default();
                    let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
                    let leave = ClientMessage::EndGame(c2s::EndGame {}).encode();
                    let expect_wire = |socket: &mut TcpStream, groups: &[Vec<u8>]| {
                        let expected = leave_test_wire(compression, groups);
                        let mut actual = vec![0; expected.len()];
                        socket.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, expected);
                    };

                    // A generic peer keeps its immediate Pong, even with the frame owner idle.
                    beta_socket.write_all(&ping).unwrap();
                    expect_wire(&mut beta_socket, &[pong().encode()]);

                    let terminal_payload = if prior_frame {
                        // The direct catalogue reply follows publication of both Pings.
                        alpha_socket.write_all(&ping.repeat(2)).unwrap();
                        alpha_socket
                            .write_all(&ClientMessage::JoinList(c2s::JoinList {}).encode())
                            .unwrap();
                        expect_wire(
                            &mut alpha_socket,
                            &[hosted_games(None, 0)[1].as_ref().unwrap().encode()],
                        );
                        advance_frame(
                            &mut sessions,
                            &mut application,
                            1,
                            &clock,
                            &stop,
                            &mut dispatch,
                        )
                        .unwrap();
                        expect_wire(&mut alpha_socket, &[pong().encode().repeat(2)]);
                        alpha_socket.write_all(&leave).unwrap();
                        vec![0x05, 0x06]
                    } else {
                        alpha_socket.write_all(&[ping, leave].concat()).unwrap();
                        [pong().encode(), vec![0x05, 0x06]].concat()
                    };
                    wait_until(|| sessions[&alpha_peer.connection].io.input_has_ended());
                    advance_frame(
                        &mut sessions,
                        &mut application,
                        2,
                        &clock,
                        &stop,
                        &mut dispatch,
                    )
                    .unwrap();
                    expect_wire(&mut alpha_socket, &[vec![0xb0], terminal_payload]);

                    let mut drain = Drain::default();
                    wait_until(|| {
                        if let Some(session) = sessions.get_mut(&alpha_peer.connection) {
                            session.service(&mut application, &stop).unwrap();
                        }
                        retire_finished(
                            &mut sessions,
                            &mut application,
                            &mut drain,
                            &stop,
                            &catalogue,
                            false,
                        );
                        !sessions.contains_key(&alpha_peer.connection)
                    });
                    assert_eq!(application.saves, [alpha_peer]);
                    assert_eq!(alpha_socket.read(&mut [0]).unwrap(), 0);
                    assert!(sessions.values().all(Session::active));
                    beta_socket
                        .write_all(&MoveCommand::Ping { tick: 2, delay: 0 }.encode())
                        .unwrap();
                    expect_wire(&mut beta_socket, &[pong().encode()]);
                });
            }
        }
    }

    #[test]
    fn in_game_requests_before_join_act_reach_the_first_frame_only_from_the_same_pass() {
        #[derive(Default)]
        struct FirstFrameProbe {
            loaded: bool,
            frames: Vec<Vec<u16>>,
        }

        impl MultiPeerApplication for FirstFrameProbe {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                assert!(!self.loaded);
                self.loaded = true;
                Ok(ApplicationLoad::Ready(Vec::new()))
            }

            fn advance(&mut self, _: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                self.frames.push(
                    inputs
                        .iter()
                        .map(|input| match &input.message {
                            ClientMessage::BindHotkey(bind) => bind.skill,
                            other => panic!("unexpected gameplay input {other:?}"),
                        })
                        .collect(),
                );
                Ok(Vec::new())
            }

            fn save(&mut self, _: Peer) -> io::Result<()> {
                unreachable!()
            }
        }

        // Setup (mode 0) drains before gameplay (mode 1). Requests received in JoinAct's pass
        // join the loaded player's first queue. An earlier drain sees a roomless player.
        for same_pass in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            client.set_read_timeout(Some(TIMEOUT)).unwrap();
            let (socket, _) = listener.accept().unwrap();
            let mut input = intrinsic_hotkey_bind(36).encode();
            // A sized frame the typed codec refuses still reaches the activity stamp.
            // A Warden length above 0x1FD yields a three-byte frame.
            input.extend([0x66, 0xfe, 0x01]);
            if same_pass {
                input.extend(ClientMessage::JoinAct(c2s::JoinAct {}).encode());
            }
            let connection = greet_connection(socket, Compression::Raw, None)
                .unwrap()
                .with_buffered_input(input);
            let ticket = JoinTicket::new(0, 1, "TestReadiness").unwrap();
            let peer = Peer {
                identity: PeerIdentity(1),
                connection: ConnectionId(1),
            };
            let mut application = FirstFrameProbe::default();
            let readiness = ticket.readiness(application.game_flags(peer));
            let stop = StopHandle::default();
            let catalogue = Catalogue::default();
            let clock = || 80;
            let deadline = Instant::now() + ADMISSION_TIMEOUT;
            thread::scope(|scope| {
                let io = peer::spawn(
                    scope,
                    connection,
                    &stop,
                    Some(Frame::Group(Box::new(readiness))),
                    &clock,
                    &catalogue,
                    deadline,
                )
                .unwrap();
                let session = Session {
                    registration: 0,
                    peer,
                    io,
                    phase: Phase::Joining(deadline),
                    idle: IdleWatchdog::new(0, false),
                    setup_pongs: 0,
                    active_pongs: 0,
                    loaded: false,
                    queue_active_pongs: false,
                    load_complete: OwnerLoadComplete::Unsent,
                    movement: OwnerMovement::default(),
                    held: Vec::new(),
                    deferred_inputs: VecDeque::new(),
                    leave_requested: false,
                    egress: None,
                };
                let mut sessions = BTreeMap::from([(peer.connection, session)]);
                let mut dispatch = NormalDispatchGate::default();
                if !same_pass {
                    wait_until(|| {
                        let session = sessions.get_mut(&peer.connection).unwrap();
                        session.service(&mut application, &stop).unwrap();
                        session.held.len() == 1
                    });
                    advance_joining_frame(&mut sessions, &clock, &stop, &mut dispatch);
                    assert!(sessions[&peer.connection].held.is_empty());
                    client
                        .write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
                        .unwrap();
                }
                wait_until(|| {
                    let session = sessions.get_mut(&peer.connection).unwrap();
                    session.service(&mut application, &stop).unwrap();
                    session.active()
                });
                assert!(application.loaded);
                advance_frame(
                    &mut sessions,
                    &mut application,
                    1,
                    &clock,
                    &stop,
                    &mut dispatch,
                )
                .unwrap();
                let expected: &[u16] = if same_pass { &[36] } else { &[] };
                assert_eq!(application.frames, [expected.to_vec()]);
                assert!(sessions[&peer.connection].held.is_empty());
                stop.request_stop();
            });
        }
    }

    #[test]
    fn idle_game_reaps_every_client_with_terminate_exit_and_save() {
        #[derive(Default)]
        struct ReapProbe {
            saved: Vec<Peer>,
        }

        impl MultiPeerApplication for ReapProbe {
            fn game_flags(&self, _: Peer) -> s2c::GameFlags {
                s2c::GameFlags::default()
            }

            fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> {
                unreachable!()
            }

            fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
                Ok(Vec::new())
            }

            fn save(&mut self, peer: Peer) -> io::Result<()> {
                self.saved.push(peer);
                Ok(())
            }
        }

        // Reap the game when the unsigned elapsed seconds exceed 0x708. Each dispatched request
        // refreshes the stamp. Ping has no handler.
        const CREATED: u64 = 5_000;
        let stop = StopHandle::default();
        let clock = || 80;
        let catalogue = Catalogue::default();
        thread::scope(|scope| {
            let (first, mut first_socket) = active_peer(scope, 1, &stop, &clock, &catalogue);
            let (second, mut second_socket) = active_peer(scope, 2, &stop, &clock, &catalogue);
            let peers = [first.peer, second.peer];
            let mut sessions =
                BTreeMap::from([(peers[0].connection, first), (peers[1].connection, second)]);
            let mut app = ReapProbe::default();
            let mut dispatch = NormalDispatchGate::default();
            let mut game = Some(HostedGame {
                activity: GameActivity::created(CREATED, 1_000_000),
                frame: 0,
            });

            first_socket
                .write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                .unwrap();
            let expected = pong().encode();
            let mut wire = vec![0; expected.len()];
            first_socket.read_exact(&mut wire).unwrap();
            let pinged = advance_frame(&mut sessions, &mut app, 1, &clock, &stop, &mut dispatch)
                .unwrap();
            assert!(pinged.is_empty());
            reap_idle_game(&mut game, &mut sessions, &mut app, CREATED + 1_800_999).unwrap();
            assert!(game.is_some() && app.saved.is_empty());

            // A bind 600 s later moves the window.
            let mut input = intrinsic_hotkey_bind(36).encode();
            input.extend(MoveCommand::Ping { tick: 2, delay: 0 }.encode());
            second_socket.write_all(&input).unwrap();
            second_socket.read_exact(&mut wire).unwrap();
            let bound = advance_frame(&mut sessions, &mut app, 2, &clock, &stop, &mut dispatch)
                .unwrap();
            assert_eq!(bound, [0x51]);
            let activity = CREATED + 600_000;
            for id in bound {
                game.as_mut().unwrap().activity.dispatch(id, activity);
            }
            reap_idle_game(&mut game, &mut sessions, &mut app, CREATED + 1_801_000).unwrap();
            reap_idle_game(&mut game, &mut sessions, &mut app, activity + 1_800_999).unwrap();
            assert!(game.is_some() && app.saved.is_empty());

            reap_idle_game(&mut game, &mut sessions, &mut app, activity + 1_801_000).unwrap();
            assert!(game.is_none());
            assert_eq!(app.saved, peers);
            for socket in [&mut first_socket, &mut second_socket] {
                let mut terminal = [0; 2];
                socket.read_exact(&mut terminal).unwrap();
                assert_eq!(terminal, [0xb0, 0x06]);
            }
            stop.request_stop();
        });
    }

    fn active_peer<'scope, 'env: 'scope>(
        scope: &'scope Scope<'scope, 'env>,
        id: u16,
        stop: &'env StopHandle,
        clock: &'env (dyn Fn() -> u64 + Sync),
        catalogue: &'env Catalogue<'env>,
    ) -> (Session<'scope>, TcpStream) {
        active_peer_with_compression(scope, id, stop, clock, catalogue, Compression::Raw)
    }

    fn active_peer_with_compression<'scope, 'env: 'scope>(
        scope: &'scope Scope<'scope, 'env>,
        id: u16,
        stop: &'env StopHandle,
        clock: &'env (dyn Fn() -> u64 + Sync),
        catalogue: &'env Catalogue<'env>,
        compression: Compression,
    ) -> (Session<'scope>, TcpStream) {
        active_peer_with_pongs(scope, id, stop, clock, catalogue, compression, false)
    }

    fn active_peer_with_pongs<'scope, 'env: 'scope>(
        scope: &'scope Scope<'scope, 'env>,
        id: u16,
        stop: &'env StopHandle,
        clock: &'env (dyn Fn() -> u64 + Sync),
        catalogue: &'env Catalogue<'env>,
        compression: Compression,
        queue_active_pongs: bool,
    ) -> (Session<'scope>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(TIMEOUT)).unwrap();
        let (socket, _) = listener.accept().unwrap();
        let connection = greet_connection(socket, compression, None).unwrap();
        let mut greeting = [0; 2];
        client.read_exact(&mut greeting).unwrap();
        assert_eq!(
            greeting,
            [0xaf, u8::from(compression == Compression::Huffman)]
        );
        let io = peer::spawn(
            scope,
            connection,
            stop,
            None,
            clock,
            catalogue,
            Instant::now() + ADMISSION_TIMEOUT,
        )
        .unwrap();
        if queue_active_pongs {
            // The writer still sends a direct Pong before bootstrap arms the policy.
            client
                .write_all(&MoveCommand::Ping { tick: 1, delay: 0 }.encode())
                .unwrap();
            let expected = leave_test_wire(compression, &[pong().encode()]);
            let mut actual = vec![0; expected.len()];
            client.read_exact(&mut actual).unwrap();
            assert_eq!(actual, expected);
            assert!(matches!(io.try_input(), Input::Packet(_)));
            client
                .write_all(&ClientMessage::JoinAct(c2s::JoinAct {}).encode())
                .unwrap();
            wait_until(|| match io.try_input() {
                Input::Packet(packet) => {
                    assert!(matches!(packet.message, ClientMessage::JoinAct(_)));
                    true
                }
                Input::Pending => false,
                Input::Closed => panic!("peer closed before JoinAct"),
                Input::SetupTurn(_) => panic!("unexpected armed setup turn"),
                Input::Stamp(..) => false,
                Input::Stash(..) => panic!("unexpected stash request"),
                Input::DifficultyScaling(..) => panic!("unexpected difficulty scaling request"),
                Input::ModMessage(..) => panic!("unexpected mod message"),
            });
        }
        assert!(io.bootstrap(ApplicationLoad::Ready(Vec::new()), queue_active_pongs));
        let peer = Peer {
            identity: PeerIdentity(id),
            connection: ConnectionId(u64::from(id)),
        };
        (
            Session {
                registration: 0,
                peer,
                io,
                phase: Phase::Active,
                idle: IdleWatchdog::new(clock(), false),
                setup_pongs: 0,
                active_pongs: 0,
                loaded: true,
                queue_active_pongs,
                load_complete: OwnerLoadComplete::Unsent,
                movement: OwnerMovement::default(),
                held: Vec::new(),
                deferred_inputs: VecDeque::new(),
                leave_requested: false,
                egress: None,
            },
            client,
        )
    }

    fn one_byte(socket: &mut TcpStream) -> u8 {
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        byte[0]
    }

    fn wait_until(mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done() {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for peer writer"
            );
            thread::sleep(SOCKET_POLL);
        }
    }

    mod watchdog_departure_controls;
    mod writer_queue_controls;
}
