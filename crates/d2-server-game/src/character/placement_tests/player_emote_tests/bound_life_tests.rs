use super::*;

struct DirectedReplies(mpsc::Sender<EgressFrameReport>);

impl ReportObservation for DirectedReplies {
    fn report(&self, frame: u32, replies: &[PeerReply]) {
        let packets = replies
            .iter()
            .map(|reply| (reply.to, reply.message.encode()))
            .collect();
        self.0.send((frame, packets)).unwrap();
    }
}

#[test]
fn same_primary_phrase_reaches_both_peers_at_positive_life_and_neither_after_zero() {
    const PRIMARY_ENTRY: [u16; 2] = [89, 117];
    const SECONDARY_ENTRY: [u16; 2] = [94, 117];
    const ACTOR: [u8; 14] = [0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1];
    const WITHDRAW: [u8; 6] = [0x0a, 1, 37, 0, 0, 0];
    const PHRASE: [u8; 3] = [0x3f, 0x19, 0];
    const PRIMARY_CUE: [u8; 8] = [0x2c, 0, 1, 0, 0, 0, 0x19, 0];
    const SECONDARY_CUE: [u8; 8] = [0x2c, 0, 2, 0, 0, 0, 0x19, 0];
    const PRIMARY: ConnectionId = ConnectionId(1);
    const SECONDARY: ConnectionId = ConnectionId(2);
    let data = authored_partition_archives([4, 1]);
    let paths = ["first.d2s", "second.d2s"].map(|name| data.path().join(name));
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, save) in paths.iter().zip(&saves) {
        fs::write(path, save).unwrap();
    }

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        room.encounter = Some(PreparedEncounterSpec {
            actor_position: [88, 117],
            actor_health: NonZeroU32::new(4).unwrap(),
            initial_target_life_q8: NonZeroU16::new(0x0180).unwrap(),
            first_action_delay: NonZeroU64::new(3).unwrap(),
            action_period: NonZeroU64::new(3).unwrap(),
            action_radius: 1,
            seed: 0,
        });
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_target(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            SECONDARY_ENTRY.map(i64::from),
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
        app.configure_player_emotes().unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let samples = AtomicU64::new(0);
        let (pause, paused) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (inputs, arrived) = mpsc::channel();
        let (observed, reports) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut witness = FrameWitness {
                    app: &mut app,
                    pause,
                    resume,
                    inputs,
                    observed: DirectedReplies(observed),
                };
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut witness,
                    &stop,
                    || {
                        let now = elapsed.load(Ordering::Acquire);
                        if thread::current().id() == owner {
                            samples.fetch_add(1, Ordering::Release);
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
            let step = |label: u32, speaker: Option<Peer>| {
                elapsed.store(
                    u64::from(label) * u64::from(FRAME_MILLIS),
                    Ordering::Release,
                );
                if label == 3 {
                    paused.recv_timeout(TIMEOUT).unwrap();
                    release.send(()).unwrap();
                }
                let (observed_frame, replies) = reports.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(observed_frame, label);
                // Frame 4 carries the ordinary foreign assignments checked on both
                // sockets below. Only those assignments and the actor may be emitted.
                if label == 4 {
                    let opcodes: Vec<_> =
                        replies.iter().map(|(to, bytes)| (*to, bytes[0])).collect();
                    assert_eq!(
                        opcodes,
                        [(PRIMARY, 0x59), (SECONDARY, 0x59), (SECONDARY, 0xac)]
                    );
                    assert_eq!(replies[2].1.as_slice(), ACTOR.as_slice());
                } else {
                    let expected_replies = match label {
                        2 => vec![(PRIMARY, ACTOR.to_vec()), (PRIMARY, vec![0x1e, 6, 0x80, 1])],
                        5 => vec![(PRIMARY, vec![0x1d, 6, 0x80])],
                        6 => vec![
                            (PRIMARY, PRIMARY_CUE.to_vec()),
                            (SECONDARY, PRIMARY_CUE.to_vec()),
                        ],
                        8 => vec![
                            (PRIMARY, vec![0x1d, 6, 0]),
                            (PRIMARY, WITHDRAW.to_vec()),
                            (SECONDARY, WITHDRAW.to_vec()),
                        ],
                        11 => vec![
                            (PRIMARY, SECONDARY_CUE.to_vec()),
                            (SECONDARY, SECONDARY_CUE.to_vec()),
                        ],
                        _ => Vec::new(),
                    };
                    assert_eq!(
                        replies, expected_replies,
                        "observed replies on frame {label} ({compression:?})"
                    );
                }
                let (at, inputs) = arrived.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(at, label);
                let expected: Vec<_> = speaker
                    .into_iter()
                    .map(|peer| (peer, PHRASE.to_vec(), true))
                    .collect();
                assert_eq!(
                    inputs, expected,
                    "accepted inputs on frame {label} ({compression:?})"
                );
            };
            let send_phrase = |peer: &mut Inbound<TcpStream>| {
                peer.write_all(&PHRASE).unwrap();
                catalogue_fence(peer);
            };
            let fence_both =
                |label, first: &mut Inbound<TcpStream>, second: &mut Inbound<TcpStream>| {
                    for peer in [&mut *first, &mut *second] {
                        send(
                            peer,
                            ClientMessage::Move(MoveCommand::Ping {
                                tick: label,
                                delay: 0,
                            }),
                        );
                        catalogue_fence(peer);
                    }
                    // Pings are consumed by the ordinary session. Their replies on each
                    // writer follow all observations from the preceding accepted frame.
                    step(label, None);
                    let mut pong = [0; 33];
                    pong[0] = 0x8f;
                    for peer in [first, second] {
                        assert_eq!(receive_frame(peer), pong);
                    }
                };

            let mut first = stage(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            let target = samples.load(Ordering::Acquire) + 3;
            let deadline = Instant::now() + TIMEOUT;
            while samples.load(Ordering::Acquire) < target {
                assert!(Instant::now() < deadline, "host did not anchor clock");
                thread::yield_now();
            }
            step(1, None);
            assert_eq!(receive_frame(&mut first), [0x04]);
            catalogue_fence(&mut first);
            step(2, None);
            assert_eq!(receive_frame(&mut first), ACTOR);
            assert_eq!(receive_frame(&mut first), [0x1e, 6, 0x80, 1]);

            let mut second = stage(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18, 19]);
            step(3, None);
            assert_eq!(receive_frame(&mut second), [0x04]);
            catalogue_fence(&mut second);
            step(4, None);
            expect_peer_assignment(&mut first, 2, PEER_NAME, SECONDARY_ENTRY);
            expect_peer_assignment(&mut second, 1, NAME, PRIMARY_ENTRY);
            assert_eq!(receive_frame(&mut second), ACTOR);

            let primary = Peer {
                identity: PRIMARY_CHARACTER,
                connection: ConnectionId(1),
            };
            let sibling = Peer {
                identity: SECONDARY_CHARACTER,
                connection: ConnectionId(2),
            };
            step(5, None);
            assert_eq!(receive_frame(&mut first), [0x1d, 6, 0x80]);
            send_phrase(&mut first);
            step(6, Some(primary));
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), PRIMARY_CUE);
            }
            step(7, None);
            step(8, None);
            assert_eq!(receive_frame(&mut first), [0x1d, 6, 0]);
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), WITHDRAW);
            }

            send_phrase(&mut first);
            step(9, Some(primary));
            fence_both(10, &mut first, &mut second);
            send_phrase(&mut second);
            step(11, Some(sibling));
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), SECONDARY_CUE);
            }
            step(12, None);
            fence_both(13, &mut first, &mut second);
            assert_eq!((first.dropped_frames(), second.dropped_frames()), (0, 0));
            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
        for (path, save) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), save);
        }
    }
}
