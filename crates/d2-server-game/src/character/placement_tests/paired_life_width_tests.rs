use super::*;

#[test]
fn prepared_pair_owner_life_promotes_at_initialization_and_on_idle_hit() {
    const PRIMARY_ENTRY: [u16; 2] = [89, 117];
    const SIBLING_ENTRY: [u16; 2] = [94, 117];
    const ASSIGN: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1];
    const PRIMARY: ConnectionId = ConnectionId(1);
    const ACTION_DELAY: u32 = 3;

    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("primary.d2s"),
        data.path().join("secondary.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    // The first idle draw with seed zero does one point of damage (0x0100 Q8).
    // Each configuration gets a fresh admission with a sibling already in view.
    for (initial, initial_wire, hit, hit_wire) in [
        (
            0xffff,
            &[0x1f, 6, 0xff, 0xff, 0, 0][..],
            0xfeff,
            [0x1e, 6, 0xff, 0xfe],
        ),
        (0x01ff, &[0x1e, 6, 0xff, 1][..], 0x00ff, [0x1e, 6, 0xff, 0]),
    ] {
        for compression in [Compression::Raw, Compression::Huffman] {
            let huffman_frames = usize::from(compression == Compression::Huffman);
            let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
            let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
            room.crop = [0..4, 0..1];
            room.entry = PRIMARY_ENTRY.map(i64::from);
            room.encounter = Some(PreparedEncounterSpec {
                actor_position: [88, 117],
                actor_health: NonZeroU32::new(4).unwrap(),
                initial_target_life_q8: NonZeroU16::new(initial).unwrap(),
                first_action_delay: NonZeroU64::new(u64::from(ACTION_DELAY)).unwrap(),
                action_period: NonZeroU64::new(64).unwrap(),
                action_radius: 1,
                seed: 0,
            });
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_target(
                [&paths[0], &paths[1]],
                HASH,
                TOKEN,
                &mut archives,
                room,
                SIBLING_ENTRY.map(i64::from),
                Some(&partition),
                PreparedEncounterTargetSpec {
                    unit_id: NonZeroU32::new(37).unwrap(),
                    class_id: 2,
                    strike_damage: NonZeroU32::MIN,
                    strike_radius: 1,
                    strike_recovery: NonZeroU64::MIN,
                },
                None,
                None,
            )
            .unwrap();
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let elapsed = AtomicU64::new(0);
            let clock_samples = AtomicU64::new(0);
            let (frames, observed) = mpsc::channel();
            let (releases, _retired) = mpsc::channel();
            let (steps, _walked) = mpsc::channel();
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let owner = thread::current().id();
                    let mut observer = PairReleaseObserver {
                        app: &mut app,
                        releases,
                        steps,
                        frames: None,
                        state_frames: Some(PairFrameReport::EncounterLife(frames)),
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
                let stage = |name, unit, position, rooms: &[u16]| {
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
                    catalogue_fence(&mut peer);
                    peer
                };
                let mut primary = stage(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
                let mut sibling = stage(PEER_NAME, 2, SIBLING_ENTRY, &[17, 18, 19]);
                let samples = clock_samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while clock_samples.load(Ordering::Acquire) < samples {
                    assert!(Instant::now() < deadline, "host did not sample its clock");
                    thread::yield_now();
                }

                let step = |label, expected_life| {
                    elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                    let (life, (frame, replies)) = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!((frame, life), (label, expected_life), "{compression:?}");
                    replies
                };
                assert!(step(1, initial).is_empty());
                for peer in [&mut primary, &mut sibling] {
                    assert_eq!(receive_frame(peer), [0x04]);
                    catalogue_fence(peer);
                }
                let before_initial = [primary.frames(), sibling.frames()];
                let initial_life: Vec<_> = step(2, initial)
                    .into_iter()
                    .filter(|(_, bytes)| matches!(bytes[0], 0x1d..=0x1f))
                    .collect();
                assert_eq!(
                    initial_life,
                    [(PRIMARY, initial_wire.to_vec())],
                    "{compression:?}, initial life {initial:#06x}",
                );
                expect_peer_assignment(&mut primary, 2, PEER_NAME, SIBLING_ENTRY);
                assert_eq!(receive_frame(&mut primary), ASSIGN);
                assert_eq!(receive_frame(&mut primary), initial_wire);
                expect_peer_assignment(&mut sibling, 1, NAME, PRIMARY_ENTRY);
                assert_eq!(receive_frame(&mut sibling), ASSIGN);
                assert_eq!(
                    [primary.frames(), sibling.frames()],
                    before_initial.map(|base| base + huffman_frames),
                );

                // There is no client input between the readiness fence and the hit.
                let due = 2 + ACTION_DELAY;
                for label in 3..due {
                    assert!(step(label, initial).is_empty());
                }
                let before_hit = [primary.frames(), sibling.frames()];
                assert_eq!(step(due, hit), [(PRIMARY, hit_wire.to_vec())]);
                assert_eq!(receive_frame(&mut primary), hit_wire);
                assert_eq!(primary.frames(), before_hit[0] + huffman_frames);
                assert!(step(due + 1, hit).is_empty());

                // A later accepted Pong on each FIFO writer fences stray initial
                // bytes, a sibling copy of the hit, and a duplicate owner update.
                for peer in [&mut primary, &mut sibling] {
                    send(
                        peer,
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                    );
                    catalogue_fence(peer);
                }
                assert_eq!(sibling.frames(), before_hit[1] + huffman_frames);
                assert!(step(due + 2, hit).is_empty());
                let mut pong = [0; 33];
                pong[0] = 0x8f;
                for peer in [&mut primary, &mut sibling] {
                    assert_eq!(receive_frame(peer), pong);
                    assert_eq!(peer.dropped_frames(), 0);
                }
                stop.request_stop();
                server.join().unwrap().unwrap();
            });
            assert_eq!(paired_positions(&app), [None, None]);
            for (path, bytes) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), bytes);
            }
        }
    }
}
