use super::*;

#[path = "../../../../../tests/support/recurring_owner_life_fixture.rs"]
mod fixture;

use fixture::{
    FIRST_DELAY, FRACTION_GAIN, FRACTION_MAX, FRACTIONAL, LIFE_7, LIFE_8, PERIOD, START_LIFE,
    WHOLE_GAIN, WHOLE_MAX, with_life_stats,
};

fn open(data: &Path, input: &Path, gain: Option<u32>) -> (JoinTicket, CharacterAdmission) {
    let mut archives = DataSource::open_legacy(data, true).unwrap();
    let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
        input,
        None,
        HASH,
        TOKEN,
        &mut archives,
        COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
    )
    .unwrap();
    if let Some(gain) = gain {
        app.configure_prepared_owner_life_recurrence(
            NonZeroU64::new(FIRST_DELAY).unwrap(),
            NonZeroU64::new(PERIOD).unwrap(),
            NonZeroU32::new(gain).unwrap(),
        )
        .unwrap();
    }
    (ticket, app)
}

// Record the actual frame on which the session chooses to publish 0x04.
// The client consumes that marker before reading the accepted-frame reports.
struct RecurrenceObserver<'a> {
    paused: PausedOwnerStatusObserver<'a>,
    latest_frame: Option<u32>,
    readiness_frame: Cell<Option<u32>>,
}

impl Application for RecurrenceObserver<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.paused.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.latest_frame = None;
        self.readiness_frame.set(None);
        self.paused.load()
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        let ready = self.paused.owner_ready_for_load_complete();
        if ready && self.readiness_frame.get().is_none() {
            self.readiness_frame.set(self.latest_frame);
        }
        ready
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        self.latest_frame = Some(frame);
        self.paused.advance(frame, commands)
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        if self.paused.first_ready.is_none() {
            let ready = self.readiness_frame.get().expect("ready marker frame");
            assert_eq!(frame as u32, ready.wrapping_add(1));
        }
        self.paused.advance_ready_owner(frame, commands)
    }

    fn queue_active_pongs(&self) -> bool {
        self.paused.queue_active_pongs()
    }

    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.paused.leave_precedes_pending_hotkeys()
    }

    fn save(&mut self) -> io::Result<()> {
        self.paused.save()
    }
}

#[test]
fn prepared_recurring_owner_life_ticks_idle_over_raw_and_huffman() {
    const THROUGH: u64 = FIRST_DELAY + 2 * PERIOD;
    let (data, _) = prepared_idle_status_data_and_save();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("life.d2s");

    for (case, current, max, gain, first_tick, second_tick, sessions) in [
        (
            "integral clamp and readmission",
            START_LIFE,
            WHOLE_MAX,
            Some(WHOLE_GAIN),
            LIFE_7,
            LIFE_8,
            2,
        ),
        (
            "fractional clamp",
            START_LIFE,
            FRACTION_MAX,
            Some(FRACTION_GAIN),
            FRACTIONAL,
            &[][..],
            1,
        ),
        (
            "full life",
            WHOLE_MAX,
            WHOLE_MAX,
            Some(WHOLE_GAIN),
            &[][..],
            &[][..],
            1,
        ),
        (
            "zero life",
            0,
            WHOLE_MAX,
            Some(WHOLE_GAIN),
            &[][..],
            &[][..],
            1,
        ),
        (
            "default off",
            START_LIFE,
            WHOLE_MAX,
            None,
            &[][..],
            &[][..],
            1,
        ),
    ] {
        let baseline = with_life_stats(save(), current, max);
        fs::write(&input, &baseline).unwrap();
        for compression in [Compression::Raw, Compression::Huffman] {
            let (ticket, mut app) = open(data.path(), &input, gain);
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let (reports, observed) = mpsc::channel();
            let (resume, next) = mpsc::channel();
            thread::scope(|scope| {
                let application = &mut app;
                let stop = &stop;
                let server = scope.spawn(move || {
                    host::serve_with_stop(
                        listener,
                        compression,
                        &ticket,
                        &mut RecurrenceObserver {
                            paused: PausedOwnerStatusObserver {
                                application,
                                observed: reports,
                                resume: next,
                                first_ready: None,
                                pause_through: THROUGH,
                            },
                            latest_frame: None,
                            readiness_frame: Cell::new(None),
                        },
                        NonZeroUsize::new(sessions),
                        stop,
                    )
                });

                for _ in 0..sessions {
                    let (mut peer, _) = begin_hosted_owner(
                        address,
                        compression,
                        Some(COMPLETE_ROOM),
                        Some(AUTHORED_ACT),
                    );
                    let mut first_ready = None;
                    for offset in 0..=THROUGH {
                        let (accepted, commands, output) =
                            observed.recv_timeout(TIMEOUT).unwrap_or_else(|error| {
                                panic!("{case}, {compression:?}, +{offset}: {error}")
                            });
                        let origin = *first_ready.get_or_insert(accepted);
                        let expected = match offset {
                            FIRST_DELAY => first_tick,
                            tick if tick == FIRST_DELAY + PERIOD => second_tick,
                            _ => &[],
                        };
                        assert_eq!((accepted, commands), (origin + offset, 0), "{case}");
                        assert_eq!(output, expected, "{case}, accepted frame {accepted}");
                        resume.send(()).unwrap();
                        if !expected.is_empty() {
                            let before = peer.frames();
                            assert_eq!(
                                receive_frame(&mut peer),
                                expected,
                                "{case}, accepted frame {accepted}"
                            );
                            assert_eq!(
                                peer.frames() - before,
                                usize::from(compression == Compression::Huffman),
                            );
                        }
                    }

                    // No commands were sent after JoinAct while the timer was
                    // observed. A Pong fences all queued output before leave.
                    expect_pong(&mut peer);
                    leave_host(&mut peer);
                    assert_eq!(peer.dropped_frames(), 0);
                    assert_eq!(fs::read(&input).unwrap(), baseline, "{case}");
                }

                server.join().unwrap().unwrap();
                assert!(observed.try_recv().is_err());
            });
            assert_released(&app);
            assert_eq!(fs::read(&input).unwrap(), baseline, "{case}");
        }
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

fn load(app: &mut CharacterAdmission) {
    assert_released(app);
    let ApplicationLoad::ReadyGrouped(bootstrap) = app.load().unwrap() else {
        panic!("expected prepared owner admission");
    };
    assert!(app.owner_ready_for_load_complete());
    assert!(bootstrap.iter().all(|message| !matches!(
        message,
        ServerMessage::StatByte(s2c::StatByte { stat: 6, .. })
            | ServerMessage::StatWord(s2c::StatWord { stat: 6, .. })
            | ServerMessage::StatDword(s2c::StatDword { stat: 6, .. })
            | ServerMessage::Vitals(_)
    )));
}

#[track_caller]
fn expect_step(app: &mut CharacterAdmission, frame: u64, expected: &[u8]) {
    let packets = app.advance_ready_owner(frame, &[]).unwrap();
    assert_eq!(
        packets.len(),
        usize::from(!expected.is_empty()),
        "frame {frame}"
    );
    let bytes: Vec<_> = packets.iter().flat_map(ServerMessage::encode).collect();
    assert_eq!(bytes, expected, "frame {frame}");
}

fn authoritative_balance(app: &CharacterAdmission) -> Option<(u32, u32)> {
    let life = app.ready_owner()?.life_recurrence.as_ref()?;
    Some((life.current_q8, life.max_q8))
}

#[test]
fn prepared_recurring_owner_life_rearms_on_processed_frames_and_retires() {
    const LIFE_9: &[u8] = &[0x95, 9, 0x80, 8, 0xc0, 5, 0x60, 0x0c, 0x20, 0x12, 0, 0, 0];
    let (data, _) = prepared_idle_status_data_and_save();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("life.d2s");
    let max = 15 << 8;
    let baseline = with_life_stats(save(), START_LIFE, max);
    fs::write(&input, &baseline).unwrap();
    let (_, mut equipped_first) = open(data.path(), &input, None);
    equipped_first.configure_prepared_equipped_root().unwrap();
    let error = equipped_first
        .configure_prepared_owner_life_recurrence(
            NonZeroU64::new(FIRST_DELAY).unwrap(),
            NonZeroU64::new(PERIOD).unwrap(),
            NonZeroU32::new(WHOLE_GAIN).unwrap(),
        )
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "--prepared-owner-life-recurrence cannot be combined with --prepared-equipped-root"
    );
    let room = equipped_first.owner_room.as_ref().unwrap();
    assert!(room.prepared_equipped_root);
    assert!(room.life_recurrence.is_none());

    let (_, mut app) = open(data.path(), &input, Some(WHOLE_GAIN));
    let error = app.configure_prepared_equipped_root().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        error.to_string(),
        "--prepared-owner-life-recurrence cannot be combined with --prepared-equipped-root"
    );
    assert!(!app.owner_room.as_ref().unwrap().prepared_equipped_root);
    load(&mut app);
    assert_eq!(authoritative_balance(&app), Some((START_LIFE, max)));

    for (frame, expected, current) in [
        (100, &[][..], 5 << 8),
        (102, &[][..], 5 << 8),
        (115, LIFE_7, 7 << 8),
        (115, &[][..], 7 << 8),
        (118, &[][..], 7 << 8),
        (119, LIFE_9, 9 << 8),
        (119, &[][..], 9 << 8),
    ] {
        expect_step(&mut app, frame, expected);
        assert_eq!(authoritative_balance(&app), Some((current, max)));
    }
    app.save().unwrap();
    assert_released(&app);
    expect_step(&mut app, 123, &[]);
    expect_step(&mut app, 200, &[]);
    assert_eq!(authoritative_balance(&app), None);

    load(&mut app);
    assert_eq!(authoritative_balance(&app), Some((START_LIFE, max)));
    expect_step(&mut app, 201, &[]);
    expect_step(&mut app, 203, &[]);
    expect_step(&mut app, 204, LIFE_7);
    app.save().unwrap();

    // A representable first deadline can fire near the accepted-label limit.
    // The following period addition overflows and leaves no pending update.
    load(&mut app);
    expect_step(&mut app, u64::MAX - 4, &[]);
    expect_step(&mut app, u64::MAX - 1, LIFE_7);
    expect_step(&mut app, u64::MAX, &[]);
    assert_eq!(authoritative_balance(&app), Some((7 << 8, max)));
    app.save().unwrap();
    assert_released(&app);
    assert_eq!(fs::read(&input).unwrap(), baseline);

    // An unrepresentable first deadline never wraps or changes the balance.
    load(&mut app);
    expect_step(&mut app, u64::MAX - 2, &[]);
    expect_step(&mut app, u64::MAX, &[]);
    assert_eq!(authoritative_balance(&app), Some((START_LIFE, max)));
    app.save().unwrap();
    assert_released(&app);
    assert_eq!(fs::read(&input).unwrap(), baseline);

    // A due frame which commits an actual position change must use absolute
    // stat 6 even with integral old and new life and a one-step destination.
    load(&mut app);
    expect_step(&mut app, 1, &[]);
    let packets = app.advance_ready_owner(4, &[walk_to([98, 145])]).unwrap();
    assert_eq!(app.ready_owner().unwrap().placement.position, [98, 145]);
    assert_eq!(authoritative_balance(&app), Some((7 << 8, max)));
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].encode(), [0x1e, 6, 0, 7]);
    expect_step(
        &mut app,
        8,
        &[0x95, 9, 0x80, 8, 0xc0, 5, 0x40, 0x0c, 0x20, 0x12, 0, 0, 0],
    );
    app.save().unwrap();
    assert_released(&app);
    assert_eq!(fs::read(&input).unwrap(), baseline);

    for (start, max, gain, expected) in [
        (START_LIFE, FRACTION_MAX, FRACTION_GAIN, FRACTIONAL),
        // The new balance is whole, but a fractional previous balance
        // still needs stat 6.
        (0x0580, 7 << 8, FRACTION_GAIN, &[0x1e, 6, 0, 7]),
        (
            0xff80,
            0x0001_0040,
            FRACTION_GAIN,
            &[0x1f, 6, 0x40, 0, 1, 0],
        ),
        (START_LIFE, WHOLE_MAX, u32::MAX, LIFE_8),
    ] {
        let baseline = with_life_stats(save(), start, max);
        fs::write(&input, &baseline).unwrap();
        let (_, mut app) = open(data.path(), &input, Some(gain));
        load(&mut app);
        assert_eq!(authoritative_balance(&app), Some((start, max)));
        expect_step(&mut app, 1, &[]);
        expect_step(&mut app, 4, expected);
        expect_step(&mut app, 8, &[]);
        assert_eq!(authoritative_balance(&app), Some((max, max)));
        app.save().unwrap();
        assert_released(&app);
        assert_eq!(fs::read(&input).unwrap(), baseline);
    }

    for (life, max, dead) in [
        (START_LIFE, WHOLE_MAX, true),
        (9 << 8, WHOLE_MAX, false),
        (0, 0, false),
    ] {
        let mut source = save();
        if dead {
            source[36] |= DEAD_STATUS;
        }
        let baseline = with_life_stats(source, life, max);
        fs::write(&input, &baseline).unwrap();
        let (_, mut app) = open(data.path(), &input, Some(WHOLE_GAIN));
        load(&mut app);
        assert_eq!(authoritative_balance(&app), None);
        for frame in [1, 4, 8, 12] {
            expect_step(&mut app, frame, &[]);
        }
        app.save().unwrap();
        assert_released(&app);
        assert_eq!(fs::read(&input).unwrap(), baseline);
    }
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}
