use std::io::Read;

use d2_gs::d2gs_compression::CLIENT_INFLATE_LIMIT;

use super::*;

const FIRST_PUBLICATION: u32 = 2;
const ACTIVATE_AT: u32 = 27;
const A_ENTRY: [u16; 2] = [89, 117];
const B_OUTSIDE: [u16; 2] = [100, 118];
const B_INSIDE: [u16; 2] = [99, 118];
const RESIDENT_GUID: u32 = 0x1122_3344;
const ASSIGN: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 93, 0, 117, 0, 128, 14, 1,
];
const REMOVE: [u8; 6] = [0x0a, 1, 0x44, 0x33, 0x22, 0x11];
const REVEAL: [u8; 6] = [0x07, 18, 0, 23, 0, 1];
const CORRECTION: [u8; 11] = [0x15, 0, 1, 0, 0, 0, 89, 0, 117, 0, 1];
const PONG: [u8; 33] = {
    let mut bytes = [0; 33];
    bytes[0] = 0x8f;
    bytes
};

#[test]
fn paired_resident_deferred_state_drains_before_expiry_when_new_viewer_enters() {
    let data = authored_partition_archives([4, 1]);
    let paths = ["owner.d2s", "sibling.d2s"].map(|name| data.path().join(name));
    let saves = [save(), saved_character(PEER_NAME)];
    for (path, bytes) in paths.iter().zip(&saves) {
        fs::write(path, bytes).unwrap();
    }
    let partition = [0, 1, 2, 3].map(|x| [x..x + 1, 0..1]);

    for compression in [Compression::Raw, Compression::Huffman] {
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
        room.crop = [0..4, 0..1];
        room.entry = A_ENTRY.map(i64::from);
        let (authorized, mut application) = PairedCharacterAdmission::open_with_prepared_resident(
            paths.each_ref().map(|path| path.as_path()),
            HASH,
            TOKEN,
            &mut archives,
            room,
            B_OUTSIDE.map(i64::from),
            Some(&partition),
            PreparedResidentSpec {
                position: [93, 117],
                unit_id: NonZeroU32::new(RESIDENT_GUID).unwrap(),
                class_id: 0x1234,
                lifetime: NonZeroU64::new(u64::from(ACTIVATE_AT + 1 - FIRST_PUBLICATION)).unwrap(),
                timed_state: Some(PreparedResidentStateSpec {
                    state: 42,
                    activate_after: NonZeroU64::new(u64::from(ACTIVATE_AT - FIRST_PUBLICATION))
                        .unwrap(),
                    duration: NonZeroU64::MIN,
                }),
                state_stat: Some(RESIDENT_STATE_STAT),
                prompt: None,
            },
        )
        .unwrap();
        exercise_host(compression, &authorized, &mut application);
        assert_eq!(paired_positions(&application), [None, None]);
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
                &mut ExpiryObserver {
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
        let join = |name, id, position, rooms: &[u16]| {
            let (mut owner, assigned) =
                begin_hosted_assignment(address, compression, name, id, Some(AUTHORED_ACT), |_| {});
            for &x in rooms {
                expect_room_visibility(&mut owner, [x, 23], true);
            }
            expect_reassign(&mut owner, assigned, position);
            catalogue_fence(&mut owner);
            owner
        };
        // A sees room 18 from room 17. B first sees room 18 when it walks
        // from room 20 into room 19. The owners never see each other.
        let mut a = join(NAME, 1, A_ENTRY, &[17, 18]);
        let mut b = join(PEER_NAME, 2, B_OUTSIDE, &[19, 20]);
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
        let finish = |frame, remaining, packets: [&[&[u8]]; 2]| {
            release.send(()).unwrap();
            let report: FrameReport = observed.recv_timeout(TIMEOUT).unwrap();
            assert_eq!((report.frame, report.remaining), (frame, remaining));
            if frame >= FIRST_PUBLICATION {
                let b_position = if frame <= ACTIVATE_AT {
                    B_OUTSIDE
                } else {
                    B_INSIDE
                };
                assert_eq!(report.positions, [Some(A_ENTRY), Some(b_position)]);
            }
            for (seat, (actual, expected)) in report.packets.iter().zip(packets).enumerate() {
                let actual = actual.iter().map(Vec::as_slice).collect::<Vec<_>>();
                assert_eq!(actual.as_slice(), expected, "frame {frame}, seat {seat}");
            }
        };
        let full = Some(MAX_PAIRED_FRAME_REPLIES);
        let quiet: [&[&[u8]]; 2] = [&[], &[]];

        start(1, normal_time(1));
        finish(1, [None, None], quiet);
        for owner in [&mut a, &mut b] {
            expect_group(owner, &[&[0x04]]);
            catalogue_fence(owner);
        }
        start(FIRST_PUBLICATION, normal_time(FIRST_PUBLICATION));
        finish(FIRST_PUBLICATION, [full; 2], [&[&ASSIGN], &[]]);
        expect_group(&mut a, &[&ASSIGN]);

        // Leave the coordinate stamp untouched until invalid input produces a correction.
        for frame in FIRST_PUBLICATION + 1..ACTIVATE_AT - 1 {
            start(frame, normal_time(frame));
            finish(frame, [full; 2], quiet);
        }

        // Dispatch frame F-1 at the later time. F and F+1 are accepted catch-up
        // frames at this same sample, with the normal Pong window still closed.
        let frozen = normal_time(ACTIVATE_AT + 1);
        start(ACTIVATE_AT - 1, normal_time(ACTIVATE_AT - 1));
        elapsed.store(frozen, Ordering::Release);
        finish(ACTIVATE_AT - 1, [full; 2], quiet);

        start(ACTIVATE_AT, frozen);
        let ping = || ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 });
        send(&mut a, ping());
        send(&mut a, walk_to([500, 117]));
        catalogue_fence(&mut a);
        finish(
            ACTIVATE_AT,
            [Some(MAX_PAIRED_FRAME_REPLIES - 1), full],
            [&[&RESIDENT_STATE_WITH_STAT], &[]],
        );

        start(ACTIVATE_AT + 1, frozen);
        catalogue_fence(&mut a);
        send(&mut b, walk_to(B_INSIDE));
        catalogue_fence(&mut b);
        // The F+1 budget witnesses that A's correction and A8 are both deferred.
        // On B the only output is the reveal, even though its step enters view.
        finish(
            ACTIVATE_AT + 1,
            [Some(MAX_PAIRED_FRAME_REPLIES - 2), full],
            [&[&REMOVE], &[&REVEAL]],
        );

        start(ACTIVATE_AT + 2, frozen + u64::from(FRAME_MILLIS));
        expect_group(&mut b, &[&REVEAL]);
        catalogue_fence(&mut a);
        // The first reply can come from an already pending socket poll.
        // Another round trip forces the writer to check for queued output.
        catalogue_fence(&mut a);
        catalogue_fence(&mut b);
        finish(ACTIVATE_AT + 2, [full; 2], quiet);
        expect_group(&mut a, &[&PONG]);
        expect_group(&mut a, &[&CORRECTION, &RESIDENT_STATE_WITH_STAT, &REMOVE]);

        start(ACTIVATE_AT + 3, frozen + 2 * u64::from(FRAME_MILLIS));
        for owner in [&mut a, &mut b] {
            send(owner, ping());
            catalogue_fence(owner);
        }
        assert_eq!([a.dropped_frames(), b.dropped_frames()], [0, 0]);
        // Switch to the underlying sockets before releasing the frame so
        // the decoder cannot prefetch the raw shutdown broadcast.
        let mut owners = [a.into_inner(), b.into_inner()];
        let (pong_wire, shutdown_wire): (&[u8], &[u8]) = match compression {
            Compression::Raw => (&PONG, &[0xb0, 0x06, 0xb0]),
            Compression::Huffman => (
                &[0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0],
                &[0x03, 0x20, 0x80, 0x02, 0x42, 0xb0],
            ),
        };
        finish(ACTIVATE_AT + 3, [full; 2], quiet);
        for owner in &mut owners {
            expect_wire(owner, pong_wire);
        }

        stop.request_stop();
        for owner in &mut owners {
            expect_wire(owner, shutdown_wire);
            assert_eq!(owner.read(&mut [0]).unwrap(), 0);
        }
        server.join().unwrap().unwrap();
    });
}

#[track_caller]
fn expect_wire(peer: &mut TcpStream, expected: &[u8]) {
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).unwrap();
    assert_eq!(actual, expected);
}

#[track_caller]
fn expect_group(peer: &mut Inbound<TcpStream>, packets: &[&[u8]]) {
    let mut bytes = [0; CLIENT_INFLATE_LIMIT];
    let expected_len: usize = packets.iter().map(|packet| packet.len()).sum();
    let received = if peer.is_compressed() {
        let before = peer.frames();
        let received = peer.read(&mut bytes).unwrap();
        assert_eq!(peer.frames() - before, 1);
        received
    } else {
        peer.read_exact(&mut bytes[..expected_len]).unwrap();
        expected_len
    };
    assert_eq!(received, expected_len);

    let mut unread = &bytes[..received];
    for expected in packets {
        let len = expected.len();
        assert_eq!(s2c_frame_len(unread), FrameLen::Complete(len));
        let (packet, remaining) = unread.split_at(len);
        assert_eq!(packet, *expected);
        assert_eq!(ServerMessage::decode(packet).unwrap().opcode(), expected[0]);
        unread = remaining;
    }
    assert!(unread.is_empty());
}

struct FrameReport {
    frame: u32,
    remaining: [Option<usize>; 2],
    positions: [Option<[u16; 2]>; 2],
    packets: [Vec<Vec<u8>>; 2],
}

struct ExpiryObserver<'a> {
    application: &'a mut PairedCharacterAdmission,
    started: mpsc::Sender<u32>,
    proceed: mpsc::Receiver<()>,
    reports: mpsc::Sender<FrameReport>,
}

impl MultiPeerApplication for ExpiryObserver<'_> {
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
        let ready: Vec<_> = peers.collect();
        let mut remaining_by_seat = [None; 2];
        for peer in &ready {
            remaining_by_seat[character_slot_index(peer.identity).unwrap()] =
                Some(remaining(peer.connection));
        }
        let replies = self.application.observe_ready_peers_with_budget(
            frame,
            &mut ready.iter().copied(),
            remaining,
        );
        let mut packets = [Vec::new(), Vec::new()];
        for reply in &replies {
            let peer = ready
                .iter()
                .find(|peer| peer.connection == reply.to)
                .unwrap();
            packets[character_slot_index(peer.identity).unwrap()].push(reply.message.encode());
        }
        self.reports
            .send(FrameReport {
                frame,
                remaining: remaining_by_seat,
                positions: paired_positions(self.application)
                    .map(|owner| owner.map(|(_, _, position)| position)),
                packets,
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
