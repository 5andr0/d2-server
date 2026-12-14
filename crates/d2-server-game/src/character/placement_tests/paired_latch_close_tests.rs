use d2_gs::skill_casts::CastPacket;

use super::*;

const START: [u16; 2] = [87, 117];
const LATCH: [u16; 2] = [88, 117];
const VIEW: [u16; 2] = [94, 118];
const HIDDEN: [u16; 2] = [95, 118];
const UNIT_ID: u32 = 0x1122_3344;
const OPEN_AFTER: u32 = 6;
const ANIMATION_FRAMES: u32 = 2;
const CLOSE_AFTER: u32 = 20;
const ASSIGN: [u8; 14] = [
    0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 0, 0,
];
const OPEN: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
const CLOSE: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 0, 0, 0, 0];
const WITHDRAW: [u8; 6] = [0x0a, 2, 0x44, 0x33, 0x22, 0x11];
const CORRECTION: [u8; 11] = [0x15, 0, 2, 0, 0, 0, 94, 0, 118, 0, 1];
const REPLY_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StalledViewer {
    Stays,
    Exits,
    Retires,
}

fn expect_latch_output(
    (frame, packets): &EgressFrameReport,
    expected: &[(ConnectionId, &[u8])],
) {
    let actual: Vec<_> = packets
        .iter()
        .filter(|(_, bytes)| {
            matches!(bytes[0], 0x0a | 0x0e | 0x51)
                && bytes.get(1..6) == Some(&[2, 0x44, 0x33, 0x22, 0x11][..])
        })
        .map(|(connection, bytes)| (*connection, bytes.as_slice()))
        .collect();
    assert_eq!(actual, expected, "latch output on accepted frame {frame}");
}

fn expect_latch_assignment(peer: &mut Inbound<TcpStream>) {
    let wire = receive_frame(peer);
    assert_eq!(wire, ASSIGN);
    assert_eq!(
        ServerMessage::decode(&wire).unwrap(),
        ServerMessage::WorldObject(s2c::WorldObject {
            unit_type: 2,
            unit_id: UNIT_ID,
            object: 0x1234,
            x: LATCH[0],
            y: LATCH[1],
            object_param: 0,
            interact_type: 0,
        })
    );
}

fn expect_latch_mode(peer: &mut Inbound<TcpStream>, wire_bytes: &[u8], mode: u32) {
    let wire = receive_frame(peer);
    assert_eq!(wire.as_slice(), wire_bytes);
    assert_eq!(
        ServerMessage::decode(&wire).unwrap(),
        ServerMessage::Cast(CastPacket::ObjectState {
            unit_type: 2,
            unit_id: UNIT_ID,
            message: 3,
            targetable: false,
            anim_mode: mode,
        })
    );
}

fn expect_primary_step(peer: &mut Inbound<TcpStream>, [x, y]: [u16; 2]) {
    assert_eq!(
        receive(peer),
        ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
            unit_type: 0,
            unit_id: 1,
            position: Position { x, y },
        }]))
    );
}

#[test]
fn prepared_pair_timed_latch_closes_on_first_clear_frame() {
    for compression in [Compression::Raw, Compression::Huffman] {
        for stalled in [
            StalledViewer::Stays,
            StalledViewer::Exits,
            StalledViewer::Retires,
        ] {
            check_timed_close(compression, stalled);
        }
    }
}

fn check_timed_close(compression: Compression, stalled: StalledViewer) {
    let dir = authored_partition_archives([4, 1]);
    let paths = [
        dir.path().join("primary.d2s"),
        dir.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..1];
    room.entry = START.map(i64::from);
    let (authorized, mut app) = PairedCharacterAdmission::open_prepared(
        [&paths[0], &paths[1]],
        HASH,
        TOKEN,
        &mut archives,
        room,
        VIEW.map(i64::from),
        Some(&partition),
        None,
        Some(PreparedRoomLatchSpec {
            position: LATCH,
            unit_id: NonZeroU32::new(UNIT_ID).unwrap(),
            class_id: 0x1234,
            open_after: NonZeroU64::new(u64::from(OPEN_AFTER)).unwrap(),
            animation_frames: u64::from(ANIMATION_FRAMES),
        }),
    )
    .unwrap();
    let overflow = app.configure_latch_close(NonZeroU64::MAX).unwrap_err();
    assert_eq!(overflow.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(overflow.to_string(), "latch frame duration overflow");
    app.configure_latch_close(NonZeroU64::new(u64::from(CLOSE_AFTER)).unwrap())
        .unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let clock_samples = AtomicU64::new(0);
    let (releases, retired) = mpsc::channel();
    let (unlinks, unlinked) = mpsc::channel();
    let (steps, walked) = mpsc::channel();
    let (frames, observed) = mpsc::channel();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let frame_owner = thread::current().id();
            let mut observer = PairReleaseObserver {
                app: &mut app,
                releases,
                steps,
                frames: None,
                state_frames: Some(PairFrameReport::BudgetedEgress(BudgetedEgressReport {
                    frames,
                    hold_exhaustion: stalled == StalledViewer::Retires,
                    exhausted: None,
                })),
                unlinks: Some(unlinks),
            };
            multi_peer::run_with_clock(
                listener,
                compression,
                &authorized,
                &mut observer,
                &stop,
                || {
                    let now = elapsed.load(Ordering::Acquire);
                    if thread::current().id() == frame_owner {
                        clock_samples.fetch_add(1, Ordering::Release);
                    }
                    now
                },
            )
        });

        let frame = Cell::new(0);
        let step = || {
            elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
            let report = observed.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(report.0, frame.replace(report.0) + 1, "{stalled:?}");
            report
        };
        let queue = |peer: &mut Inbound<TcpStream>, message| {
            send(peer, message);
            catalogue_fence(peer);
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
            expect_latch_output(&step(), &[]);
            assert_eq!(
                receive(&mut peer),
                ServerMessage::LoadComplete(s2c::LoadComplete {})
            );
            catalogue_fence(&mut peer);
            let report = step();
            let connection = report
                .1
                .iter()
                .find_map(|(id, bytes)| (bytes.as_slice() == ASSIGN.as_slice()).then_some(*id))
                .expect("ready viewer did not receive the latch assignment");
            expect_latch_output(&report, &[(connection, &ASSIGN)]);
            (peer, connection, report.0)
        };
        let expect_walk = |at, identity: PeerIdentity, position, tile_x| {
            let (peer, accepted, motion) = walked.recv_timeout(TIMEOUT).unwrap();
            assert_eq!((accepted, peer.identity), (at, identity));
            assert_eq!(
                motion,
                WalkObservation {
                    unit_id: u32::from(identity.0),
                    room: RoomIdentity {
                        area: 1,
                        tile: [tile_x, 23],
                    },
                    position,
                    destination: None,
                    quiet: false,
                }
            );
            peer
        };
        let quiet_wire = |primary: &mut Inbound<TcpStream>, secondary: &mut Inbound<TcpStream>| {
            for peer in [&mut *primary, &mut *secondary] {
                queue(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
            }
            expect_latch_output(&step(), &[]);
            for peer in [primary, secondary] {
                assert_eq!(
                    receive(peer),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );
            }
        };

        let (mut primary, first, armed) = admit(NAME, 1, START, &[17, 18]);
        expect_latch_assignment(&mut primary);
        let (mut secondary, second, _) = admit(PEER_NAME, 2, VIEW, &[17, 18, 19]);
        expect_peer_assignment(&mut primary, 2, PEER_NAME, VIEW);
        expect_peer_assignment(&mut secondary, 1, NAME, START);
        expect_latch_assignment(&mut secondary);

        let opens = armed + OPEN_AFTER;
        while frame.get() < opens - 1 {
            expect_latch_output(&step(), &[]);
        }
        queue(&mut primary, walk_to(LATCH));
        let report = step();
        assert_eq!(report.0, opens);
        expect_latch_output(&report, &[(first, &OPEN), (second, &OPEN)]);
        let primary_owner = expect_walk(opens, PRIMARY_CHARACTER, LATCH, 17);
        assert_eq!(primary_owner.connection, first);
        expect_latch_mode(&mut primary, &OPEN, 1);
        expect_primary_step(&mut secondary, LATCH);
        expect_latch_mode(&mut secondary, &OPEN, 1);

        let completes = opens + ANIMATION_FRAMES + 1;
        let due = completes + CLOSE_AFTER;
        assert!(due > 25, "out-of-range commands need a mature correction stamp");
        while frame.get() < due {
            expect_latch_output(&step(), &[]);
        }
        // The due frame and the next frame both begin occupied.
        queue(&mut primary, walk_to(START));
        let report = step();
        assert_eq!(report.0, due + 1);
        expect_latch_output(&report, &[]);
        assert_eq!(
            expect_walk(due + 1, PRIMARY_CHARACTER, START, 17),
            primary_owner
        );
        expect_primary_step(&mut secondary, START);

        // These real host corrections consume all of the second writer's reply
        // slots. A fresh, in-range Walk would stamp this owner's correction gate.
        let rejected = walk_to([145, 118]).encode();
        for _ in 0..REPLY_LIMIT {
            secondary.write_all(&rejected).unwrap();
        }
        catalogue_fence(&mut secondary);
        queue(&mut primary, walk_to(LATCH));
        let report = step();
        let closes = due + 2;
        assert_eq!(report.0, closes);
        expect_latch_output(&report, &[(first, &CLOSE)]);
        assert_eq!(
            expect_walk(closes, PRIMARY_CHARACTER, START, 17),
            primary_owner
        );
        expect_latch_mode(&mut primary, &CLOSE, 0);
        for _ in 0..REPLY_LIMIT {
            assert_eq!(receive_frame(&mut secondary), CORRECTION);
        }
        catalogue_fence(&mut secondary);

        match stalled {
            StalledViewer::Stays => {
                let report = step();
                assert_eq!(report.0, closes + 1);
                expect_latch_output(&report, &[(second, &CLOSE)]);
                expect_latch_mode(&mut secondary, &CLOSE, 0);
            }
            StalledViewer::Exits => {
                // Capacity returns on the same frame the viewer leaves.
                queue(&mut secondary, walk_to(HIDDEN));
                let report = step();
                assert_eq!(report.0, closes + 1);
                expect_latch_output(&report, &[(second, &WITHDRAW)]);
                let owner = expect_walk(closes + 1, SECONDARY_CHARACTER, HIDDEN, 19);
                assert_eq!(owner.connection, second);
                expect_peer_removal(&mut primary, 2);
                expect_room_visibility(&mut secondary, [20, 23], true);
                expect_peer_removal(&mut secondary, 1);
                assert_eq!(receive_frame(&mut secondary), WITHDRAW);
                expect_room_visibility(&mut secondary, [17, 23], false);

                queue(&mut secondary, walk_to(VIEW));
                let report = step();
                assert_eq!(report.0, closes + 2);
                expect_latch_output(&report, &[(second, &ASSIGN)]);
                assert_eq!(expect_walk(closes + 2, SECONDARY_CHARACTER, VIEW, 18), owner);
                expect_peer_assignment(&mut primary, 2, PEER_NAME, VIEW);
                expect_room_visibility(&mut secondary, [17, 23], true);
                expect_peer_assignment(&mut secondary, 1, NAME, START);
                expect_latch_assignment(&mut secondary);
                expect_room_visibility(&mut secondary, [20, 23], false);
            }
            StalledViewer::Retires => {
                // Keep the exhausted generation at zero while its reader accepts
                // EndGame. This command ends input, so it has no catalogue fence.
                send(&mut secondary, ClientMessage::EndGame(c2s::EndGame {}));
                let deadline = Instant::now() + TIMEOUT;
                let old = loop {
                    expect_latch_output(&step(), &[]);
                    match unlinked.recv_timeout(Duration::from_millis(u64::from(FRAME_MILLIS))) {
                        Ok(peer) => break peer,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            assert!(Instant::now() < deadline, "viewer failed to retire");
                        }
                        Err(error) => panic!("unlink observer failed: {error}"),
                    }
                };
                assert_eq!(old.identity, SECONDARY_CHARACTER);
                assert_eq!(old.connection, second);
                expect_leave(&mut secondary);
                assert_eq!(retired.recv_timeout(TIMEOUT).unwrap(), (old, VIEW));
                expect_latch_output(&step(), &[]);
                expect_peer_removal(&mut primary, 2);

                let (replacement, connection, _) = admit(PEER_NAME, 2, VIEW, &[17, 18, 19]);
                assert_ne!(connection, second);
                secondary = replacement;
                expect_peer_assignment(&mut primary, 2, PEER_NAME, VIEW);
                expect_peer_assignment(&mut secondary, 1, NAME, START);
                expect_latch_assignment(&mut secondary);
            }
        }

        // A later writer acknowledgement catches early, duplicate, or stale
        // packets even if application output and socket delivery were separated.
        quiet_wire(&mut primary, &mut secondary);
        stop.request_stop();
        server.join().unwrap().unwrap();
    });
    assert_eq!(paired_positions(&app), [None, None]);
    for (path, bytes) in paths.iter().zip(&saves) {
        assert_eq!(&fs::read(path).unwrap(), bytes);
    }
}
