use super::*;

#[test]
fn prepared_pair_neutral_latch_blocks_strike_until_opening_frame() {
    const PRIMARY: [u16; 2] = [89, 117];
    const SECONDARY: [u16; 2] = [94, 118];
    const HIDDEN: [u16; 2] = [95, 118];
    const OPEN_AFTER: u32 = 6;
    const STRIKE: [u8; 9] = [0x06, 1, 0, 0, 0, 37, 0, 0, 0];
    const ACTOR: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 87, 0, 117, 0, 128, 14, 1];
    const NEUTRAL: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 0, 0,
    ];
    const OPERATING: [u8; 12] = [0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 0, 1, 0, 0, 0];
    const OPERATING_ASSIGN: [u8; 14] = [
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 1, 0,
    ];
    const DEFEAT: [u8; 12] = [0x69, 37, 0, 0, 0, 9, 87, 0, 117, 0, 40, 0];
    const FOOTER: [u8; 13] = [0x26, 5, 0, 0, 1, 0, 0, 0, 0, 0, 0, b'f', 0];

    let strike = ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit {
            unit_type: 1,
            unit_id: 37,
        },
        stand: false,
    });
    assert_eq!(strike.encode(), STRIKE);
    let footer = ClientMessage::OverheadMessage(c2s::OverheadMessage {
        chat_type: 0,
        language: 0,
        message: vec![b'f'],
        target: Vec::new(),
        extra: Vec::new(),
    });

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

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY.map(i64::from);
        room.encounter = Some(PreparedEncounterSpec {
            actor_position: [87, 117],
            actor_health: NonZeroU32::new(4).unwrap(),
            initial_target_life_q8: NonZeroU16::new(0x0200).unwrap(),
            first_action_delay: NonZeroU64::new(4096).unwrap(),
            action_period: NonZeroU64::new(64).unwrap(),
            action_radius: 2,
            seed: 0,
        });
        let (authorized, mut application) = PairedCharacterAdmission::open_prepared(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY.map(i64::from),
            Some(&partition),
            Some(PreparedPairedEncounter::OwnerBound {
                target: PreparedEncounterTargetSpec {
                    unit_id: NonZeroU32::new(37).unwrap(),
                    class_id: 2,
                    strike_damage: NonZeroU32::new(4).unwrap(),
                    strike_radius: 2,
                    strike_recovery: NonZeroU64::new(8).unwrap(),
                },
                actor_step: None,
                actor_cue: None,
            }),
            Some(PreparedRoomLatchSpec {
                position: [88, 117],
                unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
                class_id: 0x1234,
                open_after: NonZeroU64::new(u64::from(OPEN_AFTER)).unwrap(),
                animation_frames: 2,
            }),
        )
        .unwrap();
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
                (peer, step())
            };
            let queue = |peer: &mut Inbound<TcpStream>, message| {
                send(peer, message);
                catalogue_fence(peer);
            };
            let walk = |peer: &mut Inbound<TcpStream>, position: [u16; 2]| {
                queue(peer, walk_to(position));
                let at = step();
                let (mover, observed, motion) = walked.recv_timeout(TIMEOUT).unwrap();
                assert_eq!((mover.identity, observed), (SECONDARY_CHARACTER, at));
                assert_eq!(
                    motion,
                    WalkObservation {
                        unit_id: 2,
                        room: RoomIdentity {
                            area: 1,
                            tile: [position[0] / 5, 23]
                        },
                        position,
                        destination: None,
                        quiet: false,
                    }
                );
                (mover, at)
            };

            let (mut primary, armed_at) = admit(NAME, 1, PRIMARY, &[17, 18]);
            assert_eq!(receive_frame(&mut primary), ACTOR);
            assert_eq!(receive_frame(&mut primary), [0x1e, 6, 0, 2]);
            assert_eq!(receive_frame(&mut primary), NEUTRAL);
            let (mut secondary, _) = admit(PEER_NAME, 2, SECONDARY, &[17, 18, 19]);
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY);
            expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY);
            assert_eq!(receive_frame(&mut secondary), ACTOR);
            assert_eq!(receive_frame(&mut secondary), NEUTRAL);

            let opening = armed_at + OPEN_AFTER;
            while frame.get() < opening - 3 {
                step();
            }
            // The observing peer knew both units, then left their room view.
            let (observer, hidden_at) = walk(&mut secondary, HIDDEN);
            assert_eq!(hidden_at, opening - 2);
            assert_eq!(receive_frame(&mut primary), [0x0a, 0, 2, 0, 0, 0]);
            expect_room_visibility(&mut secondary, [20, 23], true);
            assert_eq!(receive_frame(&mut secondary), [0x0a, 0, 1, 0, 0, 0]);
            assert_eq!(receive_frame(&mut secondary), [0x0a, 1, 37, 0, 0, 0]);
            assert_eq!(
                receive_frame(&mut secondary),
                [0x0a, 2, 0x44, 0x33, 0x22, 0x11]
            );
            expect_room_visibility(&mut secondary, [17, 23], false);

            // The ordinary footer follows actor egress on the blocked frame.
            send(&mut primary, strike.clone());
            queue(&mut primary, footer.clone());
            assert_eq!(step(), opening - 1);
            assert_eq!(receive_frame(&mut primary), FOOTER);

            // The identical strike succeeds before the eight-frame recovery
            // could elapse. The opening state follows the actor's defeat.
            queue(&mut primary, strike.clone());
            assert_eq!(step(), opening);
            assert_eq!(receive_frame(&mut primary), DEFEAT);
            assert_eq!(receive_frame(&mut primary), OPERATING);
            assert!(matches!(walked.try_recv(), Err(mpsc::TryRecvError::Empty)));

            assert_eq!(walk(&mut secondary, SECONDARY), (observer, opening + 1));
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY);
            expect_room_visibility(&mut secondary, [17, 23], true);
            expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY);
            assert_eq!(receive_frame(&mut secondary), OPERATING_ASSIGN);
            expect_room_visibility(&mut secondary, [20, 23], false);
            assert_eq!(receive_frame(&mut secondary), FOOTER);

            for peer in [&mut primary, &mut secondary] {
                queue(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
            }
            assert_eq!(step(), opening + 2);
            let mut pong = [0; 33];
            pong[0] = 0x8f;
            for peer in [&mut primary, &mut secondary] {
                assert_eq!(receive_frame(peer), pong);
            }

            stop.request_stop();
            server.join().unwrap().unwrap();
            let mut released: Vec<_> = retired.try_iter().collect();
            released.sort_by_key(|(peer, _)| peer.identity.0);
            assert_eq!(released.len(), 2);
            assert_eq!(
                (released[0].0.identity, released[0].1),
                (PRIMARY_CHARACTER, PRIMARY)
            );
            assert_eq!(released[1], (observer, SECONDARY));
        });
        assert_eq!(paired_positions(&application), [None, None]);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), bytes);
        }
    }
}
