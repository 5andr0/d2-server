use std::{
    fs,
    io::{self, Read as _, Write as _},
    net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream},
    num::{NonZeroU16, NonZeroU32, NonZeroU64, NonZeroUsize},
    sync::mpsc,
    thread,
    time::Instant,
};

use d2_save::save_header::{SaveHeader, checksum};
use crate::{
    data_source::DataSource,
    host,
    session::{self, Application, ApplicationLoad},
    transport::Compression,
};
use d2_gs::{d2gs_compression::Inbound, d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c}, monsters::{self, AssignStop, MonsterPacket}, skill_casts::{CastCommand, CastHand, CastRepeat, CastTarget}};
use d2_items::items::ItemAction;

use super::{
    AUTHORED_ACT, COMPLETE_ROOM, HASH, NAME, PAUSE_TIMEOUT, TIMEOUT, TOKEN, assert_released,
    authored_character_archives, begin_hosted_peer, expect_leave, fixture, leave_host,
    placed_owner, receive_frame, save, send, walk_to,
};
use crate::{
    character::{
        CharacterAdmission, PreparedEncounterLootSpec, PreparedEncounterSpec,
        PreparedEncounterTargetSpec, PreparedRoomSpec,
    },
    preset_resources::fixtures::authored_character_archives_with_loot,
};

#[path = "encounter_tests/prepared_ground_sweep_tests.rs"]
mod prepared_ground_sweep_tests;

const FIRST_DELAY: u64 = 3;
const PERIOD: u64 = 3;
const INITIAL_LIFE_Q8: u16 = 0x0100;
const LIFE: u8 = 6;

fn encounter_spec(delay: u64) -> PreparedEncounterSpec {
    PreparedEncounterSpec {
        actor_position: [98, 145],
        actor_health: NonZeroU32::new(4).unwrap(),
        initial_target_life_q8: NonZeroU16::new(INITIAL_LIFE_Q8).unwrap(),
        first_action_delay: NonZeroU64::new(delay).unwrap(),
        action_period: NonZeroU64::new(PERIOD).unwrap(),
        action_radius: 1,
        seed: 0,
    }
}

fn configure(app: &mut CharacterAdmission) {
    app.configure_encounter(encounter_spec(FIRST_DELAY), None)
        .unwrap();
}

fn owner_life_q8(app: &CharacterAdmission) -> u16 {
    placed_owner(app).encounter.as_ref().unwrap().target_life_q8
}

fn initial_life() -> ServerMessage {
    ServerMessage::StatWord(s2c::StatWord {
        stat: LIFE,
        value: INITIAL_LIFE_Q8,
    })
}

fn depleted_life() -> ServerMessage {
    ServerMessage::StatByte(s2c::StatByte {
        stat: LIFE,
        value: 0,
    })
}

#[derive(Debug, PartialEq)]
enum Observation {
    Frame {
        frame: u64,
        before: u16,
        after: u16,
        commands: usize,
        output: Vec<ServerMessage>,
    },
    Released {
        frame: u64,
        life: u16,
    },
}

struct EncounterObserver<'a> {
    application: &'a mut CharacterAdmission,
    observations: mpsc::Sender<Observation>,
    resume: mpsc::Receiver<()>,
    pause_after: fn(u8, u64) -> bool,
    admissions: u8,
    first_ready_frame: Option<u64>,
    last_frame: u64,
}

impl Application for EncounterObserver<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.application.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.admissions += 1;
        self.first_ready_frame = None;
        self.last_frame = 0;
        self.application.load()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.last_frame = u64::from(frame);
        self.application.advance(frame, commands)
    }

    fn queue_active_pongs(&self) -> bool {
        self.application.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.application.leave_precedes_pending_hotkeys()
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.application.owner_ready_for_load_complete()
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let before = owner_life_q8(self.application);
        let output = self.application.advance_ready_owner(frame, commands)?;
        if output.iter().any(|message| {
            matches!(message, ServerMessage::ItemWorld(item)
                if item.action == ItemAction::PutInContainer.raw())
        }) {
            let committed = self
                .application
                .ready_owner()
                .and_then(|owner| owner.inventory.as_ref())
                .and_then(|inventory| inventory.save_plan(None, None).append);
            assert!(committed.is_some());
        }
        self.observations
            .send(Observation::Frame {
                frame,
                before,
                after: owner_life_q8(self.application),
                commands: commands.len(),
                output: output.clone(),
            })
            .map_err(io::Error::other)?;

        let start = *self.first_ready_frame.get_or_insert(frame);
        if (self.pause_after)(self.admissions, frame - start) {
            // Wait before polling the next accepted frame.
            self.resume
                .recv_timeout(PAUSE_TIMEOUT)
                .map_err(io::Error::other)?;
        }
        Ok(output)
    }

    fn save(&mut self) -> io::Result<()> {
        let life = owner_life_q8(self.application);
        self.application.save()?;
        self.observations
            .send(Observation::Released {
                frame: self.last_frame,
                life,
            })
            .map_err(io::Error::other)
    }
}

fn admission(
    address: SocketAddr,
    compression: Compression,
    observed: &mpsc::Receiver<Observation>,
    targeted: bool,
    after_portal: impl FnOnce(&mut Inbound<TcpStream>),
) -> (Inbound<TcpStream>, u64) {
    let (mut peer, _) = begin_hosted_peer(
        address,
        compression,
        NAME,
        1,
        Some(COMPLETE_ROOM),
        Some(AUTHORED_ACT),
        after_portal,
    );
    let Observation::Frame {
        frame,
        before: INITIAL_LIFE_Q8,
        after: INITIAL_LIFE_Q8,
        commands: 0,
        output,
    } = observed.recv_timeout(TIMEOUT).unwrap()
    else {
        panic!("expected the first quiet owner frame with one point of committed life");
    };
    if targeted {
        assert_eq!(output, [target_assignment(), initial_life()]);
        let assigned = receive_frame(&mut peer);
        assert_eq!(
            assigned,
            [
                0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 98, 0, 145, 0, 128, 14, 1
            ]
        );
        assert_eq!(
            ServerMessage::decode(&assigned).unwrap(),
            target_assignment()
        );
        let Some((MonsterPacket::Assign(spawn), 14)) = monsters::decode(&assigned).unwrap() else {
            panic!("expected a complete monster assignment");
        };
        let bits = spawn.decode_bits(None);
        assert_eq!(bits.stop, AssignStop::Complete);
        assert_eq!(bits.mode, monsters::mode::NEUTRAL);
        assert!(bits.components.is_none() && bits.unique.is_none());
        assert!(bits.stored_owner.is_none() && bits.stats.is_empty());
    } else {
        assert_eq!(output, [initial_life()]);
    }
    let baseline = receive_frame(&mut peer);
    assert_eq!(baseline, [0x1e, 6, 0x00, 0x01]);
    assert_eq!(ServerMessage::decode(&baseline).unwrap(), initial_life());
    (peer, frame)
}

fn expect_frame(
    observed: &mpsc::Receiver<Observation>,
    frame: u64,
    before: u16,
    after: u16,
    commands: usize,
    output: Vec<ServerMessage>,
) {
    assert_eq!(
        observed.recv_timeout(TIMEOUT).unwrap(),
        Observation::Frame {
            frame,
            before,
            after,
            commands,
            output,
        }
    );
}

#[test]
fn prepared_owner_encounter_updates_committed_life_once_through_host() {
    let (_directory, opened) = fixture(Some(COMPLETE_ROOM), Some(AUTHORED_ACT), false);
    let (ticket, mut app) = opened.unwrap();
    configure(&mut app);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let (observations, observed) = mpsc::channel();
    let (release_host, resume) = mpsc::channel();
    thread::scope(|scope| {
        let application = &mut app;
        let stop = &stop;
        let server = scope.spawn(move || {
            host::serve_with_stop(
                listener,
                Compression::Raw,
                &ticket,
                &mut EncounterObserver {
                    application,
                    observations,
                    resume,
                    pause_after: |admission, age| admission > 1 && age == FIRST_DELAY - 1,
                    admissions: 0,
                    first_ready_frame: None,
                    last_frame: 0,
                },
                NonZeroUsize::new(3),
                stop,
            )
        });

        let (mut peer, first) = admission(address, Compression::Raw, &observed, false, |_| {});
        let due = first + FIRST_DELAY;
        for frame in first + 1..due {
            expect_frame(
                &observed,
                frame,
                INITIAL_LIFE_Q8,
                INITIAL_LIFE_Q8,
                0,
                vec![],
            );
        }
        expect_frame(&observed, due, INITIAL_LIFE_Q8, 0, 0, vec![depleted_life()]);
        let hit = receive_frame(&mut peer);
        assert_eq!(hit, [0x1d, 6, 0]);
        assert_eq!(ServerMessage::decode(&hit).unwrap(), depleted_life());

        for frame in due + 1..=due + PERIOD {
            expect_frame(&observed, frame, 0, 0, 0, vec![]);
        }
        leave_host(&mut peer);
        loop {
            match observed.recv_timeout(TIMEOUT).unwrap() {
                Observation::Frame {
                    before: 0,
                    after: 0,
                    output,
                    ..
                } if output.is_empty() => {}
                Observation::Released { life: 0, .. } => break,
                other => panic!("unexpected output or life after depletion: {other:?}"),
            }
        }

        let (mut peer, first) = admission(address, Compression::Raw, &observed, false, |_| {});
        let terminal_due = first + FIRST_DELAY;
        for frame in first + 1..terminal_due {
            expect_frame(
                &observed,
                frame,
                INITIAL_LIFE_Q8,
                INITIAL_LIFE_Q8,
                0,
                vec![],
            );
        }
        send(&mut peer, ClientMessage::EndGame(c2s::EndGame {}));
        release_host.send(()).unwrap();
        expect_leave(&mut peer);
        assert_eq!(
            observed.recv_timeout(TIMEOUT).unwrap(),
            Observation::Released {
                frame: terminal_due,
                life: INITIAL_LIFE_Q8,
            }
        );
        let (mut peer, first) = admission(address, Compression::Raw, &observed, false, |_| {});
        let stopped_due = first + FIRST_DELAY;
        for frame in first + 1..stopped_due {
            expect_frame(
                &observed,
                frame,
                INITIAL_LIFE_Q8,
                INITIAL_LIFE_Q8,
                0,
                vec![],
            );
        }
        stop.request_stop();
        release_host.send(()).unwrap();
        assert_eq!(receive_frame(&mut peer), [0xb0]);
        assert_eq!(receive_frame(&mut peer), [0x06]);
        assert_eq!(receive_frame(&mut peer), [0xb0]);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert_eq!(
            observed.recv_timeout(TIMEOUT).unwrap(),
            Observation::Released {
                frame: stopped_due - 1,
                life: INITIAL_LIFE_Q8,
            }
        );
        server.join().unwrap().unwrap();
        assert!(observed.try_recv().is_err());
    });
    assert_released(&app);
}

#[test]
fn prepared_owner_encounter_skips_rng_on_out_of_range_idle_turn() {
    const START_LIFE: u16 = 0x0400;
    const SECOND_HIT_LIFE: u16 = 0x0100;
    const START_WORD: [u8; 4] = [0x1e, 6, 0, 4];
    const FIRST_HIT: [u8; 4] = [0x1e, 6, 0, 2];
    const SECOND_HIT: [u8; 4] = [0x1e, 6, 0, 1];

    let step_into_range = walk_to([98, 145]).encode();
    assert_eq!(step_into_range, [0x01, 98, 0, 145, 0]);
    let quit = ClientMessage::EndGame(c2s::EndGame {}).encode();
    assert_eq!(quit, [0x69]);

    for compression in [Compression::Raw, Compression::Huffman] {
        let (directory, opened) = fixture(Some(COMPLETE_ROOM), Some(AUTHORED_ACT), false);
        let (ticket, mut application) = opened.unwrap();
        application
            .configure_encounter(
                PreparedEncounterSpec {
                    actor_position: [97, 145],
                    initial_target_life_q8: NonZeroU16::new(START_LIFE).unwrap(),
                    seed: 42,
                    ..encounter_spec(3)
                },
                None,
            )
            .unwrap();

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (inspections, inspection) = mpsc::channel();
        let (observations, observed) = mpsc::channel();
        let (next_frame, resume) = mpsc::channel();
        thread::scope(|scope| {
            let application = &mut application;
            let server = scope.spawn(move || {
                let deadline = Instant::now() + TIMEOUT;
                let socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => panic!("encounter test admission failed: {error}"),
                    }
                    assert!(
                        Instant::now() < deadline,
                        "encounter client did not connect"
                    );
                    thread::yield_now();
                };
                socket.set_nonblocking(false).unwrap();
                inspections.send(socket.try_clone().unwrap()).unwrap();
                let end = session::run_connection(
                    socket,
                    compression,
                    &ticket,
                    &mut EncounterObserver {
                        application,
                        observations,
                        resume,
                        pause_after: |_, age| (1..=10).contains(&age),
                        admissions: 0,
                        first_ready_frame: None,
                        last_frame: 0,
                    },
                )
                .unwrap();
                assert!(matches!(end, session::SessionEnd::Left), "{end:?}");
            });

            let (mut peer, _) = begin_hosted_peer(
                address,
                compression,
                NAME,
                1,
                Some(COMPLETE_ROOM),
                Some(AUTHORED_ACT),
                |_| {},
            );
            let socket = inspection.recv_timeout(TIMEOUT).unwrap();
            let Observation::Frame {
                frame: first,
                before: START_LIFE,
                after: START_LIFE,
                commands: 0,
                output,
            } = observed.recv_timeout(TIMEOUT).unwrap()
            else {
                panic!("expected the first written-ready encounter frame");
            };
            assert_eq!(output, [ServerMessage::decode(&START_WORD).unwrap()]);
            assert_eq!(receive_frame(&mut peer), START_WORD);

            // The missed due turn at age 3 leaves the first damage draw available
            // for age 6. The walk at age 4 is the sole intervening command.
            let timeline = [
                (1, START_LIFE, 0, None),
                (2, START_LIFE, 0, None),
                (3, START_LIFE, 0, None),
                (4, START_LIFE, 1, None),
                (5, START_LIFE, 0, None),
                (6, 0x0200, 0, Some(FIRST_HIT)),
                (7, 0x0200, 0, None),
                (8, 0x0200, 0, None),
                (9, SECOND_HIT_LIFE, 0, Some(SECOND_HIT)),
            ];
            let mut life = START_LIFE;
            for (age, after, commands, reply) in timeline {
                let expected = reply
                    .into_iter()
                    .map(|wire| ServerMessage::decode(&wire).unwrap())
                    .collect();
                expect_frame(&observed, first + age, life, after, commands, expected);
                life = after;
                if age == 3 {
                    send_to_paused_session(&mut peer, &socket, &step_into_range);
                }
                next_frame.send(()).unwrap();
                if let Some(wire) = reply {
                    assert_eq!(receive_frame(&mut peer), wire);
                }
            }

            expect_frame(&observed, first + 10, life, SECOND_HIT_LIFE, 0, vec![]);
            send_to_paused_session(&mut peer, &socket, &quit);
            drop(socket);
            next_frame.send(()).unwrap();
            expect_leave(&mut peer);
            assert_eq!(
                observed.recv_timeout(TIMEOUT).unwrap(),
                Observation::Released {
                    frame: first + 11,
                    life: SECOND_HIT_LIFE
                }
            );
            server.join().unwrap();
            assert!(observed.try_recv().is_err());
        });
        assert_released(&application);
        assert_eq!(
            fs::read(directory.path().join("character.d2s")).unwrap(),
            save()
        );
    }
}

const TARGET_ID: u32 = 0x1122_3344;
const TARGET_CLASS: u16 = 0x1234;
const TARGET_DELAY: u64 = 4;

fn target_assignment() -> ServerMessage {
    ServerMessage::AssignNpc(s2c::AssignNpc {
        unit_id: TARGET_ID,
        class_id: TARGET_CLASS,
        x: 98,
        y: 145,
        life: 128,
        bits: vec![1],
    })
}

fn target_defeat() -> ServerMessage {
    ServerMessage::NpcState(s2c::NpcState {
        unit_id: TARGET_ID,
        message: 9,
        x: 98,
        y: 145,
        life: 40,
        hit_class: 0,
    })
}

fn target_removal() -> ServerMessage {
    ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 1,
        unit_id: TARGET_ID,
    })
}

fn strike(unit_type: u32, unit_id: u32) -> ClientMessage {
    ClientMessage::Cast(CastCommand {
        hand: CastHand::Left,
        repeat: CastRepeat::Press,
        target: CastTarget::Unit { unit_type, unit_id },
        stand: false,
    })
}

#[test]
fn prepared_owner_strike_defeats_only_the_published_target_on_a_due_frame() {
    let directory = authored_character_archives();
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let path = directory.path().join("character.d2s");
    fs::write(&path, save()).unwrap();
    let room = crate::character::PreparedRoomSpec {
        encounter: Some(encounter_spec(TARGET_DELAY)),
        ..COMPLETE_ROOM.spec(Some(AUTHORED_ACT))
    };
    let target = PreparedEncounterTargetSpec {
        unit_id: NonZeroU32::new(TARGET_ID).unwrap(),
        class_id: TARGET_CLASS,
        strike_damage: NonZeroU32::new(4).unwrap(),
        strike_radius: 1,
        strike_recovery: NonZeroU64::new(PERIOD).unwrap(),
    };
    let (ticket, mut app) = CharacterAdmission::open_with_prepared_encounter_target(
        &path,
        None,
        HASH,
        TOKEN,
        &mut archives,
        room,
        target,
    )
    .unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let (observations, observed) = mpsc::channel();
    let (next_frame, resume) = mpsc::channel();
    thread::scope(|scope| {
        let application = &mut app;
        let stop = &stop;
        let server = scope.spawn(move || {
            host::serve_with_stop(
                listener,
                Compression::Raw,
                &ticket,
                &mut EncounterObserver {
                    application,
                    observations,
                    resume,
                    pause_after: |admission, age| admission == 1 && matches!(age, 1..=3 | 5),
                    admissions: 0,
                    first_ready_frame: None,
                    last_frame: 0,
                },
                NonZeroUsize::new(2),
                stop,
            )
        });

        let (mut peer, first) = admission(address, Compression::Raw, &observed, true, |_| {});
        let expect_life = |age, commands, output| {
            expect_frame(
                &observed,
                first + age,
                INITIAL_LIFE_Q8,
                INITIAL_LIFE_Q8,
                commands,
                output,
            );
        };
        expect_life(1, 0, vec![]);
        send(&mut peer, strike(0, TARGET_ID));
        next_frame.send(()).unwrap();
        expect_life(2, 1, vec![]);
        send(&mut peer, strike(1, TARGET_ID + 1));
        next_frame.send(()).unwrap();
        expect_life(3, 1, vec![]);

        let command = strike(1, TARGET_ID);
        assert_eq!(command.encode(), [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11]);
        send(&mut peer, command);
        next_frame.send(()).unwrap();
        expect_life(TARGET_DELAY, 1, vec![target_defeat()]);
        let defeat = receive_frame(&mut peer);
        assert_eq!(
            defeat,
            [0x69, 0x44, 0x33, 0x22, 0x11, 9, 98, 0, 145, 0, 40, 0]
        );
        assert_eq!(ServerMessage::decode(&defeat).unwrap(), target_defeat());
        let Some((defeated, 12)) = monsters::decode(&defeat).unwrap() else {
            panic!("expected a complete monster defeat");
        };
        assert_eq!(defeated.modes(), [monsters::mode::DEAD]);
        assert_eq!(defeated.direction(), Some(40));

        expect_life(5, 0, vec![]);
        send(&mut peer, strike(1, TARGET_ID));
        next_frame.send(()).unwrap();
        expect_life(6, 1, vec![]);
        expect_life(TARGET_DELAY + PERIOD, 0, vec![]);
        leave_host(&mut peer);

        loop {
            match observed.recv_timeout(TIMEOUT).unwrap() {
                Observation::Frame {
                    before: INITIAL_LIFE_Q8,
                    after: INITIAL_LIFE_Q8,
                    output,
                    ..
                } if output.is_empty() => {}
                Observation::Released {
                    life: INITIAL_LIFE_Q8,
                    ..
                } => break,
                other => panic!("unexpected output or life after actor defeat: {other:?}"),
            }
        }

        // A fresh admission publishes a fresh target. Without a strike this actor retaliates.
        let (mut peer, first) = admission(address, Compression::Raw, &observed, true, |_| {});
        let due = first + TARGET_DELAY;
        for frame in first + 1..due {
            expect_frame(
                &observed,
                frame,
                INITIAL_LIFE_Q8,
                INITIAL_LIFE_Q8,
                0,
                vec![],
            );
        }
        expect_frame(
            &observed,
            due,
            INITIAL_LIFE_Q8,
            0,
            0,
            vec![depleted_life(), target_removal()],
        );
        assert_eq!(receive_frame(&mut peer), [0x1d, LIFE, 0]);
        let withdrawal = receive_frame(&mut peer);
        assert_eq!(withdrawal, [0x0a, 1, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!(
            ServerMessage::decode(&withdrawal).unwrap(),
            target_removal()
        );
        expect_frame(&observed, due + 1, 0, 0, 0, vec![]);
        leave_host(&mut peer);
        server.join().unwrap().unwrap();
    });
    assert_released(&app);
}

const LOOT_ID: u32 = 0x5566_7788;
const GROUND_LOOT: [u8; 22] = [
    0x9c, 0x00, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x4c, 0x0c, 0x20,
    0x12, 0x00, 0x2f, 0x4e, 0x0f, 0x04,
];
const STORED_LOOT: [u8; 20] = [
    0x9c, 0x04, 0x14, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0x00, 0xa0, 0x00, 0x65, 0x00, 0x24, 0x82,
    0x17, 0xa7, 0x07, 0x02,
];
const BASELINE_ITEM: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x28\x82\x17\xa7\x07\x02";
const APPENDED_ITEM: &[u8; 14] = b"JM\x10\0\xa0\0\x65\0\x24\x82\x17\xa7\x07\x02";

fn pickup(item_id: u32, to_cursor: u32) -> ClientMessage {
    ClientMessage::PickupItem(c2s::PickupItem {
        unit_type: 4,
        unit_id: item_id,
        to_cursor,
    })
}

#[test]
fn prepared_owner_loot_persists_one_reachable_pickup_and_readmits_the_item() {
    let directory = authored_character_archives_with_loot(true);
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let path = directory.path().join("character.d2s");
    let output = directory.path().join("picked-up.d2s");
    let mut baseline = save();
    assert!(baseline.ends_with(b"JM\0\0JM\0\0"));
    let items = baseline.len() - 8;
    baseline[items + 2..items + 4].copy_from_slice(&1_u16.to_le_bytes());
    assert_eq!(
        baseline
            .splice(items + 4..items + 4, BASELINE_ITEM.iter().copied())
            .count(),
        0
    );
    let len = baseline.len() as u32;
    baseline[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&baseline);
    baseline[12..16].copy_from_slice(&sum.to_le_bytes());
    fs::write(&path, &baseline).unwrap();

    let room = PreparedRoomSpec {
        encounter: Some(encounter_spec(TARGET_DELAY)),
        ..COMPLETE_ROOM.spec(Some(AUTHORED_ACT))
    };
    let target = PreparedEncounterTargetSpec {
        unit_id: NonZeroU32::new(TARGET_ID).unwrap(),
        class_id: TARGET_CLASS,
        strike_damage: NonZeroU32::new(4).unwrap(),
        strike_radius: 1,
        strike_recovery: NonZeroU64::new(PERIOD).unwrap(),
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
        &path,
        &output,
        HASH,
        TOKEN,
        &mut archives,
        room,
        (target, loot, None),
    )
    .unwrap();

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = host::StopHandle::until_owner_panics();
    let (observations, observed) = mpsc::channel();
    let (next_frame, resume) = mpsc::channel();
    thread::scope(|scope| {
        let application = &mut app;
        let stop = &stop;
        let server = scope.spawn(move || {
            host::serve_with_stop(
                listener,
                Compression::Raw,
                &ticket,
                &mut EncounterObserver {
                    application,
                    observations,
                    resume,
                    pause_after: |admission, age| {
                        matches!(age, 1 | 2 | 4) || admission == 2 && matches!(age, 5..=9 | 11)
                    },
                    admissions: 0,
                    first_ready_frame: None,
                    last_frame: 0,
                },
                NonZeroUsize::new(3),
                stop,
            )
        });

        let ground = ServerMessage::decode(&GROUND_LOOT).unwrap();
        let stored = ServerMessage::decode(&STORED_LOOT).unwrap();
        let mut published = None;
        let mut prior_ids = Vec::new();
        for generation in 1..=3 {
            let (mut peer, first) = admission(address, Compression::Raw, &observed, true, |peer| {
                let wire = receive_frame(peer);
                assert_eq!(&wire[..4], &[0x9c, 4, 20, 16]);
                assert_eq!(&wire[8..], &BASELINE_ITEM[2..]);
                let ServerMessage::ItemWorld(item) = ServerMessage::decode(&wire).unwrap() else {
                    panic!("expected an owner inventory item before hotkeys");
                };
                assert!(![0, u32::MAX, LOOT_ID].contains(&item.item_id));
                assert!(!prior_ids.contains(&item.item_id));
                prior_ids.push(item.item_id);
            });
            let expect_life = |age, commands, packets| {
                expect_frame(
                    &observed,
                    first + age,
                    INITIAL_LIFE_Q8,
                    INITIAL_LIFE_Q8,
                    commands,
                    packets,
                );
            };
            let advance = |peer: &mut Inbound<TcpStream>, command, age, packets| {
                send(peer, command);
                next_frame.send(()).unwrap();
                expect_life(age, 1, packets);
            };

            expect_life(1, 0, vec![]);
            advance(&mut peer, pickup(LOOT_ID, 0), 2, vec![]);
            let mut defeat_packets = vec![target_defeat()];
            if generation < 3 {
                defeat_packets.push(ground.clone());
            }
            advance(&mut peer, strike(1, TARGET_ID), 3, defeat_packets);
            let defeat = receive_frame(&mut peer);
            assert_eq!(ServerMessage::decode(&defeat).unwrap(), target_defeat());
            if generation < 3 {
                assert_eq!(receive_frame(&mut peer), GROUND_LOOT);
            }
            expect_life(4, 0, vec![]);

            match generation {
                1 => {
                    send(&mut peer, ClientMessage::EndGame(c2s::EndGame {}));
                    next_frame.send(()).unwrap();
                    expect_leave(&mut peer);
                }
                2 => {
                    advance(&mut peer, walk_to([99, 146]), 5, vec![]);
                    advance(&mut peer, pickup(LOOT_ID, 0), 6, vec![]);
                    advance(&mut peer, walk_to([99, 145]), 7, vec![]);
                    advance(&mut peer, pickup(LOOT_ID + 1, 0), 8, vec![]);
                    // A cursor pickup still requires the item unit type.
                    advance(
                        &mut peer,
                        ClientMessage::PickupItem(c2s::PickupItem {
                            unit_type: 1,
                            unit_id: LOOT_ID,
                            to_cursor: 1,
                        }),
                        9,
                        vec![],
                    );
                    advance(&mut peer, pickup(LOOT_ID, 0), 10, vec![stored.clone()]);
                    assert_eq!(receive_frame(&mut peer), STORED_LOOT);
                    expect_life(11, 0, vec![]);
                    advance(&mut peer, pickup(LOOT_ID, 0), 12, vec![]);
                    leave_host(&mut peer);
                }
                3 => {
                    advance(&mut peer, pickup(LOOT_ID, 0), 5, vec![]);
                    leave_host(&mut peer);
                }
                _ => unreachable!(),
            }
            loop {
                match observed.recv_timeout(TIMEOUT).unwrap() {
                    Observation::Frame {
                        before: INITIAL_LIFE_Q8,
                        after: INITIAL_LIFE_Q8,
                        output,
                        ..
                    } if output.is_empty() => {}
                    Observation::Released {
                        life: INITIAL_LIFE_Q8,
                        ..
                    } => break,
                    other => panic!("unexpected loot output or owner life on leave: {other:?}"),
                }
            }
            match generation {
                1 => assert!(!output.exists()),
                2 => published = Some(fs::read(&output).unwrap()),
                3 => assert_eq!(
                    fs::read(&output).unwrap().as_slice(),
                    published.as_deref().unwrap()
                ),
                _ => unreachable!(),
            }
        }
        server.join().unwrap().unwrap();
    });
    assert_released(&app);
    assert_eq!(fs::read(&path).unwrap(), baseline);

    let (_, mut readmitted) = CharacterAdmission::open_with_prepared_room(
        &output,
        None,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
    )
    .unwrap();
    assert!(matches!(
        readmitted.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    let (saved, bytes) = readmitted.ready_saved_items().unwrap();
    SaveHeader::parse(bytes).unwrap();
    assert_eq!(saved.records.len(), 2);
    assert_eq!(saved.inventory, items..items + 4 + 2 * APPENDED_ITEM.len());
    let [old, new] = saved.records.as_slice() else {
        unreachable!();
    };
    assert_eq!(&bytes[old.bytes.clone()], BASELINE_ITEM);
    assert_eq!(&bytes[new.bytes.clone()], APPENDED_ITEM);
    assert_eq!(&bytes[saved.corpse.start..], b"JM\0\0");
    assert_eq!(new.parent, None);
    assert_eq!(
        (new.item.code, new.item.format, new.item.page),
        (*b"xqz ", 101, 1)
    );
    assert_eq!((new.item.x, new.item.y), (2, 1));
    readmitted.save().unwrap();
    assert_released(&readmitted);
}

fn send_to_paused_session(peer: &mut Inbound<TcpStream>, socket: &TcpStream, wire: &[u8]) {
    peer.write_all(wire).unwrap();
    // The owner callback is paused. Confirm the full packet is waiting before
    // resuming the session's next poll without consuming any of its input.
    let deadline = Instant::now() + TIMEOUT;
    let mut pending = vec![0; wire.len()];
    loop {
        match socket.peek(&mut pending) {
            Ok(len) if len == pending.len() => {
                assert_eq!(pending, wire);
                return;
            }
            Ok(0) => panic!("session closed before reading the command"),
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => panic!("failed to inspect paused session input: {error}"),
        }
        assert!(Instant::now() < deadline, "incomplete command at the host");
        thread::yield_now();
    }
}

#[test]
fn prepared_owner_ground_loot_expires_quietly_unless_claimed_on_its_due_frame() {
    enum Admission {
        Expiry,
        LeaveBeforeRemoval,
        HalfCloseBeforeRemoval,
        Claim,
    }

    const ADMISSIONS: [Admission; 4] = [
        Admission::Expiry,
        Admission::LeaveBeforeRemoval,
        Admission::HalfCloseBeforeRemoval,
        Admission::Claim,
    ];
    const DROP_AGE: u64 = 2;
    const LIFETIME: u64 = 3;
    const EXPIRY_AGE: u64 = DROP_AGE + LIFETIME;
    const WITHDRAW: [u8; 6] = [0x0a, 4, 0x88, 0x77, 0x66, 0x55];
    const STRIKE: [u8; 9] = [0x06, 1, 0, 0, 0, 0x44, 0x33, 0x22, 0x11];
    const PICKUP: [u8; 13] = [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0];

    let directory = authored_character_archives_with_loot(true);
    let path = directory.path().join("character.d2s");
    let baseline = save();
    fs::write(&path, &baseline).unwrap();
    assert_eq!(strike(1, TARGET_ID).encode(), STRIKE);
    assert_eq!(pickup(LOOT_ID, 0).encode(), PICKUP);
    let end_game = ClientMessage::EndGame(c2s::EndGame {}).encode();
    assert_eq!(end_game, [0x69]);
    let ground = ServerMessage::decode(&GROUND_LOOT).unwrap();
    let stored = ServerMessage::decode(&STORED_LOOT).unwrap();
    let withdrawn = ServerMessage::RemoveUnit(s2c::RemoveUnit {
        unit_type: 4,
        unit_id: LOOT_ID,
    });

    for (compression, output_name) in [
        (Compression::Raw, "picked-up-raw.d2s"),
        (Compression::Huffman, "picked-up-huffman.d2s"),
    ] {
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let output = directory.path().join(output_name);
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
            lifetime: NonZeroU64::new(LIFETIME),
        };
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_encounter_loot(
            &path,
            &output,
            HASH,
            TOKEN,
            &mut archives,
            room,
            (target, loot, None),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (inspections, inspection) = mpsc::channel();
        let (reports, observed) = mpsc::channel();
        let (next_frame, resume) = mpsc::channel();
        thread::scope(|scope| {
            let application = &mut app;
            let server = scope.spawn(move || {
                let mut observer = EncounterObserver {
                    application,
                    observations: reports,
                    resume,
                    pause_after: |_, age| (1..=EXPIRY_AGE + 4).contains(&age),
                    admissions: 0,
                    first_ready_frame: None,
                    last_frame: 0,
                };
                for admission_case in ADMISSIONS {
                    let deadline = Instant::now() + TIMEOUT;
                    let socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                            Err(error) => panic!("loot test admission failed: {error}"),
                        }
                        assert!(
                            Instant::now() < deadline,
                            "loot test client did not connect"
                        );
                        thread::yield_now();
                    };
                    socket.set_nonblocking(false).unwrap();
                    inspections.send(socket.try_clone().unwrap()).unwrap();
                    let result =
                        session::run_connection(socket, compression, &ticket, &mut observer)
                            .unwrap();
                    if matches!(admission_case, Admission::HalfCloseBeforeRemoval) {
                        assert!(
                            matches!(result, session::SessionEnd::Disconnected),
                            "{result:?}"
                        );
                    } else {
                        assert!(matches!(result, session::SessionEnd::Left), "{result:?}");
                    }
                }
            });

            for admission_case in ADMISSIONS {
                let expires = !matches!(admission_case, Admission::Claim);
                let (mut peer, first) = admission(address, compression, &observed, true, |_| {});
                let socket = inspection.recv_timeout(TIMEOUT).unwrap();
                let expect_life = |age, commands, packets| {
                    expect_frame(
                        &observed,
                        first + age,
                        INITIAL_LIFE_Q8,
                        INITIAL_LIFE_Q8,
                        commands,
                        packets,
                    );
                };
                let resume = || next_frame.send(()).unwrap();

                expect_life(1, 0, vec![]);
                send_to_paused_session(&mut peer, &socket, &STRIKE);
                resume();
                expect_life(DROP_AGE, 1, vec![target_defeat(), ground.clone()]);
                resume();
                assert_eq!(receive_frame(&mut peer), target_defeat().encode());
                assert_eq!(receive_frame(&mut peer), GROUND_LOOT);

                for age in DROP_AGE + 1..EXPIRY_AGE {
                    expect_life(age, 0, vec![]);
                    if !expires && age == EXPIRY_AGE - 1 {
                        send_to_paused_session(&mut peer, &socket, &PICKUP);
                    }
                    resume();
                }
                if matches!(admission_case, Admission::LeaveBeforeRemoval) {
                    expect_life(EXPIRY_AGE, 0, vec![]);
                    // The leave is pending before E+1 and outranks its ready-owner work.
                    send_to_paused_session(&mut peer, &socket, &end_game);
                    drop(socket);
                    resume();
                    expect_leave(&mut peer);
                    assert_eq!(
                        observed.recv_timeout(TIMEOUT).unwrap(),
                        Observation::Released {
                            frame: first + EXPIRY_AGE + 1,
                            life: INITIAL_LIFE_Q8,
                        }
                    );
                } else if matches!(admission_case, Admission::HalfCloseBeforeRemoval) {
                    expect_life(EXPIRY_AGE, 0, vec![]);
                    peer.get_mut().shutdown(Shutdown::Write).unwrap();
                    // The owner is still paused at E. Check that the ordinary
                    // EOF is waiting before letting it poll again.
                    let deadline = Instant::now() + TIMEOUT;
                    loop {
                        match socket.peek(&mut [0]) {
                            Ok(0) => break,
                            Ok(_) => panic!("unexpected input before the client's FIN"),
                            Err(error)
                                if matches!(
                                    error.kind(),
                                    io::ErrorKind::WouldBlock
                                        | io::ErrorKind::TimedOut
                                        | io::ErrorKind::Interrupted
                                ) => {}
                            Err(error) => panic!("failed to inspect paused session EOF: {error}"),
                        }
                        assert!(
                            Instant::now() < deadline,
                            "client FIN did not reach the host"
                        );
                        thread::yield_now();
                    }
                    drop(socket);
                    resume();
                    assert_eq!(peer.read(&mut [0]).unwrap(), 0);
                    assert_eq!(
                        observed.recv_timeout(TIMEOUT).unwrap(),
                        Observation::Released {
                            frame: first + EXPIRY_AGE,
                            life: INITIAL_LIFE_Q8,
                        }
                    );
                    assert!(matches!(
                        observed.try_recv(),
                        Err(mpsc::TryRecvError::Empty)
                    ));
                } else {
                    if expires {
                        expect_life(EXPIRY_AGE, 0, vec![]);
                        resume();
                        expect_life(EXPIRY_AGE + 1, 0, vec![withdrawn.clone()]);
                        resume();
                        assert_eq!(receive_frame(&mut peer), WITHDRAW);
                    } else {
                        expect_life(EXPIRY_AGE, 1, vec![stored.clone()]);
                        resume();
                        assert_eq!(receive_frame(&mut peer), STORED_LOOT);
                        expect_life(EXPIRY_AGE + 1, 0, vec![]);
                        resume();
                    }
                    expect_life(EXPIRY_AGE + 2, 0, vec![]);
                    send_to_paused_session(&mut peer, &socket, &PICKUP);
                    resume();
                    expect_life(EXPIRY_AGE + 3, 1, vec![]);
                    resume();
                    expect_life(EXPIRY_AGE + 4, 0, vec![]);
                    resume();
                    super::expect_pong(&mut peer);
                    assert!(!output.exists());
                    drop(socket);
                    leave_host(&mut peer);
                    loop {
                        match observed.recv_timeout(TIMEOUT).unwrap() {
                            Observation::Frame { output, .. } if output.is_empty() => {}
                            Observation::Released {
                                life: INITIAL_LIFE_Q8,
                                ..
                            } => break,
                            other => panic!("unexpected loot output on leave: {other:?}"),
                        }
                    }
                }
                assert_eq!(output.exists(), !expires);
                assert_eq!(fs::read(&path).unwrap(), baseline);
            }
            server.join().unwrap();
        });
        assert_released(&app);
        let (_, mut readmitted) = CharacterAdmission::open_with_prepared_room(
            &output,
            None,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        assert!(matches!(
            readmitted.load().unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        let (saved, bytes) = readmitted.ready_saved_items().unwrap();
        SaveHeader::parse(bytes).unwrap();
        assert_eq!(saved.records.len(), 1);
        assert_eq!(&bytes[saved.records[0].bytes.clone()], APPENDED_ITEM);
        assert_eq!(&bytes[saved.corpse.start..], b"JM\0\0");
        readmitted.save().unwrap();
        assert_released(&readmitted);
    }
}

#[test]
fn prepared_owner_returned_loot_rearms_expiry_and_persists_one_reclaimed_item() {
    use d2_gs::movement::MoveCommand;

    const LIFETIME: u64 = 3;
    const RETURN_AGE: u64 = 10;
    const RETURN_EXPIRY: u64 = RETURN_AGE + LIFETIME;
    const PROBE_AGE: u64 = RETURN_EXPIRY + 3;
    const PICKUP: [u8; 13] = [0x16, 4, 0, 0, 0, 0x88, 0x77, 0x66, 0x55, 0, 0, 0, 0];
    const DROP: [u8; 5] = [0x17, 0x88, 0x77, 0x66, 0x55];
    const WRONG_DROP: [u8; 5] = [0x17, 0x89, 0x77, 0x66, 0x55];
    const LIFT: [u8; 5] = [0x19, 0x88, 0x77, 0x66, 0x55];
    const LIFTED: [u8; 25] = [
        0x9d, 0x05, 0x19, 0x10, 0x88, 0x77, 0x66, 0x55, 0, 1, 0, 0, 0, 0x10, 0, 0xa0, 0, 0x65,
        0x10, 0x24, 0x82, 0x17, 0xa7, 0x07, 0x02,
    ];
    const RETURNED: [u8; 22] = [
        0x9c, 0x02, 0x16, 0x10, 0x88, 0x77, 0x66, 0x55, 0x10, 0, 0xa0, 0, 0x65, 0x4c, 0x0c, 0x20,
        0x12, 0, 0x2f, 0x4e, 0x0f, 0x04,
    ];
    const WITHDRAW: [u8; 6] = [0x0a, 4, 0x88, 0x77, 0x66, 0x55];

    assert_eq!(
        ClientMessage::DropItem(c2s::DropItem { item_id: LOOT_ID }).encode(),
        DROP
    );
    assert_eq!(
        ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: LOOT_ID }).encode(),
        LIFT
    );
    assert_eq!(pickup(LOOT_ID, 0).encode(), PICKUP);

    let directory = authored_character_archives_with_loot(true);
    let path = directory.path().join("return-source.d2s");
    let mut baseline = save();
    assert!(baseline.ends_with(b"JM\0\0JM\0\0"));
    let items = baseline.len() - 8;
    baseline[items + 2..items + 4].copy_from_slice(&1_u16.to_le_bytes());
    assert_eq!(
        baseline
            .splice(items + 4..items + 4, BASELINE_ITEM.iter().copied())
            .count(),
        0
    );
    let len = baseline.len() as u32;
    baseline[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&baseline);
    baseline[12..16].copy_from_slice(&sum.to_le_bytes());
    fs::write(&path, &baseline).unwrap();

    let strike = strike(1, TARGET_ID).encode();
    let end_game = ClientMessage::EndGame(c2s::EndGame {}).encode();
    let ping = MoveCommand::Ping { tick: 1, delay: 0 }.encode();
    let return_then_try_pickup = [ping.as_slice(), &DROP, &PICKUP].concat();
    let mut pong = [0; 33];
    pong[0] = 0x8f;
    let ground = ServerMessage::decode(&GROUND_LOOT).unwrap();
    let stored = ServerMessage::decode(&STORED_LOOT).unwrap();
    let lifted = ServerMessage::decode(&LIFTED).unwrap();
    let returned = ServerMessage::decode(&RETURNED).unwrap();
    let withdrawn = ServerMessage::decode(&WITHDRAW).unwrap();

    for (compression, output_name) in [
        (Compression::Raw, "returned-raw.d2s"),
        (Compression::Huffman, "returned-huffman.d2s"),
    ] {
        let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
        let output = directory.path().join(output_name);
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
            lifetime: NonZeroU64::new(LIFETIME),
        };
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_encounter_loot(
            &path,
            &output,
            HASH,
            TOKEN,
            &mut archives,
            room,
            (target, loot, None),
        )
        .unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let (inspections, inspection) = mpsc::channel();
        let (reports, observed) = mpsc::channel();
        let (next_frame, resume) = mpsc::channel();
        thread::scope(|scope| {
            let application = &mut app;
            let server = scope.spawn(move || {
                let mut observer = EncounterObserver {
                    application,
                    observations: reports,
                    resume,
                    pause_after: |_, age| (1..=PROBE_AGE).contains(&age),
                    admissions: 0,
                    first_ready_frame: None,
                    last_frame: 0,
                };
                for _ in 0..2 {
                    let deadline = Instant::now() + TIMEOUT;
                    let socket = loop {
                        match listener.accept() {
                            Ok((socket, _)) => break socket,
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                            Err(error) => panic!("item return test admission failed: {error}"),
                        }
                        assert!(
                            Instant::now() < deadline,
                            "item return client did not connect"
                        );
                        thread::yield_now();
                    };
                    socket.set_nonblocking(false).unwrap();
                    inspections.send(socket.try_clone().unwrap()).unwrap();
                    let end = session::run_connection(socket, compression, &ticket, &mut observer)
                        .unwrap();
                    assert!(matches!(end, session::SessionEnd::Left), "{end:?}");
                }
            });

            for reclaim in [false, true] {
                assert!(!output.exists());
                let (mut peer, first) = admission(address, compression, &observed, true, |peer| {
                    let wire = receive_frame(peer);
                    assert_eq!(&wire[..4], &[0x9c, 4, 20, 16]);
                    let id = u32::from_le_bytes(wire[4..8].try_into().unwrap());
                    assert!(![0, u32::MAX, LOOT_ID].contains(&id));
                    assert_eq!(&wire[8..], &BASELINE_ITEM[2..]);
                });
                let socket = inspection.recv_timeout(TIMEOUT).unwrap();
                let expect = |age, commands, packets| {
                    expect_frame(
                        &observed,
                        first + age,
                        INITIAL_LIFE_Q8,
                        INITIAL_LIFE_Q8,
                        commands,
                        packets,
                    );
                };
                let resume = || next_frame.send(()).unwrap();
                let accept = |peer: &mut Inbound<TcpStream>, wire: &[u8], age, count, packets| {
                    if !wire.is_empty() {
                        send_to_paused_session(peer, &socket, wire);
                    }
                    resume();
                    expect(age, count, packets);
                };

                expect(1, 0, vec![]);
                accept(
                    &mut peer,
                    &strike,
                    2,
                    1,
                    vec![target_defeat(), ground.clone()],
                );
                resume();
                assert_eq!(receive_frame(&mut peer), target_defeat().encode());
                assert_eq!(receive_frame(&mut peer), GROUND_LOOT);

                expect(3, 0, vec![]);
                accept(&mut peer, &PICKUP, 4, 1, vec![stored.clone()]);
                resume();
                assert_eq!(receive_frame(&mut peer), STORED_LOOT);

                // The original ground deadline passes while the item is owned.
                expect(5, 0, vec![]);
                accept(&mut peer, &DROP, 6, 1, vec![]);
                accept(&mut peer, &LIFT, 7, 1, vec![lifted.clone()]);
                resume();
                assert_eq!(receive_frame(&mut peer), LIFTED);

                expect(8, 0, vec![]);
                accept(&mut peer, &WRONG_DROP, 9, 1, vec![]);
                // The new Ping drains the complete buffered commands before the
                // owner turn. Count both item commands on that accepted frame.
                accept(
                    &mut peer,
                    &return_then_try_pickup,
                    RETURN_AGE,
                    2,
                    vec![returned.clone()],
                );
                resume();

                // The Pong uses its own dispatch gate. Require one exact Pong
                // independently of the order among the owner's item records.
                let mut pong_pending = true;
                let mut expect_item = |peer: &mut Inbound<TcpStream>, expected: &[u8]| {
                    let mut wire = receive_frame(peer);
                    if wire == pong {
                        assert!(std::mem::take(&mut pong_pending));
                        wire = receive_frame(peer);
                    }
                    assert_eq!(wire, expected);
                };
                expect_item(&mut peer, &RETURNED);
                expect(RETURN_AGE + 1, 0, vec![]);
                accept(&mut peer, &DROP, RETURN_AGE + 2, 1, vec![]);

                if reclaim {
                    accept(&mut peer, &PICKUP, RETURN_EXPIRY, 1, vec![stored.clone()]);
                    resume();
                    expect_item(&mut peer, &STORED_LOOT);
                    expect(RETURN_EXPIRY + 1, 0, vec![]);
                    resume();
                } else {
                    accept(&mut peer, &[], RETURN_EXPIRY, 0, vec![]);
                    accept(
                        &mut peer,
                        &[],
                        RETURN_EXPIRY + 1,
                        0,
                        vec![withdrawn.clone()],
                    );
                    resume();
                    expect_item(&mut peer, &WITHDRAW);
                }
                expect(PROBE_AGE - 1, 0, vec![]);
                accept(&mut peer, &PICKUP, PROBE_AGE, 1, vec![]);
                if pong_pending {
                    assert_eq!(receive_frame(&mut peer), pong);
                }

                assert!(!output.exists());
                send_to_paused_session(&mut peer, &socket, &end_game);
                drop(socket);
                resume();
                expect_leave(&mut peer);
                assert_eq!(
                    observed.recv_timeout(TIMEOUT).unwrap(),
                    Observation::Released {
                        frame: first + PROBE_AGE + 1,
                        life: INITIAL_LIFE_Q8,
                    }
                );
                assert_eq!(output.exists(), reclaim);
                assert_eq!(fs::read(&path).unwrap(), baseline);
            }
            server.join().unwrap();
        });
        assert_released(&app);

        let (_, mut readmitted) = CharacterAdmission::open_with_prepared_room(
            &output,
            None,
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        assert!(matches!(
            readmitted.load().unwrap(),
            ApplicationLoad::ReadyGrouped(_)
        ));
        let (saved, bytes) = readmitted.ready_saved_items().unwrap();
        SaveHeader::parse(bytes).unwrap();
        let [original, reclaimed] = saved.records.as_slice() else {
            panic!("expected exactly the original item and one reclaimed item");
        };
        assert_eq!(&bytes[original.bytes.clone()], BASELINE_ITEM);
        assert_eq!(&bytes[reclaimed.bytes.clone()], APPENDED_ITEM);
        assert_eq!(reclaimed.parent, None);
        assert_eq!((reclaimed.item.x, reclaimed.item.y), (2, 1));
        assert_eq!(&bytes[saved.corpse.start..], b"JM\0\0");
        readmitted.save().unwrap();
        assert_released(&readmitted);
    }
}

#[test]
fn prepared_owner_queues_large_saved_inventory_in_record_order() {
    use d2_items::items::{
        BodyLoc, InvPage, ItemBase, ItemCode, ItemLocation, decode_item_packet,
    };

    let directory = authored_character_archives_with_loot(true);
    let mut archives = DataSource::open_legacy(directory.path(), true).unwrap();
    let path = directory.path().join("character.d2s");
    let positions: Vec<_> = (0_u8..30)
        .rev()
        .map(|cell| [cell % 10, cell / 10])
        .collect();
    let mut bytes = save();
    assert!(bytes.ends_with(b"JM\0\0JM\0\0"));
    let items = bytes.len() - 8;
    let corpse = bytes.split_off(items + 4);
    bytes[items + 2..items + 4].copy_from_slice(&30_u16.to_le_bytes());
    for &[x, y] in &positions {
        let mut record = *BASELINE_ITEM;
        // The stored location puts x at bit 49 and the lowest y bits at bit 53.
        record[8] = (x << 1) | (y << 5);
        bytes.extend(record);
    }
    bytes.extend(corpse);
    let len = bytes.len() as u32;
    bytes[8..12].copy_from_slice(&len.to_le_bytes());
    let sum = checksum(&bytes);
    bytes[12..16].copy_from_slice(&sum.to_le_bytes());
    fs::write(&path, bytes).unwrap();

    let (_, mut app) = CharacterAdmission::open_with_prepared_room(
        &path,
        None,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
    )
    .unwrap();
    let ApplicationLoad::ReadyQueued(bootstrap) = app.load().unwrap() else {
        panic!("30 saved inventory packets must use the queued bootstrap");
    };
    assert!(app.owner_ready_for_load_complete());

    let (prefix, rest) = bootstrap.split_at(6);
    let (inventory, suffix) = rest.split_at(positions.len());
    let opcodes = |messages: &[ServerMessage]| {
        messages
            .iter()
            .map(ServerMessage::opcode)
            .collect::<Vec<_>>()
    };
    assert_eq!(opcodes(prefix), [0x59, 0xaa, 0x76, 0x94, 0x0b, 0x5f]);
    assert_eq!(opcodes(suffix), [0x7b, 0x03, 0x53, 0x07, 0x15]);
    let mut live_ids = std::collections::BTreeSet::new();
    for (message, [x, y]) in inventory.iter().zip(positions) {
        let wire = message.encode();
        assert_eq!(&wire[..4], &[0x9c, 4, 20, 16]);
        let (item, used) = decode_item_packet(&wire).unwrap().unwrap();
        assert_eq!((wire.len(), used), (20, 20));
        assert!(item.owner.is_none());
        assert!(![0, u32::MAX].contains(&item.item_id));
        assert!(live_ids.insert(item.item_id));
        assert_eq!(item.item.base, Some(ItemBase::Code(ItemCode(*b"xqz "))));
        assert_eq!(item.item.format, Some(101));
        assert_eq!(
            item.item.location,
            Some(ItemLocation::Stored {
                body_loc: BodyLoc::None,
                x,
                y,
                page: Some(InvPage::Inventory)
            }),
        );
    }
    assert!(inventory.len() * 20 > ApplicationLoad::GROUPED_MAX_BYTES);
    app.save().unwrap();
    assert_released(&app);
}

#[test]
fn prepared_owner_encounter_uses_absolute_frames_across_u32_wrap() {
    let (_directory, opened) = fixture(Some(COMPLETE_ROOM), Some(AUTHORED_ACT), false);
    let (_, mut app) = opened.unwrap();
    configure(&mut app);
    assert!(matches!(
        app.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(app.owner_ready_for_load_complete());

    // The host normally supplies these absolute frames after writing LoadComplete.
    let first = u64::from(u32::MAX) - 1;
    assert_eq!(
        app.advance_ready_owner(first, &[]).unwrap(),
        [initial_life()]
    );
    assert_eq!(owner_life_q8(&app), INITIAL_LIFE_Q8);
    for frame in first + 1..first + FIRST_DELAY {
        assert!(app.advance_ready_owner(frame, &[]).unwrap().is_empty());
        assert_eq!(owner_life_q8(&app), INITIAL_LIFE_Q8);
    }
    let due = first + FIRST_DELAY;
    assert_eq!(
        app.advance_ready_owner(due, &[]).unwrap(),
        [depleted_life()]
    );
    assert_eq!(owner_life_q8(&app), 0);
    assert!(
        app.advance_ready_owner(due + PERIOD, &[])
            .unwrap()
            .is_empty()
    );
    assert_eq!(owner_life_q8(&app), 0);

    app.save().unwrap();
    assert_released(&app);
}
