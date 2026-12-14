//! Check the reset of a restored class-77 object on a paired host. Build expected packets
//! independently and let the host invoke the reset callback.
use super::*;

const SITE: [u16; 2] = [88, 117];
const PRIOR: u32 = 0x0102_0304;
const FRESH: u32 = 0x0102_0305;
const NEAR: [[u16; 2]; 2] = [[94, 117], [94, 118]];
const FAR: [[u16; 2]; 2] = [[95, 117], [95, 118]];
const PEERS: [Peer; 2] = [
    Peer { identity: PRIMARY_CHARACTER, connection: ConnectionId(41) },
    Peer { identity: SECONDARY_CHARACTER, connection: ConnectionId(79) },
];

const USED: &[u8] = &[0x51, 2, 5, 3, 2, 1, 77, 0, 88, 0, 117, 0, 2, 2];
const NEUTRAL: &[u8] = &[0x51, 2, 5, 3, 2, 1, 77, 0, 88, 0, 117, 0, 0, 2];
const RESET: &[u8] = &[0x0e, 2, 5, 3, 2, 1, 3, 0, 0, 0, 0, 0];
const REVEAL: &[u8] = &[0x07, 17, 0, 23, 0, 1];
const HIDE: &[u8] = &[0x08, 17, 0, 23, 0, 1];
const REMOVE: &[u8] = &[0x0a, 2, 5, 3, 2, 1];
const BUDGET: [usize; 2] = [MAX_PAIRED_FRAME_REPLIES; 2];

struct Fixture {
    _dir: tempfile::TempDir,
    tickets: [AuthorizedPeer; 2],
    app: PairedCharacterAdmission,
}

fn fixture(entries: [[u16; 2]; 2]) -> Fixture {
    let ds1 = authored_partition_ds1([4, 1]);
    let dir = crate::preset_resources::fixtures::authored_character_archives_with_loot_and_ds1(&ds1);
    let paths = ["owner.d2s", "sibling.d2s"].map(|file| dir.path().join(file));
    for (path, name) in paths.iter().zip([NAME, PEER_NAME]) {
        fs::write(path, companion_tests::save_with_companion(name, [0, 0], 0, false)).unwrap();
    }
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..1];
    room.entry = entries[0].map(i64::from);
    let columns = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let (tickets, app) = PairedCharacterAdmission::open_with_prepared_partition(
        [&paths[0], &paths[1]], HASH, TOKEN, &mut archives, room,
        entries[1].map(i64::from), &columns,
    ).unwrap();
    Fixture { _dir: dir, tickets, app }
}

fn load(app: &mut PairedCharacterAdmission, peer: Peer) {
    assert!(matches!(app.load(peer).unwrap(),
        ApplicationLoad::ReadyGrouped(_) | ApplicationLoad::ReadyQueued(_)));
    assert!(app.owner_ready_for_load_complete(peer));
}

fn start(entries: [[u16; 2]; 2], deadline: i32) -> Fixture {
    let mut f = fixture(entries);
    f.app.configure_restored_shrine(SITE, PRIOR, 1, deadline).unwrap();
    for peer in PEERS {
        load(&mut f.app, peer);
    }
    f
}

fn accept(app: &mut PairedCharacterAdmission, frame: u32) {
    app.frame_started(frame, &mut PEERS.iter().copied());
    let output = app.advance(frame, &[]).unwrap();
    assert!(output.is_empty(), "unexpected command reply at {frame}");
}

fn walk(app: &mut PairedCharacterAdmission, frame: u32, seat: usize, destination: [u16; 2]) {
    let peer = PEERS[seat];
    app.admit_ready_owner_command(peer, frame, &walk_to(destination)).unwrap();
    let [x, y] = destination;
    app.advance_bound_ready_owner(peer, frame, &[ReadyOwnerWalk::Point(Position { x, y })]);
    assert_eq!(paired_owner(app, seat).placement.position, destination);
}

fn relevant(wire: &[u8]) -> bool {
    matches!(wire[0], 0x51 | 0x0e | 0x4d)
        || wire.starts_with(&[0x0a, 2])
        || ((wire[0] == 7 || wire[0] == 8) && wire.get(1..) == Some(&REVEAL[1..]))
}

fn expect_records(actual: &[Vec<u8>], expected: &[&[u8]], frame: u32, seat: usize) {
    let records: Vec<_> = actual.iter().filter(|w| relevant(w)).map(Vec::as_slice).collect();
    assert_eq!(records, expected, "frame {frame}, seat {seat}");
}

fn observe(app: &mut PairedCharacterAdmission, frame: u32, budget: [usize; 2],
           expected: [&[&[u8]]; 2]) {
    let mut records: [Vec<Vec<u8>>; 2] = Default::default();
    let output = app.observe_ready_peers_with_budget(frame, &mut PEERS.iter().copied(), &|c| {
        budget[PEERS.iter().position(|p| p.connection == c).unwrap()]
    });
    for reply in output {
        let seat = PEERS.iter().position(|p| p.connection == reply.to).unwrap();
        records[seat].push(reply.message.encode());
    }
    for seat in 0..2 {
        expect_records(&records[seat], expected[seat], frame, seat);
    }
}

fn state(app: &PairedCharacterAdmission, mode: i32, due: Option<i32>, reset: Option<i32>) {
    let shrine = app.restored_shrine_state().unwrap();
    assert!(shrine.record().is_none());
    let live = shrine.live().unwrap();
    assert_eq!((live.guid, live.position, live.class_id, live.shrine_id, live.mode),
        (FRESH, SITE.map(i32::from), 77, 2, mode));
    assert_eq!(live.flags & 2, 0);
    assert_eq!(shrine.activator(), None);
    assert!(shrine.timers(PRIOR).is_empty());
    let timers: Vec<_> = shrine.timers(FRESH).into_iter().map(|t| (t.kind, t.frame)).collect();
    assert_eq!(timers, due.into_iter().map(|at| (5, at)).collect::<Vec<_>>());
    assert_eq!(shrine.last_reset(), reset.map(|at| (FRESH, at)));
    assert_eq!(shrine.reset_count(), u32::from(reset.is_some()));
}

#[test]
fn restored_shrine_uses_absolute_deadline_and_updates_both_known_viewers_once() {
    // All four worlds restore on label 100; only a strictly future value survives unchanged.
    for (saved_due, reset_at) in [(2, Some(101)), (100, Some(101)), (104, Some(104)), (0, None)] {
        let mut f = start(NEAR, saved_due);
        accept(&mut f.app, 100);
        state(&f.app, 2, reset_at, None);
        observe(&mut f.app, 100, BUDGET, [&[USED], &[USED]]);
        for frame in 101..=105 {
            accept(&mut f.app, frame);
            let reset = reset_at.filter(|&due| due <= frame as i32);
            state(&f.app, if reset.is_some() { 0 } else { 2 }, reset_at.filter(|_| reset.is_none()), reset);
            let wanted: &[&[u8]] = if reset == Some(frame as i32) { &[RESET] } else { &[] };
            observe(&mut f.app, frame, BUDGET, [wanted, wanted]);
        }
    }
}

#[test]
fn restored_shrine_resets_before_entry_and_leaving_viewer_gets_update_before_hide() {
    let mut f = start([NEAR[0], FAR[1]], 2);
    accept(&mut f.app, 100);
    observe(&mut f.app, 100, BUDGET, [&[USED], &[]]);
    accept(&mut f.app, 101);
    state(&f.app, 0, None, Some(101));
    // Query the authoritative state before either movement command or observation.
    walk(&mut f.app, 101, 0, FAR[0]);
    walk(&mut f.app, 101, 1, NEAR[1]);
    observe(&mut f.app, 101, BUDGET, [&[RESET, REMOVE, HIDE], &[REVEAL, NEUTRAL]]);
    accept(&mut f.app, 102);
    observe(&mut f.app, 102, BUDGET, [&[], &[]]);
    state(&f.app, 0, None, Some(101));
}

#[test]
fn restored_shrine_waits_for_neighborhood_and_keeps_outside_viewer_quiet() {
    let mut f = start(FAR, 2);
    for frame in 98..=100 {
        accept(&mut f.app, frame);
        let shrine = f.app.restored_shrine_state().unwrap();
        assert!(shrine.live().is_none());
        assert_eq!(shrine.record().unwrap().spark_or_low, 2);
        assert!(shrine.timers(FRESH).is_empty());
        assert_eq!(shrine.reset_count(), 0);
        if frame == 100 {
            walk(&mut f.app, frame, 0, NEAR[0]);
            observe(&mut f.app, frame, BUDGET, [&[REVEAL], &[]]);
        } else {
            observe(&mut f.app, frame, BUDGET, [&[], &[]]);
        }
    }
    accept(&mut f.app, 101);
    state(&f.app, 2, Some(102), None);
    observe(&mut f.app, 101, BUDGET, [&[USED], &[]]);
    accept(&mut f.app, 102);
    state(&f.app, 0, None, Some(102));
    observe(&mut f.app, 102, BUDGET, [&[RESET], &[]]);
    accept(&mut f.app, 103);
    observe(&mut f.app, 103, BUDGET, [&[], &[]]);
}

#[test]
fn restored_shrine_writer_pressure_retries_only_the_unsent_recipient_record() {
    let mut f = start(NEAR, 2);
    accept(&mut f.app, 100);
    observe(&mut f.app, 100, [BUDGET[0], 0], [&[USED], &[]]);
    accept(&mut f.app, 101);
    state(&f.app, 0, None, Some(101));
    observe(&mut f.app, 101, [0, BUDGET[1]], [&[], &[NEUTRAL]]);
    accept(&mut f.app, 102);
    observe(&mut f.app, 102, BUDGET, [&[RESET], &[]]);
    accept(&mut f.app, 103);
    observe(&mut f.app, 103, BUDGET, [&[], &[]]);
    state(&f.app, 0, None, Some(101));
}

#[test]
fn restored_shrine_rejects_bad_snapshot_and_duplicate_without_replacing_archive() {
    let mut f = fixture(NEAR);
    for (position, saved, due) in [(SITE, 0, 10), (SITE, 10, 9), (SITE, 10, 10),
                                   (SITE, 1, -2), ([120, 117], 1, 9), (NEAR[0], 1, 9)] {
        let error = f.app.configure_restored_shrine(position, PRIOR, saved, due).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(f.app.restored_shrine_state().is_none());
    }
    f.app.configure_restored_shrine(SITE, PRIOR, 1, 104).unwrap();
    let err = f.app.configure_restored_shrine(SITE, 7, 1, 2).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    for peer in PEERS { load(&mut f.app, peer); }
    accept(&mut f.app, 100);
    state(&f.app, 2, Some(104), None);
    observe(&mut f.app, 100, BUDGET, [&[USED], &[USED]]);
}

// Record the real application's logical FIFO and append an independent end marker.
// The marker bounds an empty interval even when the network writer is delayed.
struct HostProbe<'a> {
    app: &'a mut PairedCharacterAdmission,
    reports: mpsc::Sender<(u32, Vec<Peer>, Vec<(ConnectionId, Vec<u8>)>)>,
}

impl MultiPeerApplication for HostProbe<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags { self.app.game_flags(peer) }
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> { self.app.load(peer) }
    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }
    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        if frame >= 8 { assert!(inputs.is_empty(), "unexpected input on idle frame {frame}"); }
        let output = self.app.advance(frame, inputs)?;
        if frame == 8 { state(self.app, 2, Some(9), None); }
        if frame >= 9 { state(self.app, 0, None, Some(9)); }
        Ok(output)
    }
    fn admit_ready_owner_command(&mut self, peer: Peer, frame: u32, command: &ClientMessage)
        -> Result<(), Option<s2c::Reassign>> {
        assert!(frame < 8, "command reached application after walk setup");
        self.app.admit_ready_owner_command(peer, frame, command)
    }
    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        if frame >= 8 { assert!(walks.is_empty()); }
        self.app.advance_bound_ready_owner(peer, frame, walks);
    }
    fn observe_ready_peers_with_budget(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let mut actual = self.app.observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), remaining);
        let observed = actual.iter().map(|r| (r.to, r.message.encode())).collect();
        self.reports.send((frame, ready.clone(), observed)).unwrap();
        for p in ready {
            assert!(remaining(p.connection) > actual.iter().filter(|r| r.to == p.connection).count());
            actual.push(PeerReply { to: p.connection, message: ServerMessage::GoldSmall(s2c::GoldSmall { amount: frame as u8 }) });
        }
        actual
    }
    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(message)
    }
    fn ready_output_receipt(&mut self, peer: Peer, messages: &[ServerMessage]) -> Option<mpsc::Sender<()>> {
        self.app.ready_output_receipt(peer, messages)
    }
    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
    }
    fn save(&mut self, peer: Peer) -> io::Result<()> { self.app.save(peer) }
}

fn joined_outside(address: SocketAddr, compression: Compression, seat: usize) -> Inbound<TcpStream> {
    let (mut client, id) = begin_hosted_assignment(address, compression, [NAME, PEER_NAME][seat],
        seat as u32 + 1, Some(AUTHORED_ACT), |_| {});
    for x in [18, 19, 20] {
        expect_room_visibility(&mut client, [x, 23], true);
    }
    expect_reassign(&mut client, id, FAR[seat]);
    catalogue_fence(&mut client);
    client
}

fn through_marker(socket: &mut Inbound<TcpStream>, frame: u32) -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    for _ in 0..128 {
        let packet = receive_frame(socket);
        if packet == [0x19, frame as u8] { return records; }
        records.push(packet);
    }
    panic!("missing frame {frame} marker")
}

#[test]
fn idle_prepared_tcp_delivers_restored_shrine_before_subsequent_client_input() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut f = fixture(FAR);
        f.app.configure_restored_shrine(SITE, PRIOR, 1, 2).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let clock = AtomicU64::new(0);
        let samples = AtomicU64::new(0);
        let stop = host::StopHandle::until_owner_panics();
        let (reports, rx) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let coordinator = thread::current().id();
                multi_peer::run_with_clock(listener, compression, &f.tickets,
                    &mut HostProbe { app: &mut f.app, reports }, &stop, || {
                        if thread::current().id() == coordinator { samples.fetch_add(1, Ordering::Release); }
                        clock.load(Ordering::Acquire)
                    })
            });
            let mut clients = [joined_outside(address, compression, 0), joined_outside(address, compression, 1)];
            let anchor = samples.load(Ordering::Acquire) + 3;
            let limit = Instant::now() + TIMEOUT;
            while samples.load(Ordering::Acquire) < anchor {
                assert!(Instant::now() < limit, "host did not anchor clock");
                thread::yield_now();
            }
            for frame in 1_u32..=10 {
                clock.store(u64::from(frame) * u64::from(FRAME_MILLIS), Ordering::Release);
                let (reported, ready, output) = rx.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(frame, reported);
                if frame == 1 {
                    assert!(ready.is_empty() && output.is_empty());
                    for socket in &mut clients {
                        assert_eq!(receive_frame(socket), [4]);
                        catalogue_fence(socket);
                    }
                    continue;
                }
                assert_eq!(ready.len(), 2);
                for (seat, socket) in clients.iter_mut().enumerate() {
                    let peer = ready.iter().find(|p| p.identity == PEERS[seat].identity).unwrap();
                    let logical: Vec<_> = output.iter().filter(|(to, _)| *to == peer.connection)
                        .map(|(_, packet)| packet.clone()).collect();
                    let wire = through_marker(socket, frame);
                    let wanted: &[&[u8]] = match frame {
                        7 => &[REVEAL],
                        8 => &[USED],
                        9 => &[RESET],
                        _ => &[],
                    };
                    expect_records(&logical, wanted, frame, seat);
                    expect_records(&wire, wanted, frame, seat);
                    if frame >= 8 {
                        assert_eq!(wire, logical);
                        assert_eq!(wire.len(), wanted.len());
                    }
                }
                if frame == 6 {
                    for (seat, socket) in clients.iter_mut().enumerate() {
                        send(socket, walk_to(NEAR[seat]));
                        catalogue_fence(socket);
                    }
                }
            }
            stop.request_stop();
            server.join().unwrap().unwrap();
        });
    }
}

#[test]
fn restored_shrine_pending_update_does_not_transfer_to_reused_connection() {
    let mut f = start(NEAR, 2);
    accept(&mut f.app, 100);
    observe(&mut f.app, 100, BUDGET, [&[USED], &[USED]]);
    accept(&mut f.app, 101);
    observe(&mut f.app, 101, [BUDGET[0], 0], [&[RESET], &[]]);
    let old = PEERS[1];
    f.app.save(old).unwrap();
    f.app.fixed_peer_unlinked(old);
    let fresh = Peer { connection: ConnectionId(93), ..old };
    load(&mut f.app, fresh);
    for frame in 102..=103 {
        let current = [PEERS[0], fresh];
        f.app.frame_started(frame, &mut current.iter().copied());
        assert!(f.app.advance(frame, &[]).unwrap().is_empty());
        // The roster lists the new observer token before the one it replaced.
        let out = f.app.observe_ready_peers_with_budget(frame, &mut [PEERS[0], fresh, old].into_iter(),
            &|_| MAX_PAIRED_FRAME_REPLIES);
        assert!(out.iter().all(|r| r.to != old.connection));
        for (seat, p) in current.iter().enumerate() {
            let actual: Vec<_> = out.iter().filter(|r| r.to == p.connection)
                .map(|r| r.message.encode()).collect();
            let expected: &[&[u8]] = if frame == 102 && seat == 1 { &[NEUTRAL] } else { &[] };
            expect_records(&actual, expected, frame, seat);
        }
        state(&f.app, 0, None, Some(101));
    }
}
