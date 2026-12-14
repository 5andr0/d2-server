use std::io::{Read, Write};

use d2_gs::d2gs_compression::CLIENT_INFLATE_LIMIT;

use super::{
    companion_tests::{NAME_INDEX, SAVED_TYPE, SEED, save_with_companion},
    *,
};
use crate::preset_resources::fixtures::authored_character_archives_with_loot;

const FIRST_PUBLICATION: u32 = 2;
const DEFER_AT: u32 = 27;
const CORRECTIONS: usize = MAX_PAIRED_FRAME_REPLIES - 4;
const ENTRY: [u16; 2] = [89, 117];
const RESIDENT_GUID: u32 = 0x1122_3344;
const LATCH_GUID: u32 = 0x1122_3345;
const SOUND: u16 = 0x2345;
const LATCH_ASSIGN: [u8; 14] = [
    0x51, 2, 0x45, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 118, 0, 0, 0,
];
const RESIDENT_ASSIGN: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
];
const COMPANION_ASSIGN: [u8; 14] = [0xac, 1, 0, 0, 0, 0x34, 0x12, 89, 0, 118, 0, 128, 14, 1];
const LATCH_SOUND: [u8; 8] = [0x2c, 2, 0x45, 0x33, 0x22, 0x11, 0x45, 0x23];
const CORRECTION: [u8; 11] = [0x15, 0, 1, 0, 0, 0, 89, 0, 117, 0, 1];
const RESIDENT_REMOVE: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];

#[test]
fn paired_resident_and_latch_drop_only_optional_output_behind_pong_and_corrections() {
    let dir = authored_character_archives_with_loot(true);
    let paths = ["owner.d2s", "sibling.d2s"].map(|name| dir.path().join(name));
    let saves = [
        save_with_companion(NAME, [SEED, 1], NAME_INDEX, false),
        save_with_companion(PEER_NAME, [0, 0], 0, false),
    ];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
        let room = AuthoredRoom {
            entry: ENTRY,
            single_room_neighborhood: true,
            ..FIRST_ROOM
        };
        let (authorized, mut application) = PairedCharacterAdmission::open_prepared(
            paths.each_ref().map(|path| path.as_path()),
            HASH,
            TOKEN,
            &mut archives,
            room.spec(Some(AUTHORED_ACT)),
            PEER_ROOM.entry.map(i64::from),
            None,
            Some(PreparedPairedEncounter::Resident(PreparedResidentSpec {
                position: [88, 117],
                unit_id: NonZeroU32::new(RESIDENT_GUID).unwrap(),
                class_id: 0x1234,
                lifetime: NonZeroU64::new(u64::from(DEFER_AT + 1 - FIRST_PUBLICATION)).unwrap(),
                timed_state: None,
                state_stat: None,
                prompt: None,
            })),
            Some(PreparedRoomLatchSpec {
                position: [88, 118],
                unit_id: NonZeroU32::new(LATCH_GUID).unwrap(),
                class_id: 0x1234,
                open_after: NonZeroU64::new(64).unwrap(),
                animation_frames: 2,
            }),
        )
        .unwrap();
        application
            .configure_prepared_resident_interaction(1)
            .unwrap();
        application
            .configure_latch_sound(
                NonZeroU64::new(u64::from(DEFER_AT - FIRST_PUBLICATION)).unwrap(),
                SOUND,
            )
            .unwrap();
        application
            .configure_prepared_companion(PreparedCompanionSpec {
                owner: PRIMARY_CHARACTER,
                seed: SEED,
                name_index: NAME_INDEX,
                saved_type: SAVED_TYPE,
                class_id: 0x1234,
                position: [89, 118],
                string_id: 0x4567,
            })
            .unwrap();

        exercise_host(compression, &authorized, &mut application);
        for (path, bytes) in paths.iter().zip(&saves) {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
    }
}

fn exercise_host(
    compression: Compression,
    authorized: &[AuthorizedPeer; 2],
    application: &mut PairedCharacterAdmission,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let elapsed = AtomicU64::new(0);
    let samples = AtomicU64::new(0);
    let (started, entering) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let (reports, observed) = mpsc::channel();
    let normal_time = |frame| u64::from(frame) * u64::from(FRAME_MILLIS);

    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let frame_owner = thread::current().id();
            multi_peer::run_with_clock(
                listener,
                compression,
                authorized,
                &mut DeferralObserver {
                    application,
                    started,
                    proceed,
                    reports,
                },
                &stop,
                || {
                    let now = elapsed.load(Ordering::Acquire);
                    if thread::current().id() == frame_owner {
                        samples.fetch_add(1, Ordering::Release);
                    }
                    now
                },
            )
        });

        let (mut owner, id) =
            begin_hosted_assignment(address, compression, NAME, 1, Some(AUTHORED_ACT), |_| {});
        expect_room_visibility(&mut owner, FIRST_ROOM.tile, true);
        expect_reassign(&mut owner, id, ENTRY);
        catalogue_fence(&mut owner);
        let sample_target = samples.load(Ordering::Acquire) + 3;
        let deadline = Instant::now() + TIMEOUT;
        while samples.load(Ordering::Acquire) < sample_target {
            assert!(
                Instant::now() < deadline,
                "host did not anchor its active clock"
            );
            thread::yield_now();
        }

        let start = |frame, now| {
            elapsed.store(now, Ordering::Release);
            assert_eq!(entering.recv_timeout(TIMEOUT).unwrap(), frame);
        };
        let finish = |frame, budget, packets: &[&[u8]]| {
            release.send(()).unwrap();
            let report: FrameReport = observed.recv_timeout(TIMEOUT).unwrap();
            assert_eq!((report.frame, report.budget), (frame, budget));
            let actual: Vec<_> = report.packets.iter().map(Vec::as_slice).collect();
            assert_eq!(actual, packets, "frame {frame}");
        };
        let full = Some(MAX_PAIRED_FRAME_REPLIES);

        start(1, normal_time(1));
        finish(1, None, &[]);
        expect_group(&mut owner, &[0x04]);
        catalogue_fence(&mut owner);
        start(FIRST_PUBLICATION, normal_time(FIRST_PUBLICATION));
        finish(FIRST_PUBLICATION, full, &[&LATCH_ASSIGN, &RESIDENT_ASSIGN]);
        expect_group(&mut owner, &[LATCH_ASSIGN, RESIDENT_ASSIGN].concat());

        // Coordinate rejection emits a correction only after 25 frames without
        // a valid coordinate stamp. Keep the assigned owner and world stationary.
        for frame in FIRST_PUBLICATION + 1..DEFER_AT - 1 {
            start(frame, normal_time(frame));
            finish(frame, full, &[]);
        }

        // A slow frame samples the later time at dispatch. The host then
        // accepts two catch-up frames at that same sample, with dispatch closed.
        let frozen = normal_time(DEFER_AT + 1);
        start(DEFER_AT - 1, normal_time(DEFER_AT - 1));
        elapsed.store(frozen, Ordering::Release);
        finish(DEFER_AT - 1, full, &[]);
        start(DEFER_AT, frozen);

        let interact = ClientMessage::Interact(c2s::Interact {
            unit_type: 1,
            unit_id: RESIDENT_GUID,
        })
        .encode();
        assert_eq!(interact, [0x13, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 });
        let invalid_walk = walk_to([500, 117]);
        let mut inputs = ping.encode();
        inputs.extend(invalid_walk.encode().repeat(CORRECTIONS));
        inputs.extend(interact);
        owner.write_all(&inputs).unwrap();
        // This direct catalogue reply fences the reader's earlier inputs while
        // the frame owner is still paused before collection.
        catalogue_fence(&mut owner);

        let mut resident_info = [0; 40];
        resident_info[..6].copy_from_slice(&[0x27, 1, 0x44, 0x33, 0x22, 0x11]);
        let mut companion_info = [0; 40];
        companion_info[..12].copy_from_slice(&[0x27, 1, 1, 0, 0, 0, 1, 0, 3, 0, 0x67, 0x45]);
        finish(
            DEFER_AT,
            Some(4),
            &[
                &COMPANION_ASSIGN,
                &companion_info,
                &LATCH_SOUND,
                &resident_info,
            ],
        );

        start(DEFER_AT + 1, frozen);
        send(&mut owner, invalid_walk);
        catalogue_fence(&mut owner);
        // Of the 128 slots, 126 are still deferred. This correction leaves
        // exactly one slot for the authored resident's established removal.
        finish(DEFER_AT + 1, Some(1), &[&RESIDENT_REMOVE]);

        let mut pong = [0; 33];
        pong[0] = 0x8f;
        start(DEFER_AT + 2, frozen + u64::from(FRAME_MILLIS));
        finish(DEFER_AT + 2, full, &[]);
        expect_group(&mut owner, &pong);
        // The 512-byte writer group limit admits 46 whole corrections per block.
        const CORRECTIONS_PER_GROUP: usize = 512 / CORRECTION.len();
        let full_group = CORRECTION.repeat(CORRECTIONS_PER_GROUP);
        expect_group(&mut owner, &full_group);
        expect_group(&mut owner, &full_group);
        let mut tail = CORRECTION.repeat(CORRECTIONS - 2 * CORRECTIONS_PER_GROUP);
        tail.extend(COMPANION_ASSIGN);
        tail.extend(companion_info);
        tail.extend(CORRECTION);
        tail.extend(RESIDENT_REMOVE);
        expect_group(&mut owner, &tail);

        // A later queued Pong fences the drained FIFO in both transports.
        send(&mut owner, ping);
        catalogue_fence(&mut owner);
        start(DEFER_AT + 3, frozen + 2 * u64::from(FRAME_MILLIS));
        finish(DEFER_AT + 3, full, &[]);
        expect_group(&mut owner, &pong);
        assert_eq!(owner.dropped_frames(), 0);

        stop.request_stop();
        server.join().unwrap().unwrap();
    });
}

#[track_caller]
fn expect_group(peer: &mut Inbound<TcpStream>, expected: &[u8]) {
    if peer.is_compressed() {
        let before = peer.frames();
        let mut bytes = [0; CLIENT_INFLATE_LIMIT];
        let count = peer.read(&mut bytes).unwrap();
        assert_eq!(peer.frames() - before, 1);
        assert_eq!(&bytes[..count], expected);
    } else {
        let mut bytes = vec![0; expected.len()];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, expected);
    }
}

struct FrameReport {
    frame: u32,
    budget: Option<usize>,
    packets: Vec<Vec<u8>>,
}

struct DeferralObserver<'a> {
    application: &'a mut PairedCharacterAdmission,
    started: mpsc::Sender<u32>,
    proceed: mpsc::Receiver<()>,
    reports: mpsc::Sender<FrameReport>,
}

impl MultiPeerApplication for DeferralObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.application.game_flags(peer)
    }

    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.application.load(peer)
    }

    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.application.owner_ready_for_load_complete(peer)
    }

    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.application.frame_started(frame, peers);
        self.started.send(frame).unwrap();
        self.proceed.recv_timeout(TIMEOUT).unwrap();
    }

    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.application.advance(frame, inputs)
    }

    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        self.application
            .admit_ready_owner_command(peer, frame, command)
    }

    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.application
            .advance_bound_ready_owner(peer, frame, walks);
    }

    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let owner = peers.next();
        assert!(peers.next().is_none());
        assert!(owner.is_none_or(|peer| peer.identity == PRIMARY_CHARACTER));
        let budget = owner.map(|peer| remaining(peer.connection));
        // Reserve the companion publication for the target frame without
        // injecting any messages or changing the host's own accounting.
        let replies = self.application.observe_ready_peers_with_budget(
            frame,
            &mut owner.into_iter(),
            &|connection| {
                let budget = remaining(connection);
                if frame < DEFER_AT {
                    budget.min(1)
                } else {
                    budget
                }
            },
        );
        assert!(
            replies
                .iter()
                .all(|reply| owner.is_some_and(|peer| reply.to == peer.connection))
        );
        self.reports
            .send(FrameReport {
                frame,
                budget,
                packets: replies.iter().map(|reply| reply.message.encode()).collect(),
            })
            .unwrap();
        replies
    }

    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.application.can_defer_ready_observation(message)
    }

    fn queue_active_pongs(&self, peer: Peer) -> bool {
        self.application.queue_active_pongs(peer)
    }

    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.application.fixed_peer_departed(peer, cause);
    }

    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.application.save(peer)
    }
}
