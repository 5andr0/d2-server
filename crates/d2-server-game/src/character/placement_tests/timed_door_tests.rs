use super::*;

const GATE: [u16; 2] = [88, 117];
const WEST: [u16; 2] = [87, 117];
const NEAR: [u16; 2] = [94, 118];
const HIDDEN: [u16; 2] = [95, 118];
const GUID: u32 = 0x1122_3344;

const INTERACT: [u8; 9] = [0x13, 2, 0, 0, 0, 0x44, 0x33, 0x22, 0x11];
const REMOVE: [u8; 6] = [0x0a, 2, 0x44, 0x33, 0x22, 0x11];
const CLIENTS: [Peer; 2] = [
    Peer {
        identity: PRIMARY_CHARACTER,
        connection: ConnectionId(41),
    },
    Peer {
        identity: SECONDARY_CHARACTER,
        connection: ConnectionId(79),
    },
];

fn assignment(mode: u8) -> Vec<u8> {
    vec![
        0x51, 2, 0x44, 0x33, 0x22, 0x11, 0xc1, 1, 88, 0, 117, 0, mode, 0,
    ]
}
fn state(mode: u8) -> Vec<u8> {
    vec![0x0e, 2, 0x44, 0x33, 0x22, 0x11, 3, 1, mode, 0, 0, 0]
}

fn fixture(
    primary: [u16; 2],
    sibling: [u16; 2],
) -> (
    tempfile::TempDir,
    [AuthorizedPeer; 2],
    PairedCharacterAdmission,
) {
    fixture_with(primary, sibling, save(), |_| {})
}

fn fixture_with(
    primary: [u16; 2],
    sibling: [u16; 2],
    first_save: Vec<u8>,
    edit_row: impl FnOnce(&mut [u8]),
) -> (
    tempfile::TempDir,
    [AuthorizedPeer; 2],
    PairedCharacterAdmission,
) {
    use crate::preset_resources::fixtures::{
        authored_character_archives_with_loot_and_ds1, write_archive,
    };
    let ds1 = authored_partition_ds1([4, 3]);
    let dir = authored_character_archives_with_loot_and_ds1(&ds1);
    let mut objects = vec![0; 4 + 450 * 448];
    objects[..4].copy_from_slice(&450_i32.to_le_bytes());
    let row = &mut objects[4 + 449 * 448..];
    row[0xc4] = 1;
    row[0xd0..0xd4].copy_from_slice(&1_i32.to_le_bytes());
    row[0xd4..0xd8].copy_from_slice(&7_i32.to_le_bytes());
    row[0xdc..0xe0].copy_from_slice(&25_u32.to_le_bytes());
    row[0x120] = 1;
    row[0x13f..0x142].copy_from_slice(&[1, 1, 1]);
    row[0x1b3] = 61;
    edit_row(row);
    // A non-blocking terrain bit remains under every gate cell, including while it is open.
    let mut tile = vec![0; 276 + 96];
    tile[..4].copy_from_slice(&7_i32.to_le_bytes());
    tile[4..8].copy_from_slice(&2_i32.to_le_bytes());
    tile[268..272].copy_from_slice(&1_i32.to_le_bytes());
    tile[272..276].copy_from_slice(&276_i32.to_le_bytes());
    tile[276 + 24..276 + 28].copy_from_slice(&5_i32.to_le_bytes());
    tile[276 + 0x28..276 + 0x28 + 25].fill(0x20);
    let patch = dir.path().join("Patch_D2.mpq");
    fs::remove_file(&patch).unwrap();
    write_archive(
        patch,
        &[
            (r"DATA\GLOBAL\TILES\generated\selected.ds1", &ds1),
            (r"DATA\GLOBAL\TILES\generated\first.dt1", &tile),
            (r"data\global\excel\objects.bin", &objects),
        ],
    );
    let paths = ["first.d2s", "second.d2s"].map(|file| dir.path().join(file));
    fs::write(&paths[0], first_save).unwrap();
    fs::write(&paths[1], saved_character(PEER_NAME)).unwrap();
    let mut archives = DataSource::open_legacy(dir.path(), true).unwrap();
    let mut room = FIRST_ROOM.spec(Some(AUTHORED_ACT));
    room.tile_origin = [17, 22]; // x=85..104, y=110..124. All seven gate cells share one room.
    room.crop = [0..4, 0..3];
    room.entry = primary.map(i64::from);
    let columns = [0, 1, 2, 3].map(|x| [x..x + 1, 0..3]);
    let (auth, mut app) = PairedCharacterAdmission::open_with_prepared_partition(
        [&paths[0], &paths[1]],
        HASH,
        TOKEN,
        &mut archives,
        room,
        sibling.map(i64::from),
        &columns,
    )
    .unwrap();
    app.configure_timed_door(&mut archives, GATE, NonZeroU32::new(GUID).unwrap())
        .unwrap();
    (dir, auth, app)
}

fn load(app: &mut PairedCharacterAdmission, peer: Peer) {
    assert!(matches!(
        app.load(peer).unwrap(),
        ApplicationLoad::ReadyGrouped(_) | ApplicationLoad::ReadyQueued(_)
    ));
    assert!(app.owner_ready_for_load_complete(peer));
}

fn interact(peer: Peer, ready: bool, unit_type: u32, unit_id: u32) -> PeerInput {
    PeerInput::sent(peer, ClientMessage::Interact(c2s::Interact { unit_type, unit_id }), ready)
}

fn accept(
    app: &mut PairedCharacterAdmission,
    peers: &[Peer; 2],
    frame: u32,
    tick: u64,
    inputs: &[PeerInput],
) {
    app.frame_started(frame, &mut peers.iter().copied());
    assert!(
        app.advance_with_clock(frame, inputs, &|| tick)
            .unwrap()
            .is_empty()
    );
}

fn observe(
    app: &mut PairedCharacterAdmission,
    frame: u32,
    peers: &[Peer; 2],
    budgets: [usize; 2],
) -> [Vec<Vec<u8>>; 2] {
    let output = app.observe_ready_peers_with_budget(frame, &mut peers.iter().copied(), &|id| {
        let seat = peers.iter().position(|p| p.connection == id).unwrap();
        budgets[seat]
    });
    let mut result: [Vec<Vec<u8>>; 2] = Default::default();
    for reply in output {
        let wire = reply.message.encode();
        if matches!(wire[0], 0x51 | 0x0e) || (wire[0] == 0x0a && wire[1] == 2) {
            let seat = peers
                .iter()
                .position(|p| p.connection == reply.to)
                .expect("retired generation received door output");
            result[seat].push(wire);
        }
    }
    result
}

fn step(
    app: &mut PairedCharacterAdmission,
    frame: u32,
    tick: u64,
    inputs: &[PeerInput],
) -> [Vec<Vec<u8>>; 2] {
    accept(app, &CLIENTS, frame, tick, inputs);
    observe(app, frame, &CLIENTS, [MAX_PAIRED_FRAME_REPLIES; 2])
}

fn walk(
    app: &mut PairedCharacterAdmission,
    frame: u32,
    peer: Peer,
    destination: [u16; 2],
) -> [u16; 2] {
    assert!(
        app.admit_ready_owner_command(peer, frame, &walk_to(destination))
            .is_ok()
    );
    let [x, y] = destination;
    app.advance_bound_ready_owner(peer, frame, &[ReadyOwnerWalk::Point(Position { x, y })]);
    paired_owner(app, character_slot_index(peer.identity).unwrap())
        .placement
        .position
}

fn assert_masks(app: &PairedCharacterAdmission, cell: [u16; 2], blocked: bool) {
    let Some(PairedEncounter::TimedDoor(door)) = app.shared_encounter.as_ref() else {
        panic!("missing configured door");
    };
    assert_eq!(
        door.collision_mask_at(cell),
        if blocked { 0x0400 } else { 0 }
    );
    let rooms = app.owner_rooms.as_ref().unwrap();
    assert_eq!(
        rooms[0]
            .prepared
            .collision
            .mask_at_world_subtile(cell.map(i64::from)),
        Some(0x20)
    );
}

fn both(wire: Vec<u8>) -> [Vec<Vec<u8>>; 2] {
    [vec![wire.clone()], vec![wire]]
}
fn quiet() -> [Vec<Vec<u8>>; 2] {
    [vec![], vec![]]
}

struct SocketObserver<'a> {
    app: &'a mut PairedCharacterAdmission,
    reports: mpsc::Sender<(u32, [bool; 2])>,
}

impl MultiPeerApplication for SocketObserver<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }
    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }
    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }
    fn advance(&mut self, _frame: u32, _inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        panic!("host omitted its elapsed millisecond clock");
    }
    fn advance_with_clock(
        &mut self,
        frame: u32,
        inputs: &[PeerInput],
        elapsed_millis: &dyn Fn() -> u64,
    ) -> io::Result<Vec<PeerReply>> {
        self.app.advance_with_clock(frame, inputs, elapsed_millis)
    }
    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        self.app.advance_bound_ready_owner(peer, frame, walks);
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
        let mut replies =
            self.app
                .observe_ready_peers_with_budget(frame, &mut peers.iter().copied(), remaining);
        let mut ready = [false; 2];
        for peer in peers {
            ready[character_slot_index(peer.identity).unwrap()] = true;
            // Last in this recipient's writer FIFO, including when there was no door packet.
            replies.push(PeerReply {
                to: peer.connection,
                message: ServerMessage::GoldSmall(s2c::GoldSmall {
                    amount: u8::try_from(frame).unwrap(),
                }),
            });
        }
        self.reports.send((frame, ready)).unwrap();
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
    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
    }
    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
}

fn socket_join(address: SocketAddr, compression: Compression, seat: usize) -> Inbound<TcpStream> {
    let (mut socket, id) = begin_hosted_assignment(
        address,
        compression,
        [NAME, PEER_NAME][seat],
        (seat + 1) as u32,
        Some(AUTHORED_ACT),
        |_| {},
    );
    let rooms: &[u16] = if seat == 0 { &[17, 18] } else { &[18, 19, 20] };
    for &x in rooms {
        expect_room_visibility(&mut socket, [x, 22], true);
    }
    expect_reassign(&mut socket, id, [WEST, HIDDEN][seat]);
    socket
}

fn read_until_marker(socket: &mut Inbound<TcpStream>, frame: u32) -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    let before = socket.frames();
    loop {
        let record = receive_frame(socket);
        if record == [0x19, frame as u8] {
            break;
        }
        records.push(record);
        assert!(records.len() < 128);
    }
    assert_eq!(
        socket.frames() - before,
        usize::from(socket.is_compressed())
    );
    assert_eq!(socket.dropped_frames(), 0);
    records
}

fn room_edge(opcode: u8, x: u8) -> Vec<u8> {
    vec![opcode, x, 0, 22, 0, 1]
}

fn check_socket_frames(frame: u32, records: &[Vec<Vec<u8>>; 2]) {
    // Movement may independently announce or remove the other player. Check the room/door
    // subsequence, including every object record, and require complete silence on idle frames.
    let world = records.each_ref().map(|stream| {
        stream
            .iter()
            .filter(|wire| {
                matches!(wire[0], 0x07 | 0x08 | 0x0e | 0x51) || (wire[0] == 0x0a && wire[1] == 2)
            })
            .cloned()
            .collect::<Vec<_>>()
    });
    let expected = match frame {
        2 => [vec![assignment(0)], vec![]],
        4 => [
            vec![state(1)],
            vec![room_edge(7, 17), assignment(1), room_edge(8, 20)],
        ],
        5 => [
            vec![],
            vec![room_edge(7, 20), REMOVE.to_vec(), room_edge(8, 17)],
        ],
        31 => [
            vec![],
            vec![room_edge(7, 17), assignment(2), room_edge(8, 20)],
        ],
        32 => [
            vec![state(0)],
            vec![
                state(0),
                room_edge(7, 20),
                REMOVE.to_vec(),
                room_edge(8, 17),
            ],
        ],
        34 => [
            vec![],
            vec![room_edge(7, 17), assignment(0), room_edge(8, 20)],
        ],
        _ => quiet(),
    };
    assert_eq!(world, expected, "accepted frame {frame}");
    if !matches!(frame, 4 | 5 | 31 | 32 | 34) {
        assert_eq!(
            records, &expected,
            "unexpected wire records on frame {frame}"
        );
    }
}

#[test]
fn raw_and_huffman_operate_from_the_owner_socket_and_fence_both_views() {
    for compression in [Compression::Raw, Compression::Huffman] {
        let (_dir, authorized, mut app) = fixture(WEST, HIDDEN);
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        // Frame 4 samples 500 rather than 4*40. The host clock is monotonic throughout.
        let elapsed = AtomicU64::new(340);
        let samples = AtomicU64::new(0);
        let (reports, received) = mpsc::channel();
        thread::scope(|scope| {
            let server = scope.spawn(|| {
                let owner = thread::current().id();
                let mut observer = SocketObserver {
                    app: &mut app,
                    reports,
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
            let mut sockets = [
                socket_join(address, compression, 0),
                socket_join(address, compression, 1),
            ];
            for frame in 1..=35_u32 {
                if matches!(frame, 3 | 4 | 17 | 32) {
                    sockets[0].write_all(&INTERACT).unwrap();
                    catalogue_fence(&mut sockets[0]);
                }
                if matches!(frame, 4 | 5 | 31 | 32 | 34) {
                    send(
                        &mut sockets[1],
                        walk_to(if matches!(frame, 5 | 32) {
                            HIDDEN
                        } else {
                            NEAR
                        }),
                    );
                    catalogue_fence(&mut sockets[1]);
                }
                let after = samples.load(Ordering::Acquire) + 3;
                let deadline = Instant::now() + TIMEOUT;
                while samples.load(Ordering::Acquire) < after {
                    assert!(Instant::now() < deadline, "host clock stopped");
                    thread::yield_now();
                }
                elapsed.store(340 + u64::from(frame) * 40, Ordering::Release);
                let (accepted, ready) = received.recv_timeout(TIMEOUT).unwrap();
                assert_eq!(accepted, frame);
                if frame == 1 {
                    assert_eq!(ready, [false; 2]);
                    for socket in &mut sockets {
                        assert_eq!(receive_frame(socket), [4]);
                        catalogue_fence(socket);
                    }
                } else {
                    assert_eq!(ready, [true; 2]);
                    let records = sockets
                        .each_mut()
                        .map(|socket| read_until_marker(socket, frame));
                    check_socket_frames(frame, &records);
                }
            }
            stop.request_stop();
            server.join().unwrap().unwrap();
        });
    }
}

#[test]
fn seven_footprint_cells_clear_before_movement_and_reblock_on_close() {
    // Each run starts a real adjacent walker on fresh placement. The two outside cells
    // distinguish the seven-cell inclusive rectangle from an expanded collision barrier.
    for y in 113..=121 {
        let start = [89, y];
        let target = [88, y];
        let inside = (114..=120).contains(&y);
        let (_dir, _, mut app) = fixture(WEST, start);
        for p in CLIENTS {
            load(&mut app, p);
        }
        assert_eq!(step(&mut app, 58, 499, &[]), both(assignment(0)));
        let interact_owner = || interact(CLIENTS[0], true, 2, GUID);
        accept(&mut app, &CLIENTS, 59, 499, &[interact_owner()]);
        let first = walk(&mut app, 59, CLIENTS[1], target);
        assert_eq!(first, if inside { start } else { target }, "neutral y={y}");
        assert_masks(&app, target, inside);
        assert_eq!(observe(&mut app, 59, &CLIENTS, [128; 2]), quiet());

        accept(&mut app, &CLIENTS, 60, 500, &[interact_owner()]);
        assert_eq!(
            walk(&mut app, 60, CLIENTS[1], target),
            target,
            "opening frame y={y}"
        );
        assert_masks(&app, target, false);
        assert_eq!(observe(&mut app, 60, &CLIENTS, [128; 2]), both(state(1)));
        assert_eq!(step(&mut app, 86, 999, &[]), quiet());
        assert_eq!(step(&mut app, 87, 999, &[interact_owner()]), quiet());

        // The second player occupies the tested cell at close. This operator has no occupancy veto.
        assert_eq!(
            step(&mut app, 88, 1000, &[interact_owner()]),
            both(state(0))
        );
        assert_masks(&app, target, inside);
        accept(&mut app, &CLIENTS, 89, 1001, &[]);
        assert_eq!(
            walk(&mut app, 89, CLIENTS[1], start),
            start,
            "can leave on close y={y}"
        );
        observe(&mut app, 89, &CLIENTS, [128; 2]);
        accept(&mut app, &CLIENTS, 90, 1001, &[]);
        assert_eq!(
            walk(&mut app, 90, CLIENTS[1], target),
            if inside { start } else { target },
            "closed y={y}"
        );
        assert_masks(&app, target, inside);
        assert_eq!(observe(&mut app, 90, &CLIENTS, [128; 2]), quiet());
    }
}

#[test]
fn fresh_viewer_on_each_side_of_slot_one_sees_the_current_mode() {
    for (frame, expected_mode) in [(85, 1), (86, 2)] {
        let (_dir, _, mut app) = fixture(WEST, [89, 117]);
        for peer in CLIENTS {
            load(&mut app, peer);
        }
        assert_eq!(step(&mut app, 59, 499, &[]), both(assignment(0)));
        assert_eq!(
            step(&mut app, 60, 500, &[interact(CLIENTS[0], true, 2, GUID)]),
            both(state(1))
        );
        app.save(CLIENTS[1]).unwrap();
        app.fixed_peer_unlinked(CLIENTS[1]);
        let replacement = Peer {
            connection: ConnectionId(93),
            ..CLIENTS[1]
        };
        load(&mut app, replacement);
        let live = [CLIENTS[0], replacement];
        accept(&mut app, &live, frame, 500, &[]);
        assert_eq!(
            observe(&mut app, frame, &live, [128; 2]),
            [vec![], vec![assignment(expected_mode)]]
        );
        accept(&mut app, &live, frame + 1, 500, &[]);
        assert_eq!(observe(&mut app, frame + 1, &live, [128; 2]), quiet());
    }
}

#[test]
fn slot_one_preserves_open_collision_and_requires_mode_two() {
    for (has_mode, collision_in_opened, snapshot, retains_mask) in
        [(0, 0, 1, true), (1, 0, 2, false), (1, 1, 2, true)]
    {
        let (_dir, _, mut app) = fixture_with(WEST, [89, 117], save(), |row| {
            row[0x141] = has_mode;
            row[0x122] = collision_in_opened;
        });
        for p in CLIENTS {
            load(&mut app, p);
        }
        assert_eq!(step(&mut app, 59, 499, &[]), both(assignment(0)));
        assert_eq!(
            step(&mut app, 60, 500, &[interact(CLIENTS[0], true, 2, GUID)]),
            both(state(1))
        );
        assert_masks(&app, GATE, false);
        app.save(CLIENTS[1]).unwrap();
        app.fixed_peer_unlinked(CLIENTS[1]);
        let replacement = Peer {
            connection: ConnectionId(93),
            ..CLIENTS[1]
        };
        load(&mut app, replacement);
        let live = [CLIENTS[0], replacement];
        let Some(PairedEncounter::TimedDoor(door)) = app.shared_encounter.as_mut() else {
            panic!("missing configured door");
        };
        door.restore_collision_for_test();
        assert_masks(&app, GATE, true);
        accept(&mut app, &live, 86, 1000, &[]);
        assert_eq!(
            observe(&mut app, 86, &live, [128; 2]),
            [vec![], vec![assignment(snapshot)]]
        );
        assert_masks(&app, GATE, retains_mask);
    }
}

#[test]
fn held_cursor_and_distant_operator_leave_the_door_closed() {
    // One authored compact xqz item, mode=cursor, using the existing fixture item table.
    let mut bytes = save();
    let at = bytes.len() - 8;
    assert_eq!(&bytes[at..], b"JM\0\0JM\0\0");
    bytes[at + 2..at + 4].copy_from_slice(&1_u16.to_le_bytes());
    bytes.splice(
        at + 4..at + 4,
        [
            b'J', b'M', 0x10, 0x00, 0x20, 0x00, 0x65, 0x10, 0x00, 0x80, 0x17, 0xa7, 0x07, 0x02,
        ],
    );
    let length = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&length.to_le_bytes());
    update_checksum(&mut bytes);
    let (_dir, _, mut app) = fixture_with(WEST, [89, 117], bytes, |_| {});
    for p in CLIENTS {
        load(&mut app, p);
    }
    assert_eq!(step(&mut app, 59, 499, &[]), both(assignment(0)));
    assert_eq!(
        step(&mut app, 60, 500, &[interact(CLIENTS[0], true, 2, GUID)]),
        quiet()
    );
    assert_eq!(
        step(&mut app, 61, 500, &[interact(CLIENTS[1], true, 2, GUID)]),
        both(state(1))
    );

    let (_dir, _, mut app) = fixture(WEST, [86, 117]);
    for p in CLIENTS {
        load(&mut app, p);
    }
    assert_eq!(step(&mut app, 59, 499, &[]), both(assignment(0)));
    assert_eq!(
        step(&mut app, 60, 500, &[interact(CLIENTS[1], true, 2, GUID)]),
        quiet()
    );
    assert_masks(&app, GATE, true);
}

#[test]
fn stalled_viewer_gets_current_dirty_state_once_after_quiet_completion() {
    let (_dir, _, mut app) = fixture(WEST, [89, 117]);
    for peer in CLIENTS {
        load(&mut app, peer);
    }
    assert_eq!(step(&mut app, 59, 499, &[]), both(assignment(0)));
    accept(
        &mut app,
        &CLIENTS,
        60,
        500,
        &[interact(CLIENTS[0], true, 2, GUID)],
    );
    assert_eq!(
        observe(&mut app, 60, &CLIENTS, [128, 0]),
        [vec![state(1)], vec![]]
    );
    accept(&mut app, &CLIENTS, 85, 999, &[]);
    assert_eq!(observe(&mut app, 85, &CLIENTS, [128, 0]), quiet());
    assert_eq!(step(&mut app, 86, 999, &[]), [vec![], vec![state(2)]]);
    assert_eq!(step(&mut app, 87, 999, &[]), quiet());
}

#[test]
fn debounce_equality_and_slot_one_use_independent_clocks() {
    // At frame 60 the sampled tick is 500, regardless of the previous number of accepted frames.
    let (_dir, _, mut app) = fixture(WEST, [89, 117]);
    for peer in CLIENTS {
        load(&mut app, peer);
    }
    let request = |seat| interact(CLIENTS[seat], true, 2, GUID);
    assert_eq!(step(&mut app, 58, 499, &[request(0)]), both(assignment(0))); // Unpublished.
    assert_eq!(step(&mut app, 59, 499, &[request(0)]), quiet());
    assert_eq!(step(&mut app, 60, 500, &[request(0)]), both(state(1)));
    assert_eq!(step(&mut app, 73, 1020, &[request(1)]), quiet()); // Ignored while Operating.
    assert_eq!(step(&mut app, 85, 1020, &[]), quiet());
    assert_eq!(step(&mut app, 86, 1020, &[]), quiet());
    // An ignored Operating request would have moved the close threshold to 1520 if it refreshed the tick.
    assert_eq!(step(&mut app, 87, 1020, &[request(1)]), both(state(0)));
    assert_eq!(step(&mut app, 88, 1519, &[request(0)]), quiet());
    assert_eq!(step(&mut app, 89, 1520, &[request(0)]), both(state(1)));
    assert_eq!(step(&mut app, 114, 2020, &[request(1)]), quiet());
    assert_eq!(step(&mut app, 115, 2020, &[]), quiet());
    assert_eq!(step(&mut app, 116, 2020, &[request(1)]), both(state(0)));
}

#[test]
fn unsigned_dword_gate_wraps_threshold_and_delayed_bucket_requires_exact_label() {
    for (tick, accepted) in [
        (0xffff_ff01_u64, true),
        (0x1_0000_00f3, false),
        (0x1_0000_00f4, true),
    ] {
        let (_dir, _, mut app) = fixture(WEST, [89, 117]);
        for peer in CLIENTS {
            load(&mut app, peer);
        }
        let request = || interact(CLIENTS[0], true, 2, GUID);
        assert_eq!(step(&mut app, 59, 0xffff_feff, &[]), both(assignment(0)));
        assert_eq!(
            step(&mut app, 60, 0xffff_ff00, &[request()]),
            both(state(1))
        );
        assert_eq!(step(&mut app, 86, tick, &[]), quiet());
        let expected = if accepted { both(state(0)) } else { quiet() };
        assert_eq!(step(&mut app, 87, tick, &[request()]), expected);
    }
    let (_dir, _, mut app) = fixture(WEST, [89, 117]);
    for peer in CLIENTS {
        load(&mut app, peer);
    }
    let request = || interact(CLIENTS[0], true, 2, GUID);
    assert_eq!(step(&mut app, 59, 499, &[]), both(assignment(0)));
    assert_eq!(step(&mut app, 60, 500, &[request()]), both(state(1)));
    // Skip 86 and visit the same slot 64 labels later. A late close would reveal an incorrect completion.
    assert_eq!(step(&mut app, 150, 2000, &[request()]), quiet());
    assert_eq!(step(&mut app, 151, 2040, &[request()]), quiet());
    app.save(CLIENTS[1]).unwrap();
    app.fixed_peer_unlinked(CLIENTS[1]);
    let replacement = Peer {
        connection: ConnectionId(93),
        ..CLIENTS[1]
    };
    load(&mut app, replacement);
    let live = [CLIENTS[0], replacement];
    accept(&mut app, &live, 152, 2080, &[]);
    assert_eq!(
        observe(&mut app, 152, &live, [128; 2]),
        [vec![], vec![assignment(1)]]
    );
}

#[test]
fn retired_or_unpublished_operator_cannot_transfer_a_state_update() {
    let (_dir, _, mut app) = fixture(WEST, [89, 117]);
    for peer in CLIENTS {
        load(&mut app, peer);
    }
    assert_eq!(
        step(&mut app, 20, 500, &[interact(CLIENTS[1], true, 2, GUID)]),
        both(assignment(0))
    );
    for (frame, input) in [
        (21, interact(CLIENTS[0], false, 2, GUID)),
        (22, interact(CLIENTS[0], true, 1, GUID)),
        (23, interact(CLIENTS[0], true, 2, GUID ^ 0x100)),
    ] {
        assert_eq!(step(&mut app, frame, 500, &[input]), quiet());
    }
    accept(
        &mut app,
        &CLIENTS,
        24,
        500,
        &[interact(CLIENTS[0], true, 2, GUID)],
    );
    assert_eq!(
        observe(&mut app, 24, &CLIENTS, [128, 0]),
        [vec![state(1)], vec![]]
    );
    app.save(CLIENTS[1]).unwrap();
    app.fixed_peer_unlinked(CLIENTS[1]);
    let replacement = Peer {
        connection: ConnectionId(113),
        ..CLIENTS[1]
    };
    let live = [CLIENTS[0], replacement];
    load(&mut app, replacement);
    accept(&mut app, &live, 50, 1000, &[]);
    assert_eq!(
        observe(&mut app, 50, &live, [128; 2]),
        [vec![], vec![assignment(2)]]
    );
    accept(
        &mut app,
        &live,
        51,
        1000,
        &[interact(CLIENTS[1], true, 2, GUID)],
    );
    assert_eq!(observe(&mut app, 51, &live, [128; 2]), quiet());
    accept(
        &mut app,
        &live,
        52,
        1000,
        &[interact(replacement, true, 2, GUID)],
    );
    assert_eq!(observe(&mut app, 52, &live, [128; 2]), both(state(0)));
}
