use super::*;

// Expected marker position after translating (96,145) onto the generated floor.
const WALK: &[u8] = &[0x01, 0x5f, 0, 0x7b, 0];
const FAR: &[u8] = &[0x01, 0x90, 0, 0x7b, 0];
const BEGIN: &[u8] = &[
    0x0f, 0, 1, 0, 0, 0, 1, 0x5f, 0, 0x7b, 0, 0, 0x5d, 0, 0x7b, 0,
];
const CLEAR_STOP: &[u8] = &[0x0d, 0, 1, 0, 0, 0, 7, 0x5f, 0, 0x7b, 0, 0, 100];
const BLOCKED_STOP: &[u8] = &[0x0d, 0, 1, 0, 0, 0, 7, 0x5d, 0, 0x7b, 0, 0, 100];
const CORRECTION: &[u8] = &[0x15, 0, 1, 0, 0, 0, 0x5d, 0, 0x7b, 0, 1];
const X: [u32; 8] = [
    0x005d8000, 0x005de000, 0x005e4000, 0x005ea000, 0x005f0000, 0x005f6000, 0x005f8000, 0x005f8000,
];
const Y: u32 = 0x007b8000;

fn full_life_fixture() -> FloorFixture {
    use d2_save::save_sections::CharStat;
    use stormlib_rs::{AddFileOptions, CreateOptions, MpqArchive};

    let mut floor = FloorFixture::new();
    let (tables, _) = prepared_idle_status_data_and_save();
    let mut reference = DataSource::open_legacy(tables.path(), true).unwrap();
    let mut overlay = MpqArchive::create(
        floor.archives.path().join("d2exp.mpq"),
        CreateOptions::default(),
    )
    .unwrap();
    for file in ["skills.bin", "charstats.bin", "itemstatcost.txt"] {
        let member = format!(r"data\global\excel\{file}");
        let mut bytes = reference.read(&member).unwrap().unwrap().bytes;
        if file == "charstats.bin" {
            assert_eq!(bytes.len(), 4 + 7 * 0xc4);
            bytes[4 + 0x40] = 6; // Both saves use class zero.
            bytes[4 + 0x41] = 9; // Amazon run speed from the class table.
        }
        overlay
            .add_file_from_bytes(&member, &bytes, AddFileOptions::default())
            .unwrap();
    }
    drop(overlay);
    let records =
        [(7, 8), (9, 20), (11, 29), (6, 8), (8, 17), (10, 29)].map(|(id, whole)| CharStat {
            id,
            param: 0,
            value: whole << 8,
        });
    let encoded = encode_stats(&records, |_| Some((21, 0))).unwrap();
    let paths = floor.paths();
    for (save, path) in floor.originals.iter_mut().zip(paths) {
        assert_eq!(&save[STATS_OFFSET..STATS_OFFSET + 4], b"gf\xff\x01");
        save.splice(STATS_OFFSET..STATS_OFFSET + 4, encoded.iter().copied());
        let size = u32::try_from(save.len()).unwrap();
        save[8..12].copy_from_slice(&size.to_le_bytes());
        update_checksum(save);
        fs::write(path, save).unwrap();
    }
    floor
}

fn open_walk(f: &FloorFixture) -> ([AuthorizedPeer; 2], PairedCharacterAdmission) {
    let paths = f.paths();
    let mut archives = DataSource::open_legacy(f.archives.path(), false).unwrap();
    PairedCharacterAdmission::open_with_ordinary_floor_walk(
        paths.each_ref().map(|p| p.as_path()),
        HASH,
        TOKEN,
        &mut archives,
        specification(),
        ENTRIES[1].map(i64::from),
    )
    .unwrap()
}

#[track_caller]
fn check_owner(app: &PairedCharacterAdmission, expected_x: u32, active: bool, blocked: bool) {
    let room = &app.owner_rooms.as_ref().unwrap()[0];
    let owner = room.occupant.as_ref().unwrap();
    let cursor = owner.ordinary_walk.as_ref().unwrap();
    assert_eq!(cursor.precise(), [expected_x, Y]);
    let center = u16::try_from(expected_x >> 16).unwrap();
    assert_eq!(owner.placement.position, [center, 123]);
    assert_eq!(cursor.destination, active.then_some([95, 123]));
    assert_eq!(
        owner.movement_mode,
        if active {
            OwnerMovementMode::TownWalk
        } else {
            OwnerMovementMode::Neutral
        }
    );
    let occupancy = room
        .ordinary_walk
        .as_ref()
        .unwrap()
        .collision
        .lock()
        .unwrap();
    assert_eq!(occupancy.mask(ENTRIES[1]), Some(0x1080));
    // Scan the full route and both its shoulders, including the candidate-only
    // cells on the rejected step. A center-only or stale cross fails here.
    for y in 122u16..=124 {
        for x in 92u16..=96 {
            let distance = x.abs_diff(center) + y.abs_diff(123);
            let player = match distance {
                0 => 0x1080,
                1 => 0x80,
                _ => 0,
            };
            let wall = u16::from(blocked && [x, y] == [95, 123]);
            assert_eq!(
                occupancy.mask([x, y]),
                Some(player | wall),
                "cell ({x},{y})"
            );
        }
    }
}

struct Observed {
    frame: u32,
    ready: Vec<Peer>,
    inputs: Vec<(bool, Vec<u8>)>,
    timers: usize,
}

struct WalkProbe<'a> {
    app: &'a mut PairedCharacterAdmission,
    reports: mpsc::Sender<Observed>,
    inputs: Vec<(bool, Vec<u8>)>,
    timers: usize,
    since_ingress: Option<usize>,
    blocked: bool,
}

impl MultiPeerApplication for WalkProbe<'_> {
    fn game_flags(&self, peer: Peer) -> s2c::GameFlags {
        self.app.game_flags(peer)
    }
    fn load(&mut self, peer: Peer) -> io::Result<ApplicationLoad> {
        self.app.load(peer)
    }
    fn frame_started(&mut self, frame: u32, peers: &mut dyn Iterator<Item = Peer>) {
        self.app.frame_started(frame, peers);
    }
    fn advance(&mut self, frame: u32, inputs: &[PeerInput]) -> io::Result<Vec<PeerReply>> {
        self.inputs = inputs
            .iter()
            .map(|i| (i.load_complete_written, i.message.encode()))
            .collect();
        self.timers = 0;
        self.app.advance(frame, inputs)
    }
    fn owner_ready_for_load_complete(&self, peer: Peer) -> bool {
        self.app.owner_ready_for_load_complete(peer)
    }
    fn admit_ready_owner_command(
        &mut self,
        peer: Peer,
        frame: u32,
        command: &ClientMessage,
    ) -> Result<(), Option<s2c::Reassign>> {
        let result = self.app.admit_ready_owner_command(peer, frame, command);
        if command.encode() == WALK {
            assert_eq!(peer.identity, PRIMARY_CHARACTER);
            assert!(result.is_ok());
            assert!(self.since_ingress.replace(0).is_none());
            check_owner(self.app, X[0], true, false);
        }
        result
    }
    fn uses_ordinary_walk_timer(&self, peer: Peer) -> bool {
        self.app.uses_ordinary_walk_timer(peer)
    }
    fn tick_ready_owner(&mut self, peer: Peer, frame: u32) {
        let previous = self.since_ingress;
        if peer.identity == PRIMARY_CHARACTER && previous == Some(1) && self.blocked {
            let room = &self.app.owner_rooms.as_ref().unwrap()[0];
            let mut cells = room
                .ordinary_walk
                .as_ref()
                .unwrap()
                .collision
                .lock()
                .unwrap();
            let cell = cells.terrain_mut([95, 123]).unwrap();
            assert_eq!(*cell, 0);
            *cell |= 1;
        }
        self.app.tick_ready_owner(peer, frame);
        if peer.identity == PRIMARY_CHARACTER {
            self.timers += 1;
            if let Some(tick) = previous {
                let current = tick + 1;
                self.since_ingress = Some(current);
                let refused = self.blocked && current >= 2;
                let x = if refused { X[0] } else { X[current.min(7)] };
                check_owner(self.app, x, !refused && current < 6, refused);
            } else {
                check_owner(self.app, X[0], false, false);
            }
        }
    }
    fn advance_bound_ready_owner(&mut self, peer: Peer, frame: u32, walks: &[ReadyOwnerWalk]) {
        assert!(walks.is_empty());
        self.app.advance_bound_ready_owner(peer, frame, walks);
    }
    fn observe_ready_peers_with_budget(
        &mut self,
        frame: u32,
        peers: &mut dyn Iterator<Item = Peer>,
        remaining: &dyn Fn(ConnectionId) -> usize,
    ) -> Vec<PeerReply> {
        let ready: Vec<_> = peers.collect();
        let mut output =
            self.app
                .observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), remaining);
        // Append a test marker after the real output on each recipient's FIFO.
        // Ingress corrections are prefixed by the normal host outside this hook.
        for peer in &ready {
            assert!(
                output.iter().filter(|r| r.to == peer.connection).count()
                    < remaining(peer.connection)
            );
            output.push(PeerReply {
                to: peer.connection,
                message: ServerMessage::GoldSmall(s2c::GoldSmall {
                    amount: u8::try_from(frame).unwrap(),
                }),
            });
        }
        self.reports
            .send(Observed {
                frame,
                ready,
                inputs: std::mem::take(&mut self.inputs),
                timers: self.timers,
            })
            .unwrap();
        output
    }
    fn ready_output_receipt(
        &mut self,
        peer: Peer,
        messages: &[ServerMessage],
    ) -> Option<mpsc::Sender<()>> {
        self.app.ready_output_receipt(peer, messages)
    }
    fn can_defer_ready_observation(&self, message: &ServerMessage) -> bool {
        self.app.can_defer_ready_observation(message)
    }
    fn save(&mut self, peer: Peer) -> io::Result<()> {
        self.app.save(peer)
    }
    fn fixed_peer_departed(&mut self, peer: Peer, cause: multi_peer::DepartureCause) {
        self.app.fixed_peer_departed(peer, cause);
    }
}

fn read_to_marker(client: &mut Inbound<TcpStream>, frame: u32) -> Vec<Vec<u8>> {
    let marker = [0x19, u8::try_from(frame).unwrap()];
    let mut wire = Vec::new();
    for _ in 0..=MAX_PAIRED_FRAME_REPLIES {
        let record = receive_frame(client);
        if record == marker {
            return wire;
        }
        wire.push(record);
    }
    panic!("missing marker on frame {frame}");
}

fn movement(wire: &[Vec<u8>]) -> Vec<&[u8]> {
    // Includes the unit-target variant to catch a spurious 10 and the prepared
    // unit update to catch a legacy integer-path echo. 96 is an independent status.
    wire.iter()
        .filter(|r| matches!(r[0], 0x0d | 0x0f | 0x10 | 0x15 | 0x16))
        .map(Vec::as_slice)
        .collect()
}

fn run_walk(floor: &FloorFixture, compression: Compression, blocked: bool) {
    let (authorized, mut app) = open_walk(floor);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let clock = AtomicU64::new(0);
    let samples = AtomicU64::new(0);
    let (tx, rx) = mpsc::channel();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let mut probe = WalkProbe {
                app: &mut app,
                reports: tx,
                inputs: Vec::new(),
                timers: 0,
                since_ingress: None,
                blocked,
            };
            let coordinator = thread::current().id();
            multi_peer::run_with_clock(
                listener,
                compression,
                &authorized,
                &mut probe,
                &stop,
                || {
                    if thread::current().id() == coordinator {
                        samples.fetch_add(1, Ordering::Release);
                    }
                    clock.load(Ordering::Acquire)
                },
            )
        });
        let enter = |seat: usize| {
            let (mut client, id) = begin_hosted_assignment(
                address,
                compression,
                [NAME, PEER_NAME][seat],
                (seat + 1) as u32,
                Some(ACT),
                |_| {},
            );
            expect_room_visibility(&mut client, [17, 23], true);
            expect_reassign(&mut client, id, ENTRIES[seat]);
            client
        };
        let mut mover = enter(0);
        let mut observer = enter(1);
        mover.write_all(WALK).unwrap();
        catalogue_fence(&mut mover);
        let anchor = samples.load(Ordering::Acquire) + 4;
        let deadline = Instant::now() + TIMEOUT;
        while samples.load(Ordering::Acquire) < anchor {
            assert!(Instant::now() < deadline, "game clock did not start");
            thread::yield_now();
        }
        let step = |frame: u32| {
            clock.store(
                u64::from(frame) * u64::from(FRAME_MILLIS),
                Ordering::Release,
            );
            let report = rx.recv_timeout(TIMEOUT).unwrap();
            assert_eq!(report.frame, frame);
            report
        };
        let first = step(1);
        assert!(first.ready.is_empty());
        assert_eq!(first.timers, 0);
        assert_eq!(first.inputs, [(false, WALK.to_vec())]);
        for client in [&mut mover, &mut observer] {
            assert_eq!(receive_frame(client), [4]);
            catalogue_fence(client);
        }
        let ready = step(2);
        assert_eq!(
            ready.ready.iter().map(|p| p.identity).collect::<Vec<_>>(),
            [PRIMARY_CHARACTER, SECONDARY_CHARACTER]
        );
        assert_eq!(ready.timers, 1);
        assert!(ready.inputs.is_empty());
        // Establish that each recipient actually saw its sibling before movement.
        for (seat, client) in [&mut mover, &mut observer].into_iter().enumerate() {
            let records = read_to_marker(client, 2);
            let other = 1 - seat;
            assert_eq!(records.iter().filter(|r| r[0] == 0x59).count(), 1);
            let ServerMessage::CreatePlayer(assignment) =
                ServerMessage::decode(records.iter().find(|r| r[0] == 0x59).unwrap()).unwrap()
            else {
                panic!("missing sibling")
            };
            assert_eq!(
                (assignment.unit_id, assignment.x, assignment.y),
                ((other + 1) as u32, ENTRIES[other][0], ENTRIES[other][1])
            );
            assert!(movement(&records).is_empty());
            catalogue_fence(client);
        }
        const FIRST: u32 = 3;
        let last = if blocked { FIRST + 27 } else { FIRST + 6 };
        for frame in FIRST..=last {
            let elapsed = frame - FIRST;
            let input = match elapsed {
                0 => Some(WALK),
                25 | 26 if blocked => Some(FAR),
                _ => None,
            };
            if let Some(input) = input {
                mover.write_all(input).unwrap();
                catalogue_fence(&mut mover);
            }
            let report = step(frame);
            assert_eq!(report.ready, ready.ready);
            assert_eq!(
                report.inputs,
                input
                    .into_iter()
                    .map(|s| (true, s.to_vec()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(report.timers, 1);
            let own = read_to_marker(&mut mover, frame);
            let seen = read_to_marker(&mut observer, frame);
            let expected = match elapsed {
                0 => Some(BEGIN),
                1 if blocked => Some(BLOCKED_STOP),
                5 if !blocked => Some(CLEAR_STOP),
                _ => None,
            };
            assert_eq!(
                movement(&seen),
                expected.into_iter().collect::<Vec<_>>(),
                "observer frame {frame}"
            );
            assert_eq!(
                movement(&own),
                (blocked && elapsed == 26)
                    .then_some(CORRECTION)
                    .into_iter()
                    .collect::<Vec<_>>(),
                "owner frame {frame}"
            );
            for client in [&mut mover, &mut observer] {
                catalogue_fence(client);
            }
        }
        assert_eq!(mover.dropped_frames(), 0);
        assert_eq!(observer.dropped_frames(), 0);
        stop.request_stop();
        server.join().unwrap().unwrap();
    });
    assert_eq!(paired_positions(&app), [None, None]);
    floor.check_files();
}

#[test]
fn ordinary_coordinate_walk_after_admission_tracks_every_timer_and_fenced_writer() {
    let floor = full_life_fixture();
    for compression in [Compression::Raw, Compression::Huffman] {
        for blocked in [false, true] {
            run_walk(&floor, compression, blocked);
        }
    }
}

#[test]
fn original_audit_coordinates_start_on_the_settled_authoritative_cursor() {
    let floor = full_life_fixture();
    let paths = floor.paths();
    let peers = [PRIMARY_CHARACTER, SECONDARY_CHARACTER].map(|identity| Peer {
        identity,
        connection: ConnectionId(u64::from(identity.0)),
    });
    let target = [98, 145];
    let expected = [
        0x00608000, 0x0060e000, 0x00614000, 0x0061a000, 0x00620000, 0x00626000, 0x00628000,
        0x00628000,
    ];
    for blocked in [false, true] {
        let mut spec = specification();
        spec.tile_origin = [17, 27];
        spec.entry = [98, 143];
        let mut archives = DataSource::open_legacy(floor.archives.path(), false).unwrap();
        let (_, mut app) = PairedCharacterAdmission::open_with_ordinary_floor_walk(
            paths.each_ref().map(|p| p.as_path()),
            HASH,
            TOKEN,
            &mut archives,
            spec,
            [103, 143],
        )
        .unwrap();
        for p in peers {
            assert!(matches!(
                app.load(p).unwrap(),
                ApplicationLoad::ReadyGrouped(_)
            ));
        }
        app.advance(1, &[]).unwrap();
        assert!(peers.iter().all(|&p| app.owner_ready_for_load_complete(p)));
        let observe = |app: &mut PairedCharacterAdmission, frame: u32| {
            app.observe_ready_peers(frame, &mut peers.iter().copied())
        };
        observe(&mut app, 1);
        // Spawn on a marker (5*t+3 on both axes), then complete two cardinal routes to reach the
        // test origin.
        for (frame, command) in [(2, [0x01, 96, 0, 143, 0]), (8, [0x01, 96, 0, 145, 0])] {
            app.admit_ready_owner_command(
                peers[0],
                frame,
                &ClientMessage::decode(&command).unwrap(),
            )
            .unwrap();
            for f in frame..frame + 6 {
                app.tick_ready_owner(peers[0], f);
                observe(&mut app, f);
            }
        }
        let settled = paired_positions(&app)[0].unwrap();
        assert_eq!(settled, (peers[0], 1, [96, 145]));
        let walk = ClientMessage::decode(&[0x01, 98, 0, 145, 0]).unwrap();
        app.admit_ready_owner_command(peers[0], 14, &walk).unwrap();
        for (tick, x) in expected.into_iter().enumerate() {
            if tick == 2 && blocked {
                let room = &app.owner_rooms.as_ref().unwrap()[0];
                let mut collision = room
                    .ordinary_walk
                    .as_ref()
                    .unwrap()
                    .collision
                    .lock()
                    .unwrap();
                let cell = collision.terrain_mut([98, 145]).unwrap();
                assert_eq!(*cell, 0);
                *cell |= 1;
            }
            if tick > 0 {
                let frame = 13 + tick as u32;
                app.tick_ready_owner(peers[0], frame);
                let out = observe(&mut app, frame);
                let records: Vec<_> = out
                    .iter()
                    .filter(|p| matches!(p.message.opcode(), 0x0d | 0x0f | 0x10 | 0x15 | 0x16))
                    .map(|p| (p.to, p.message.encode()))
                    .collect();
                let literal: &[u8] = match tick {
                    1 => &[0x0f, 0, 1, 0, 0, 0, 1, 98, 0, 145, 0, 0, 96, 0, 145, 0],
                    2 if blocked => &[0x0d, 0, 1, 0, 0, 0, 7, 96, 0, 145, 0, 0, 100],
                    6 if !blocked => &[0x0d, 0, 1, 0, 0, 0, 7, 98, 0, 145, 0, 0, 100],
                    _ => &[],
                };
                assert_eq!(
                    records,
                    (!literal.is_empty())
                        .then(|| (peers[1].connection, literal.to_vec()))
                        .into_iter()
                        .collect::<Vec<_>>()
                );
            }
            let refused = blocked && tick >= 2;
            let x = if refused { expected[0] } else { x };
            let active = tick < 6 && !refused;
            let owner = app.owner_rooms.as_ref().unwrap()[0]
                .occupant
                .as_ref()
                .unwrap();
            let cursor = owner.ordinary_walk.as_ref().unwrap();
            assert_eq!(cursor.precise(), [x, 0x00918000]);
            assert_eq!(cursor.destination, active.then_some(target));
            assert_eq!(owner.placement.position, [(x >> 16) as u16, 145]);
            assert_eq!(
                owner.movement_mode,
                if active {
                    OwnerMovementMode::TownWalk
                } else {
                    OwnerMovementMode::Neutral
                }
            );
        }
        for p in peers {
            app.save(p).unwrap();
            app.fixed_peer_unlinked(p);
        }
        floor.check_files();
    }
}

#[test]
fn outside_the_old_room_neighborhood_discards_both_dirty_modes() {
    use crate::character::ordinary_walk::WalkObservation as Dirty;

    let floor = full_life_fixture();
    let (_, app) = open_walk(&floor);
    let room = &app.owner_rooms.as_ref().unwrap()[0].prepared;
    let partition = [0, 1, 2, 3, 4].map(|x| [x..x + 1, 0..3]);
    let topology =
        PreparedRoomTopology::new(&room.collision, room.level_id, Some(&partition)).unwrap();
    let snapshot = |seat: usize, pos: [u16; 2]| PeerSnapshot {
        peer: Peer {
            identity: [PRIMARY_CHARACTER, SECONDARY_CHARACTER][seat],
            connection: ConnectionId((seat + 1) as u64),
        },
        unit_id: NonZeroU32::new((seat + 1) as u32).unwrap(),
        name: [NAME.as_bytes(), PEER_NAME.as_bytes()][seat],
        class_id: 0,
        roster_level: None,
        position: Position {
            x: pos[0],
            y: pos[1],
        },
    };
    let mover = snapshot(0, [93, 123]);
    let visible = snapshot(1, [93, 121]);
    let distant = snapshot(1, [103, 121]);
    let mut visibility = PeerVisibility::default();
    let project = |state: &mut PeerVisibility, viewer: PeerSnapshot<'_>, mode| {
        let rooms = [mover, viewer].map(|p| {
            topology
                .room_at([i64::from(p.position.x), i64::from(p.position.y)])
                .unwrap()
        });
        let near = room_in_view(&topology, rooms[1], rooms[0]);
        let out = state.reconcile_walk_room_edges(
            &party::Party::default(),
            [Some(mover), Some(viewer)],
            near,
            rooms.map(Some),
            [None; 2],
            [Some(mode), Some(Dirty::Quiet)],
            &|_, _| true,
        );
        (
            near,
            out.into_iter()
                .map(|r| (r.reply.to, r.reply.message.encode()))
                .collect::<Vec<_>>(),
        )
    };
    for mode in [Dirty::Begin { flags: 1, target: [95, 123] }, Dirty::Stop(100)] {
        let (near, assignment) = project(&mut visibility, visible, mode);
        assert!(near);
        assert!(
            assignment
                .iter()
                .all(|(_, p)| !matches!(p[0], 0x0d | 0x0f | 0x10 | 0x16))
        );
        assert!(
            assignment
                .iter()
                .any(|(to, p)| *to == visible.peer.connection && p[0] == 0x59)
        );
        let (near, out) = project(&mut visibility, distant, mode);
        assert!(!near);
        assert!(
            out.iter()
                .any(|(to, p)| *to == distant.peer.connection && p[0] == 0x0a)
        );
        assert!(
            out.iter()
                .all(|(_, p)| !matches!(p[0], 0x0d | 0x0f | 0x10 | 0x16))
        );
        // Already outside, with no pending removal, is also silent.
        let (_, out) = project(&mut visibility, distant, mode);
        assert!(out.is_empty());
    }
}

#[path = "ordinary_walk_border_tests.rs"]
mod border;

#[path = "ordinary_walk_path_tests.rs"]
mod path_commands;
