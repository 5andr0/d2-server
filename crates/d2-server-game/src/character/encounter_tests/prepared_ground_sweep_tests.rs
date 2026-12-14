use std::{
    fs, io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    num::{NonZeroU32, NonZeroU64},
    path::Path,
    sync::mpsc,
    thread,
    time::Instant,
};

use crate::session::JoinTicket;

use super::super::expect_pong;
use super::{
    APPENDED_ITEM, AUTHORED_ACT, Application, ApplicationLoad, COMPLETE_ROOM, CharacterAdmission,
    ClientMessage, Compression, GROUND_LOOT, HASH, Inbound, LOOT_ID, DataSource, NAME,
    PreparedEncounterLootSpec, PreparedEncounterTargetSpec, PreparedRoomSpec, STORED_LOOT,
    SaveHeader, ServerMessage, TARGET_CLASS, TARGET_ID, TIMEOUT, TOKEN, assert_released,
    authored_character_archives_with_loot, begin_hosted_peer, encounter_spec, expect_leave,
    initial_life, leave_host, pickup, placed_owner, receive_frame, s2c, save,
    send_to_paused_session, session, strike, target_assignment, target_defeat,
};

const FIRST: u64 = 1496;
const DROP: u64 = 1498;
const SWEEP: u64 = 1500;
const REMOVE: u64 = SWEEP + 1;
const QUIET: u64 = SWEEP + 2;
const STRIKE_WIRE: [u8; 9] = [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11];
const PICKUP_WIRE: [u8; 13] = [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0];
const REMOVE_WIRE: [u8; 6] = [0x0a, 4, 0x88, 0x77, 0x66, 0x55];
const ASSIGN_WIRE: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 98, 0, 145, 0, 128, 14, 1,
];
const DEFEAT_WIRE: [u8; 12] = [0x69, 0x44, 0x33, 0x22, 0x11, 9, 98, 0, 145, 0, 40, 0];
const LIFE_WIRE: [u8; 4] = [0x1e, 6, 0, 1];
const END_WIRE: [u8; 1] = [0x69];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Case {
    IdleExpiry,
    ClaimOnSweep,
    LeaveBeforeRemoval,
    DefaultLifetime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct LootState {
    available_next: bool,
    published: bool,
    acquired: bool,
}

const ABSENT: LootState = LootState {
    available_next: false,
    published: false,
    acquired: false,
};
const GROUND: LootState = LootState {
    available_next: true,
    published: true,
    ..ABSENT
};
const ACQUIRED: LootState = LootState {
    acquired: true,
    ..ABSENT
};

fn inspect(app: &CharacterAdmission, frame: u64) -> LootState {
    let owner = placed_owner(app);
    let loot = app
        .defeated_owner_encounter()
        .and_then(|encounter| encounter.loot.as_ref());
    LootState {
        available_next: loot.is_some_and(|loot| loot.state.grounded_before(frame + 1)),
        published: loot.is_some_and(|loot| loot.state.ground_publication().is_some()),
        acquired: owner
            .inventory
            .as_ref()
            .unwrap()
            .save_plan(None, None)
            .append
            .is_some(),
    }
}

fn open(
    input: &Path,
    output: &Path,
    archives: &mut DataSource,
    lifetime: Option<NonZeroU64>,
) -> (JoinTicket, CharacterAdmission) {
    let room = PreparedRoomSpec {
        encounter: Some(encounter_spec(64)),
        ..COMPLETE_ROOM.spec(Some(AUTHORED_ACT))
    };
    let target = PreparedEncounterTargetSpec {
        unit_id: NonZeroU32::new(TARGET_ID).unwrap(),
        class_id: TARGET_CLASS,
        strike_damage: NonZeroU32::new(4).unwrap(),
        strike_radius: 1,
        strike_recovery: NonZeroU64::MIN,
    };
    let loot = PreparedEncounterLootSpec {
        item_id: NonZeroU32::new(LOOT_ID).unwrap(),
        code: *b"xqz ",
        format: 101,
        component: 16,
        reach: 1,
        bag_at: [2, 1],
        lifetime: None,
    };
    let (ticket, mut app) = CharacterAdmission::open_with_prepared_encounter_loot(
        input,
        output,
        HASH,
        TOKEN,
        archives,
        room,
        (target, loot, None),
    )
    .unwrap();
    if let Some(lifetime) = lifetime {
        app.configure_loot_sweep(lifetime).unwrap();
    }
    (ticket, app)
}

#[test]
fn prepared_scalar_ground_sweep_uses_accepted_multiples_and_does_not_backfill() {
    let directory = authored_character_archives_with_loot(true);
    let input = directory.path().join("component.d2s");
    let output = directory.path().join("expired.d2s");
    let baseline = save();
    fs::write(&input, &baseline).unwrap();
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let (_, mut app) = open(&input, &output, &mut archives, NonZeroU64::new(1));
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let mut advance = |frame, commands: &[ClientMessage], state, packets: &[ServerMessage]| {
        assert_eq!(
            app.advance_ready_owner(frame, commands).unwrap(),
            packets,
            "frame {frame}"
        );
        assert_eq!(inspect(&app, frame), state, "frame {frame}");
    };
    let ground = ServerMessage::decode(&GROUND_LOOT).unwrap();
    advance(FIRST, &[], ABSENT, &[target_assignment(), initial_life()]);
    advance(FIRST + 1, &[], ABSENT, &[]);
    advance(
        DROP,
        &[strike(1, TARGET_ID)],
        GROUND,
        &[target_defeat(), ground],
    );
    // The stamp is due at 1499. Neither it nor a jump over 1500 is a sweep.
    advance(SWEEP - 1, &[], GROUND, &[]);
    advance(SWEEP + 1, &[], GROUND, &[]);
    advance(2 * SWEEP - 1, &[], GROUND, &[]);
    advance(2 * SWEEP, &[], ABSENT, &[]);
    // Skip the next observation and do not send a stale withdrawal on re-entry.
    advance(2 * SWEEP + 2, &[pickup(LOOT_ID, 0)], ABSENT, &[]);
    advance(2 * SWEEP + 3, &[], ABSENT, &[]);
    app.save().unwrap();
    assert_released(&app);
    assert!(!output.exists());
    assert_eq!(fs::read(&input).unwrap(), baseline);
}

#[derive(Debug, PartialEq)]
struct Frame {
    label: u64,
    commands: Vec<ClientMessage>,
    loot: LootState,
    output: Vec<ServerMessage>,
}

struct SweepObserver<'a> {
    app: &'a mut CharacterAdmission,
    frames: mpsc::Sender<Frame>,
    resume: mpsc::Receiver<()>,
    first_accepted: Option<u64>,
    first_label: u64,
}

impl Application for SweepObserver<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.app.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.first_accepted = None;
        self.app.load()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.app.advance(frame, commands)
    }

    fn queue_active_pongs(&self) -> bool {
        self.app.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.app.owner_ready_for_load_complete()
    }

    fn advance_ready_owner(
        &mut self,
        accepted: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        // Keep real scalar writer and accepted-frame ordering while starting near the sweep.
        let label = self.first_label + accepted - *self.first_accepted.get_or_insert(accepted);
        let output = self.app.advance_ready_owner(label, commands)?;
        if label <= QUIET {
            self.frames
                .send(Frame {
                    label,
                    commands: commands.to_vec(),
                    loot: inspect(self.app, label),
                    output: output.clone(),
                })
                .map_err(io::Error::other)?;
            if self.first_label == FIRST && label > FIRST {
                self.resume
                    .recv_timeout(TIMEOUT)
                    .map_err(io::Error::other)?;
            }
        }
        Ok(output)
    }

    fn save(&mut self) -> io::Result<()> {
        self.app.save()
    }
}

fn accept(listener: &TcpListener) -> TcpStream {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                return socket;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("sweep fixture accept failed: {error}"),
        }
        assert!(
            Instant::now() < deadline,
            "sweep fixture client did not connect"
        );
        thread::yield_now();
    }
}

fn expect_frame(
    reports: &mpsc::Receiver<Frame>,
    label: u64,
    commands: &[ClientMessage],
    loot: LootState,
    output: &[ServerMessage],
) {
    assert_eq!(
        reports.recv_timeout(TIMEOUT).unwrap(),
        Frame {
            label,
            commands: commands.to_vec(),
            loot,
            output: output.to_vec(),
        }
    );
}

fn expect_batch(peer: &mut Inbound<TcpStream>, compression: Compression, packets: &[&[u8]]) {
    let before = peer.frames();
    for &expected in packets {
        assert_eq!(receive_frame(peer), expected);
    }
    assert_eq!(
        peer.frames() - before,
        usize::from(compression == Compression::Huffman)
    );
}

fn bootstrap(
    address: SocketAddr,
    compression: Compression,
    frames: &mpsc::Receiver<Frame>,
    label: u64,
) -> Inbound<TcpStream> {
    let (mut peer, _) = begin_hosted_peer(
        address,
        compression,
        NAME,
        1,
        Some(COMPLETE_ROOM),
        Some(AUTHORED_ACT),
        |_| {},
    );
    expect_frame(
        frames,
        label,
        &[],
        ABSENT,
        &[target_assignment(), initial_life()],
    );
    expect_batch(&mut peer, compression, &[&ASSIGN_WIRE, &LIFE_WIRE]);
    peer
}

fn run_capture(
    app: &mut CharacterAdmission,
    ticket: &JoinTicket,
    listener: &TcpListener,
    compression: Compression,
    case: Case,
) {
    let address = listener.local_addr().unwrap();
    let (inspections, inspection) = mpsc::channel();
    let (frames, reports) = mpsc::channel();
    let (next_frame, resume) = mpsc::channel();
    let ground = ServerMessage::decode(&GROUND_LOOT).unwrap();
    let stored = ServerMessage::decode(&STORED_LOOT).unwrap();
    let removed = ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 4,
        unit_id: LOOT_ID,
    });
    let claim = pickup(LOOT_ID, 0);
    thread::scope(|scope| {
        let server = scope.spawn(move || {
            let mut observer = SweepObserver {
                app,
                frames,
                resume,
                first_accepted: None,
                first_label: FIRST,
            };
            for generation in 0..=u8::from(case == Case::LeaveBeforeRemoval) {
                if generation == 1 {
                    observer.first_label = REMOVE;
                }
                let socket = accept(listener);
                inspections.send(socket.try_clone().unwrap()).unwrap();
                assert!(matches!(
                    session::run_connection(socket, compression, ticket, &mut observer).unwrap(),
                    session::SessionEnd::Left
                ));
                assert_released(observer.app);
            }
        });
        let resume = || next_frame.send(()).unwrap();
        let mut peer = bootstrap(address, compression, &reports, FIRST);
        let socket = inspection.recv_timeout(TIMEOUT).unwrap();
        expect_frame(&reports, FIRST + 1, &[], ABSENT, &[]);
        send_to_paused_session(&mut peer, &socket, &STRIKE_WIRE);
        resume();
        expect_frame(
            &reports,
            DROP,
            &[strike(1, TARGET_ID)],
            GROUND,
            &[target_defeat(), ground],
        );
        resume();
        expect_batch(&mut peer, compression, &[&DEFEAT_WIRE, &GROUND_LOOT]);
        expect_frame(&reports, SWEEP - 1, &[], GROUND, &[]);
        if case == Case::ClaimOnSweep {
            send_to_paused_session(&mut peer, &socket, &PICKUP_WIRE);
        }
        resume();
        match case {
            Case::ClaimOnSweep => expect_frame(
                &reports,
                SWEEP,
                &[claim.clone()],
                ACQUIRED,
                &[stored.clone()],
            ),
            Case::DefaultLifetime => expect_frame(&reports, SWEEP, &[], GROUND, &[]),
            _ => expect_frame(&reports, SWEEP, &[], ABSENT, &[]),
        }
        if case == Case::LeaveBeforeRemoval {
            send_to_paused_session(&mut peer, &socket, &END_WIRE);
            drop(socket);
            resume();
            expect_leave(&mut peer);
            let mut replacement = bootstrap(address, compression, &reports, REMOVE);
            drop(inspection.recv_timeout(TIMEOUT).unwrap());
            expect_frame(&reports, QUIET, &[], ABSENT, &[]);
            expect_pong(&mut replacement);
            leave_host(&mut replacement);
        } else {
            send_to_paused_session(&mut peer, &socket, &PICKUP_WIRE);
            resume();
            let state = match case {
                Case::IdleExpiry => {
                    expect_frame(&reports, REMOVE, &[claim.clone()], ABSENT, &[removed]);
                    send_to_paused_session(&mut peer, &socket, &PICKUP_WIRE);
                    resume();
                    expect_batch(&mut peer, compression, &[&REMOVE_WIRE]);
                    ABSENT
                }
                Case::ClaimOnSweep => {
                    expect_batch(&mut peer, compression, &[&STORED_LOOT]);
                    expect_frame(&reports, REMOVE, &[claim.clone()], ACQUIRED, &[]);
                    resume();
                    ACQUIRED
                }
                Case::DefaultLifetime => {
                    expect_frame(&reports, REMOVE, &[claim.clone()], ACQUIRED, &[stored]);
                    resume();
                    expect_batch(&mut peer, compression, &[&STORED_LOOT]);
                    ACQUIRED
                }
                Case::LeaveBeforeRemoval => unreachable!(),
            };
            let commands = if case == Case::IdleExpiry {
                std::slice::from_ref(&claim)
            } else {
                &[]
            };
            expect_frame(&reports, QUIET, commands, state, &[]);
            resume();
            expect_pong(&mut peer);
            drop(socket);
            leave_host(&mut peer);
        }
        server.join().unwrap();
    });
}

#[test]
fn prepared_scalar_ground_sweep_orders_pickup_removal_and_readmission_on_raw_and_huffman() {
    let directory = authored_character_archives_with_loot(true);
    let input = directory.path().join("scalar.d2s");
    let baseline = save();
    fs::write(&input, &baseline).unwrap();
    assert_eq!(strike(1, TARGET_ID).encode(), STRIKE_WIRE);
    assert_eq!(pickup(LOOT_ID, 0).encode(), PICKUP_WIRE);
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    for compression in [Compression::Raw, Compression::Huffman] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        for case in [
            Case::IdleExpiry,
            Case::ClaimOnSweep,
            Case::LeaveBeforeRemoval,
            Case::DefaultLifetime,
        ] {
            let output = directory
                .path()
                .join(format!("{compression:?}-{case:?}.d2s"));
            let lifetime = (case != Case::DefaultLifetime).then(|| NonZeroU64::new(2).unwrap());
            let (ticket, mut app) = open(&input, &output, &mut archives, lifetime);
            run_capture(&mut app, &ticket, &listener, compression, case);
            if matches!(case, Case::ClaimOnSweep | Case::DefaultLifetime) {
                let written = fs::read(&output).unwrap();
                assert_eq!(SaveHeader::parse(&written).unwrap().name, NAME.as_bytes());
                let expected = [b"JM\x01\0".as_slice(), APPENDED_ITEM, b"JM\0\0"].concat();
                assert_eq!(&written[baseline.len() - 8..], expected);
            } else {
                assert!(!output.exists());
            }
            assert_eq!(fs::read(&input).unwrap(), baseline);
        }
    }
}
