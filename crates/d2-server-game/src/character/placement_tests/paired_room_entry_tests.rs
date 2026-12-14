use super::*;

#[test]
fn prepared_pair_quiet_join_view_assigns_moving_peer_between_room_packets() {
    const START: [[u16; 2]; 2] = [[93, 117], [101, 118]];
    const APPROACH: [[u16; 2]; 2] = [[94, 117], [102, 118]];
    const END: [[u16; 2]; 2] = [[95, 117], [103, 118]];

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

    let assignment_wire = |unit_id: u32, name: &str, [x, y]: [u16; 2]| {
        let mut wire = [0; 26];
        wire[0] = 0x59;
        wire[1..5].copy_from_slice(&unit_id.to_le_bytes());
        wire[6..6 + name.len()].copy_from_slice(name.as_bytes());
        wire[22..24].copy_from_slice(&x.to_le_bytes());
        wire[24..26].copy_from_slice(&y.to_le_bytes());
        wire
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = START[0].map(i64::from);
        let (authorized, mut application) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            START[1].map(i64::from),
            &partition,
        )
        .unwrap();
        // Without a qualified roster level, the assignment stands alone on each stream.
        assert!(!application.validation.stat_schema.has_roster_level());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut application,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: None,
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
            let step = || {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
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
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(receive_frame(&mut peer), [0x04]);
                catalogue_fence(&mut peer);
                step();
                peer
            };
            let expect_walks = |at, positions: [[u16; 2]; 2], quiet: bool| {
                let mut accepted = [0, 1].map(|_| walked.recv_timeout(TIMEOUT).unwrap());
                accepted.sort_by_key(|(peer, _, _)| peer.identity.0);
                for (seat, (peer, observed, motion)) in accepted.iter().enumerate() {
                    let position = positions[seat];
                    assert_eq!(
                        peer.identity,
                        [PRIMARY_CHARACTER, SECONDARY_CHARACTER][seat]
                    );
                    assert_eq!(*observed, at);
                    assert_eq!(
                        *motion,
                        WalkObservation {
                            unit_id: seat as u32 + 1,
                            room: RoomIdentity {
                                area: 1,
                                tile: [position[0] / 5, 23]
                            },
                            position,
                            destination: (!quiet).then_some(END[seat]),
                            quiet,
                        }
                    );
                }
                [accepted[0].0, accepted[1].0]
            };

            let mut first = admit(NAME, 1, START[0], &[17, 18, 19]);
            let mut second = admit(PEER_NAME, 2, START[1], &[19, 20]);
            for (peer, destination) in [&mut first, &mut second].into_iter().zip(END) {
                send(peer, walk_to(destination));
                catalogue_fence(peer);
            }
            let started = step();
            let players = expect_walks(started, APPROACH, false);
            // Both are still disjoint. A catalogue response fences each worker
            // before the next accepted frame advances the retained routes.
            for peer in [&mut first, &mut second] {
                catalogue_fence(peer);
            }

            let entered = step();
            assert_eq!(entered, started + 1);
            assert_eq!(expect_walks(entered, END, true), players);

            assert_eq!(receive_frame(&mut first), [0x07, 20, 0, 23, 0, 1]);
            assert_eq!(
                receive_frame(&mut first),
                assignment_wire(2, PEER_NAME, END[1])
            );
            assert_eq!(receive_frame(&mut first), [0x08, 17, 0, 23, 0, 1]);
            assert_eq!(receive_frame(&mut second), assignment_wire(1, NAME, END[0]));

            assert_eq!(step(), entered + 1);
            assert!(matches!(walked.try_recv(), Err(mpsc::TryRecvError::Empty)));
            for peer in [&mut first, &mut second] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                catalogue_fence(peer);
            }
            assert_eq!(step(), entered + 2);
            let mut pong = [0; 33];
            pong[0] = 0x8f;
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), pong);
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            let mut releases: Vec<_> = retired.try_iter().collect();
            releases.sort_by_key(|(peer, _)| peer.identity.0);
            assert_eq!(releases, [(players[0], END[0]), (players[1], END[1])]);
        });
        assert_eq!(paired_positions(&application), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}

/// Both viewers change rooms but stay visible to each other. Process removals and movement from the
/// previous neighborhood before revealing new rooms and hiding old ones. A player moving within the
/// old view gets a movement update. A player entering a newly visible room is introduced again
/// after the room reveal.
#[test]
fn prepared_pair_dirty_updates_precede_room_change_and_reveal_reinitializes() {
    // Rooms are subtile columns 85..90, 90..95, 95..100 and 100..105 (tiles 17..20).
    // Tile 18 sees 17..19, tile 19 sees 18..20, tile 20 sees 19..20.
    const START: [[u16; 2]; 2] = [[99, 117], [94, 118]];
    const CROSSED: [[u16; 2]; 2] = [[100, 117], [95, 118]];
    const BACK: [[u16; 2]; 2] = [[99, 117], [96, 118]];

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
    let step_wire = |unit_id: u32, [x, y]: [u16; 2]| {
        ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
            unit_type: 0,
            unit_id,
            position: Position { x, y },
        }]))
    };
    let room = |x: u16| RoomIdentity {
        area: 1,
        tile: [x, 23],
    };

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut prepared = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        prepared.crop = [0..4, 0..1];
        prepared.entry = START[0].map(i64::from);
        let (authorized, mut application) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            prepared,
            START[1].map(i64::from),
            &partition,
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let clock_samples = AtomicU64::new(0);
        let (releases, retired) = mpsc::channel();
        let (steps, _walked) = mpsc::channel();
        let (frames, observed) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = PairReleaseObserver {
                    app: &mut application,
                    releases,
                    steps,
                    frames: Some(frames),
                    state_frames: None,
                    unlinks: None,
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
            let step = || {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let actual = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(actual, frame.replace(actual) + 1);
                actual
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
                        assert!(Instant::now() < deadline, "host did not sample its clock");
                        thread::yield_now();
                    }
                }
                step();
                assert_eq!(receive_frame(&mut peer), [0x04]);
                catalogue_fence(&mut peer);
                step();
                peer
            };

            let mut first = admit(NAME, 1, START[0], &[18, 19, 20]);
            let mut second = admit(PEER_NAME, 2, START[1], &[17, 18, 19]);
            expect_peer_assignment(&mut first, 2, PEER_NAME, START[1]);
            expect_peer_assignment(&mut second, 1, NAME, START[0]);

            // One frame: the primary steps 19 -> 20 and the secondary 18 -> 19.
            for (peer, destination) in [&mut first, &mut second].into_iter().zip(CROSSED) {
                send(peer, walk_to(destination));
                catalogue_fence(peer);
            }
            step();
            // The primary leaves tile 19 for 20: the secondary moved inside room 19 of
            // the primary's previous neighbourhood, so its update comes first; room 18
            // then drops out of view.
            assert_eq!(receive(&mut first), step_wire(2, CROSSED[1]));
            assert_eq!(receive(&mut first), room(18).hide());
            // The secondary leaves tile 18 for 19: the primary moved into room 20, which
            // only the new neighbourhood holds. The reveal re-initializes it; room 17
            // is hidden after it.
            assert_eq!(receive(&mut second), room(20).reveal());
            expect_peer_assignment(&mut second, 1, NAME, CROSSED[0]);
            assert_eq!(receive(&mut second), room(17).hide());

            // Back again: the primary returns to 19 (revealing 18) while the secondary
            // steps inside 19, a room both neighbourhoods share.
            for (peer, destination) in [&mut first, &mut second].into_iter().zip(BACK) {
                send(peer, walk_to(destination));
                catalogue_fence(peer);
            }
            step();
            assert_eq!(receive(&mut first), step_wire(2, BACK[1]));
            assert_eq!(receive(&mut first), room(18).reveal());
            assert_eq!(receive(&mut second), step_wire(1, BACK[0]));

            // Pong fences catch any further output of either frame.
            step();
            for peer in [&mut first, &mut second] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                catalogue_fence(peer);
            }
            step();
            let mut pong = [0; 33];
            pong[0] = 0x8f;
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), pong);
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            let mut releases: Vec<_> = retired.try_iter().map(|(_, at)| at).collect();
            releases.sort();
            let mut expected = BACK.to_vec();
            expected.sort();
            assert_eq!(releases, expected);
        });
    }
}

#[path = "generated_floor_tests.rs"]
mod generated_floor_tests;
