use super::*;

#[path = "../../../../../tests/support/target_run_wire.rs"]
mod wire;

#[test]
fn idle_target_run_reaches_each_socket_on_the_bound_frame_plus_24() {
    const PRIMARY: ConnectionId = ConnectionId(2);
    const SECONDARY: ConnectionId = ConnectionId(1);
    // Manhattan reach one from the committed endpoint, three from the starting tile.
    const PRIMARY_ENTRY: [u16; 2] = [89, 119];
    const SECONDARY_ENTRY: [u16; 2] = [94, 117];

    let data = authored_partition_archives([4, 1]);
    let paths = [
        data.path().join("first.d2s"),
        data.path().join("second.d2s"),
    ];
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, save) in paths.iter().zip(&saves) {
        fs::write(path, save).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = PRIMARY_ENTRY.map(i64::from);
        room.encounter = Some(PreparedEncounterSpec {
            actor_position: [88, 117],
            actor_health: NonZeroU32::new(4).unwrap(),
            initial_target_life_q8: NonZeroU16::new(1024).unwrap(),
            first_action_delay: NonZeroU64::new(25).unwrap(),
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
            SECONDARY_ENTRY.map(i64::from),
            Some(&partition),
            PreparedEncounterTargetSpec {
                unit_id: NonZeroU32::new(0x2468_1357).unwrap(),
                class_id: 0x1234,
                strike_damage: NonZeroU32::new(4).unwrap(),
                strike_radius: 1,
                strike_recovery: NonZeroU64::new(3).unwrap(),
            },
            None,
            Some(PreparedActorCueSpec {
                frame: NonZeroU64::new(32).unwrap(),
                marker_hold_after_cue: None,
                skill: 0x2143,
                level: 9,
                marker_position: [96, 119],
                marker_unit_id: NonZeroU32::new(0x1020_3040).unwrap(),
                marker_class_id: 0x0345,
            }),
        )
        .unwrap();
        app.configure_actor_target_run(NonZeroU32::new(24).unwrap())
            .unwrap();

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let samples = AtomicU64::new(0);
        let (frames, observed) = mpsc::channel();
        let (state, snapshots) = mpsc::channel();
        let (releases, retired) = mpsc::channel();
        let (steps, walked) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let pair = PairReleaseObserver {
                    app: &mut app,
                    releases,
                    steps,
                    frames: None,
                    state_frames: Some(PairFrameReport::Egress(frames)),
                    unlinks: None,
                };
                let mut observer = TargetRunObserver { pair, state };
                multi_peer::run_with_clock(
                    listener,
                    compression,
                    &authorized,
                    &mut observer,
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
            let step = |label| {
                elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                let (frame, replies) = observed.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(frame, label, "{compression:?}");
                let (sampled, position, life) = snapshots.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(sampled, frame);
                (replies, position, life)
            };
            let join = |name, unit, position, rooms: &[u16]| {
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
            let mut secondary = join(PEER_NAME, 2, SECONDARY_ENTRY, &[17, 18, 19]);
            let deadline = Instant::now() + TIMEOUT;
            let anchor = samples.load(Ordering::Acquire) + 3;
            while samples.load(Ordering::Acquire) < anchor {
                assert!(Instant::now() < deadline, "host did not sample its clock");
                thread::yield_now();
            }
            assert!(step(1).0.is_empty());
            assert_eq!(receive_frame(&mut secondary), [0x04]);
            catalogue_fence(&mut secondary);
            assert!(step(2).0.is_empty());

            let mut primary = join(NAME, 1, PRIMARY_ENTRY, &[17, 18]);
            assert!(step(3).0.is_empty());
            assert_eq!(receive_frame(&mut primary), [0x04]);
            catalogue_fence(&mut primary);

            // The first observation with both written-ready viewers binds the primary.
            let bound = 4;
            let (initial, position, life) = step(bound);
            assert_eq!((position, life), ([88, 117], 1024));
            for connection in [PRIMARY, SECONDARY] {
                assert!(
                    initial
                        .iter()
                        .any(|(to, bytes)| *to == connection && bytes == &wire::ACTOR)
                );
            }
            expect_peer_assignment(&mut primary, 2, PEER_NAME, SECONDARY_ENTRY);
            assert_eq!(receive_frame(&mut primary), wire::ACTOR);
            assert_eq!(receive_frame(&mut primary), [0x1e, 6, 0, 4]);
            expect_peer_assignment(&mut secondary, 1, NAME, PRIMARY_ENTRY);
            assert_eq!(receive_frame(&mut secondary), wire::ACTOR);
            assert_eq!(receive_frame(&mut secondary), wire::MARKER);

            // Park the clock while reading each due result from both real writers.
            for age in 1..=33 {
                let (replies, position, life) = step(bound + age);
                let expected_position = if age < 24 { [88, 117] } else { [89, 118] };
                let expected_life = if age < 25 { 1024 } else { 768 };
                assert_eq!(
                    (position, life),
                    (expected_position, expected_life),
                    "{compression:?} age {age}"
                );
                if age == 25 {
                    // The due attack uses the combat actor's position. With seed zero
                    // its first in-range attack takes exactly one point (256 Q8).
                    let hit = [0x1e, 6, 0, 3];
                    assert_eq!(replies, [(PRIMARY, hit.to_vec())]);
                    assert_eq!(receive_frame(&mut primary), hit);
                    continue;
                }
                let expected: [&[u8]; 2] = match age {
                    24 => [&wire::PRIMARY_RUN, &wire::SECONDARY_RUN],
                    32 => [&wire::PRIMARY_CAST, &wire::SECONDARY_CAST],
                    _ => {
                        assert!(replies.is_empty(), "{compression:?} age {age}: {replies:?}");
                        continue;
                    }
                };
                assert_eq!(replies.len(), 2, "{compression:?} age {age}");
                for ((to, socket), bytes) in [(PRIMARY, &mut primary), (SECONDARY, &mut secondary)]
                    .into_iter()
                    .zip(expected)
                {
                    assert!(
                        replies
                            .iter()
                            .any(|(recipient, payload)| *recipient == to
                                && payload.as_slice() == bytes),
                        "{compression:?} age {age} {to:?}: {replies:?}"
                    );
                    assert_eq!(
                        receive_frame(socket),
                        bytes,
                        "{compression:?} age {age} {to:?}"
                    );
                }
            }

            stop.request_stop();
            for socket in [&mut primary, &mut secondary] {
                assert_eq!(receive_frame(socket), [0xb0]);
                assert_eq!(socket.dropped_frames(), 0);
            }
            server.join().unwrap().unwrap();
        });
        assert_eq!(paired_positions(&app), [None, None]);
        assert!(walked.try_iter().next().is_none());
        let mut released: Vec<_> = retired
            .try_iter()
            .map(|(peer, xy)| (peer.connection.0, xy))
            .collect();
        released.sort_unstable();
        assert_eq!(
            released,
            [(SECONDARY.0, SECONDARY_ENTRY), (PRIMARY.0, PRIMARY_ENTRY)]
        );
        for (path, save) in paths.iter().zip(&saves) {
            assert_eq!(fs::read(path).unwrap(), *save);
        }
    }
}

// Sample committed state on the host thread, immediately after the paired observation.
// The existing observer still handles egress, readiness, walking and release.
struct TargetRunObserver<'a> {
    pair: PairReleaseObserver<'a>,
    state: mpsc::Sender<(u32, [u16; 2], u16)>,
}

impl MultiPeerApplication for TargetRunObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.pair.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.pair.load(peer)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.pair.owner_ready_for_load_complete(peer)
    }

    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.pair.frame_started(frame, peers)
    }

    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        self.pair.admit_ready_owner_command(peer, frame, command)
    }

    fn bind_ready_walk_target(
        &self,
        peer: Peer,
        frame: u32,
        unit_type: u32,
        unit_id: u32,
    ) -> Option<u64> {
        self.pair
            .bind_ready_walk_target(peer, frame, unit_type, unit_id)
    }

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.pair.advance_bound_ready_owner(peer, frame, walks)
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.pair.advance(frame, inputs)
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let replies = self
            .pair
            .observe_ready_peers_with_budget(frame, peers, remaining);
        let Some(PairedEncounter::OwnerBound(actor)) = &self.pair.app.shared_encounter else {
            panic!("expected the prepared owner-bound encounter");
        };
        self.state
            .send((
                frame,
                actor.loot_placement().position,
                actor.committed_life_q8_for_test(),
            ))
            .unwrap();
        replies
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.pair.queue_active_pongs(peer)
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.pair.leave_precedes_pending_hotkeys()
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.pair.fixed_peer_departed(peer, cause);
    }

    fn fixed_peer_unlinked(&mut self, peer: Peer) {
        self.pair.fixed_peer_unlinked(peer);
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.pair.save(peer)
    }
}
