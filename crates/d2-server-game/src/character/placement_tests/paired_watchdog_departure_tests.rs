use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize},
    },
};

use d2_save::save_sections::CharStat;
use crate::multi_peer::DepartureCause;

use super::*;

const ENTRY: [[u16; 2]; 2] = [[89, 117], [100, 118]];
const LEVEL: [u16; 2] = [37, 43];
const ACCOUNTS: [&[u8]; 2] = [b"DemoA", b"DemoB"];
const NO_ACCOUNTS: [&[u8]; 2] = [b"", b""];
const LEFT: [u8; 5] = [0x5c, 2, 0, 0, 0];
const COMPRESSED_WATCHDOG: &[u8] = &[
    0x18, 0x17, 0xa8, 0x3e, 0x54, 0x1a, 0x46, 0x95, 0x85, 0x31, 0x94, 0x65, 0x1a, 0xff, 0xc5, 0x31,
    0x95, 0x60, 0xd2, 0x29, 0x7f, 0xf0, 0x06, 0xbf,
];
// Standalone wire groups from the retained hosted catalogue fixture.
const COMPRESSED_PONG: &[u8] = &[0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0];
const COMPRESSED_TERMINATOR: &[u8] = &[
    0x0b, 0x05, 0x1f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfb, 0x6d, 0x80,
];
const PONG: [u8; 33] = {
    let mut bytes = [0; 33];
    bytes[0] = 0x8f;
    bytes
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    Watchdog,
    Default,
    Uninformed,
    Graceful,
    Fin,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lifecycle {
    Saved(Peer),
    Departed(Peer, DepartureCause),
}

struct FrameOutput {
    frame: u32,
    ready: Vec<Peer>,
    replies: Vec<(ConnectionId, Vec<u8>)>,
}

struct Observer<'a> {
    app: &'a mut PairedCharacterAdmission,
    lifecycle: mpsc::Sender<Lifecycle>,
    frames: mpsc::Sender<FrameOutput>,
    first_budget: &'a AtomicUsize,
}

impl MultiPeerApplication for Observer<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }

    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.app.advance(frame, inputs)
    }

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.app.advance_bound_ready_owner(peer, frame, walks);
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let first = ready.iter().find(|peer| peer.identity == PRIMARY_CHARACTER);
        let replies = self.app.observe_ready_peers_with_budget(
            frame,
            &mut ready.iter().copied(),
            &|connection| {
                let budget = remaining(connection);
                if first.is_some_and(|peer| peer.connection == connection) {
                    budget.min(self.first_budget.load(Ordering::Acquire))
                } else {
                    budget
                }
            },
        );
        self.frames
            .send(FrameOutput {
                frame,
                ready,
                replies: replies
                    .iter()
                    .map(|reply| (reply.to, reply.message.encode()))
                    .collect(),
            })
            .unwrap();
        replies
    }

    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(message)
    }

    fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<mpsc::Sender<()>> {
        self.app.ready_output_receipt(peer, messages)
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)?;
        self.lifecycle.send(Lifecycle::Saved(peer)).unwrap();
        Ok(())
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
        self.lifecycle
            .send(Lifecycle::Departed(peer, cause))
            .unwrap();
    }
}

fn save_with_level(name: &str, level: u16) -> Vec<u8> {
    let mut bytes = saved_character(name);
    let stats = [CharStat {
        id: 12,
        param: 0,
        value: u32::from(level),
    }];
    let encoded = encode_stats(&stats, |id| (id == 12).then_some((7, 0))).unwrap();
    bytes.splice(STATS_OFFSET..STATS_OFFSET + 4, encoded);
    let len = u32::try_from(bytes.len()).unwrap();
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    update_checksum(&mut bytes);
    bytes
}

fn notice(reason: u8, account: &[u8]) -> [u8; 40] {
    let mut wire = [0; 40];
    wire[..8].copy_from_slice(&[0x5a, reason, 4, 0, 0, 0, 0, 0]);
    wire[8..16].copy_from_slice(b"RoomPeer");
    wire[24..24 + account.len()].copy_from_slice(account);
    wire
}

fn expect_group(
    peer: &mut Inbound<TcpStream>,
    compression: Compression,
    raw: &[u8],
    huffman: &[u8],
) {
    let expected = match compression {
        Compression::Raw => raw,
        Compression::Huffman => huffman,
    };
    // From the exact catalogue fence through Pong and terminal delivery,
    // read the socket directly so the decoder cannot buffer unexpected bytes.
    let mut wire = vec![0; expected.len()];
    peer.get_mut().read_exact(&mut wire).unwrap();
    assert_eq!(wire, expected);
}

fn expect_target_tail(mut peer: Inbound<TcpStream>, compression: Compression, scenario: Scenario) {
    let expected: &[u8] = match (compression, scenario) {
        (_, Scenario::Fin) => &[],
        (Compression::Raw, Scenario::Graceful) => &[0xb0, 0x05, 0x06],
        (Compression::Huffman, Scenario::Graceful) => &[0x03, 0x20, 0x80, 0x03, 0x61, 0x08],
        (Compression::Raw, _) => &[0xb0],
        (Compression::Huffman, _) => &[0x03, 0x20, 0x80],
    };
    let mut tail = Vec::new();
    peer.get_mut().read_to_end(&mut tail).unwrap();
    assert_eq!(tail, expected, "{compression:?} {scenario:?}");
}

fn expect_open_and_quiet(peer: &mut Inbound<TcpStream>) {
    let socket = peer.get_mut();
    socket.set_nonblocking(true).unwrap();
    let result = socket.peek(&mut [0]);
    socket.set_nonblocking(false).unwrap();
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::WouldBlock));
}

fn wire_catalogue_fence(peer: &mut Inbound<TcpStream>, compression: Compression) {
    send(peer, ClientMessage::JoinList(c2s::JoinList {}));
    let mut terminator = [0; 53];
    terminator[0] = 0xb2;
    terminator[51..].fill(0xff);
    expect_group(peer, compression, &terminator, COMPRESSED_TERMINATOR);
}

fn enqueue_ping(peer: &mut Inbound<TcpStream>, compression: Compression) {
    send(
        peer,
        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
    );
    wire_catalogue_fence(peer, compression);
}

fn expect_first_seed(peer: &mut Inbound<TcpStream>, roster: &mut PartyRoster, accounts: [&[u8]; 2]) {
    expect_roster_join(peer, roster, 1, NAME, LEVEL[0]);
    expect_party_seed(peer, roster, party_assign(1));
    expect_roster_join_announcement(peer, NAME, accounts[0]);
}

fn party_assign(player_id: u32) -> ServerMessage {
    ServerMessage::AssignParty(s2c::AssignParty {
        player_id,
        party_id: NO_PARTY,
    })
}

fn neutral_state(unit_id: u32) -> ServerMessage {
    ServerMessage::PlayerRelation(s2c::PlayerRelation { unit_id, party: 0 })
}

fn neutral_flags(player_id: u32, other_id: u32) -> ServerMessage {
    ServerMessage::RelationUpdate(s2c::RelationUpdate {
        player_id,
        other_id,
        flags: 0,
    })
}

fn expect_second_seed(peer: &mut Inbound<TcpStream>, accounts: [&[u8]; 2]) {
    let mut roster = PartyRoster::new();
    roster.set_local(2);
    expect_roster_join(peer, &mut roster, 1, NAME, LEVEL[0]);
    expect_roster_join(peer, &mut roster, 2, PEER_NAME, LEVEL[1]);
    for message in [
        party_assign(1),
        neutral_state(1),
        neutral_flags(1, 2),
        party_assign(2),
        neutral_flags(2, 1),
    ] {
        expect_party_seed(peer, &mut roster, message);
    }
    expect_roster_join_announcement(peer, PEER_NAME, accounts[1]);
}

fn expect_second_on_first(peer: &mut Inbound<TcpStream>, roster: &mut PartyRoster, accounts: [&[u8]; 2]) {
    expect_roster_join(peer, roster, 2, PEER_NAME, LEVEL[1]);
    expect_party_seed(peer, roster, neutral_state(2));
    expect_roster_join_announcement(peer, PEER_NAME, accounts[1]);
}

#[test]
fn prepared_pair_watchdog_departure_preserves_exact_wire_and_generation_order() {
    let data = authored_partition_archives([4, 1]);
    add_authored_roster_stat_table(data.path());
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [
        save_with_level(NAME, LEVEL[0]),
        save_with_level(PEER_NAME, LEVEL[1]),
    ];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }

    for compression in [Compression::Raw, Compression::Huffman] {
        for scenario in [
            Scenario::Watchdog,
            Scenario::Default,
            Scenario::Uninformed,
            Scenario::Graceful,
            Scenario::Fin,
        ] {
            let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
            let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
            let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
            room.crop = [0..4, 0..1];
            room.entry = ENTRY[0].map(i64::from);
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
                [&paths[0], &paths[1]],
                HASH,
                TOKEN,
                &mut archives,
                room,
                ENTRY[1].map(i64::from),
                &partition,
            )
            .unwrap();
            // The default case leaves the accounts empty.
            if scenario != Scenario::Default {
                app.configure_event_accounts(ACCOUNTS).unwrap();
            }
            check_departure(compression, scenario, &authorized, &mut app);
            for (path, bytes) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), bytes);
            }
        }
    }
}

fn check_departure(
    compression: Compression,
    scenario: Scenario,
    authorized: &[multi_peer::AuthorizedPeer; 2],
    app: &mut PairedCharacterAdmission,
) {
    const PERIOD: u64 = FRAME_MILLIS as u64;
    const IDLE_MILLIS: u64 = 45_000;
    let accounts = if scenario == Scenario::Default { NO_ACCOUNTS } else { ACCOUNTS };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let owner_samples = AtomicU64::new(0);
    let first_budget = AtomicUsize::new(usize::MAX);
    let hold_writer = AtomicBool::new(false);
    let (writer_paused, paused) = mpsc::channel();
    let (release_writer, permit) = mpsc::channel();
    let permit = Mutex::new(permit);
    let (life, lifecycle) = mpsc::channel();
    let (frames, observed) = mpsc::channel();

    thread::scope(|scope| {
        let server_app = &mut *app;
        let server = scope.spawn(|| {
            let owner = thread::current().id();
            let mut observer = Observer {
                app: server_app,
                lifecycle: life,
                frames,
                first_budget: &first_budget,
            };
            multi_peer::run_with_clock(
                listener,
                compression,
                authorized,
                &mut observer,
                &stop,
                || {
                    let now = elapsed.load(Ordering::Acquire);
                    if thread::current().id() == owner {
                        owner_samples.fetch_add(1, Ordering::Release);
                    } else if hold_writer.swap(false, Ordering::AcqRel) {
                        writer_paused.send(()).unwrap();
                        permit.lock().unwrap().recv_timeout(PAUSE_TIMEOUT).unwrap();
                    }
                    now
                },
            )
        });

        let frame = Cell::new(0);
        let next_output = || {
            let report = observed.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(report.frame, frame.replace(report.frame) + 1);
            report
        };
        let step = || {
            elapsed.fetch_add(PERIOD, Ordering::AcqRel);
            next_output()
        };
        let admit = |seat: usize| {
            let (mut peer, unit) = begin_hosted_assignment(
                address,
                compression,
                [NAME, PEER_NAME][seat],
                [1, 2][seat],
                Some(AUTHORED_ACT),
                |_| {},
            );
            for x in [[17, 18], [19, 20]][seat] {
                expect_room_visibility(&mut peer, [x, 23], true);
            }
            expect_reassign(&mut peer, unit, ENTRY[seat]);
            if frame.get() == 0 {
                catalogue_fence(&mut peer);
                let samples = owner_samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while owner_samples.load(Ordering::Acquire) < samples {
                    assert!(Instant::now() < deadline, "host did not anchor its clock");
                    thread::yield_now();
                }
            }
            step();
            assert_eq!(receive_frame(&mut peer), [0x04]);
            catalogue_fence(&mut peer);
            let report = step();
            let identity = [PRIMARY_CHARACTER, SECONDARY_CHARACTER][seat];
            let generation = *report
                .ready
                .iter()
                .find(|peer| peer.identity == identity)
                .unwrap();
            (peer, generation, report)
        };

        let (mut first, first_generation, _) = admit(0);
        let mut roster = PartyRoster::new();
        roster.set_local(1);
        expect_first_seed(&mut first, &mut roster, accounts);
        if scenario == Scenario::Uninformed {
            first_budget.store(0, Ordering::Release);
        }
        let (mut second, second_generation, _) = admit(1);
        expect_second_seed(&mut second, accounts);
        if scenario == Scenario::Uninformed {
            assert!(roster.member(2).is_none());
        } else {
            expect_second_on_first(&mut first, &mut roster, accounts);
        }
        // Keep all following target reads on the wire until EOF.
        wire_catalogue_fence(&mut first, compression);
        wire_catalogue_fence(&mut second, compression);
        if scenario == Scenario::Uninformed {
            expect_open_and_quiet(&mut first);
        }

        let cause = match scenario {
            Scenario::Watchdog | Scenario::Default | Scenario::Uninformed => {
                let stamp = elapsed.load(Ordering::Acquire);
                enqueue_ping(&mut second, compression);
                assert!(step().replies.is_empty());
                expect_group(&mut second, compression, &PONG, COMPRESSED_PONG);
                let equality = stamp + IDLE_MILLIS;
                // A late owner poll retains one additional due frame.
                elapsed.store(equality - 2 * PERIOD, Ordering::Release);
                for _ in 0..2 {
                    assert!(next_output().replies.is_empty());
                }
                enqueue_ping(&mut first, compression);
                assert!(step().replies.is_empty());
                expect_group(&mut first, compression, &PONG, COMPRESSED_PONG);
                enqueue_ping(&mut first, compression);
                let equal = step();
                assert_eq!(elapsed.load(Ordering::Acquire), equality);
                assert_eq!(equal.ready, [first_generation, second_generation]);
                assert!(equal.replies.is_empty());
                expect_group(&mut first, compression, &PONG, COMPRESSED_PONG);
                expect_open_and_quiet(&mut second);
                assert_eq!(lifecycle.try_recv(), Err(mpsc::TryRecvError::Empty));

                if scenario == Scenario::Watchdog {
                    // The writer is held before it publishes this walk to the owner.
                    // The last accepted input stamp stays at the earlier Ping.
                    hold_writer.store(true, Ordering::Release);
                    send(&mut second, walk_to(ENTRY[1]));
                    paused.recv_timeout(TIMEOUT).unwrap();
                }
                let expired = step();
                assert_eq!(elapsed.load(Ordering::Acquire), equality + PERIOD);
                assert_eq!(expired.ready, [first_generation]);
                assert!(expired.replies.is_empty());
                assert_eq!(
                    lifecycle.recv_timeout(TIMEOUT).unwrap(),
                    Lifecycle::Saved(second_generation)
                );
                if scenario == Scenario::Watchdog {
                    // Even with full survivor headroom there is no pair before retirement.
                    assert_eq!(lifecycle.try_recv(), Err(mpsc::TryRecvError::Empty));
                    expect_open_and_quiet(&mut first);
                    expect_open_and_quiet(&mut second);
                    first_budget.store(1, Ordering::Release);
                    release_writer.send(()).unwrap();
                }
                DepartureCause::Watchdog
            }
            Scenario::Graceful | Scenario::Fin => {
                if scenario == Scenario::Graceful {
                    send(&mut second, ClientMessage::EndGame(c2s::EndGame {}));
                } else {
                    second.get_mut().shutdown(Shutdown::Write).unwrap();
                }
                let deadline = Instant::now() + TIMEOUT;
                loop {
                    step();
                    match lifecycle.try_recv() {
                        Ok(event) => {
                            assert_eq!(event, Lifecycle::Saved(second_generation));
                            break;
                        }
                        Err(mpsc::TryRecvError::Empty) => {
                            assert!(Instant::now() < deadline, "no terminal save: {scenario:?}");
                        }
                        Err(error) => panic!("lost terminal save observer: {error}"),
                    }
                }
                if scenario == Scenario::Graceful {
                    DepartureCause::Graceful
                } else {
                    DepartureCause::Other
                }
            }
        };

        expect_target_tail(second, compression, scenario);
        assert_eq!(
            lifecycle.recv_timeout(TIMEOUT).unwrap(),
            Lifecycle::Departed(second_generation, cause),
        );
        assert_eq!(lifecycle.try_recv(), Err(mpsc::TryRecvError::Empty));

        let mut live_generations = vec![first_generation];
        let replacement_socket = if scenario == Scenario::Watchdog {
            // The replacement reaches written 04 with the old generation still
            // published on the survivor. Neither half fits in a one-packet budget.
            let (mut replacement, fresh, admitted) = admit(1);
            assert_ne!(fresh.connection, second_generation.connection);
            live_generations.push(fresh);
            expect_second_seed(&mut replacement, accounts);
            wire_catalogue_fence(&mut replacement, compression);
            assert!(
                admitted
                    .replies
                    .iter()
                    .all(|(to, _)| *to == fresh.connection)
            );
            expect_open_and_quiet(&mut first);

            first_budget.store(2, Ordering::Release);
            let pair = step();
            let watchdog = notice(0, ACCOUNTS[1]);
            assert_eq!(
                pair.replies,
                [
                    (first_generation.connection, watchdog.to_vec()),
                    (first_generation.connection, LEFT.to_vec()),
                ]
            );
            expect_group(
                &mut first,
                compression,
                &[watchdog.as_slice(), &LEFT].concat(),
                COMPRESSED_WATCHDOG,
            );
            apply_party_roster_frame(&mut roster, &LEFT);
            assert!(roster.member(2).is_none());
            expect_open_and_quiet(&mut replacement);

            first_budget.store(usize::MAX, Ordering::Release);
            step();
            expect_second_on_first(&mut first, &mut roster, accounts);
            enqueue_ping(&mut replacement, compression);
            enqueue_ping(&mut first, compression);
            assert!(step().replies.is_empty());
            expect_group(&mut first, compression, &PONG, COMPRESSED_PONG);
            expect_group(&mut replacement, compression, &PONG, COMPRESSED_PONG);
            assert_eq!(lifecycle.try_recv(), Err(mpsc::TryRecvError::Empty));
            Some(replacement)
        } else {
            first_budget.store(usize::MAX, Ordering::Release);
            let release = step();
            if scenario == Scenario::Graceful {
                let graceful = [LEFT.as_slice(), &notice(3, ACCOUNTS[1])].concat();
                let huffman = d2_gs::d2gs_compression::Codebook::default()
                    .deflate_frame(&graceful)
                    .unwrap();
                expect_group(&mut first, compression, &graceful, &huffman);
                apply_party_roster_frame(&mut roster, &LEFT);
            } else if scenario == Scenario::Uninformed {
                assert!(release.replies.is_empty());
                expect_open_and_quiet(&mut first);
            } else if scenario == Scenario::Default {
                // Without configured accounts the reason-0 event carries an empty account.
                let watchdog = [notice(0, b"").as_slice(), &LEFT].concat();
                let huffman = d2_gs::d2gs_compression::Codebook::default()
                    .deflate_frame(&watchdog)
                    .unwrap();
                expect_group(&mut first, compression, &watchdog, &huffman);
                apply_party_roster_frame(&mut roster, &LEFT);
            } else {
                // A connection that ended without a leave request: the type 0 event without
                // an account leads the 0x5C, whatever account the seat has.
                let dropped = [notice(0, b"").as_slice(), &LEFT].concat();
                let huffman = d2_gs::d2gs_compression::Codebook::default()
                    .deflate_frame(&dropped)
                    .unwrap();
                expect_group(&mut first, compression, &dropped, &huffman);
                apply_party_roster_frame(&mut roster, &LEFT);
            }
            assert!(roster.member(2).is_none());
            enqueue_ping(&mut first, compression);
            assert!(step().replies.is_empty());
            expect_group(&mut first, compression, &PONG, COMPRESSED_PONG);
            None
        };

        stop.request_stop();
        server.join().unwrap().unwrap();
        drop(replacement_socket);
        let shutdown: Vec<_> = lifecycle.try_iter().collect();
        assert_eq!(shutdown.len(), 2 * live_generations.len());
        for peer in live_generations {
            let events = shutdown
                .iter()
                .copied()
                .filter(|event| match event {
                    Lifecycle::Saved(owner) | Lifecycle::Departed(owner, _) => *owner == peer,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                events,
                [
                    Lifecycle::Saved(peer),
                    Lifecycle::Departed(peer, DepartureCause::Other)
                ]
            );
        }
    });

    assert_eq!(paired_positions(app), [None, None]);
}
