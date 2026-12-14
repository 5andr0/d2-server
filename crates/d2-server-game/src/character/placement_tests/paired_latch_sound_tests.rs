use super::*;

const START: [u16; 2] = [87, 117];
const VIEW: [u16; 2] = [94, 118];
const LATCH_POSITION: [u16; 2] = [88, 117];
const LATCH_ID: NonZeroU32 = NonZeroU32::new(0x1122_3344).unwrap();
const SOUND_ID: u16 = 0x1234;
const DELAY: u32 = 30;
const REPLY_LIMIT: usize = 128;
const ASSIGN: [u8; 14] = [
    0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 0, 0,
];
const WITHDRAW: [u8; 6] = [0x0a, 2, 0x44, 0x33, 0x22, 0x11];
const SOUND: [u8; 8] = [0x2c, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12];
const OPEN: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
const CORRECTION: [u8; 11] = [0x15, 0, 2, 0, 0, 0, 94, 0, 118, 0, 1];
const PONG: [u8; 33] = {
    let mut bytes = [0; 33];
    bytes[0] = 0x8f;
    bytes
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DueCase {
    Idle,
    Budget,
    Pong,
}

#[derive(Debug)]
struct FrameReport {
    label: u32,
    ready: Vec<(Peer, usize)>,
    packets: Vec<(ConnectionId, Vec<u8>)>,
}

impl FrameReport {
    fn expect_packets(&self, expected: &[&[&[u8]]]) {
        assert_eq!(self.ready.len(), expected.len(), "{self:?}");
        let mut count = 0;
        for ((peer, _), packets) in self.ready.iter().zip(expected) {
            let actual: Vec<_> = self
                .packets
                .iter()
                .filter_map(|(id, bytes)| (*id == peer.connection).then_some(bytes.as_slice()))
                .collect();
            assert_eq!(
                actual.as_slice(),
                *packets,
                "connection {peer:?} on {self:?}"
            );
            count += packets.len();
        }
        assert_eq!(self.packets.len(), count, "{self:?}");
    }
}

struct SoundObserver<'a> {
    app: &'a mut PairedCharacterAdmission,
    frames: mpsc::Sender<FrameReport>,
}

impl MultiPeerApplication for SoundObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.app.advance(frame, inputs)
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
        let ready: Vec<_> = peers
            .map(|peer| (peer, remaining(peer.connection)))
            .collect();
        let replies = self.app.observe_ready_peers_with_budget(
            frame,
            &mut ready.iter().map(|&(peer, _)| peer),
            remaining,
        );
        let packets = replies
            .iter()
            .map(|reply| (reply.to, reply.message.encode()))
            .collect();
        self.frames
            .send(FrameReport {
                label: frame,
                ready,
                packets,
            })
            .unwrap();
        replies
    }

    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(message)
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
}

#[test]
fn prepared_pair_authored_latch_sound_idle_and_backpressure_raw_huffman() {
    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();

    for compression in [Compression::Raw, Compression::Huffman] {
        for case in [DueCase::Idle, DueCase::Budget, DueCase::Pong] {
            check_socket_case(&paths, &mut archives, compression, case);
            for (path, bytes) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), bytes);
            }
        }
    }
}

fn check_socket_case(
    paths: &[std::path::PathBuf; 2],
    archives: &mut DataSource,
    compression: Compression,
    case: DueCase,
) {
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..1];
    room.entry = START.map(i64::from);
    let open_delay = DELAY + u32::from(case == DueCase::Idle);
    let (authorized, mut app) = PairedCharacterAdmission::open_prepared(
        [&paths[0], &paths[1]],
        HASH,
        TOKEN,
        archives,
        room,
        VIEW.map(i64::from),
        Some(&partition),
        None,
        Some(PreparedRoomLatchSpec {
            position: LATCH_POSITION,
            unit_id: LATCH_ID,
            class_id: 0x1234,
            open_after: NonZeroU64::new(u64::from(open_delay)).unwrap(),
            animation_frames: 0,
        }),
    )
    .unwrap();
    assert!(!app.validation.stat_schema.has_roster_level());
    app.configure_latch_sound(NonZeroU64::new(u64::from(DELAY)).unwrap(), SOUND_ID)
        .unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let clock_samples = AtomicU64::new(0);
    let (frames, observed) = mpsc::channel();

    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let owner = thread::current().id();
            let mut observer = SoundObserver {
                app: &mut app,
                frames,
            };
            multi_peer::run_with_clock(
                listener,
                compression,
                &authorized,
                &mut observer,
                &stop,
                || {
                    let now = elapsed.load(Ordering::Acquire);
                    if thread::current().id() == owner {
                        clock_samples.fetch_add(1, Ordering::Release);
                    }
                    now
                },
            )
        });

        let frame = Cell::new(0);
        let step = |extra_ms: u64| {
            let next = frame.get() + 1;
            let tick = u64::from(next) * u64::from(FRAME_MILLIS);
            elapsed.store(tick + extra_ms, Ordering::Release);
            let report = observed.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(report.label, next, "{compression:?} {case:?}");
            frame.set(next);
            report
        };
        let admit = |name, unit, position, rooms: &[u16]| {
            let (mut peer, assigned) = begin_hosted_assignment(
                address,
                compression,
                name,
                unit,
                Some(AUTHORED_ACT),
                |_| {},
            );
            for &x in rooms {
                expect_room_visibility(&mut peer, [x, 23], true);
            }
            expect_reassign(&mut peer, assigned, position);
            if frame.get() == 0 {
                catalogue_fence(&mut peer);
                let samples = clock_samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while clock_samples.load(Ordering::Acquire) < samples {
                    assert!(Instant::now() < deadline, "host did not anchor its clock");
                    thread::yield_now();
                }
            }
            let loading = step(0);
            assert!(loading.packets.is_empty(), "{loading:?}");
            assert_eq!(receive_frame(&mut peer), [0x04]);
            catalogue_fence(&mut peer);
            (peer, step(0))
        };

        let (mut first, first_ready) = admit(NAME, 1, START, &[17, 18]);
        let armed = first_ready.label;
        first_ready.expect_packets(&[&[&ASSIGN]]);
        assert_eq!(receive_frame(&mut first), ASSIGN);

        let (mut second, second_ready) = admit(PEER_NAME, 2, VIEW, &[17, 18, 19]);
        let owners = [
            Peer {
                identity: PRIMARY_CHARACTER,
                connection: ConnectionId(1),
            },
            Peer {
                identity: SECONDARY_CHARACTER,
                connection: ConnectionId(2),
            },
        ];
        assert_eq!(
            second_ready
                .ready
                .iter()
                .map(|&(peer, _)| peer)
                .collect::<Vec<_>>(),
            owners
        );
        expect_peer_assignment(&mut first, 2, PEER_NAME, VIEW);
        expect_peer_assignment(&mut second, 1, NAME, START);
        assert_eq!(receive_frame(&mut second), ASSIGN);

        let due = armed + DELAY;
        while frame.get() < due - 1 {
            // Let simulation retain the extra millisecond. Its next frame is
            // due normally, but only 39 ms have passed for normal dispatch.
            let delay_dispatch = case == DueCase::Pong && frame.get() + 1 == due - 1;
            step(u64::from(delay_dispatch)).expect_packets(&[&[], &[]]);
        }

        let groups = [first.frames(), second.frames()];
        if case == DueCase::Pong {
            send(
                &mut second,
                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
            );
        }
        if case != DueCase::Idle {
            let count = if case == DueCase::Budget {
                REPLY_LIMIT - 1
            } else {
                1
            };
            second
                .write_all(&walk_to([145, 118]).encode().repeat(count))
                .unwrap();
            catalogue_fence(&mut second);
        }

        let report = step(0);
        assert_eq!(report.label, due);
        assert_eq!(report.ready[0], (owners[0], REPLY_LIMIT));
        let group = usize::from(compression == Compression::Huffman);
        match case {
            DueCase::Idle => {
                assert_eq!(report.ready[1], (owners[1], REPLY_LIMIT));
                report.expect_packets(&[&[&SOUND], &[&SOUND]]);
                // Both scripted clients have sent nothing since reading 04
                // and fencing setup. The next frame is still held here.
                for (peer, before) in [(&mut first, groups[0]), (&mut second, groups[1])] {
                    assert_eq!(receive_frame(peer), SOUND);
                    assert_eq!(peer.frames() - before, group);
                }
                // The next established packet starts a new block. Reading it
                // also catches any duplicate riding in the sound block.
                let opening = step(0);
                opening.expect_packets(&[&[&OPEN], &[&OPEN]]);
                for (peer, before) in [(&mut first, groups[0]), (&mut second, groups[1])] {
                    assert_eq!(receive_frame(peer), OPEN);
                    assert_eq!(peer.frames() - before, 2 * group);
                }
            }
            DueCase::Budget => {
                assert_eq!(report.ready[1], (owners[1], 1));
                report.expect_packets(&[&[&OPEN, &SOUND], &[&OPEN]]);
                assert_eq!(receive_frame(&mut first), OPEN);
                assert_eq!(receive_frame(&mut first), SOUND);
                for _ in 1..REPLY_LIMIT {
                    assert_eq!(receive_frame(&mut second), CORRECTION);
                }
                assert_eq!(receive_frame(&mut second), OPEN);
            }
            DueCase::Pong => {
                assert_eq!(report.ready[1], (owners[1], REPLY_LIMIT - 1));
                report.expect_packets(&[&[&OPEN, &SOUND], &[&OPEN, &SOUND]]);
                assert_eq!(receive_frame(&mut first), OPEN);
                assert_eq!(receive_frame(&mut first), SOUND);
                step(0).expect_packets(&[&[], &[]]);
                assert_eq!(receive_frame(&mut second), PONG);
                assert_eq!(receive_frame(&mut second), CORRECTION);
                assert_eq!(receive_frame(&mut second), OPEN);
            }
        }

        // A later Pong on each FIFO proves absence of delayed or duplicate sound.
        for peer in [&mut first, &mut second] {
            send(
                peer,
                ClientMessage::Move(MoveCommand::Ping { tick: 2, delay: 0 }),
            );
            catalogue_fence(peer);
        }
        let drained = step(0);
        drained.expect_packets(&[&[], &[]]);
        assert_eq!(
            drained.ready,
            [(owners[0], REPLY_LIMIT), (owners[1], REPLY_LIMIT)]
        );
        for peer in [&mut first, &mut second] {
            assert_eq!(receive_frame(peer), PONG);
            assert_eq!(peer.dropped_frames(), 0);
        }

        stop.request_stop();
        server.join().unwrap().unwrap();
    });
    assert_eq!(paired_positions(&app), [None, None]);
}

#[test]
fn authored_latch_sound_uses_prior_exact_viewers_and_consumes_skipped_due_label() {
    let room = RoomIdentity {
        area: 1,
        tile: [17, 23],
    };
    let make_latch = || {
        RoomLatch::new(
            room,
            LATCH_POSITION,
            LATCH_ID,
            0x1234,
            NonZeroU64::new(100).unwrap(),
            0,
        )
        .unwrap()
    };
    let viewer = |identity, connection, sees_room| {
        Some(LatchViewer {
            peer: Peer {
                identity,
                connection: ConnectionId(connection),
            },
            sees_room,
        })
    };
    let first = viewer(PRIMARY_CHARACTER, 41, true);
    let second = viewer(SECONDARY_CHARACTER, 42, true);
    let hidden = viewer(SECONDARY_CHARACTER, 42, false);
    let replacement = viewer(SECONDARY_CHARACTER, 43, true);

    for (name, initial, preceding, current, expected_second) in [
        ("known", second, second, second, Some(42)),
        ("same-frame entry", None, None, second, None),
        ("exited and returned", second, hidden, second, None),
        ("still exited", second, hidden, hidden, None),
        ("same-seat replacement", second, second, replacement, None),
        ("exits on due frame", second, second, hidden, None),
        ("no longer ready", second, second, None, None),
    ] {
        let mut latch = make_latch();
        latch
            .configure_sound(NonZeroU64::new(3).unwrap(), SOUND_ID)
            .unwrap();
        assert_eq!(
            latch
                .configure_sound(NonZeroU64::MIN, 0)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(latch.begin_frame(u32::MAX - 3).unwrap());
        assert!(
            latch
                .take_sound_cue(u32::MAX - 3, [None; 2])
                .iter()
                .all(Option::is_none)
        );
        latch.observe(u32::MAX - 3, [None; 2]);

        let origin = u32::MAX - 2;
        assert!(latch.begin_frame(origin).unwrap());
        assert!(
            latch
                .take_sound_cue(origin, [first, initial])
                .iter()
                .all(Option::is_none)
        );
        let assignments = latch.observe(origin, [first, initial]);
        assert_eq!(
            assignments[0].as_ref().unwrap().reply.message.encode(),
            ASSIGN
        );
        assert_eq!(
            assignments[1]
                .as_ref()
                .map(|edge| edge.reply.message.encode()),
            initial.map(|_| ASSIGN.to_vec()),
            "{name}"
        );

        let early = u32::MAX - 1;
        assert!(latch.begin_frame(early).unwrap());
        assert!(!latch.begin_frame(early).unwrap());
        assert!(
            latch
                .take_sound_cue(early, [first, preceding])
                .iter()
                .all(Option::is_none)
        );
        let edges = latch.observe(early, [first, preceding]);
        if matches!(name, "exited and returned" | "still exited") {
            assert_eq!(edges[1].as_ref().unwrap().reply.message.encode(), WITHDRAW);
        }

        // Skip the exact due label (0) across wrap. A stale observe call and
        // a duplicate begin cannot consume the staged label before its turn.
        assert!(latch.begin_frame(1).unwrap());
        assert!(
            latch
                .take_sound_cue(0, [first, current])
                .iter()
                .all(Option::is_none)
        );
        assert!(!latch.begin_frame(1).unwrap());
        let replies = latch.take_sound_cue(1, [first, current]);
        for (reply, to) in replies.into_iter().zip([Some(41), expected_second]) {
            assert_eq!(
                reply.map(|reply| (reply.to, reply.message.encode())),
                to.map(|id| (ConnectionId(id), SOUND.to_vec())),
                "{name}"
            );
        }
        let edges = latch.observe(1, [first, current]);
        if matches!(
            name,
            "same-frame entry" | "exited and returned" | "same-seat replacement"
        ) {
            let assignment = edges[1].as_ref().unwrap();
            assert_eq!(assignment.reply.to, current.unwrap().peer.connection);
            assert_eq!(assignment.reply.message.encode(), ASSIGN);
        }
        assert!(!latch.begin_frame(1).unwrap());
        assert!(
            latch
                .take_sound_cue(1, [first, current])
                .iter()
                .all(Option::is_none)
        );
        assert!(latch.begin_frame(2).unwrap());
        let next = current.map(|viewer| LatchViewer {
            sees_room: true,
            ..viewer
        });
        assert!(
            latch
                .take_sound_cue(2, [first, next])
                .iter()
                .all(Option::is_none)
        );
    }

    let mut default_latch = make_latch();
    assert!(default_latch.begin_frame(10).unwrap());
    default_latch.observe(10, [first, None]);
    assert_eq!(
        default_latch
            .configure_sound(NonZeroU64::MIN, SOUND_ID)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(default_latch.begin_frame(500).unwrap());
    assert!(
        default_latch
            .take_sound_cue(500, [first, second])
            .iter()
            .all(Option::is_none)
    );
}
