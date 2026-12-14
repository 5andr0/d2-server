use super::*;

const NPC: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
];
const PROMPT: [u8; 6] = [0x8a, 1, 0x44, 0x33, 0x22, 0x11];
const CLOSE: [u16; 2] = [89, 117];
// From (88,117), a width of two leaves offsets (13,5) and (13,6), giving distances 15 and 16.
const BOUNDARY: [u16; 2] = [103, 124];
const OUTSIDE: [u16; 2] = [103, 125];
const NAMES: [&str; 2] = [NAME, PEER_NAME];

#[test]
fn cli_rejects_missing_bootstrap_wrong_class_and_competing_prompt() {
    use std::ffi::OsString;
    let (dir, _, _) = fixture([0, 1], BOUNDARY);
    let common = "--game-hash 1256 --game-token 23 --prepared-room 4 0 0 4 3 17 23 89 117 128 --prepared-peer-entry 103 124 --prepared-act 2166572391 4275878552 3 61 1 --prepared-neighborhood single-room --listen 127.0.0.1:0 --exit-after 1";
    let profile = "quest prompt requires pre-admission quest bootstrap and one Act I town resident of class 4660 without another prompt";
    for (class, options, expected) in [
        (
            "4660",
            "--prepared-quest-prompt 2",
            "--prepared-quest-prompt requires a prepared resident and --authored-quest-bootstrap",
        ),
        (
            "4661",
            "--prepared-quest-prompt 2 --authored-quest-bootstrap",
            profile,
        ),
        (
            "4660",
            "--authored-quest-bootstrap --prepared-resident-prompt 2 15 --prepared-quest-prompt 2",
            profile,
        ),
    ] {
        let mut args: Vec<OsString> = common
            .split_ascii_whitespace()
            .map(OsString::from)
            .collect();
        for (flag, path) in [
            ("--data-dir", dir.path().to_owned()),
            ("--save", dir.path().join(format!("{NAME}.d2s"))),
            ("--peer-save", dir.path().join(format!("{PEER_NAME}.d2s"))),
        ] {
            args.extend([OsString::from(flag), path.into_os_string()]);
        }
        args.extend(
            [
                "--prepared-encounter",
                "resident",
                "88",
                "117",
                "287454020",
                class,
                "128",
            ]
            .into_iter()
            .map(OsString::from),
        );
        args.extend(options.split_ascii_whitespace().map(OsString::from));
        assert_eq!(
            crate::serve::serve_application("serve-character", args.into_iter())
                .unwrap_err()
                .to_string(),
            expected
        );
    }
}

fn fixture(
    words: [u16; 2],
    second: [u16; 2],
) -> (
    tempfile::TempDir,
    [AuthorizedPeer; 2],
    PairedCharacterAdmission,
) {
    let dir = authored_partition_archives([4, 3]);
    let paths = NAMES.map(|name| dir.path().join(format!("{name}.d2s")));
    for seat in 0..2 {
        let mut bytes = saved_character(NAMES[seat]);
        bytes[363..365].copy_from_slice(&words[seat].to_le_bytes());
        update_checksum(&mut bytes);
        fs::write(&paths[seat], bytes).unwrap();
    }
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.crop = [0..4, 0..3];
    room.single_room_neighborhood = true;
    room.entry = CLOSE.map(i64::from);
    let (auth, mut app) = PairedCharacterAdmission::open_with_prepared_resident(
        [&paths[0], &paths[1]],
        HASH,
        TOKEN,
        &mut archives,
        room,
        second.map(i64::from),
        None,
        PreparedResidentSpec {
            position: [88, 117],
            unit_id: NonZeroU32::new(0x1122_3344).unwrap(),
            class_id: 0x1234,
            lifetime: NonZeroU64::new(128).unwrap(),
            timed_state: None,
            state_stat: None,
            prompt: None,
        },
    )
    .unwrap();
    app.enable_authored_quest_bootstrap().unwrap();
    app.configure_prepared_quest_prompt(2).unwrap();
    (dir, auth, app)
}

fn admit_socket(
    address: SocketAddr,
    compression: Compression,
    seat: usize,
    word: u16,
) -> Inbound<TcpStream> {
    let mut peer = begin_hosted_logon(address, compression, NAMES[seat]);
    send(&mut peer, ClientMessage::JoinAct(c2s::JoinAct {}));
    for opcode in [0x59, 0xaa, 0x76, 0x94] {
        assert_eq!(receive_frame(&mut peer)[0], opcode);
    }
    // Primary joined first, with empty flags. Check both the published game and each private bank.
    assert_eq!(receive_frame(&mut peer), [vec![0x5e], vec![1; 37]].concat());
    let mut private = vec![0; 103];
    private[..2].copy_from_slice(&[0x28, 6]);
    private[25..27].copy_from_slice(&word.to_le_bytes());
    assert_eq!(receive_frame(&mut peer), private);
    assert_eq!(receive_frame(&mut peer), [vec![0x29], vec![0; 96]].concat());
    for opcode in [0x0b, 0x5f, 0x7b] {
        assert_eq!(receive_frame(&mut peer)[0], opcode);
    }
    expect_act_setup(&mut peer, AUTHORED_ACT);
    expect_room_visibility(&mut peer, FIRST_ROOM.tile, true);
    expect_reassign(&mut peer, (seat + 1) as u32, [CLOSE, BOUNDARY][seat]);
    peer
}

// Append a test-only marker after the real observer replies on each ready writer's FIFO.
// The marker gives a bounded end to an otherwise empty socket read without client traffic.
struct Observed<'a> {
    app: &'a mut PairedCharacterAdmission,
    frames: mpsc::Sender<(u32, [bool; 2])>,
}

impl MultiPeerApplication for Observed<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }
    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }
    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        assert!(inputs.is_empty(), "both clients stay idle after JoinAct");
        self.app.advance(frame, inputs)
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
        let peers: Vec<_> = peers.collect();
        let mut replies =
            self.app
                .observe_ready_peers_with_budget(frame, &mut peers.iter().copied(), remaining);
        let mut ready = [false; 2];
        for peer in peers {
            ready[character_slot_index(peer.identity).unwrap()] = true;
            replies.push(PeerReply {
                to: peer.connection,
                message: ServerMessage::GoldSmall(s2c::GoldSmall {
                    amount: u8::try_from(frame).unwrap(),
                }),
            });
        }
        self.frames.send((frame, ready)).unwrap();
        replies
    }
    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(message)
    }
    fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<mpsc::Sender<()>> {
        self.app.ready_output_receipt(peer, messages)
    }
    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
    }
}

#[test]
fn idle_qualified_secondary_receives_one_prompt_over_raw_and_huffman() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let (_data, authorized, mut app) = fixture([0, 1], BOUNDARY);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let elapsed = AtomicU64::new(0);
        let samples = AtomicU64::new(0);
        let (frames, observations) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = Observed {
                    app: &mut app,
                    frames,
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
                            samples.fetch_add(1, Ordering::Release);
                        }
                        now
                    },
                )
            });
            let mut peers = [
                admit_socket(address, compression, 0, 0),
                admit_socket(address, compression, 1, 1),
            ];
            let mut first_assignment = None;
            let mut assigned = [false; 2];
            let mut foreign_seen = [false; 2];
            for frame in 1..=12_u32 {
                // Let the active interval establish its origin and writers finish the previous job.
                let after = samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while samples.load(Ordering::Acquire) < after {
                    assert!(Instant::now() < deadline);
                    thread::yield_now();
                }
                elapsed.store(
                    u64::from(frame) * u64::from(FRAME_MILLIS),
                    Ordering::Release,
                );
                let (accepted, ready) = observations.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(accepted, frame);
                for (seat, peer) in peers.iter_mut().enumerate() {
                    if frame == 1 {
                        assert_eq!(receive_frame(peer), [0x04]);
                    }
                    if !ready[seat] {
                        continue;
                    }
                    let before = peer.frames();
                    let mut prompts = Vec::new();
                    loop {
                        let bytes = receive_frame(peer);
                        if bytes == [0x19, frame as u8] {
                            break;
                        }
                        match bytes[0] {
                            0xac => {
                                assert_eq!(bytes, NPC);
                                assert!(!std::mem::replace(&mut assigned[seat], true));
                                first_assignment.get_or_insert(frame);
                            }
                            0x59 => {
                                let other = 1 - seat;
                                let ServerMessage::CreatePlayer(owner) =
                                    ServerMessage::decode(&bytes).unwrap()
                                else {
                                    unreachable!()
                                };
                                assert_eq!(owner.unit_id, (other + 1) as u32);
                                assert_eq!([owner.x, owner.y], [CLOSE, BOUNDARY][other]);
                                assert!(!std::mem::replace(&mut foreign_seen[seat], true));
                            }
                            0x8a => prompts.push(bytes),
                            opcode => {
                                panic!("unexpected {opcode:#x} on frame {frame}, seat {seat}")
                            }
                        }
                    }
                    if seat == 1 && first_assignment.is_some_and(|f| frame == f + 2) {
                        assert_eq!(prompts, [PROMPT.to_vec()]);
                        assert_eq!(
                            ServerMessage::decode(&prompts[0]).unwrap(),
                            ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract {
                                unit_type: 1,
                                unit_id: 0x1122_3344
                            })
                        );
                    } else {
                        assert!(prompts.is_empty(), "frame {frame}, seat {seat}");
                    }
                    assert_eq!(
                        peer.frames() - before,
                        usize::from(compression == Compression::Huffman)
                    );
                    assert_eq!(peer.dropped_frames(), 0);
                }
                if let Some(first) = first_assignment {
                    if frame >= first + 1 {
                        assert_eq!(ready, [true; 2]);
                        assert_eq!(assigned, [true; 2]);
                    }
                    if frame == first + 4 {
                        break;
                    }
                }
            }
            assert!(first_assignment.is_some_and(|f| f + 4 <= 12));
            assert_eq!(foreign_seen, [true; 2]);
            stop.request_stop();
            server.join().unwrap().unwrap();
        });
    }
}

const CLIENTS: [Peer; 2] = [
    Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(41),
    },
    Peer {
        identity: SECONDARY_CHARACTER,
        connection: ConnectionId(73),
    },
];

fn admit_app(app: &mut PairedCharacterAdmission, peer: Peer) {
    assert!(matches!(
        app.load(peer).unwrap(),
        ApplicationLoad::ReadyGrouped(_) | ApplicationLoad::ReadyQueued(_)
    ));
    assert!(app.owner_ready_for_load_complete(peer));
}

fn begin_idle_frame(app: &mut PairedCharacterAdmission, frame: u32, peers: &[Peer; 2]) {
    app.frame_started(frame, &mut peers.iter().copied());
    assert!(app.advance(frame, &[]).unwrap().is_empty());
    for peer in peers {
        app.advance_bound_ready_owner(*peer, frame, &[]);
    }
}

fn observed(app: &mut PairedCharacterAdmission, frame: u32, peers: &[Peer; 2]) -> Vec<PeerReply> {
    app.observe_ready_peers_with_budget(frame, &mut peers.iter().copied(), &|_| {
        MAX_PAIRED_FRAME_REPLIES
    })
}

fn prompt_addresses(replies: &[PeerReply]) -> Vec<ConnectionId> {
    replies
        .iter()
        .filter(|reply| reply.message.opcode() == 0x8a)
        .map(|reply| {
            assert_eq!(reply.message.encode(), PROMPT);
            reply.to
        })
        .collect()
}

#[test]
fn returning_owner_range_and_room_order_controls() {
    // Both owners subscribe to the same room. With two qualifying owners and no defined ordering,
    // leave the choice unresolved.
    for (words, position, recipient) in [
        ([1, 0], BOUNDARY, Some(CLIENTS[0].connection)),
        ([0, 1], BOUNDARY, Some(CLIENTS[1].connection)),
        ([0, 0], BOUNDARY, None),
        ([0, 1], OUTSIDE, None),
        ([1, 1], BOUNDARY, None),
        ([0, 0x2001], BOUNDARY, None), // Accepted outside the supported selection range.
    ] {
        let (_data, _, mut app) = fixture(words, position);
        for p in CLIENTS {
            admit_app(&mut app, p);
        }
        for frame in 30..=34 {
            begin_idle_frame(&mut app, frame, &CLIENTS);
            let output = observed(&mut app, frame, &CLIENTS);
            if frame == 30 {
                for p in CLIENTS {
                    assert_eq!(
                        output
                            .iter()
                            .filter(|r| r.to == p.connection && r.message.encode() == NPC)
                            .count(),
                        1
                    );
                }
            }
            let expected: Vec<_> = recipient.filter(|_| frame == 32).into_iter().collect();
            assert_eq!(
                prompt_addresses(&output),
                expected,
                "{words:?} at {position:?}, frame {frame}"
            );
            if frame == 32 {
                assert!(prompt_addresses(&observed(&mut app, frame, &CLIENTS)).is_empty());
            }
        }
    }
}

#[test]
fn staged_prompt_does_not_transfer_to_replacement_connection() {
    let (_data, _, mut app) = fixture([0, 1], BOUNDARY);
    for p in CLIENTS {
        admit_app(&mut app, p);
    }
    for frame in 70..=71 {
        begin_idle_frame(&mut app, frame, &CLIENTS);
        let replies = observed(&mut app, frame, &CLIENTS);
        if frame == 70 {
            assert_eq!(
                replies.iter().filter(|r| r.message.encode() == NPC).count(),
                2
            );
        }
        assert!(prompt_addresses(&replies).is_empty());
    }
    // The think ran against connection 73. Replace that owner before this frame's observer.
    begin_idle_frame(&mut app, 72, &CLIENTS);
    app.save(CLIENTS[1]).unwrap();
    app.fixed_peer_unlinked(CLIENTS[1]);
    let replacement = Peer {
        connection: ConnectionId(91),
        ..CLIENTS[1]
    };
    admit_app(&mut app, replacement);
    let ready = [CLIENTS[0], replacement];
    let replies = observed(&mut app, 72, &ready);
    assert!(
        replies
            .iter()
            .any(|r| r.to == replacement.connection && r.message.encode() == NPC)
    );
    assert!(prompt_addresses(&replies).is_empty());
    for frame in 73..=74 {
        begin_idle_frame(&mut app, frame, &ready);
        assert!(prompt_addresses(&observed(&mut app, frame, &ready)).is_empty());
    }
}

#[test]
fn cli_requires_supported_size_and_quest_resident_profile() {
    use std::ffi::OsString;
    let check = |args: &[&str], expected: &str| {
        let error = crate::serve::serve_application("serve-character", args.iter().map(OsString::from))
            .unwrap_err();
        assert_eq!(error.to_string(), expected);
    };
    let flag = "--prepared-quest-prompt";
    check(&[flag], r#"missing value for "--prepared-quest-prompt""#);
    for value in ["-1", "256", "size"] {
        check(
            &[flag, value],
            "--prepared-quest-prompt requires a valid SIZE_X",
        );
    }
    check(
        &[flag, "1", flag, "2"],
        "--prepared-quest-prompt may only be specified once",
    );
    for value in ["0", "255"] {
        check(
            &["--authored-quest-bootstrap", flag, value],
            "--prepared-quest-prompt requires a prepared resident and --authored-quest-bootstrap",
        );
    }
}
