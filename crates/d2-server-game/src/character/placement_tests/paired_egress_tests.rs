//! The paired host with `--egress-frames`: two clients in one egress game over TCP.

use super::*;
use d2_save::save_sections::CharStat;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

const NAMES: [&str; 2] = [NAME, PEER_NAME];
const LEVELS: [u16; 2] = [37, 43];
const ENTRIES: [[u16; 2]; 2] = [[89, 117], [94, 117]];

/// The roster table (`write_authored_roster_stat_table` with its vital rows) plus the
/// `Saved` column that `StatSchema::inspect` requires for the egress client's saved stats.
const STAT_TABLE: &str = concat!(
    "ID\tStat\tCSvBits\tCSvParam\tCSvSigned\tSaved\tSave Bits\tfMin\top\top stat1\top stat2\top stat3\tSend Bits\tSend Param Bits\tSigned\tValShift\n",
    "6\thitpoints\t21\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t8\n",
    "7\tmaxhp\t21\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t8\n",
    "8\tmana\t21\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t8\n",
    "9\tmaxmana\t21\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t8\n",
    "10\tstamina\t21\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t8\n",
    "11\tmaxstamina\t21\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t8\n",
    "12\tlevel\t7\t0\t0\t1\t0\t0\t0\t\t\t\t8\t0\t0\t0\n",
    "14\tgold\t25\t0\t0\t1\t0\t0\t0\t\t\t\t0\t0\t0\t0\n",
        "172\talignment\t0\t0\t0\t0\t0\t0\t0\t\t\t\t2\t0\t0\t0\n",
);

/// Saved Q8 life represents 30 of 40 (75%) and 50 of 50 (100%).
const LIFE: [(u32, u32); 2] = [(30 << 8, 40 << 8), (50 << 8, 50 << 8)];
const LIFE_PERCENT: [u16; 2] = [75, 100];

/// `CSvBits` and `CSvParam` of the saved stats in `STAT_TABLE`.
fn saved_width(id: u32) -> Option<(u32, u32)> {
    match id {
        6..=11 => Some((21, 0)),
        12 => Some((7, 0)),
        14 => Some((25, 0)),
        _ => None,
    }
}

/// Rewrite `d2exp.mpq` with the stat table and, when given, a CharStats table.
fn write_expansion(data: &Path, charstats: Option<&[u8]>) {
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};
    let mut archive =
        MpqArchive::create(data.join("d2exp.mpq"), CreateOptions::default()).unwrap();
    let members = [(r"data\global\excel\itemstatcost.txt", STAT_TABLE.as_bytes())]
        .into_iter()
        .chain(charstats.map(|table| (r"data\global\excel\charstats.txt", table)));
    for (name, bytes) in members {
        archive
            .add_file_from_bytes(name, bytes, AddFileOptions::default())
            .unwrap();
    }
}

fn write_saves(data: &Path) -> [PathBuf; 2] {
    write_saves_with_gold(data, [0, 0])
}

/// Prepare both saves and include carried gold when nonzero.
fn write_saves_with_gold(data: &Path, gold: [u32; 2]) -> [PathBuf; 2] {
    write_expansion(data, None);
    let paths = ["north.d2s", "south.d2s"].map(|file| data.join(file));
    for seat in 0..2 {
        let mut bytes = saved_character(NAMES[seat]);
        let stat = |id, value| CharStat { id, param: 0, value };
        let (life, max_life) = LIFE[seat];
        let mut stats = vec![
            stat(6, life),
            stat(7, max_life),
            stat(12, u32::from(LEVELS[seat])),
        ];
        if gold[seat] != 0 {
            stats.push(stat(14, gold[seat]));
        }
        let encoded = encode_stats(&stats, saved_width)
        .unwrap();
        bytes.splice(STATS_OFFSET..STATS_OFFSET + 4, encoded);
        let len = u32::try_from(bytes.len()).unwrap();
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(&mut bytes);
        fs::write(&paths[seat], &bytes).unwrap();
    }
    paths
}

fn open_egress_pair(
    data: &Path,
    paths: &[PathBuf; 2],
) -> ([AuthorizedPeer; 2], PairedCharacterAdmission) {
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..1];
    room.entry = ENTRIES[0].map(i64::from);
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
        [&paths[0], &paths[1]],
        HASH,
        TOKEN,
        &mut archives,
        room,
        ENTRIES[1].map(i64::from),
        &partition,
    )
    .unwrap();
    app.persist_in_place([&paths[0], &paths[1]]).unwrap();
    // `class_mana_regen` reads CharStats; the value only feeds the mana regeneration timer.
    // The authored prepared world loads without the table, so it is present only here.
    write_expansion(data, Some(b"class\tManaRegen\nAmazon\t0\n"));
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    app.enable_egress_frames(&mut archives).unwrap();
    drop(archives);
    write_expansion(data, None);
    (authorized, app)
}

#[derive(Clone, Copy, Default)]
struct FrameReport {
    game: u32,
    took_input: bool,
}

/// Every override of `PairedCharacterAdmission`, plus the frame and departure reports.
struct EgressObserver<'a> {
    app: &'a mut PairedCharacterAdmission,
    frames: mpsc::Sender<FrameReport>,
    departures: mpsc::Sender<Peer>,
    /// Report the checkpoint frame after all player saves finish.
    saves: mpsc::Sender<u32>,
    /// Set when the host took a JoinAct (`Session::join` calls `load` once per JoinAct).
    loaded: &'a AtomicBool,
    report: FrameReport,
}

impl MultiPeerApplication for EgressObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }
    fn game_frame(&mut self, game_frame: u32) {
        self.app.game_frame(game_frame);
        self.report.game = game_frame;
    }
    fn egress_client(
        &mut self,
        peer: Peer,
    ) -> Option<(crate::egress::frame::Client, Option<usize>)> {
        self.app.egress_client(peer)
    }
    fn checkpoint_due(&self, frame: u32) -> bool {
        self.app.checkpoint_due(frame)
    }
    fn egress_gold(&self, peer: Peer) -> Option<u32> {
        self.app.egress_gold(peer)
    }
    fn egress_entered_membership(
        &mut self,
        entrant: ConnectionId,
    ) -> Vec<(ConnectionId, ServerMessage)> {
        self.app.egress_entered_membership(entrant)
    }
    fn egress_position(&self, peer: Peer) -> Option<((u32, u32), (u32, u32))> {
        self.app.egress_position(peer)
    }
    fn save_periodic(&mut self, frame: u32, peers: &[Peer]) -> io::Result<()> {
        self.app.save_periodic(frame, peers)?;
        let _ = self.saves.send(self.report.game);
        Ok(())
    }
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        let load = self.app.load(peer);
        self.loaded.store(true, Ordering::Release);
        load
    }
    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }
    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        self.app.admit_ready_owner_command(peer, frame, command)
    }
    fn uses_ordinary_walk_timer(&self, peer: Peer) -> bool {
        self.app.uses_ordinary_walk_timer(peer)
    }
    fn tick_ready_owner(&mut self, peer: Peer, frame: u32) {
        self.app.tick_ready_owner(peer, frame);
    }
    fn advance_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ClientMessage]) {
        self.app.advance_ready_owner(peer, frame, walks);
    }
    fn bind_ready_walk_target(
        &self,
        peer: Peer,
        frame: u32,
        unit_type: u32,
        unit_id: u32,
    ) -> Option<u64> {
        self.app
            .bind_ready_walk_target(peer, frame, unit_type, unit_id)
    }
    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.app.advance_bound_ready_owner(peer, frame, walks);
    }
    fn observe_ready_peers(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
    ) -> Vec<PeerReply> {
        self.app.observe_ready_peers(frame, peers)
    }
    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let replies = self.app.observe_ready_peers_with_budget(frame, peers, remaining);
        // The host has sampled the dispatch clock by this point, even with no ready peers.
        // Reporting at advance would let an empty pass consume the next step's flush window.
        let _ = self.frames.send(self.report);
        replies
    }
    fn take_resident_clear_position(&mut self, frame: u32) -> Option<ResidentClearPosition> {
        self.app.take_resident_clear_position(frame)
    }
    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(message)
    }
    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }
    fn overhead_requires_load_complete(&self) -> bool {
        self.app.overhead_requires_load_complete()
    }
    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }
    fn advance_with_clock(
        &mut self,
        frame: u32,
        inputs: &[PeerInput],
        elapsed_millis: &dyn Fn() -> u64,
    ) -> io::Result<Vec<PeerReply>> {
        self.report.took_input = !inputs.is_empty();
        self.app.advance_with_clock(frame, inputs, elapsed_millis)
    }
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.app.advance(frame, inputs)
    }
    fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<mpsc::Sender<()>> {
        self.app.ready_output_receipt(peer, messages)
    }
    fn fixed_peer_unlinked(&mut self, peer: Peer) {
        self.app.fixed_peer_unlinked(peer);
    }
    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
        let _ = self.departures.send(peer);
    }
    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
}

/// One run of the paired egress host on a virtual clock.
struct Harness<'a> {
    address: SocketAddr,
    elapsed: &'a AtomicU64,
    frames: &'a mpsc::Receiver<FrameReport>,
    departures: &'a mpsc::Receiver<Peer>,
    /// Frames in which all checkpoint writes completed.
    saves: &'a mpsc::Receiver<u32>,
    anchors: &'a AtomicU64,
}

/// Frames a request or a Pong may take to arrive before the test gives up. The peer IO
/// thread reads a request on its own schedule; the host takes it in the next due pass.
const ARRIVAL_STEPS: usize = 125;

impl Harness<'_> {
    /// Advance 40 ms and wait for the next active frame's dispatch decision.
    fn step_report(&self) -> FrameReport {
        self.elapsed
            .fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
        self.frames.recv_timeout(TIMEOUT).unwrap()
    }

    fn step(&self) -> u32 {
        self.step_report().game
    }

    /// Wait for the application to accept the request and return that frame number. Socket reads
    /// race the frame loop, so a fixed step count can miss the relevant flush.
    fn submit(&self, peer: &mut Inbound<TcpStream>, message: ClientMessage) -> u32 {
        self.submit_bytes(peer, &message.encode())
    }

    fn submit_bytes(&self, peer: &mut Inbound<TcpStream>, bytes: &[u8]) -> u32 {
        peer.write_all(bytes).unwrap();
        for _ in 0..ARRIVAL_STEPS {
            let report = self.step_report();
            if report.took_input {
                return report.game;
            }
        }
        panic!("the host did not take {bytes:x?}");
    }

    /// The next frame; the clock steps while nothing arrives.
    fn next_any(&self, peer: &mut Inbound<TcpStream>) -> Vec<u8> {
        for _ in 0..ARRIVAL_STEPS {
            peer.get_mut().set_read_timeout(Some(POLL)).unwrap();
            let mut first = [0];
            let read = peer.read_exact(&mut first);
            peer.get_mut().set_read_timeout(Some(TIMEOUT)).unwrap();
            match read {
                Ok(()) => return finish_frame(peer, first[0]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    self.step();
                }
                Err(error) => panic!("read failed: {error}"),
            }
        }
        panic!("nothing arrived in {ARRIVAL_STEPS} frames");
    }

    /// The next frame other than a vitals status update; the clock steps while nothing
    /// arrives.
    fn next(&self, peer: &mut Inbound<TcpStream>) -> Vec<u8> {
        loop {
            let frame = self.next_any(peer);
            if !is_status(&frame) {
                return frame;
            }
        }
    }

    /// [`expect_frames`] with a stepping read: output that a later pass flushes (a
    /// departure's cleanup) arrives while the clock steps.
    #[track_caller]
    fn expect_frames(&self, peer: &mut Inbound<TcpStream>, expected: &[Vec<u8>]) {
        for frame in expected {
            assert_eq!(&self.next(peer), frame);
        }
    }

    #[track_caller]
    fn expect_messages(&self, peer: &mut Inbound<TcpStream>, expected: &[ServerMessage]) {
        for message in expected {
            assert_eq!(self.next(peer), message.encode(), "expected {message:?}");
        }
    }

    /// Ping and return every frame before the Pong. The host queues a frame's Pongs ahead
    /// of that frame's handler output, so a request's output precedes the Pong once
    /// [`Harness::submit`] returned.
    fn ping_all(&self, peer: &mut Inbound<TcpStream>) -> Vec<Vec<u8>> {
        send(peer, ping());
        let mut frames = Vec::new();
        loop {
            let frame = self.next_any(peer);
            if frame == pong() {
                return frames;
            }
            frames.push(frame);
        }
    }

    /// [`Harness::ping_all`] without the vitals status updates.
    fn ping(&self, peer: &mut Inbound<TcpStream>) -> Vec<Vec<u8>> {
        let mut frames = self.ping_all(peer);
        frames.retain(|frame| !is_status(frame));
        frames
    }

    fn join(&self, seat: usize) -> Inbound<TcpStream> {
        let mut peer = begin_hosted_logon(self.address, Compression::Raw, NAMES[seat]);
        let anchors = self.anchors.load(Ordering::Acquire);
        send(&mut peer, ClientMessage::JoinAct(c2s::JoinAct {}));
        anchored(self.anchors, anchors);
        peer
    }
}

mod checkpoint;
mod departure;
mod trade;
mod vitals;

fn with_host(data: &Path, paths: &[PathBuf; 2], body: impl FnOnce(&Harness<'_>)) {
    with_configured_host(data, paths, |_| {}, body);
}

fn with_configured_host(
    data: &Path,
    paths: &[PathBuf; 2],
    configure: impl FnOnce(&mut PairedCharacterAdmission),
    body: impl FnOnce(&Harness<'_>),
) {
    let (authorized, mut app) = open_egress_pair(data, paths);
    configure(&mut app);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let loaded = AtomicBool::new(false);
    let anchors = AtomicU64::new(0);
    let (frames, observed) = mpsc::channel();
    let (departures, departed) = mpsc::channel();
    let (saves, saved) = mpsc::channel();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let mut observer = EgressObserver {
                app: &mut app,
                frames,
                departures,
                saves,
                loaded: &loaded,
                report: FrameReport::default(),
            };
            multi_peer::run_with_clock(
                listener,
                Compression::Raw,
                &authorized,
                &mut observer,
                &stop,
                || {
                    // Read the clock before publishing the anchor: the test steps it only
                    // after this sample.
                    let now = elapsed.load(Ordering::Acquire);
                    if loaded.swap(false, Ordering::AcqRel) {
                        anchors.fetch_add(1, Ordering::Release);
                    }
                    now
                },
            )
        });
        body(&Harness {
            address,
            elapsed: &elapsed,
            frames: &observed,
            departures: &departed,
            saves: &saved,
            anchors: &anchors,
        });
        stop.request_stop();
        // Keep the clock moving so the host reaches its stop check.
        server.join().unwrap().unwrap();
    });
}

/// Vitals packets (0x95 and 0x96) have an independent cadence. Lifecycle reads skip them because
/// `egress::vitals` covers them separately.
fn is_status(frame: &[u8]) -> bool {
    matches!(frame[0], 0x95 | 0x96)
}

/// How long a stepping read waits on the socket before it advances the clock.
const POLL: Duration = Duration::from_millis(20);

/// The rest of a frame whose first byte was read.
fn finish_frame(peer: &mut Inbound<TcpStream>, first: u8) -> Vec<u8> {
    let mut bytes = vec![first];
    loop {
        match s2c_frame_len(&bytes) {
            FrameLen::Complete(size) if size == bytes.len() => return bytes,
            FrameLen::Unsupported => panic!("unknown response {bytes:x?}"),
            FrameLen::Incomplete | FrameLen::Complete(_) => {
                let mut next = [0];
                peer.read_exact(&mut next).unwrap();
                bytes.push(next[0]);
            }
        }
    }
}

/// The next frame other than a vitals status update.
fn next(peer: &mut Inbound<TcpStream>) -> Vec<u8> {
    loop {
        let frame = receive_frame(peer);
        if !is_status(&frame) {
            return frame;
        }
    }
}

/// Nothing but status updates arrives within `quiet`.
fn expect_quiet(peer: &mut Inbound<TcpStream>, quiet: Duration) {
    peer.get_mut().set_read_timeout(Some(quiet)).unwrap();
    loop {
        let mut bytes = vec![0];
        match peer.read_exact(&mut bytes) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error) => panic!("read failed: {error}"),
        }
        loop {
            match s2c_frame_len(&bytes) {
                FrameLen::Complete(size) if size == bytes.len() => break,
                FrameLen::Unsupported => panic!("unknown response {bytes:x?}"),
                FrameLen::Incomplete | FrameLen::Complete(_) => {
                    let mut next = [0];
                    peer.read_exact(&mut next).unwrap();
                    bytes.push(next[0]);
                }
            }
        }
        assert!(is_status(&bytes), "unexpected {bytes:x?}");
    }
    peer.get_mut().set_read_timeout(Some(TIMEOUT)).unwrap();
}

/// The JoinAct load and the state 3 -> 4 transition, flushed together: every frame up to
/// the 0x04, and the 0x48 refresh after it.
fn read_join_flush(peer: &mut Inbound<TcpStream>) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    loop {
        let frame = receive_frame(peer);
        let done = frame == [0x04];
        frames.push(frame);
        if done {
            break;
        }
    }
    let refresh = receive_frame(peer);
    assert_eq!(refresh[0], 0x48);
    frames.push(refresh);
    frames
}

fn ops(frames: &[Vec<u8>]) -> Vec<u8> {
    frames.iter().map(|frame| frame[0]).collect()
}

fn unit_id(seat: usize) -> u32 {
    seat as u32 + 1
}

fn room_add(x: u16) -> Vec<u8> {
    ServerMessage::RoomAdd(s2c::RoomAdd { x, y: 23, area: 1 }).encode()
}

fn room_remove(x: u16) -> Vec<u8> {
    ServerMessage::RoomRemove(s2c::RoomRemove { x, y: 23, area: 1 }).encode()
}

fn remove_player(seat: usize) -> Vec<u8> {
    ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 0,
        unit_id: unit_id(seat),
    })
    .encode()
}

fn create_player(seat: usize, [x, y]: [u16; 2]) -> Vec<u8> {
    let mut name = vec![0; 16];
    name[..NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    ServerMessage::CreatePlayer(s2c::CreatePlayer {
        unit_id: unit_id(seat),
        class_id: 0,
        name,
        x,
        y,
    })
    .encode()
}

fn party_info(seat: usize, party: Option<u16>) -> Vec<u8> {
    ServerMessage::PartyInfo(s2c::PartyInfo {
        unit_id: unit_id(seat),
        party_id: party.unwrap_or(NO_PARTY),
        level: LEVELS[seat],
        flags: 0,
        party_flags: u16::from(party.is_some()),
    })
    .encode()
}

/// A player assignment (0x59), party information and level.
fn player_init(seat: usize, position: [u16; 2], party: Option<u16>) -> [Vec<u8>; 3] {
    [
        create_player(seat, position),
        party_info(seat, party),
        ServerMessage::UnitStat(s2c::UnitStat {
            unit_id: unit_id(seat),
            stat: 0x0c,
            value: i32::from(LEVELS[seat]),
        })
        .encode(),
    ]
}

fn assign(seat: usize, party_id: u16) -> ServerMessage {
    ServerMessage::AssignParty(s2c::AssignParty {
        player_id: unit_id(seat),
        party_id,
    })
}

fn relation(seat: usize, party: u8) -> ServerMessage {
    ServerMessage::PlayerRelation(s2c::PlayerRelation {
        unit_id: unit_id(seat),
        party,
    })
}

fn flags(from: usize, to: usize, flags: u16) -> ServerMessage {
    ServerMessage::RelationUpdate(s2c::RelationUpdate {
        player_id: unit_id(from),
        other_id: unit_id(to),
        flags,
    })
}

#[track_caller]
fn expect_messages(peer: &mut Inbound<TcpStream>, expected: &[ServerMessage]) {
    for message in expected {
        assert_eq!(next(peer), message.encode(), "expected {message:?}");
    }
}

#[track_caller]
fn expect_frames(peer: &mut Inbound<TcpStream>, expected: &[Vec<u8>]) {
    for frame in expected {
        assert_eq!(&next(peer), frame);
    }
}

#[track_caller]
fn expect_party_event(peer: &mut Inbound<TcpStream>, seat: usize, kind: PartyScreenEvent) {
    let mut expected = [0; 40];
    expected[..3].copy_from_slice(&[0x5a, 7, 2]);
    expected[3..7].copy_from_slice(&unit_id(seat).to_le_bytes());
    expected[7] = kind.code();
    assert_eq!(next(peer), expected);
}

thread_local! {
    /// The account names a test configured for the 0x5A membership events, if any.
    static EVENT_ACCOUNTS: std::cell::Cell<Option<[&'static [u8]; 2]>> =
        const { std::cell::Cell::new(None) };
}

/// The 0x5A type 0 event of a connection that ended without a leave request: the seat's
/// name and no account, whatever account it has.
fn dropped_event(seat: usize) -> Vec<u8> {
    let mut event = vec![0; 40];
    event[..3].copy_from_slice(&[0x5a, 0, 4]);
    event[8..8 + NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    event
}

#[track_caller]
fn expect_join_event(peer: &mut Inbound<TcpStream>, seat: usize) {
    let mut expected = [0; 40];
    expected[..3].copy_from_slice(&[0x5a, 2, 4]);
    expected[8..8 + NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    if let Some(accounts) = EVENT_ACCOUNTS.get() {
        expected[24..24 + accounts[seat].len()].copy_from_slice(accounts[seat]);
    }
    assert_eq!(next(peer), expected);
}

fn roster_row(seat: usize) -> Vec<u8> {
    let mut name = vec![0; 16];
    name[..NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    let mut row = vec![0x5b, 0x24, 0];
    row.extend(unit_id(seat).to_le_bytes());
    row.push(0);
    row.extend_from_slice(&name);
    row.extend(LEVELS[seat].to_le_bytes());
    row.extend([0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
    row
}

/// Ally status (0x7F) for the player in `seat`.
fn ally_info(seat: usize) -> Vec<u8> {
    ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
        is_player: 1,
        life_percent: LIFE_PERCENT[seat],
        unit_id: unit_id(seat) as i32,
        area: 1,
    })
    .encode()
}

/// The first frame after admission flushes the load, 0x04 and 0x48 together.
#[track_caller]
fn expect_lone_load(peer: &mut Inbound<TcpStream>, seat: usize, rooms: &[u16]) {
    let frames = read_join_flush(peer);
    assert_eq!(frames[0], create_player(seat, [0, 0]));
    let reveals: Vec<_> = frames
        .iter()
        .filter(|frame| frame[0] == 0x07)
        .cloned()
        .collect();
    assert_eq!(reveals, rooms.iter().map(|&x| room_add(x)).collect::<Vec<_>>());
    assert!(!frames[1..].iter().any(|frame| frame[0] == 0x59));
    let ops = ops(&frames);
    let reassign = ops.iter().position(|&op| op == 0x15).unwrap();
    assert!(ops[..reassign].iter().rposition(|&op| op == 0x07).is_some());
    assert_eq!(ops[ops.len() - 2..], [0x04, 0x48]);
}

/// The entrant sees the incumbent once, immediately after the room's 0x07 and before the
/// reassignment and 0x04.
#[track_caller]
fn expect_entrant_load(peer: &mut Inbound<TcpStream>, entrant: usize, incumbent: usize) {
    let frames = read_join_flush(peer);
    assert_eq!(frames[0], create_player(entrant, [0, 0]));
    let incumbent_room = ENTRIES[incumbent][0] / 5;
    let at = frames
        .iter()
        .position(|frame| *frame == room_add(incumbent_room))
        .expect("the incumbent's room is revealed");
    assert_eq!(
        frames[at + 1..at + 4],
        player_init(incumbent, ENTRIES[incumbent], None)
    );
    let ops = ops(&frames);
    let reassign = ops.iter().position(|&op| op == 0x15).unwrap();
    assert!(at < reassign);
    assert_eq!(ops.iter().filter(|&&op| op == 0x59).count(), 2);
    assert_eq!(ops[ops.len() - 2..], [0x04, 0x48]);
}

/// The entrant updates first. The incumbent receives the roster row, party relation and 0x5A join
/// event before its own room output in the same flush as the entrant's 0x04.
#[track_caller]
fn expect_incumbent_membership(peer: &mut Inbound<TcpStream>, entrant: usize) {
    assert_eq!(next(peer), roster_row(entrant));
    expect_messages(peer, &[relation(entrant, 0)]);
    expect_join_event(peer, entrant);
}

/// The incumbent's room pass introduces the entrant in the transition frame. Read that assignment
/// before stepping again.
#[track_caller]
fn expect_incumbent_sees_entrant(peer: &mut Inbound<TcpStream>, entrant: usize) {
    expect_frames(peer, &player_init(entrant, ENTRIES[entrant], None));
}

/// The entrant's membership after its 0x04: both roster rows, the party seeds, its event.
#[track_caller]
fn expect_entrant_membership(peer: &mut Inbound<TcpStream>, incumbent: usize, entrant: usize) {
    assert_eq!(next(peer), roster_row(incumbent));
    assert_eq!(next(peer), roster_row(entrant));
    let mut seeds = Vec::new();
    if entrant < incumbent {
        seeds.push(assign(entrant, NO_PARTY));
    }
    seeds.extend([
        assign(incumbent, NO_PARTY),
        relation(incumbent, 0),
        flags(incumbent, entrant, 0),
    ]);
    if incumbent < entrant {
        seeds.extend([assign(entrant, NO_PARTY), flags(entrant, incumbent, 0)]);
    }
    expect_messages(peer, &seeds);
    expect_join_event(peer, entrant);
}

/// The lone player's membership: its own row, its party assignment, its join event.
#[track_caller]
fn expect_lone_membership(peer: &mut Inbound<TcpStream>, seat: usize) {
    assert_eq!(next(peer), roster_row(seat));
    expect_messages(peer, &[assign(seat, NO_PARTY)]);
    expect_join_event(peer, seat);
}

fn ping() -> ClientMessage {
    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 })
}

fn pong() -> Vec<u8> {
    let mut pong = vec![0; 33];
    pong[0] = 0x8f;
    pong
}

/// Check both TCP streams through joining, party formation, movement out of view and back, abrupt
/// disconnect and continued play. Event 11 remains due 250 frames after admission despite room
/// changes. Restart the host and rejoin both players from their saved state.
const PARTY: u16 = 3;

/// Seat 0 creates the game, seat 1 enters it; both answer a Ping afterwards.
fn join_pair(host: &Harness<'_>) -> [Inbound<TcpStream>; 2] {
    // The game is created at frame 0 with the first client; its JoinAct runs in that
    // ingress, so event 3 fires on frame 1 and event 11 is due on frame 250.
    let mut first = host.join(0);
    // The membership is read before the next step: it is in the 0x04's flush.
    assert_eq!(host.step(), 1);
    expect_lone_load(&mut first, 0, &[17, 18]);
    expect_lone_membership(&mut first, 0);
    assert_eq!(host.step(), 2);
    assert_eq!(host.step(), 3);

    // The entrant joins during ingress for frame 4 while the game counter is still 3.
    let mut second = host.join(1);
    assert_eq!(host.step(), 4);
    expect_entrant_load(&mut second, 1, 0);
    expect_entrant_membership(&mut second, 0, 1);
    expect_incumbent_membership(&mut first, 1);
    expect_incumbent_sees_entrant(&mut first, 1);
    assert_eq!(host.step(), 5);
    // Nothing else follows: no second init of either player.
    for peer in [&mut first, &mut second] {
        assert_eq!(host.ping(peer), Vec::<Vec<u8>>::new());
    }
    [first, second]
}

/// Seat 0 invites, seat 1 accepts (the legacy paired order of the party seeds).
fn form_party(
    host: &Harness<'_>,
    first: &mut Inbound<TcpStream>,
    second: &mut Inbound<TcpStream>,
) {
    host.submit_bytes(first, &[0x5e, 6, 2, 0, 0, 0]);
    expect_messages(first, &[relation(1, 4)]);
    expect_party_event(second, 0, PartyScreenEvent::ReceivedInvite);
    expect_messages(second, &[relation(0, 2)]);
    host.submit_bytes(second, &[0x5e, 8, 1, 0, 0, 0]);
    let joined = [
        assign(0, PARTY),
        assign(1, PARTY),
        flags(1, 0, 0),
        flags(0, 1, 0),
    ];
    expect_messages(first, &joined);
    expect_party_event(first, 1, PartyScreenEvent::JoinedParty);
    expect_messages(first, &[relation(1, 1), assign(0, PARTY), assign(1, PARTY)]);
    expect_messages(second, &joined);
    expect_messages(second, &[relation(0, 1)]);
    expect_party_event(second, 0, PartyScreenEvent::NowAllied);
    expect_messages(second, &[assign(0, PARTY), relation(0, 1), assign(1, PARTY)]);
}

/// Reset the survivor's party after the partner leaves.
fn party_reset() -> [ServerMessage; 2] {
    [
        ServerMessage::PartyInfo(s2c::PartyInfo {
            unit_id: 1,
            party_id: NO_PARTY,
            level: LEVELS[0],
            flags: 0,
            party_flags: 1,
        }),
        assign(0, NO_PARTY),
    ]
}

#[test]
fn prepared_pair_egress_lifecycle_over_tcp() {
    const AWAY: [u16; 2] = [99, 117];
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves(data.path());
    let quiet = Duration::from_millis(100);
    with_host(data.path(), &paths, |host| {
        let [mut first, mut second] = join_pair(host);
        form_party(host, &mut first, &mut second);

        // Both players lose and regain sight of each other. The walker's room reveal comes before
        // the new assignments.
        host.submit(&mut second, walk_to(AWAY));
        expect_frames(&mut first, &[remove_player(1)]);
        expect_frames(
            &mut second,
            &[room_add(20), remove_player(0), room_remove(17)],
        );
        host.submit(&mut second, walk_to(ENTRIES[1]));
        for _ in 0..19 {
            host.step();
        }
        expect_frames(&mut first, &player_init(1, ENTRIES[1], Some(PARTY)));
        expect_frames(&mut second, &[room_add(17)]);
        expect_frames(&mut second, &player_init(0, ENTRIES[0], Some(PARTY)));
        expect_frames(&mut second, &[room_remove(20)]);

        // Event 11: frame 250 for the first player, 253 for the entrant, whose walking
        // room changes did not re-arm it.
        let mut frame = 0;
        while frame < 249 {
            frame = host.step();
        }
        expect_quiet(&mut first, quiet);
        assert_eq!(host.step(), 250);
        assert_eq!(next(&mut first), ally_info(1));
        assert_eq!(host.step(), 251);
        assert_eq!(host.step(), 252);
        expect_quiet(&mut second, quiet);
        assert_eq!(host.step(), 253);
        assert_eq!(next(&mut second), ally_info(0));
        assert_eq!(host.step(), 254);
        expect_quiet(&mut first, quiet);

        // An abrupt disconnect: no EndGame, the socket just goes away.
        second.get_mut().shutdown(Shutdown::Both).unwrap();
        drop(second);
        let departed = (0..32)
            .find_map(|_| {
                host.step();
                host.departures.try_recv().ok()
            })
            .expect("the closed entrant departs");
        assert_eq!(departed.identity, SECONDARY_CHARACTER);
        host.step();
        // The cleanup's output may follow in a later pass: the reads step the clock. The
        // lost connection's event leads it.
        assert_eq!(host.next(&mut first), dropped_event(1));
        assert_eq!(
            host.next(&mut first),
            ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 }).encode()
        );
        // The survivor's own party reset keeps the party flags of its last membership.
        host.expect_messages(&mut first, &party_reset());
        host.expect_frames(&mut first, &[remove_player(1)]);

        // The survivor keeps playing.
        assert_eq!(host.ping(&mut first), Vec::<Vec<u8>>::new());
        host.submit(&mut first, walk_to([86, 117]));
        for _ in 0..3 {
            host.step();
        }
        assert_eq!(host.ping(&mut first), Vec::<Vec<u8>>::new());
    });
    // The departure and the stop wrote both saves in place; a new host reads them back.
    for path in &paths {
        let bytes = fs::read(path).unwrap();
        assert_eq!(&bytes[..4], &MAGIC);
    }
    with_host(data.path(), &paths, |host| {
        let mut second = host.join(1);
        assert_eq!(host.step(), 1);
        expect_lone_load(&mut second, 1, &[17, 18, 19]);
        expect_lone_membership(&mut second, 1);
        assert_eq!(host.step(), 2);
        let mut first = host.join(0);
        host.step();
        expect_entrant_load(&mut first, 0, 1);
        expect_entrant_membership(&mut first, 1, 0);
        expect_incumbent_membership(&mut second, 0);
        expect_incumbent_sees_entrant(&mut second, 0);
        for peer in [&mut first, &mut second] {
            assert_eq!(host.ping(peer), Vec::<Vec<u8>>::new());
        }
    });
}

#[test]
fn paired_persistence_rejects_cross_input_locks_in_either_order() {
    let data = authored_partition_archives([4, 1]);
    let [save, peer] = write_saves(data.path());
    let lock = save.with_added_extension("lock");
    fs::hard_link(&peer, &lock).unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    for other in [&lock, &peer] {
        let (a, b) = (save.as_path(), other.as_path());
        for paths in [[a, b], [b, a]] {
            let (_, mut app) =
                PairedCharacterAdmission::open(paths, HASH, TOKEN, &mut archives).unwrap();
            let error = app.persist_in_place(paths).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            assert!(!other.with_added_extension("lock").exists());
        }
    }

    fs::remove_file(&lock).unwrap();
    fs::write(&lock, b"existing lock").unwrap();
    let separate = tempfile::tempdir_in(data.path()).unwrap();
    let unrelated = separate.path().join(lock.file_name().unwrap());
    fs::rename(&peer, &unrelated).unwrap();
    let paths = [save.as_path(), unrelated.as_path()];
    let (_, mut app) = PairedCharacterAdmission::open(paths, HASH, TOKEN, &mut archives).unwrap();
    app.persist_in_place(paths).unwrap();
    drop(app);
    assert_eq!(fs::read(&lock).unwrap(), b"existing lock");
    assert!(unrelated.with_added_extension("lock").is_file());
}

#[test]
fn paired_checkpoint_follows_the_hosted_game_frame() {
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves(data.path());
    let (_, mut app) = open_egress_pair(data.path(), &paths);
    // Check the game's 8192-frame checkpoint boundary, including the signed counter wrap.
    for (game_frame, due) in [
        (0, false),
        (0x1fff, false),
        (0x2000, true),
        (0x4000, true),
        (0x4001, false),
        (0x8000_0000, true),
        (0x8000_2000, true),
        (0x8000_2001, false),
        (0xffff_e000, true),
    ] {
        app.game_frame(game_frame);
        // The host's frame argument does not select the checkpoint.
        assert_eq!(app.checkpoint_due(1), due, "frame {game_frame:#x}");
    }
}

/// Wait for admission and the next host clock sample before stepping. Counting samples alone can
/// race the socket reader. Stepping immediately after loading can move the clock before the host
/// anchors its frame schedule.
fn anchored(anchors: &AtomicU64, before: u64) {
    let deadline = Instant::now() + TIMEOUT;
    while anchors.load(Ordering::Acquire) == before {
        assert!(Instant::now() < deadline, "host did not take the JoinAct");
        thread::yield_now();
    }
}
