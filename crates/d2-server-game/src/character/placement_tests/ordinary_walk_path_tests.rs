//! Check walking, running and unit pursuit on a generated floor around (93,123). The observer sees
//! 0x10 for a nearby target or 0x0F with the last path point otherwise. Movement runs before the
//! update, so the first packet includes the first step.
//!
//! Town walk, targeted run and stop use movement bytes 1, 0x18 and 7. Walking and running advance
//! by 0x6000 and 0x9000 per frame in 16.16 subtiles.
use super::*;

const LIFE: u8 = 100;

fn begin(target: [u16; 2], from: [u16; 2]) -> Vec<u8> {
    let mut p = vec![0x0f, 0, 1, 0, 0, 0, 1];
    p.extend_from_slice(&target[0].to_le_bytes());
    p.extend_from_slice(&target[1].to_le_bytes());
    p.push(0);
    p.extend_from_slice(&from[0].to_le_bytes());
    p.extend_from_slice(&from[1].to_le_bytes());
    p
}

fn begin_to_unit(flags: u8, target_id: u32, from: [u16; 2]) -> Vec<u8> {
    let mut p = vec![0x10, 0, 1, 0, 0, 0, flags, 0];
    p.extend_from_slice(&target_id.to_le_bytes());
    p.extend_from_slice(&from[0].to_le_bytes());
    p.extend_from_slice(&from[1].to_le_bytes());
    p
}

fn stop(at: [u16; 2]) -> Vec<u8> {
    let mut p = vec![0x0d, 0, 1, 0, 0, 0, 7];
    p.extend_from_slice(&at[0].to_le_bytes());
    p.extend_from_slice(&at[1].to_le_bytes());
    p.extend_from_slice(&[0, LIFE]);
    p
}

fn walk_to(x: u16, y: u16) -> Vec<u8> {
    let mut p = vec![0x01];
    p.extend_from_slice(&x.to_le_bytes());
    p.extend_from_slice(&y.to_le_bytes());
    p
}

fn run_to_unit(unit_type: u32, id: u32) -> Vec<u8> {
    let mut p = vec![0x04];
    p.extend_from_slice(&unit_type.to_le_bytes());
    p.extend_from_slice(&id.to_le_bytes());
    p
}

struct PathCase {
    name: &'static str,
    walls: Vec<[u16; 2]>,
    /// (frames after the first command, bytes).
    inputs: Vec<(u32, Vec<u8>)>,
    /// What the observer sees: (frames after the first command, movement records).
    seen: Vec<(u32, Vec<u8>)>,
    frames: u32,
    /// The mover's center when the case ends.
    end: [u16; 2],
}

fn cases() -> Vec<PathCase> {
    vec![
        // A walk to the current subtile stops pursuit. Repeating it while idle still sends
        // a stop, whereas a missing unit never reaches path calculation.
        PathCase {
            name: "zero-point walk during pursuit and from idle",
            walls: Vec::new(),
            inputs: vec![
                (0, run_to_unit(0, 2)),
                (1, walk_to(94, 123)),
                (2, run_to_unit(0, 99)),
                (3, walk_to(94, 123)),
            ],
            seen: vec![
                (0, begin_to_unit(0x18, 2, [94, 123])),
                (1, stop([94, 123])),
                (3, stop([94, 123])),
            ],
            frames: 5,
            end: [94, 123],
        },
        // Route below the wall through (93,124), (95,126), (97,124) and (97,123). Each straight
        // cell takes three frames. Each diagonal takes seven steps of 0x43e0 per axis and a final
        // clamped step. The 22 frames end at offset 21.
        PathCase {
            name: "walk into a wall",
            walls: vec![[95, 122], [95, 123], [95, 124]],
            inputs: vec![(0, walk_to(97, 123))],
            seen: vec![(0, begin([97, 123], [93, 123])), (21, stop([97, 123]))],
            frames: 40,
            end: [97, 123],
        },
        // The target lies inside a 3x3 block. The route ends at (94,123) after two 0x6000 steps and
        // a final 0x4000 step.
        PathCase {
            name: "blocked target",
            walls: (96..=98).flat_map(|x| (122..=124).map(move |y| [x, y])).collect(),
            inputs: vec![(0, walk_to(97, 123))],
            seen: vec![(0, begin([94, 123], [93, 123])), (2, stop([94, 123]))],
            frames: 8,
            end: [94, 123],
        },
        // Two frames toward (98,123) reach cell 94 at 0x5e4000. Retargeting starts a ten-step
        // return to (90,123). The first step reaches cell 93 at 0x5de000 before the update.
        PathCase {
            name: "interrupted path",
            walls: Vec::new(),
            inputs: vec![(0, walk_to(98, 123)), (2, walk_to(90, 123))],
            seen: vec![
                (0, begin([98, 123], [93, 123])),
                (2, begin([90, 123], [93, 123])),
                (11, stop([90, 123])),
            ],
            frames: 16,
            end: [90, 123],
        },
        // Run toward (103,123) with stamina. Two size-2 players on the same row are in reach at a
        // separation of three. The first update shows cell 94. Twelve steps of 0x9000 reach cell
        // 100 and the next frame ends pursuit.
        PathCase {
            name: "run to a unit",
            walls: Vec::new(),
            inputs: vec![(0, run_to_unit(0, 2))],
            seen: vec![(0, begin_to_unit(0x18, 2, [94, 123])), (12, stop([100, 123]))],
            frames: 16,
            end: [100, 123],
        },
    ]
}

struct PathProbe<'a> {
    app: &'a mut PairedCharacterAdmission,
    reports: mpsc::Sender<u32>,
    walls: Vec<[u16; 2]>,
    /// The mover's center and mode after its latest tick.
    last: Option<([u16; 2], OwnerMovementMode)>,
}

impl MultiPeerApplication for PathProbe<'_> {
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
        self.app.admit_ready_owner_command(peer, frame, command)
    }
    fn uses_ordinary_walk_timer(&self, peer: Peer) -> bool {
        self.app.uses_ordinary_walk_timer(peer)
    }
    fn tick_ready_owner(&mut self, peer: Peer, frame: u32) {
        if !self.walls.is_empty() {
            let room = &self.app.owner_rooms.as_ref().unwrap()[0];
            let mut cells = room.ordinary_walk.as_ref().unwrap().collision.lock().unwrap();
            for wall in self.walls.drain(..) {
                let cell = cells.terrain_mut(wall).unwrap();
                assert_eq!(*cell, 0, "floor cell {wall:?}");
                *cell |= 1;
            }
        }
        self.app.tick_ready_owner(peer, frame);
        if peer.identity == PRIMARY_CHARACTER {
            let room = &self.app.owner_rooms.as_ref().unwrap()[0];
            let owner = room.occupant.as_ref().unwrap();
            self.last = Some((owner.placement.position, owner.movement_mode));
        }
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
        let ready: Vec<_> = peers.collect();
        let mut output =
            self.app
                .observe_ready_peers_with_budget(frame, &mut ready.iter().copied(), remaining);
        for peer in &ready {
            output.push(PeerReply {
                to: peer.connection,
                message: ServerMessage::GoldSmall(s2c::GoldSmall {
                    amount: u8::try_from(frame).unwrap(),
                }),
            });
        }
        self.reports.send(frame).unwrap();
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

/// Runs one case; returns the differences.
fn run_path_case(floor: &FloorFixture, compression: Compression, case: &PathCase) -> Vec<String> {
    let (authorized, mut app) = open_walk(floor);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop_handle = host::StopHandle::until_owner_panics();
    let clock = AtomicU64::new(0);
    let samples = AtomicU64::new(0);
    let (tx, rx) = mpsc::channel();
    let mut diffs = Vec::new();
    thread::scope(|scope| {
        let server = scope.spawn(|| {
            let mut probe = PathProbe { app: &mut app, reports: tx, walls: case.walls.clone(), last: None };
            let coordinator = thread::current().id();
            let result = multi_peer::run_with_clock(listener, compression, &authorized, &mut probe, &stop_handle, || {
                if thread::current().id() == coordinator {
                    samples.fetch_add(1, Ordering::Release);
                }
                clock.load(Ordering::Acquire)
            });
            (result, probe.last)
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
        let anchor = samples.load(Ordering::Acquire) + 4;
        let deadline = Instant::now() + TIMEOUT;
        while samples.load(Ordering::Acquire) < anchor {
            assert!(Instant::now() < deadline, "game clock did not start");
            thread::yield_now();
        }
        let step = |frame: u32| {
            clock.store(u64::from(frame) * u64::from(FRAME_MILLIS), Ordering::Release);
            assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), frame);
        };
        step(1);
        for client in [&mut mover, &mut observer] {
            assert_eq!(receive_frame(client), [4]);
            catalogue_fence(client);
        }
        step(2);
        for client in [&mut mover, &mut observer] {
            let records = read_to_marker(client, 2);
            assert!(movement(&records).is_empty());
            catalogue_fence(client);
        }
        const FIRST: u32 = 3;
        for frame in FIRST..FIRST + case.frames {
            let elapsed = frame - FIRST;
            for (_, input) in case.inputs.iter().filter(|(at, _)| *at == elapsed) {
                mover.write_all(input).unwrap();
                catalogue_fence(&mut mover);
            }
            step(frame);
            let own = read_to_marker(&mut mover, frame);
            let seen = read_to_marker(&mut observer, frame);
            let want: Vec<&[u8]> =
                case.seen.iter().filter(|(at, _)| *at == elapsed).map(|(_, m)| m.as_slice()).collect();
            if movement(&seen) != want {
                diffs.push(format!("{} ({compression:?}) frame +{elapsed}: observer {:02x?}, want {want:02x?}", case.name, movement(&seen)));
            }
            if !movement(&own).is_empty() {
                diffs.push(format!("{} ({compression:?}) frame +{elapsed}: owner {:02x?}", case.name, movement(&own)));
            }
            for client in [&mut mover, &mut observer] {
                catalogue_fence(client);
            }
        }
        stop_handle.request_stop();
        let (result, last) = server.join().unwrap();
        result.unwrap();
        let (position, mode) = last.expect("mover ticks");
        if position != case.end {
            diffs.push(format!("{} ({compression:?}): ends at {position:?}, want {:?}", case.name, case.end));
        }
        if mode != OwnerMovementMode::Neutral {
            diffs.push(format!("{} ({compression:?}): mode {mode:?} at the end", case.name));
        }
    });
    diffs
}

#[test]
fn walk_and_run_commands_follow_the_ported_path_engine() {
    let floor = full_life_fixture();
    let mut diffs = Vec::new();
    for compression in [Compression::Raw, Compression::Huffman] {
        for case in cases() {
            diffs.extend(run_path_case(&floor, compression, &case));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}
