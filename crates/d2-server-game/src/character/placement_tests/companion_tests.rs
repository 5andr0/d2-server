use std::sync::{Mutex, atomic::AtomicBool};

use super::*;
use crate::preset_resources::fixtures::authored_character_archives_with_loot;

pub(super) const SEED: u32 = 0x1122_3344;
pub(super) const NAME_INDEX: u16 = 0x0123;
pub(super) const SAVED_TYPE: u16 = 0x0210;
const DESCRIPTOR_WIRE: CompanionWire = CompanionWire {
    class: [0x34, 0x12],
    string: [0x67, 0x45],
};
const PACK_ROOT: [u8; 14] = [
    0x4a, 0x4d, 0x10, 0, 0x20, 0, 0x65, 0, 0x22, 0x82, 0x17, 0xa7, 0x07, 0x02,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fixture {
    Match,
    Unresolved,
    Empty,
    OptOut,
}

struct ReadyReport<'a> {
    app: &'a mut PairedCharacterAdmission,
    observations: mpsc::Sender<Vec<Peer>>,
    releases: mpsc::Sender<Peer>,
    ordinary_owner_replies: [(u32, usize); 2],
}

impl MultiPeerApplication for ReadyReport<'_> {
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
        let mut replies = self.app.advance(frame, inputs)?;
        let staged = self
            .ordinary_owner_replies
            .iter()
            .find(|&&(at, _)| at == frame);
        if let Some(&(_, count)) = staged {
            let owner = inputs
                .iter()
                .find(|input| input.peer.identity == SECONDARY_CHARACTER)
                .expect("saturated frame has owner's coordinate input")
                .peer;
            replies.extend((0..count).map(|_| PeerReply {
                to: owner.connection,
                message: ServerMessage::PortalFlags(s2c::PortalFlags { flags: 0x1122_3344 }),
            }));
        }
        Ok(replies)
    }

    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        self.app.admit_ready_owner_command(peer, frame, command)
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let peers: Vec<_> = peers.collect();
        let replies =
            self.app
                .observe_ready_peers_with_budget(frame, &mut peers.iter().copied(), remaining);
        self.observations.send(peers).unwrap();
        replies
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.app.queue_active_pongs(peer)
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
        self.releases.send(peer).unwrap();
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
}

pub(super) fn save_with_companion(
    name: &str,
    [seed, experience]: [u32; 2],
    name_index: u16,
    pack: bool,
) -> Vec<u8> {
    let mut bytes = saved_character(name);
    bytes[36] = EXPANSION_STATUS;
    bytes[0xaf..0xb3].copy_from_slice(&(1_u32 << 16).to_le_bytes());
    bytes[0xb3..0xb7].copy_from_slice(&seed.to_le_bytes());
    bytes[0xb7..0xb9].copy_from_slice(&name_index.to_le_bytes());
    bytes[0xb9..0xbb].copy_from_slice(&SAVED_TYPE.to_le_bytes());
    bytes[0xbb..0xbf].copy_from_slice(&experience.to_le_bytes());
    if pack {
        let items = bytes.len() - 8;
        bytes[items + 2..items + 4].copy_from_slice(&1_u16.to_le_bytes());
        bytes.splice(items + 4..items + 4, PACK_ROOT);
    }
    bytes.extend_from_slice(b"jf");
    if seed != 0 || name_index != 0 || experience != 0 {
        bytes.extend_from_slice(b"JM\0\0");
    }
    bytes.extend_from_slice(b"kf\0");
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    update_checksum(&mut bytes);
    bytes
}

pub(super) fn companion_generation_archives() -> tempfile::TempDir {
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    let data = authored_character_archives_with_loot(true);
    let expansion = data.path().join("d2exp.mpq");
    fs::remove_file(&expansion).unwrap();
    let mut archive = MpqArchive::create(expansion, CreateOptions::default()).unwrap();
    let mut grid = vec![0; 4 + 32 * 0xf0];
    grid[..4].copy_from_slice(&32_u32.to_le_bytes());
    grid[0x14..0x16].copy_from_slice(&[4, 3]);
    archive
        .add_file_from_bytes(
            r"data\global\excel\inventory.bin",
            &grid,
            AddFileOptions::default(),
        )
        .unwrap();
    drop(archive);
    data
}

#[test]
fn paired_companion_tcp_bootstrap_is_private_and_generation_scoped() {
    let data = companion_generation_archives();
    let paths = [
        data.path().join("owner.d2s"),
        data.path().join("sibling.d2s"),
    ];

    for compression in [Compression::Raw, Compression::Huffman] {
        for fixture in [
            Fixture::Match,
            Fixture::Unresolved,
            Fixture::Empty,
            Fixture::OptOut,
        ] {
            let present = fixture != Fixture::Empty;
            let (seed, name_index, experience) = if present {
                (SEED, NAME_INDEX, 0x4433_2211)
            } else {
                (0, 0, 0)
            };
            let saves = [
                save_with_companion(NAME, [seed, experience], name_index, true),
                // The sibling has a matching identity in the positive case.
                save_with_companion(PEER_NAME, [SEED, 1], NAME_INDEX, false),
            ];
            for (path, bytes) in paths.iter().zip(&saves) {
                fs::write(path, bytes).unwrap();
            }
            let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
            let room = AuthoredRoom {
                single_room_neighborhood: true,
                ..FIRST_ROOM
            };
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_room(
                paths.each_ref().map(|path| path.as_path()),
                HASH,
                TOKEN,
                &mut archives,
                room.spec(Some(AUTHORED_ACT)),
                PEER_ROOM.entry.map(i64::from),
            )
            .unwrap();
            if fixture != Fixture::OptOut {
                app.configure_prepared_companion(PreparedCompanionSpec {
                    owner: PRIMARY_CHARACTER,
                    seed: seed + u32::from(fixture == Fixture::Unresolved),
                    name_index,
                    saved_type: SAVED_TYPE,
                    class_id: 0x1234,
                    position: [89, 118],
                    string_id: 0x4567,
                })
                .unwrap();
            }
            check_tcp_generations(
                compression,
                (fixture == Fixture::Match).then_some(DESCRIPTOR_WIRE),
                &authorized,
                &mut app,
            );
            for (path, bytes) in paths.iter().zip(&saves) {
                assert_eq!(&fs::read(path).unwrap(), bytes);
            }
        }
    }
}

pub(super) fn check_tcp_generations(
    compression: Compression,
    expected: Option<CompanionWire>,
    authorized: &[AuthorizedPeer; 2],
    app: &mut PairedCharacterAdmission,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let samples = AtomicU64::new(0);
    let pause_next = AtomicBool::new(false);
    let (paused, waiting) = mpsc::channel();
    let (release, permit) = mpsc::channel();
    let permit = Mutex::new(permit);
    let (observations, observed) = mpsc::channel();
    let (releases, retired) = mpsc::channel();

    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let coordinator = thread::current().id();
            multi_peer::run_with_clock(
                listener,
                compression,
                authorized,
                &mut ReadyReport {
                    app,
                    observations,
                    releases,
                    ordinary_owner_replies: [(0, 0); 2],
                },
                &stop,
                || {
                    if thread::current().id() == coordinator {
                        samples.fetch_add(1, Ordering::Release);
                    } else if pause_next.swap(false, Ordering::AcqRel) {
                        paused.send(()).unwrap();
                        permit.lock().unwrap().recv_timeout(PAUSE_TIMEOUT).unwrap();
                    }
                    elapsed.load(Ordering::Acquire)
                },
            )
        });
        let step = || {
            elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
            observed.recv_timeout(TIMEOUT).unwrap()
        };
        let queue_ping = |peer: &mut Inbound<TcpStream>| {
            send(
                peer,
                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
            );
            catalogue_fence(peer);
        };
        let join = |name, unit, position, item_id: Option<u32>| {
            let (mut peer, assigned) = begin_hosted_assignment(
                address,
                compression,
                name,
                unit,
                Some(AUTHORED_ACT),
                |peer| {
                    if let Some(item_id) = item_id {
                        let mut expected = [
                            0x9c, 4, 20, 16, 1, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65, 0, 0x22, 0x82,
                            0x17, 0xa7, 0x07, 0x02,
                        ];
                        expected[4..8].copy_from_slice(&item_id.to_le_bytes());
                        assert_eq!(receive_frame(peer), expected);
                    }
                },
            );
            expect_room_visibility(&mut peer, FIRST_ROOM.tile, true);
            expect_reassign(&mut peer, assigned, position);
            peer
        };
        let pong = ServerMessage::Motion(ServerMotion::Pong { module: 0 });
        let mut sibling = join(PEER_NAME, 2, PEER_ROOM.entry, None);
        catalogue_fence(&mut sibling);
        // Keep the accepted clock parked until both frame gates are anchored.
        let target = samples.load(Ordering::Acquire) + 3;
        let deadline = Instant::now() + TIMEOUT;
        while samples.load(Ordering::Acquire) < target {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert!(step().is_empty());
        assert_eq!(receive_frame(&mut sibling), [0x04]);
        catalogue_fence(&mut sibling);
        let [sibling_peer]: [Peer; 1] = step().try_into().unwrap();
        assert_eq!(sibling_peer.identity, SECONDARY_CHARACTER);

        let attempts = if expected.is_some() { 3 } else { 1 };
        let mut prior = None;
        for generation in 1..=attempts {
            let mut owner = join(NAME, 1, FIRST_ROOM.entry, Some(generation));
            // Park this peer's I/O worker inside the next Ping. Its 04 is
            // queued on the frame below, but the worker cannot write it yet.
            pause_next.store(true, Ordering::Release);
            send(
                &mut owner,
                ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
            );
            waiting.recv_timeout(PAUSE_TIMEOUT).unwrap();
            for _ in 0..2 {
                queue_ping(&mut sibling);
                assert_eq!(step(), [sibling_peer]);
                assert_eq!(receive(&mut sibling), pong);
            }
            release.send(()).unwrap();
            assert_eq!(receive_frame(&mut owner), [0x04]);
            catalogue_fence(&mut owner);

            let ready = step();
            assert_eq!(ready.len(), 2);
            assert!(ready.contains(&sibling_peer));
            let owner_peer = *ready
                .iter()
                .find(|peer| peer.identity == PRIMARY_CHARACTER)
                .unwrap();
            assert!(prior.is_none_or(|old: ConnectionId| old != owner_peer.connection));
            prior = Some(owner_peer.connection);
            assert_eq!(receive(&mut owner), pong);
            expect_peer_assignment(&mut owner, 2, PEER_NAME, PEER_ROOM.entry);
            if let Some(expected) = expected {
                // Both allocators start at 1. The item and companion can share
                // the same number on every admission without colliding.
                let (assignment, info) = expected.packet_bytes(generation);
                assert_eq!(receive_frame(&mut owner), assignment);
                let assignment_group = owner.frames();
                assert_eq!(receive_frame(&mut owner), info);
                assert_eq!(owner.frames(), assignment_group);
            }
            expect_peer_assignment(&mut sibling, 1, NAME, FIRST_ROOM.entry);

            send(&mut owner, ClientMessage::JoinAct(c2s::JoinAct {}));
            queue_ping(&mut owner);
            queue_ping(&mut sibling);
            assert_eq!(step(), ready);
            assert_eq!(receive(&mut owner), pong);
            assert_eq!(receive(&mut sibling), pong);

            let fin = expected.is_some() && generation == 1;
            if fin {
                owner.get_ref().shutdown(Shutdown::Write).unwrap();
            } else {
                send(&mut owner, ClientMessage::EndGame(c2s::EndGame {}));
            }
            let deadline = Instant::now() + TIMEOUT;
            while step().contains(&owner_peer) {
                assert!(Instant::now() < deadline, "owner did not depart");
            }
            assert_eq!(step(), [sibling_peer]);
            if fin {
                assert_eq!(owner.read(&mut [0]).unwrap(), 0);
            } else {
                expect_leave(&mut owner);
            }
            assert_eq!(owner.dropped_frames(), 0);
            assert_eq!(retired.recv_timeout(TIMEOUT).unwrap(), owner_peer);
            expect_peer_removal(&mut sibling, 1);
            queue_ping(&mut sibling);
            assert_eq!(step(), [sibling_peer]);
            assert_eq!(receive(&mut sibling), pong);
        }
        assert_eq!(sibling.dropped_frames(), 0);
        stop.request_stop();
        server.join().unwrap().unwrap();
    });
}

pub(super) fn expect_companion_pair(owner: &mut Inbound<TcpStream>, guid: u32) {
    let (assignment, message) = DESCRIPTOR_WIRE.packet_bytes(guid);
    assert_eq!(receive_frame(owner), assignment);
    assert_eq!(receive_frame(owner), message);
}

#[derive(Clone, Copy)]
pub(super) struct CompanionWire {
    pub(super) class: [u8; 2],
    pub(super) string: [u8; 2],
}

impl CompanionWire {
    pub(super) fn packet_bytes(self, guid: u32) -> ([u8; 14], [u8; 40]) {
        let id = guid.to_le_bytes();
        let [class_lo, class_hi] = self.class;
        let [string_lo, string_hi] = self.string;
        let mut assignment = [
            0xac, 0, 0, 0, 0, class_lo, class_hi, 89, 0, 118, 0, 128, 14, 1,
        ];
        assignment[1..5].copy_from_slice(&id);
        let mut message = [0; 40];
        message[..12].copy_from_slice(&[
            0x27, 1, id[0], id[1], id[2], id[3], 1, 0, 3, 0, string_lo, string_hi,
        ]);
        (assignment, message)
    }
}

#[test]
fn paired_companion_shares_the_recipient_budget_with_ground_and_coordinates() {
    const DUE: u32 = 26;
    const PRIMARY_ENTRY: [u16; 2] = [89, 117];
    const OWNER_ENTRY: [u16; 2] = [87, 118];
    const GROUND: [u8; 22] = [
        0x9c, 0x00, 0x16, 0x10, 1, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65, 0x0c, 0x0b, 0xa0, 0x0e, 0,
        0x2f, 0x4e, 0x0f, 0x04,
    ];
    let data = authored_character_archives_with_loot(true);
    let paths = [
        data.path().join("sibling.d2s"),
        data.path().join("owner.d2s"),
    ];
    fs::write(&paths[0], save_with_companion(NAME, [0, 0], 0, false)).unwrap();
    fs::write(
        &paths[1],
        save_with_companion(PEER_NAME, [SEED, 1], NAME_INDEX, false),
    )
    .unwrap();

    for compression in [Compression::Raw, Compression::Huffman] {
        for available in [1, 2] {
            let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
            let room = PreparedRoomSpec {
                entry: PRIMARY_ENTRY.map(i64::from),
                single_room_neighborhood: true,
                encounter: Some(PreparedEncounterSpec {
                    actor_position: [88, 117],
                    actor_health: NonZeroU32::MIN,
                    initial_target_life_q8: NonZeroU16::new(0x0200).unwrap(),
                    first_action_delay: NonZeroU64::new(64).unwrap(),
                    action_period: NonZeroU64::new(64).unwrap(),
                    action_radius: 1,
                    seed: 0,
                }),
                ..FIRST_ROOM.spec(Some(AUTHORED_ACT))
            };
            let (authorized, mut app) = PairedCharacterAdmission::open_with_prepared_target(
                paths.each_ref().map(|path| path.as_path()),
                HASH,
                TOKEN,
                &mut archives,
                room,
                OWNER_ENTRY.map(i64::from),
                None,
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
            app.configure_act_transition(PreparedActTransitionSpec {
                frame: NonZeroU64::new(u64::from(DUE)).unwrap(),
                cycle: 4,
                ticks: 258,
                eclipse: false,
            })
            .unwrap();
            app.configure_ground_item(PreparedEncounterLootSpec {
                item_id: NonZeroU32::MIN,
                code: *b"xqz ",
                format: 101,
                component: 16,
                reach: 10,
                bag_at: [2, 1],
                lifetime: NonZeroU64::new(64),
            })
            .unwrap();
            app.configure_prepared_companion(PreparedCompanionSpec {
                owner: SECONDARY_CHARACTER,
                seed: SEED,
                name_index: NAME_INDEX,
                saved_type: SAVED_TYPE,
                class_id: 0x1234,
                position: [89, 118],
                string_id: 0x4567,
            })
            .unwrap();

            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let elapsed = AtomicU64::new(0);
            let samples = AtomicU64::new(0);
            let (observations, observed) = mpsc::channel();
            let (releases, _retired) = mpsc::channel();
            // The first saturated frame puts a correction, act timer, room
            // assignment and ground drop ahead of the optional companion.
            let prefix = MAX_PAIRED_FRAME_REPLIES - 4 - available;
            let retry_prefix = MAX_PAIRED_FRAME_REPLIES - 1 - 2;
            let ordinary_owner_replies = [
                (DUE, prefix),
                if available == 1 {
                    (DUE + 1, retry_prefix)
                } else {
                    (0, 0)
                },
            ];
            thread::scope(|scope| {
                let server = scope.spawn(|| {
                    let coordinator = thread::current().id();
                    multi_peer::run_with_clock(
                        listener,
                        compression,
                        &authorized,
                        &mut ReadyReport {
                            app: &mut app,
                            observations,
                            releases,
                            ordinary_owner_replies,
                        },
                        &stop,
                        || {
                            if thread::current().id() == coordinator {
                                samples.fetch_add(1, Ordering::Release);
                            }
                            elapsed.load(Ordering::Acquire)
                        },
                    )
                });
                let step = |ready: &[PeerIdentity]| {
                    elapsed.fetch_add(u64::from(FRAME_MILLIS), Ordering::AcqRel);
                    let actual: Vec<_> = observed
                        .recv_timeout(TIMEOUT)
                        .unwrap()
                        .into_iter()
                        .map(|peer| peer.identity)
                        .collect();
                    assert_eq!(actual, ready);
                };
                let join = |name, unit, position| {
                    let (mut peer, assigned) = begin_hosted_assignment(
                        address,
                        compression,
                        name,
                        unit,
                        Some(AUTHORED_ACT),
                        |_| {},
                    );
                    expect_room_visibility(&mut peer, FIRST_ROOM.tile, true);
                    expect_reassign(&mut peer, assigned, position);
                    catalogue_fence(&mut peer);
                    peer
                };
                let mut sibling = join(NAME, 1, PRIMARY_ENTRY);
                let target = samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while samples.load(Ordering::Acquire) < target {
                    assert!(Instant::now() < deadline);
                    thread::yield_now();
                }
                step(&[]);
                assert_eq!(receive_frame(&mut sibling), [0x04]);
                catalogue_fence(&mut sibling);
                step(&[PRIMARY_CHARACTER]);
                assert_eq!(
                    receive_frame(&mut sibling),
                    [0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1]
                );
                assert_eq!(
                    receive(&mut sibling),
                    ServerMessage::StatWord(s2c::StatWord {
                        stat: OWNER_LIFE_STAT,
                        value: 0x0200,
                    })
                );
                for _ in 3..DUE - 1 {
                    step(&[PRIMARY_CHARACTER]);
                }

                let mut owner = join(PEER_NAME, 2, OWNER_ENTRY);
                step(&[PRIMARY_CHARACTER]);
                assert_eq!(receive_frame(&mut owner), [0x04]);
                let out_of_range = walk_to([u16::MAX, 118]);
                owner.write_all(&out_of_range.encode()).unwrap();
                catalogue_fence(&mut owner);
                sibling.write_all(&[0x06, 1, 0, 0, 0, 37, 0, 0, 0]).unwrap();
                catalogue_fence(&mut sibling);
                let both = [PRIMARY_CHARACTER, SECONDARY_CHARACTER];
                step(&both);
                let read_prefix = |owner: &mut Inbound<TcpStream>, count| {
                    for _ in 0..count {
                        assert_eq!(receive_frame(owner), [0x5f, 0x44, 0x33, 0x22, 0x11]);
                    }
                    expect_reassign(owner, 2, OWNER_ENTRY);
                };
                read_prefix(&mut owner, prefix);
                let act = [0x53, 4, 0, 0, 0, 2, 1, 0, 0, 0];
                assert_eq!(receive_frame(&mut owner), act);
                expect_peer_assignment(&mut owner, 1, NAME, PRIMARY_ENTRY);
                assert_eq!(receive_frame(&mut owner), GROUND);

                assert_eq!(receive_frame(&mut sibling), act);
                expect_peer_assignment(&mut sibling, 2, PEER_NAME, OWNER_ENTRY);
                assert_eq!(
                    receive(&mut sibling),
                    ServerMessage::NpcState(s2c::NpcState {
                        unit_id: 37,
                        message: 9,
                        x: 88,
                        y: 117,
                        life: 40,
                        hit_class: 0,
                    })
                );
                assert_eq!(receive_frame(&mut sibling), GROUND);
                catalogue_fence(&mut sibling);

                if available == 1 {
                    // There was no premature AC, partial pair or consumed GUID.
                    catalogue_fence(&mut owner);
                    owner.write_all(&out_of_range.encode()).unwrap();
                    catalogue_fence(&mut owner);
                    step(&both);
                    read_prefix(&mut owner, retry_prefix);
                }
                // The exact-two-slot case publishes in the saturated first
                // frame, and the one-slot case publishes once on retry as ID 1.
                expect_companion_pair(&mut owner, 1);

                for peer in [&mut sibling, &mut owner] {
                    send(
                        peer,
                        ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }),
                    );
                    catalogue_fence(peer);
                }
                step(&both);
                for peer in [&mut sibling, &mut owner] {
                    assert_eq!(
                        receive(peer),
                        ServerMessage::Motion(ServerMotion::Pong { module: 0 })
                    );
                    catalogue_fence(peer);
                }
                stop.request_stop();
                server.join().unwrap().unwrap();
            });
        }
    }
}
