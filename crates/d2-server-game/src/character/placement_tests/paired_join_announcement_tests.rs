use super::*;
use d2_save::save_sections::CharStat;
use std::{
    path::PathBuf,
    sync::{Mutex, atomic::AtomicBool},
};

const NAMES: [&str; 2] = [NAME, PEER_NAME];
const LEVELS: [u16; 2] = [37, 43];
const ENTRIES: [[u16; 2]; 2] = [[89, 117], [100, 118]];
const NEIGHBORHOODS: [[u16; 2]; 2] = [[17, 18], [19, 20]];
const ACCOUNTS: [&[u8]; 2] = [b"NorthLedger2026", b"SouthLedger"];

#[test]
fn prepared_pair_announces_each_written_ready_generation_across_disjoint_rooms() {
    let data = authored_partition_archives([4, 1]);
    let (paths, saves) = write_join_saves(data.path());

    for compression in [Compression::Raw, Compression::Huffman] {
        for incumbent in [0, 1] {
            let entrant = 1 - incumbent;
            let accounts: [&[u8]; 2] = if incumbent == 0 { ACCOUNTS } else { [b""; 2] };
            let (authorized, mut app) = open_join_pair(data.path(), &paths);
            if incumbent == 0 {
                app.configure_event_accounts(accounts).unwrap();
            }

            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let elapsed = AtomicU64::new(0);
            let clock_samples = AtomicU64::new(0);
            let pause_next = AtomicBool::new(false);
            let (paused, waiting) = mpsc::channel();
            let (resume, permit) = mpsc::channel();
            let permit = Mutex::new(permit);
            let (frames, observed) = mpsc::channel();
            let (departures, departed) = mpsc::channel();
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let owner = thread::current().id();
                    let mut observer = JoinObserver {
                        app: &mut app,
                        active: Vec::new(),
                        early_walk: None,
                        frames,
                        departures,
                        pong_boundary: None,
                    };
                    multi_peer::run_with_clock(
                        listener,
                        compression,
                        &authorized,
                        &mut observer,
                        &stop,
                        || {
                            if thread::current().id() == owner {
                                clock_samples.fetch_add(1, Ordering::Release);
                            } else if pause_next.swap(false, Ordering::AcqRel) {
                                paused.send(()).unwrap();
                                permit.lock().unwrap().recv_timeout(PAUSE_TIMEOUT).unwrap();
                            }
                            elapsed.load(Ordering::Acquire)
                        },
                    )
                });
                let frame = Cell::new(0);
                let step = || {
                    elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                    let sample: JoinFrame = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(sample.frame, frame.replace(sample.frame) + 1);
                    sample
                };
                let bootstrap = |seat| bootstrap_join_peer(address, compression, seat);
                let hold_writer = |peer: &mut Inbound<TcpStream>, seat: usize| {
                    // This is the only worker sampling the clock now. Hold it after
                    // decoding this input, before it can service the queued 04 job.
                    pause_next.store(true, Ordering::Release);
                    send(peer, walk_to(ENTRIES[seat]));
                    waiting.recv_timeout(PAUSE_TIMEOUT).unwrap();
                };
                let mut first = bootstrap(incumbent);
                let mut second = bootstrap(entrant);
                hold_writer(&mut second, entrant);
                wait_for_join_clock_anchor(&clock_samples);

                let loading = step();
                let [old, waiting_peer] = loading.active[..] else {
                    panic!("expected both admissions at the 04 dispatch");
                };
                assert_eq!(character_slot_index(old.identity).unwrap(), incumbent);
                assert_eq!(character_slot_index(waiting_peer.identity).unwrap(), entrant);
                loading.expect_quiet(&[]);

                acknowledge_04(&mut first);
                assert_eq!(step().ready, [old]);
                let mut first_roster = PartyRoster::new();
                first_roster.set_local(unit_id(incumbent));
                expect_row(&mut first, &mut first_roster, incumbent);
                expect_party_seed(&mut first, &mut first_roster, assign(incumbent));
                expect_join_event(&mut first, incumbent, accounts[incumbent]);
                step().expect_quiet(&[old]);
                catalogue_fence(&mut first);

                resume.send(()).unwrap();
                acknowledge_04(&mut second);
                let ready = step();
                assert_eq!(ready.ready, [old, waiting_peer]);
                assert_eq!(ready.early_walk, Some(waiting_peer));
                expect_second_join(
                    [&mut first, &mut second],
                    &mut first_roster,
                    [incumbent, entrant],
                    accounts[entrant],
                );
                step().expect_quiet(&[old, waiting_peer]);
                for peer in [&mut first, &mut second] {
                    catalogue_fence(peer);
                }

                second.get_mut().shutdown(Shutdown::Write).unwrap();
                let retired = (0..32)
                    .find_map(|_| {
                        step();
                        departed.try_recv().ok()
                    })
                    .expect("half-closed entrant did not retire");
                assert_eq!(retired, waiting_peer);
                assert_eq!(second.read(&mut [0]).unwrap(), 0);
                step();
                expect_dropped_event(&mut first, entrant);
                let wire = receive_frame(&mut first);
                let [lo, hi, upper, top] = unit_id(entrant).to_le_bytes();
                assert_eq!(wire, [0x5c, lo, hi, upper, top]);
                apply_party_roster_frame(&mut first_roster, &wire);
                catalogue_fence(&mut first);

                let mut replacement = bootstrap(entrant);
                hold_writer(&mut replacement, entrant);
                let loading = step();
                let [survivor, next] = loading.active[..] else {
                    panic!("expected the survivor and replacement at the 04 dispatch");
                };
                assert_eq!(survivor, old);
                assert_eq!(next.identity, waiting_peer.identity);
                assert_ne!(next.connection, waiting_peer.connection);
                loading.expect_quiet(&[old]);
                resume.send(()).unwrap();
                acknowledge_04(&mut replacement);
                let ready = step();
                assert_eq!(ready.ready, [old, next]);
                assert_eq!(ready.early_walk, Some(next));
                expect_second_join(
                    [&mut first, &mut replacement],
                    &mut first_roster,
                    [incumbent, entrant],
                    accounts[entrant],
                );
                step().expect_quiet(&[old, next]);
                for peer in [&mut first, &mut replacement] {
                    catalogue_fence(peer);
                }

                stop.request_stop();
                server.join().unwrap().unwrap();
            });
            assert_eq!(paired_positions(&app), [None, None]);
            for (path, expected) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), expected);
            }
        }
    }
}

const LATE_LOAD_FRAME: u32 = 27;
const DEFERRED_JOIN_FRAME: u32 = LATE_LOAD_FRAME + 1;
const REPLACEMENT_ACCOUNT: &[u8] = b"NewSouthLedger";
const PREFIX_FLAGS: u32 = 0x1122_3344;

#[test]
fn prepared_pair_unlink_preserves_only_join_already_deferred_behind_pong() {
    let data = authored_partition_archives([4, 1]);
    let (paths, saves) = write_join_saves(data.path());

    for compression in [Compression::Raw, Compression::Huffman] {
        for roster_capacity in [2, 3] {
            let (authorized, mut app) = open_join_pair(data.path(), &paths);
            app.configure_event_accounts(ACCOUNTS).unwrap();
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let elapsed = AtomicU64::new(0);
            let clock_samples = AtomicU64::new(0);
            let (frames, observed) = mpsc::channel();
            let (departures, departed) = mpsc::channel();
            let prefix = MAX_PAIRED_FRAME_REPLIES - 1 - roster_capacity;
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let owner = thread::current().id();
                    let mut observer = JoinObserver {
                        app: &mut app,
                        active: Vec::new(),
                        early_walk: None,
                        frames,
                        departures,
                        pong_boundary: Some(PongJoinBoundary {
                            elapsed: &elapsed,
                            roster_capacity,
                            prefix,
                            survivor: None,
                            entrant_loaded: false,
                        }),
                    };
                    multi_peer::run_with_clock(
                        listener,
                        compression,
                        &authorized,
                        &mut observer,
                        &stop,
                        || {
                            if thread::current().id() == owner {
                                clock_samples.fetch_add(1, Ordering::Release);
                            }
                            elapsed.load(Ordering::Acquire)
                        },
                    )
                });
                let frame = Cell::new(0);
                let step = || {
                    let expected = frame.get() + 1;
                    elapsed.store(u64::from(expected * FRAME_MILLIS), Ordering::Release);
                    let sample: JoinFrame = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(sample.frame, expected);
                    frame.set(expected);
                    sample
                };
                let mut first = bootstrap_join_peer(address, compression, 0);
                wait_for_join_clock_anchor(&clock_samples);
                let loading = step();
                let [survivor] = loading.active[..] else {
                    panic!("expected the initial survivor at the written-load boundary");
                };
                loading.expect_quiet(&[]);
                acknowledge_04(&mut first);
                assert_eq!(step().ready, [survivor]);
                let mut first_roster = PartyRoster::new();
                first_roster.set_local(unit_id(0));
                expect_row(&mut first, &mut first_roster, 0);
                expect_party_seed(&mut first, &mut first_roster, assign(0));
                expect_join_event(&mut first, 0, ACCOUNTS[0]);
                // The normal coordinate guard only emits a correction after frame 25.
                for _ in 3..LATE_LOAD_FRAME {
                    step().expect_quiet(&[survivor]);
                }

                let mut second = bootstrap_join_peer(address, compression, 1);
                let loading = step();
                let [incumbent, original] = loading.active[..] else {
                    panic!("expected both seats at the entrant's written-load boundary");
                };
                assert_eq!(incumbent, survivor);
                assert_eq!(survivor.identity, PRIMARY_CHARACTER);
                assert_eq!(original.identity, SECONDARY_CHARACTER);
                loading.expect_quiet(&[survivor]);
                acknowledge_04(&mut second);
                send(
                    &mut first,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                send(&mut first, walk_to([ENTRIES[0][0] + 51, ENTRIES[0][1]]));
                catalogue_fence(&mut first);
                assert_eq!(step().ready, [survivor, original]);

                // The incumbent's ordinary replies go out. Its later correction and
                // admitted roster replies must still be held behind the pending Pong.
                expect_entrant_join(&mut second, 0, 1, ACCOUNTS[1]);
                for _ in 0..prefix {
                    assert_eq!(receive_frame(&mut first), [0x5f, 0x44, 0x33, 0x22, 0x11]);
                }
                // The entrant's event proves the host already visited the incumbent's
                // FIFO. Two responses also fence a writer already polling its socket.
                catalogue_fence(&mut first);
                catalogue_fence(&mut first);

                // Closing within a valid frame makes the transport worker exit while
                // the simulation clock is frozen. A clean FIN waits for a due frame.
                let unfinished = walk_to(ENTRIES[1]).encode();
                second.write_all(&unfinished[..1]).unwrap();
                second.get_mut().shutdown(Shutdown::Write).unwrap();
                assert_eq!(departed.recv_timeout(TIMEOUT).unwrap(), original);
                assert_eq!(second.read(&mut [0]).unwrap(), 0);

                assert_eq!(step().ready, [survivor]);
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                assert_eq!(receive_frame(&mut first), pong);
                expect_reassign(&mut first, unit_id(0), ENTRIES[0]);
                expect_row(&mut first, &mut first_roster, 1);
                expect_party_seed(&mut first, &mut first_roster, relation(1));
                if roster_capacity == 3 {
                    expect_join_event(&mut first, 1, ACCOUNTS[1]);
                }
                expect_dropped_event(&mut first, 1);
                let left = receive_frame(&mut first);
                assert_eq!(left, [0x5c, 2, 0, 0, 0]);
                apply_party_roster_frame(&mut first_roster, &left);
                catalogue_fence(&mut first);

                let mut replacement = bootstrap_join_peer(address, compression, 1);
                let loading = step();
                let [incumbent, next] = loading.active[..] else {
                    panic!("expected the unchanged survivor and the replacement");
                };
                assert_eq!(incumbent, survivor);
                assert_eq!(next.identity, original.identity);
                assert_ne!(next.connection, original.connection);
                loading.expect_quiet(&[survivor]);
                acknowledge_04(&mut replacement);
                assert_eq!(step().ready, [survivor, next]);
                expect_second_join(
                    [&mut first, &mut replacement],
                    &mut first_roster,
                    [0, 1],
                    REPLACEMENT_ACCOUNT,
                );
                step().expect_quiet(&[survivor, next]);
                for peer in [&mut first, &mut replacement] {
                    catalogue_fence(peer);
                }

                stop.request_stop();
                server.join().unwrap().unwrap();
            });
            assert_eq!(paired_positions(&app), [None, None]);
            for (path, expected) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), expected);
            }
        }
    }
}

fn write_join_saves(data: &Path) -> ([PathBuf; 2], [Vec<u8>; 2]) {
    add_authored_roster_stat_table(data);
    let paths = ["north.d2s", "south.d2s"].map(|file| data.join(file));
    let saves = [0, 1].map(|seat| {
        let mut bytes = saved_character(NAMES[seat]);
        let stats = [CharStat {
            id: 12,
            param: 0,
            value: u32::from(LEVELS[seat]),
        }];
        let encoded = encode_stats(&stats, |id| (id == 12).then_some((7, 0))).unwrap();
        bytes.splice(STATS_OFFSET..STATS_OFFSET + 4, encoded);
        let len = u32::try_from(bytes.len()).unwrap();
        bytes[8..12].copy_from_slice(&len.to_le_bytes());
        update_checksum(&mut bytes);
        fs::write(&paths[seat], &bytes).unwrap();
        bytes
    });
    (paths, saves)
}

fn open_join_pair(
    data: &Path,
    paths: &[PathBuf; 2],
) -> ([AuthorizedPeer; 2], PairedCharacterAdmission) {
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..1];
    room.entry = ENTRIES[0].map(i64::from);
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    PairedCharacterAdmission::open_with_prepared_partition(
        [&paths[0], &paths[1]],
        HASH,
        TOKEN,
        &mut archives,
        room,
        ENTRIES[1].map(i64::from),
        &partition,
    )
    .unwrap()
}

fn bootstrap_join_peer(
    address: SocketAddr,
    compression: Compression,
    seat: usize,
) -> Inbound<TcpStream> {
    let (mut peer, assigned) = begin_hosted_assignment(
        address,
        compression,
        NAMES[seat],
        unit_id(seat),
        Some(AUTHORED_ACT),
        |_| {},
    );
    for x in NEIGHBORHOODS[seat] {
        expect_room_visibility(&mut peer, [x, 23], true);
    }
    expect_reassign(&mut peer, assigned, ENTRIES[seat]);
    catalogue_fence(&mut peer);
    peer
}

fn wait_for_join_clock_anchor(clock_samples: &AtomicU64) {
    let samples = clock_samples.load(Ordering::Acquire) + 3;
    let deadline = Instant::now() + TIMEOUT;
    while clock_samples.load(Ordering::Acquire) < samples {
        assert!(Instant::now() < deadline, "host did not sample its clock");
        thread::yield_now();
    }
}

fn acknowledge_04(peer: &mut Inbound<TcpStream>) {
    assert_eq!(receive_frame(peer), [0x04]);
    // The same worker must finish its write receipt before answering.
    catalogue_fence(peer);
}

fn unit_id(seat: usize) -> u32 {
    seat as u32 + 1
}

fn expect_row(peer: &mut Inbound<TcpStream>, roster: &mut PartyRoster, seat: usize) {
    expect_roster_join(peer, roster, unit_id(seat), NAMES[seat], LEVELS[seat]);
}

fn assign(seat: usize) -> ServerMessage {
    ServerMessage::AssignParty(s2c::AssignParty {
        player_id: unit_id(seat),
        party_id: NO_PARTY,
    })
}

fn relation(seat: usize) -> ServerMessage {
    ServerMessage::PlayerRelation(s2c::PlayerRelation {
        unit_id: unit_id(seat),
        party: 0,
    })
}

fn flags(from: usize, to: usize) -> ServerMessage {
    ServerMessage::RelationUpdate(s2c::RelationUpdate {
        player_id: unit_id(from),
        other_id: unit_id(to),
        flags: 0,
    })
}

fn expect_second_join(
    [first, second]: [&mut Inbound<TcpStream>; 2],
    first_roster: &mut PartyRoster,
    [incumbent, entrant]: [usize; 2],
    account: &[u8],
) {
    expect_row(first, first_roster, entrant);
    expect_party_seed(first, first_roster, relation(entrant));
    expect_join_event(first, entrant, account);
    expect_entrant_join(second, incumbent, entrant, account);
}

fn expect_entrant_join(
    second: &mut Inbound<TcpStream>,
    incumbent: usize,
    entrant: usize,
    account: &[u8],
) {
    let mut second_roster = PartyRoster::new();
    second_roster.set_local(unit_id(entrant));
    expect_row(second, &mut second_roster, incumbent);
    expect_row(second, &mut second_roster, entrant);
    if entrant < incumbent {
        expect_party_seed(second, &mut second_roster, assign(entrant));
    }
    for packet in [
        assign(incumbent),
        relation(incumbent),
        flags(incumbent, entrant),
    ] {
        expect_party_seed(second, &mut second_roster, packet);
    }
    if incumbent < entrant {
        expect_party_seed(second, &mut second_roster, assign(entrant));
        expect_party_seed(second, &mut second_roster, flags(entrant, incumbent));
    }
    expect_join_event(second, entrant, account);
}

/// The 0x5A type 0 event of a connection that ended without a leave request: the seat's
/// name and no account, whatever account it has.
#[track_caller]
fn expect_dropped_event(peer: &mut Inbound<TcpStream>, seat: usize) {
    let mut expected = [0; 40];
    expected[..3].copy_from_slice(&[0x5a, 0, 4]);
    expected[8..8 + NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    assert_eq!(receive_frame(peer), expected);
}

fn expect_join_event(peer: &mut Inbound<TcpStream>, seat: usize, account: &[u8]) {
    // Build expected bytes independently of the encoder using a fixed header and two 16-byte name
    // fields.
    let mut expected = [0; 40];
    expected[..8].copy_from_slice(&[0x5a, 2, 4, 0, 0, 0, 0, 0]);
    expected[8..8 + NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    expected[24..24 + account.len()].copy_from_slice(account);
    let wire = receive_frame(peer);
    assert_eq!(wire, expected);
    let ServerMessage::GameEvent(message) = ServerMessage::decode(&wire).unwrap() else {
        panic!("expected a typed join announcement");
    };
    assert_eq!(
        GameEvent::parse(&message),
        GameEvent::Text {
            event_type: 2,
            color: 4,
            param: 0,
            param_byte: 0,
            text: expected[8..].try_into().unwrap(),
        }
    );
}

struct JoinFrame {
    frame: u32,
    active: Vec<Peer>,
    ready: Vec<Peer>,
    early_walk: Option<Peer>,
    replies: usize,
}

impl JoinFrame {
    fn expect_quiet(&self, ready: &[Peer]) {
        assert_eq!(self.ready.as_slice(), ready);
        assert_eq!(self.early_walk, None);
        assert_eq!(self.replies, 0, "unexpected output at frame {}", self.frame);
    }
}

struct JoinObserver<'a> {
    app: &'a mut PairedCharacterAdmission,
    active: Vec<Peer>,
    early_walk: Option<Peer>,
    frames: mpsc::Sender<JoinFrame>,
    departures: mpsc::Sender<Peer>,
    pong_boundary: Option<PongJoinBoundary<'a>>,
}

struct PongJoinBoundary<'a> {
    elapsed: &'a AtomicU64,
    roster_capacity: usize,
    prefix: usize,
    survivor: Option<Peer>,
    entrant_loaded: bool,
}

impl MultiPeerApplication for JoinObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        if let Some(boundary) = &mut self.pong_boundary {
            if peer.identity == PRIMARY_CHARACTER {
                assert!(boundary.survivor.replace(peer).is_none());
            } else if std::mem::replace(&mut boundary.entrant_loaded, true) {
                // Mark the new generation on the wire despite the reused seat and GUID.
                self.app
                    .configure_event_accounts([ACCOUNTS[0], REPLACEMENT_ACCOUNT])?;
            }
        }
        self.app.load(peer)
    }

    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.active = peers.collect();
        self.app.frame_started(frame, &mut self.active.iter().copied());
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.early_walk = inputs.iter().find_map(|input| {
            (!input.load_complete_written
                && matches!(&input.message, ClientMessage::Move(MoveCommand::Walk(_))))
            .then_some(input.peer)
        });
        let mut replies = self.app.advance(frame, inputs)?;
        if let Some(boundary) = &self.pong_boundary {
            if frame == LATE_LOAD_FRAME {
                // The normal dispatch samples this clock after advance. Moving its
                // sample by 1 ms leaves only 39 ms at the next due simulation frame.
                boundary.elapsed.fetch_add(1, Ordering::AcqRel);
            }
            if frame == DEFERRED_JOIN_FRAME {
                let survivor = boundary.survivor.expect("survivor already loaded");
                replies.extend((0..boundary.prefix).map(|_| PeerReply {
                    to: survivor.connection,
                    message: ServerMessage::PortalFlags(s2c::PortalFlags { flags: PREFIX_FLAGS }),
                }));
            }
        }
        Ok(replies)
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

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.app.advance_bound_ready_owner(peer, frame, walks);
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let replies =
            self.app
                .observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), remaining);
        if let Some(boundary) = &self.pong_boundary
            && frame == DEFERRED_JOIN_FRAME
        {
            let survivor = boundary.survivor.expect("survivor already loaded");
            assert_eq!(remaining(survivor.connection), boundary.roster_capacity);
            let staged: Vec<_> = replies
                .iter()
                .filter(|reply| reply.to == survivor.connection)
                .map(|reply| reply.message.opcode())
                .collect();
            assert_eq!(staged.as_slice(), &[0x5b, 0x8b, 0x5a][..boundary.roster_capacity]);
        }
        self.frames
            .send(JoinFrame {
                frame,
                active: std::mem::take(&mut self.active),
                ready,
                early_walk: self.early_walk,
                replies: replies.len(),
            })
            .unwrap();
        replies
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
        self.departures.send(peer).unwrap();
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
}
