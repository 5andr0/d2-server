use super::*;

const FIRST: Peer = Peer {
    identity: PRIMARY_CHARACTER,
    connection: ConnectionId(41),
};
const SECOND: Peer = Peer {
    identity: SECONDARY_CHARACTER,
    connection: ConnectionId(73),
};

fn input(peer: Peer, phrase: u16, load_complete_written: bool) -> PeerInput {
    let [lo, hi] = phrase.to_le_bytes();
    PeerInput::sent(peer, ClientMessage::decode(&[0x3f, lo, hi]).unwrap(), load_complete_written)
}

fn observe(app: &mut PairedCharacterAdmission, frame: u32, peers: &[Peer]) -> Vec<PeerReply> {
    app.observe_ready_peers(frame, &mut peers.iter().copied())
}

fn payloads(replies: &[PeerReply], peer: Peer) -> Vec<Vec<u8>> {
    replies
        .iter()
        .filter(|reply| reply.to == peer.connection)
        .map(|reply| reply.message.encode())
        .collect()
}

fn load_pair(app: &mut PairedCharacterAdmission) {
    for peer in [FIRST, SECOND] {
        assert!(matches!(
            app.load(peer).unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        assert!(app.owner_ready_for_load_complete(peer));
    }
}

#[test]
fn prepared_emotes_require_explicit_setup_act_and_complete_neighborhood() {
    let (_data, missing_act) = paired_fixture(PEER_ROOM.entry, None, true);
    assert_eq!(
        missing_act.err().unwrap().kind(),
        io::ErrorKind::InvalidInput
    );
    for act in [None, Some(AUTHORED_ACT)] {
        let (_data, opened) = paired_fixture(PEER_ROOM.entry, act, false);
        let (_, mut app) = opened.unwrap();
        assert_eq!(
            app.configure_player_emotes().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let (_data, opened) = paired_fixture(PEER_ROOM.entry, Some(AUTHORED_ACT), true);
    let (_, mut app) = opened.unwrap();
    load_pair(&mut app);
    assert_eq!(
        app.configure_player_emotes().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    observe(&mut app, 1, &[FIRST, SECOND]);
    assert!(
        app.advance(2, &[input(FIRST, 0x19, true)])
            .unwrap()
            .is_empty()
    );
    assert!(observe(&mut app, 2, &[FIRST, SECOND]).is_empty());
}

#[test]
fn both_units_keep_their_first_valid_word_and_use_the_current_unit_guid() {
    let (_data, opened) = paired_fixture(PEER_ROOM.entry, Some(AUTHORED_ACT), true);
    let (_, mut app) = opened.unwrap();
    app.configure_player_emotes().unwrap();
    assert_eq!(
        app.configure_player_emotes().unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    load_pair(&mut app);
    // Both halves of this test owner agree. The GUID differs from both its fixed
    // character slot and its connection, which normally cannot happen at admission.
    let guid = NonZeroU32::new(0x1234_abcd).unwrap();
    app.slots[0].player.as_mut().unwrap().unit_id = guid;
    app.owner_rooms.as_mut().unwrap()[0]
        .occupant
        .as_mut()
        .unwrap()
        .unit_id = guid;
    assert!(app.owner_ready_for_load_complete(FIRST));
    let peers = [FIRST, SECOND];
    observe(&mut app, 1, &peers);
    let wrong = Peer {
        connection: SECOND.connection,
        ..FIRST
    };
    for (i, phrase) in (0x19u8..=0x20).enumerate() {
        let frame = 2 + i as u32;
        let other = 0x39 - phrase;
        let commands = [
            input(wrong, 0x20, true),
            input(SECOND, 0x19, false),
            input(FIRST, 0x18, true),
            input(FIRST, 0x21, true),
            input(SECOND, 0x119, true),
            input(FIRST, 0xffff, true),
            input(FIRST, u16::from(phrase), true),
            input(SECOND, u16::from(other), true),
            input(SECOND, u16::from(phrase), true),
            input(FIRST, u16::from(other), true),
        ];
        assert!(app.advance(frame, &commands).unwrap().is_empty());
        let replies = observe(&mut app, frame, &peers);
        assert_eq!(replies.len(), 4);
        for peer in peers {
            let actual = payloads(&replies, peer);
            // This prepared pair visits the primary source before the secondary.
            assert_eq!(
                actual,
                [
                    vec![0x2c, 0, 0xcd, 0xab, 0x34, 0x12, phrase, 0],
                    vec![0x2c, 0, 2, 0, 0, 0, other, 0],
                ]
            );
        }
    }
    assert!(
        app.advance(10, &[input(FIRST, 0, true), input(SECOND, 0xff19, true)])
            .unwrap()
            .is_empty()
    );
    assert!(observe(&mut app, 10, &peers).is_empty());
    assert!(
        app.advance(11, &[input(FIRST, 0x1a, true)])
            .unwrap()
            .is_empty()
    );
    assert!(
        app.advance(12, &[input(FIRST, 0x1b, true)])
            .unwrap()
            .is_empty()
    );
    let held = observe(&mut app, 12, &peers);
    for peer in peers {
        assert_eq!(
            payloads(&held, peer),
            [vec![0x2c, 0, 0xcd, 0xab, 0x34, 0x12, 0x1a, 0]]
        );
    }
}

trait ReportObservation {
    fn report(&self, frame: u32, replies: &[PeerReply]);
}

impl ReportObservation for mpsc::Sender<u32> {
    fn report(&self, frame: u32, _: &[PeerReply]) {
        self.send(frame).unwrap();
    }
}

struct FrameWitness<'a, R> {
    app: &'a mut PairedCharacterAdmission,
    pause: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
    inputs: mpsc::Sender<(u32, Vec<(Peer, Vec<u8>, bool)>)>,
    observed: R,
}

impl<R: ReportObservation> MultiPeerApplication for FrameWitness<'_, R> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }
    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.inputs
            .send((
                frame,
                inputs
                    .iter()
                    .map(|i| (i.peer, i.message.encode(), i.load_complete_written))
                    .collect(),
            ))
            .unwrap();
        if frame == 3 {
            // The input drain is complete, but the secondary's 04 is not queued.
            self.pause.send(()).unwrap();
            self.resume.recv_timeout(PAUSE_TIMEOUT).unwrap();
        }
        self.app.advance(frame, inputs)
    }
    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }
    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        message: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        self.app.admit_ready_owner_command(peer, frame, message)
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
        let replies = self
            .app
            .observe_ready_peers_with_budget(frame, peers, remaining);
        self.observed.report(frame, &replies);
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
fn socket_emotes_obey_written_readiness_and_previous_and_current_room_view() {
    const NEAR: [u16; 2] = [94, 117];
    const LISTENER: [u16; 2] = [89, 117];
    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("first.d2s"),
        data.path().join("second.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, save) in paths.iter().zip(&saves) {
        fs::write(path, save).unwrap();
    }
    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = NEAR.map(i64::from);
        let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);
        let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room,
            LISTENER.map(i64::from),
            &partition,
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
                    observed,
                };
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut witness,
                    &stop,
                    || {
                        if thread::current().id() == owner {
                            samples.fetch_add(1, Ordering::Release);
                        }
                        elapsed.load(Ordering::Acquire)
                    },
                )
            });
            let bootstrap = |name, unit, position, rooms: &[u16]| {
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
                peer
            };
            let step_to = |frame: u32| {
                elapsed.store(
                    u64::from(frame) * u64::from(FRAME_MILLIS),
                    Ordering::Release,
                )
            };
            let finish = |frame| {
                assert_eq!(reports.recv_timeout(TIMEOUT).unwrap(), frame);
                let (at, inputs) = arrived.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(at, frame);
                inputs
            };
            let step = |frame| {
                step_to(frame);
                finish(frame)
            };
            let write = |peer: &mut Inbound<TcpStream>, bytes: &[u8]| {
                peer.write_all(bytes).unwrap();
                catalogue_fence(peer);
            };
            let own = |id, phrase| [0x2c, 0, id, 0, 0, 0, phrase, 0];
            let mut first = bootstrap(NAME, 1, NEAR, &[17, 18, 19]);
            catalogue_fence(&mut first);
            let target = samples.load(Ordering::Acquire) + 3;
            let deadline = Instant::now() + TIMEOUT;
            while samples.load(Ordering::Acquire) < target {
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
            assert!(step(1).is_empty());
            assert_eq!(receive_frame(&mut first), [0x04]);
            catalogue_fence(&mut first);
            assert!(step(2).is_empty());
            let mut second = bootstrap(PEER_NAME, 2, LISTENER, &[17, 18]);
            step_to(3);
            paused.recv_timeout(TIMEOUT).unwrap();
            write(&mut second, &[0x3f, 0x1e, 0]);
            release.send(()).unwrap();
            assert!(finish(3).is_empty());
            assert_eq!(receive_frame(&mut second), [0x04]);
            catalogue_fence(&mut second);
            write(&mut first, &[0x3f, 0x19, 0]);
            let accepted = step(4);
            let primary = Peer {
                identity: PRIMARY_CHARACTER,
                connection: ConnectionId(1),
            };
            let secondary = Peer {
                identity: SECONDARY_CHARACTER,
                connection: ConnectionId(2),
            };
            assert_eq!(
                accepted,
                [
                    (primary, vec![0x3f, 0x19, 0], true),
                    (secondary, vec![0x3f, 0x1e, 0], false)
                ]
            );
            expect_peer_assignment(&mut first, 2, PEER_NAME, LISTENER);
            assert_eq!(receive_frame(&mut first), own(1, 0x19));
            expect_peer_assignment(&mut second, 1, NAME, NEAR);
            catalogue_fence(&mut second);

            write(&mut first, &[0x3f, 0x18, 0, 0x3f, 0x1b, 0, 0x3f, 0x20, 0]);
            write(&mut second, &[0x3f, 0x1d, 0]);
            assert_eq!(
                step(5),
                [
                    (primary, vec![0x3f, 0x18, 0], true),
                    (primary, vec![0x3f, 0x1b, 0], true),
                    (primary, vec![0x3f, 0x20, 0], true),
                    (secondary, vec![0x3f, 0x1d, 0], true),
                ]
            );
            for peer in [&mut first, &mut second] {
                assert_eq!(receive_frame(peer), own(1, 0x1b));
                assert_eq!(receive_frame(peer), own(2, 0x1d));
            }
            // Moving away removes the former viewer before the sound pass.
            write(&mut first, &[0x3f, 0x20, 0, 0x01, 95, 0, 117, 0]);
            assert_eq!(step(6).len(), 2);
            expect_room_visibility(&mut first, [20, 23], true);
            expect_peer_removal(&mut first, 2);
            expect_room_visibility(&mut first, [17, 23], false);
            assert_eq!(receive_frame(&mut first), own(1, 0x20));
            expect_peer_removal(&mut second, 1);
            catalogue_fence(&mut second);
            write(&mut second, &[0x3f, 0x1f, 0]);
            assert_eq!(step(7).len(), 1);
            assert_eq!(receive_frame(&mut second), own(2, 0x1f));
            catalogue_fence(&mut first);
            write(&mut first, &[0x01, 94, 0, 117, 0, 0x3f, 0x1c, 0]);
            assert_eq!(step(8).len(), 2);
            expect_room_visibility(&mut first, [17, 23], true);
            expect_peer_assignment(&mut first, 2, PEER_NAME, LISTENER);
            expect_room_visibility(&mut first, [20, 23], false);
            assert_eq!(receive_frame(&mut first), own(1, 0x1c));
            expect_peer_assignment(&mut second, 1, NAME, NEAR);
            catalogue_fence(&mut second);
            write(&mut first, &[0x01, 93, 0, 117, 0, 0x3f, 0x1a, 0]);
            assert_eq!(step(9).len(), 2);
            assert_eq!(receive_frame(&mut first), own(1, 0x1a));
            assert_eq!(
                receive(&mut second),
                ServerMessage::Motion(ServerMotion::UnitUpdates(vec![UnitUpdate {
                    unit_type: 0,
                    unit_id: 1,
                    position: Position { x: 93, y: 117 }
                },]))
            );
            assert_eq!(receive_frame(&mut second), own(1, 0x1a));
            assert!(step(10).is_empty());
            for peer in [&mut first, &mut second] {
                send(
                    peer,
                    ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                );
                catalogue_fence(peer);
            }
            assert!(step(11).is_empty());
            for peer in [&mut first, &mut second] {
                assert_eq!(
                    receive(peer),
                    ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                );
                assert_eq!(peer.dropped_frames(), 0);
            }
            stop.request_stop();
            server.join().unwrap().unwrap();
        });
        for (path, save) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), save);
        }
    }
}

#[test]
fn emote_budget_and_replacement_consume_pending_sound_without_replay() {
    let (_data, opened) = paired_fixture(PEER_ROOM.entry, Some(AUTHORED_ACT), true);
    let (_, mut app) = opened.unwrap();
    app.configure_player_emotes().unwrap();
    load_pair(&mut app);
    let peers = [FIRST, SECOND];
    observe(&mut app, 1, &peers);
    assert!(
        app.advance(2, &[input(FIRST, 0x1a, true)])
            .unwrap()
            .is_empty()
    );
    let replies = app.observe_ready_peers_with_budget(2, &mut peers.into_iter(), &|to| {
        usize::from(to == SECOND.connection)
    });
    assert_eq!(replies.len(), 1);
    assert_eq!(
        payloads(&replies, SECOND),
        [vec![0x2c, 0, 1, 0, 0, 0, 0x1a, 0]]
    );
    assert!(!app.can_defer_ready_observation(&replies[0].message));
    assert!(app.advance(3, &[]).unwrap().is_empty());
    assert!(observe(&mut app, 3, &peers).is_empty());

    // Retire the source after accepting its input and before observing the frame.
    assert!(
        app.advance(4, &[input(FIRST, 0x1b, true)])
            .unwrap()
            .is_empty()
    );
    app.save(FIRST).unwrap();
    app.fixed_peer_unlinked(FIRST);
    let replacement = Peer {
        connection: ConnectionId(107),
        ..FIRST
    };
    assert!(matches!(
        app.load(replacement).unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let current = [replacement, SECOND];
    let changed = observe(&mut app, 4, &current);
    assert!(changed.iter().all(|reply| reply.message.opcode() != 0x2c));
    assert!(!app.owner_ready_for_load_complete(FIRST));
    assert!(app.owner_ready_for_load_complete(replacement));
    assert!(
        app.advance(5, &[input(FIRST, 0x19, true)])
            .unwrap()
            .is_empty()
    );
    assert!(observe(&mut app, 5, &current).is_empty());
    assert!(
        app.advance(6, &[input(replacement, 0x1c, true)])
            .unwrap()
            .is_empty()
    );
    let fresh = observe(&mut app, 6, &current);
    assert_eq!(fresh.len(), 2);
    for peer in current {
        assert_eq!(payloads(&fresh, peer), [vec![0x2c, 0, 1, 0, 0, 0, 0x1c, 0]]);
    }
    assert!(
        app.advance(7, &[input(replacement, 0x20, true)])
            .unwrap()
            .is_empty()
    );
    let withdrawn = observe(&mut app, 7, &[SECOND]);
    assert!(withdrawn.iter().all(|reply| reply.message.opcode() != 0x2c));
    assert!(app.advance(8, &[]).unwrap().is_empty());
    let returned = observe(&mut app, 8, &current);
    assert!(returned.iter().all(|reply| reply.message.opcode() != 0x2c));
}

#[test]
fn prepared_emotes_preserve_party_invite_order_and_suppress_a_death_marked_save() {
    let data = authored_character_archives();
    add_authored_roster_stat_table(data.path());
    let paths = ["first.d2s", "second.d2s"].map(|name| data.path().join(name));
    for death_marked in [false, true] {
        for (seat, name) in [NAME, PEER_NAME].into_iter().enumerate() {
            let mut save = saved_character(name);
            if seat == 0 && death_marked {
                save[36] |= 0x08;
            }
            let stats = [d2_save::save_sections::CharStat {
                id: 12,
                param: 0,
                value: 7,
            }];
            let encoded = encode_stats(&stats, |id| (id == 12).then_some((7, 0))).unwrap();
            save.splice(STATS_OFFSET..STATS_OFFSET + 4, encoded);
            let len = save.len() as u32;
            save[8..12].copy_from_slice(&len.to_le_bytes());
            update_checksum(&mut save);
            fs::write(&paths[seat], save).unwrap();
        }
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let room = AuthoredRoom {
            single_room_neighborhood: true,
            ..FIRST_ROOM
        };
        let (_, mut app) = PairedCharacterAdmission::open_with_prepared_room(
            [&paths[0], &paths[1]],
            HASH,
            TOKEN,
            &mut archives,
            room.spec(Some(AUTHORED_ACT)),
            PEER_ROOM.entry.map(i64::from),
        )
        .unwrap();
        app.configure_player_emotes().unwrap();
        load_pair(&mut app);
        let peers = [FIRST, SECOND];
        observe(&mut app, 1, &peers);
        assert!(observe(&mut app, 2, &peers).is_empty());
        if death_marked {
            assert!(
                app.advance(3, &[input(FIRST, 0x20, true), input(SECOND, 0x19, true)])
                    .unwrap()
                    .is_empty()
            );
            let replies = observe(&mut app, 3, &peers);
            for peer in peers {
                assert_eq!(
                    payloads(&replies, peer),
                    [vec![0x2c, 0, 2, 0, 0, 0, 0x19, 0]]
                );
            }
        } else {
            let invite = PeerInput::sent(FIRST, ClientMessage::decode(&[0x5e, 6, 2, 0, 0, 0]).unwrap(), true);
            assert!(
                app.advance(3, &[input(FIRST, 0x20, true), invite])
                    .unwrap()
                    .is_empty()
            );
            let replies = app.observe_ready_peers_with_budget(3, &mut peers.into_iter(), &|to| {
                if to == FIRST.connection { 1 } else { 3 }
            });
            let mut invitation = vec![0; 40];
            invitation[..8].copy_from_slice(&[0x5a, 7, 2, 1, 0, 0, 0, 5]);
            assert_eq!(payloads(&replies, FIRST), [vec![0x8b, 2, 0, 0, 0, 4]]);
            assert_eq!(
                payloads(&replies, SECOND),
                [
                    invitation,
                    vec![0x8b, 1, 0, 0, 0, 2],
                    vec![0x2c, 0, 1, 0, 0, 0, 0x20, 0]
                ]
            );
            assert!(app.advance(4, &[]).unwrap().is_empty());
            assert!(observe(&mut app, 4, &peers).is_empty());
        }
    }
}

mod bound_life_tests;
