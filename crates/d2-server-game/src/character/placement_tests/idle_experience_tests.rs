use super::*;

#[path = "../../../../../tests/support/authored_idle_experience.rs"]
mod fixture;

#[derive(Debug, PartialEq, Eq)]
enum FrameEvent {
    Generic(u32),
    ReadyOwner(u64, Vec<u8>),
    Saving(u32),
}

struct FrameProbe<'a> {
    application: &'a mut CharacterAdmission,
    reports: mpsc::Sender<FrameEvent>,
    permit: mpsc::Receiver<()>,
    frame: u32,
}

impl FrameProbe<'_> {
    fn pause(&self, event: FrameEvent) -> io::Result<()> {
        self.reports.send(event).map_err(io::Error::other)?;
        self.permit.recv_timeout(TIMEOUT).map_err(io::Error::other)
    }
}

impl Application for FrameProbe<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.application.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.application.load()
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.application.owner_ready_for_load_complete()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        assert!(commands.is_empty());
        let replies = self.application.advance(frame, commands)?;
        assert!(replies.is_empty());
        self.frame = frame;
        self.pause(FrameEvent::Generic(frame))?;
        Ok(replies)
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        assert!(commands.is_empty());
        let output = self.application.advance_ready_owner(frame, commands)?;
        let bytes = output.iter().flat_map(ServerMessage::encode).collect();
        self.pause(FrameEvent::ReadyOwner(frame, bytes))?;
        Ok(output)
    }

    fn save(&mut self) -> io::Result<()> {
        self.pause(FrameEvent::Saving(self.frame))?;
        self.application.save()
    }
}

#[track_caller]
fn expect_quiet(socket: &TcpStream) {
    socket.set_nonblocking(true).unwrap();
    let result = socket.peek(&mut [0]);
    socket.set_nonblocking(false).unwrap();
    assert_eq!(
        result.expect_err("unexpected wire data or EOF").kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn scalar_idle_experience_uses_only_accepted_ready_owner_frames() {
    use crate::preset_resources::fixtures::write_archive;

    let data = authored_character_archives();
    write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", fixture::STAT_COST)],
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("source.d2s");
    let original = fixture::with_zero_experience(save());
    fs::write(&input, &original).unwrap();
    let act = PreparedActSpec {
        map_seed: 0x8123_4567,
        object_seed: 0xfedc_ba98,
        environment_cycle: 3,
        environment_ticks: 61,
        eclipse: true,
    };
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();

    for compression in [Compression::Raw, Compression::Huffman] {
        let huffman = compression == Compression::Huffman;
        for (delay, callbacks) in [(1_u32, 3_u32), (3, 5), (3, 2)] {
            let output = directory
                .path()
                .join(format!("{compression:?}-{delay}-{callbacks}.d2s"));
            let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
                &input,
                Some(&output),
                HASH,
                TOKEN,
                &mut archives,
                COMPLETE_ROOM.spec(Some(act)),
            )
            .unwrap();
            app.configure_prepared_idle_experience(
                NonZeroU64::new(u64::from(delay)).unwrap(),
                fixture::TOTAL,
            )
            .unwrap();
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let (reports, observed) = mpsc::channel();
            let (resume, permit) = mpsc::channel();
            let (written, before, after) = thread::scope(|scope| {
                let stop = &stop;
                let application = &mut app;
                let server = scope.spawn(move || {
                    host::serve_with_stop(
                        listener,
                        compression,
                        &ticket,
                        &mut FrameProbe {
                            application,
                            reports,
                            permit,
                            frame: 0,
                        },
                        NonZeroUsize::new(1),
                        stop,
                    )
                });
                let expect_event = |expected| {
                    let actual = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(
                        actual, expected,
                        "{compression:?}, delay={delay}, callbacks={callbacks}"
                    );
                    assert!(
                        !output.try_exists().unwrap(),
                        "snapshot published before save"
                    );
                };
                let step = || resume.send(()).unwrap();

                let (mut peer, unit) =
                    begin_hosted_assignment(address, compression, NAME, 1, Some(act), |_| {});
                expect_room_visibility(&mut peer, COMPLETE_ROOM.tile, true);
                expect_reassign(&mut peer, unit, COMPLETE_ROOM.entry);

                // Frame 1 is stopped before normal dispatch. No 04 may be in the
                // bootstrap, including any bytes already prefetched by Inbound.
                expect_event(FrameEvent::Generic(1));
                peer.get_ref().set_nonblocking(true).unwrap();
                let result = peer.read(&mut [0]);
                peer.get_ref().set_nonblocking(false).unwrap();
                assert_eq!(
                    result
                        .expect_err("packet before the readiness frame")
                        .kind(),
                    io::ErrorKind::WouldBlock
                );
                assert_eq!(peer.dropped_frames(), 0);
                let mut wire = peer.into_inner();

                step();
                // If readiness were counted as an owner callback, this report
                // would be ReadyOwner(1), even for a delay that emits no packet yet.
                expect_event(FrameEvent::Generic(2));
                fixture::LOAD_COMPLETE.expect(&mut wire, huffman);
                expect_quiet(&wire);

                for index in 1..=callbacks {
                    let absolute = index + 1;
                    let due = index == delay;
                    let bytes = if due {
                        fixture::EXPERIENCE.decoded
                    } else {
                        &[]
                    };
                    step();
                    expect_event(FrameEvent::ReadyOwner(u64::from(absolute), bytes.to_vec()));
                    expect_quiet(&wire);
                    step();
                    // The preceding frame's owner output has finished writing
                    // before the next generic callback can report.
                    expect_event(FrameEvent::Generic(absolute + 1));
                    if due {
                        fixture::EXPERIENCE.expect(&mut wire, huffman);
                    }
                    expect_quiet(&wire);
                }

                // For the negative control the generic callback is already on
                // the due frame, but stop prevents the corresponding owner pass.
                let before = SystemTime::now();
                stop.request_stop();
                step();
                expect_event(FrameEvent::Saving(callbacks + 2));
                fixture::TERMINATED.expect(&mut wire, huffman);
                expect_quiet(&wire);
                step();
                fixture::EXIT.expect(&mut wire, huffman);
                let after = SystemTime::now();
                let written = if callbacks >= delay {
                    Some(fs::read(&output).unwrap())
                } else {
                    assert!(
                        !output.try_exists().unwrap(),
                        "pending grant published a save"
                    );
                    None
                };
                fixture::expect_shutdown_broadcast(&mut wire);
                server.join().unwrap().unwrap();
                assert!(matches!(
                    observed.try_recv(),
                    Err(mpsc::TryRecvError::Disconnected)
                ));
                (written, before, after)
            });
            assert_released(&app);
            if let Some(written) = written {
                fixture::assert_snapshot(&written, &original, before, after);
            }
            assert_eq!(fs::read(&input).unwrap(), original);
        }
    }
}

#[test]
fn scalar_idle_experience_stays_due_when_owner_reply_budget_is_full() {
    // A maximal Warden packet takes one entire group. The writer admits 130.
    let full_group = ServerMessage::Warden(s2c::Warden {
        data: vec![0x41; 509],
    });
    assert_eq!(full_group.encode().len(), 512);
    let mut budget = QueuedMessageBudget::default();
    budget
        .try_append(std::iter::repeat_n(&full_group, 130))
        .unwrap();
    assert!(budget.try_append([&full_group]).is_err());

    let mut grant = PreparedIdleExperience {
        frames: NonZeroU64::MIN,
        total: Some(fixture::TOTAL),
    }
    .attach()
    .unwrap();
    let mut attempted = false;
    grant.advance(|packet| {
        attempted = true;
        assert_eq!(packet.encode(), fixture::EXPERIENCE.decoded);
        assert!(budget.try_append([&packet]).is_err());
        false
    });
    assert!(attempted);
    assert_eq!(grant.earned_total(), None);

    let mut next = QueuedMessageBudget::default();
    let mut output = Vec::new();
    grant.advance(|packet| {
        next.try_append([&packet]).unwrap();
        output = packet.encode();
        true
    });
    assert_eq!(output, fixture::EXPERIENCE.decoded);
    assert_eq!(grant.earned_total(), Some(fixture::TOTAL));
    grant.advance(|_| panic!("accepted grant tried to publish again"));
}

#[test]
fn scalar_cold_idle_experience_retires_pending_then_readmits() {
    use crate::preset_resources::fixtures::write_archive;

    const SAVED_STATS: &[u8] = b"gf\x0d\xfe\xff\x01\x00\xfe\x03";
    let data = authored_character_archives();
    write_archive(
        data.path().join("d2exp.mpq"),
        &[(r"data\global\excel\itemstatcost.txt", fixture::STAT_COST)],
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("earned.d2s");
    let mut saved = fixture::with_zero_experience(save());
    saved[STATS_OFFSET..STATS_OFFSET + SAVED_STATS.len()].copy_from_slice(SAVED_STATS);
    update_checksum(&mut saved);
    fs::write(&input, &saved).unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();

    for compression in [Compression::Raw, Compression::Huffman] {
        let huffman = compression == Compression::Huffman;
        let output = directory.path().join(format!("{compression:?}-cold.d2s"));
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
            &input,
            Some(&output),
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        app.configure_prepared_idle_experience(NonZeroU64::new(3).unwrap(), 65_536)
            .unwrap();

        for retire_before_owner in [true, false] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let stop = host::StopHandle::until_owner_panics();
            let (reports, observed) = mpsc::channel();
            let (resume, permit) = mpsc::channel();
            thread::scope(|scope| {
                let ticket = &ticket;
                let stop = &stop;
                let application = &mut app;
                let server = scope.spawn(move || {
                    host::serve_with_stop(
                        listener,
                        compression,
                        ticket,
                        &mut FrameProbe {
                            application,
                            reports,
                            permit,
                            frame: 0,
                        },
                        NonZeroUsize::new(1),
                        stop,
                    )
                });
                let expect_event = |expected| {
                    let actual = observed.recv_timeout(TIMEOUT).unwrap();
                    assert_eq!(
                        actual, expected,
                        "{compression:?}, retire={retire_before_owner}"
                    );
                    assert!(!output.try_exists().unwrap());
                };
                let step = || resume.send(()).unwrap();
                let (mut peer, unit) = begin_hosted_assignment(
                    address,
                    compression,
                    NAME,
                    1,
                    Some(AUTHORED_ACT),
                    |_| {},
                );
                expect_room_visibility(&mut peer, COMPLETE_ROOM.tile, true);
                expect_reassign(&mut peer, unit, COMPLETE_ROOM.entry);

                expect_event(FrameEvent::Generic(1));
                peer.get_ref().set_nonblocking(true).unwrap();
                let extra = peer.read(&mut [0]);
                peer.get_ref().set_nonblocking(false).unwrap();
                assert_eq!(
                    extra.expect_err("extra data before readiness").kind(),
                    io::ErrorKind::WouldBlock
                );
                assert_eq!(peer.dropped_frames(), 0);
                let mut wire = peer.into_inner();

                step();
                expect_event(FrameEvent::Generic(2));
                fixture::LOAD_COMPLETE.expect(&mut wire, huffman);
                expect_quiet(&wire);

                let stop_frame = if retire_before_owner {
                    // Retire with readiness written and the first owner callback
                    // still fenced. The successor will have its own placement.
                    2
                } else {
                    step();
                    expect_event(FrameEvent::ReadyOwner(
                        2,
                        fixture::EXPERIENCE.decoded.to_vec(),
                    ));
                    expect_quiet(&wire);
                    step();
                    expect_event(FrameEvent::Generic(3));
                    fixture::EXPERIENCE.expect(&mut wire, huffman);
                    expect_quiet(&wire);
                    step();
                    expect_event(FrameEvent::ReadyOwner(3, Vec::new()));
                    step();
                    expect_event(FrameEvent::Generic(4));
                    expect_quiet(&wire);
                    4
                };

                stop.request_stop();
                step();
                expect_event(FrameEvent::Saving(stop_frame));
                fixture::TERMINATED.expect(&mut wire, huffman);
                expect_quiet(&wire);
                step();
                fixture::EXIT.expect(&mut wire, huffman);
                fixture::expect_shutdown_broadcast(&mut wire);
                server.join().unwrap().unwrap();
                assert!(matches!(
                    observed.try_recv(),
                    Err(mpsc::TryRecvError::Disconnected)
                ));
            });
            assert_released(&app);
            assert!(!output.try_exists().unwrap());
            assert_eq!(fs::read(&input).unwrap(), saved);
        }
    }
}

#[test]
fn scalar_cold_idle_experience_qualifies_saved_unsigned_values() {
    use crate::preset_resources::fixtures::write_archive;
    use d2_save::save_sections::CharStat;

    struct Case {
        name: &'static str,
        values: &'static [u32],
        initial_wire: &'static [u8],
    }

    let dword = [
        Case {
            name: "missing",
            values: &[],
            initial_wire: &[],
        },
        Case {
            name: "zero",
            values: &[0],
            initial_wire: &[],
        },
        Case {
            name: "duplicate",
            values: &[7, 9],
            initial_wire: &[],
        },
        Case {
            name: "cap",
            values: &[0x7fff_ffff],
            initial_wire: &[0x1c, 0xff, 0xff, 0xff, 0x7f],
        },
        Case {
            name: "above-cap",
            values: &[0x8000_0000],
            initial_wire: &[],
        },
    ];
    let word = [Case {
        name: "narrow",
        values: &[7],
        initial_wire: &[0x1c, 7, 0, 0, 0],
    }];
    let unqualified = [Case {
        name: "unqualified",
        values: &[7],
        initial_wire: &[],
    }];
    let directory = tempfile::tempdir().unwrap();
    let stat_cost = std::str::from_utf8(fixture::STAT_COST).unwrap();
    for (width, stat_name, cases) in [
        (32, "experience", dword.as_slice()),
        (16, "experience", word.as_slice()),
        (16, "unqualified_experience", unqualified.as_slice()),
    ] {
        let data = authored_character_archives();
        let table = stat_cost.replacen(
            "13\texperience\t32\t",
            &format!("13\t{stat_name}\t{width}\t"),
            1,
        );
        write_archive(
            data.path().join("d2exp.mpq"),
            &[(r"data\global\excel\itemstatcost.txt", table.as_bytes())],
        );
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        for case in cases {
            let input = directory.path().join(format!("{}.d2s", case.name));
            let output = directory.path().join(format!("{}-out.d2s", case.name));
            let records: Vec<_> = case
                .values
                .iter()
                .map(|&value| CharStat {
                    id: 13,
                    param: 0,
                    value,
                })
                .collect();
            let block = encode_stats(&records, |id| (id == 13).then_some((width, 0))).unwrap();
            let mut original = save();
            let empty = STATS_OFFSET..STATS_OFFSET + 4;
            assert_eq!(&original[empty.clone()], b"gf\xff\x01");
            original.splice(empty, block);
            let size = u32::try_from(original.len()).unwrap();
            original[8..12].copy_from_slice(&size.to_le_bytes());
            update_checksum(&mut original);
            fs::write(&input, &original).unwrap();

            let (_, mut app) = CharacterAdmission::open_with_prepared_room(
                &input,
                Some(&output),
                HASH,
                TOKEN,
                &mut archives,
                COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
            )
            .unwrap();
            app.configure_prepared_idle_experience(NonZeroU64::new(3).unwrap(), fixture::TOTAL)
                .unwrap();
            assert!(
                matches!(app.load().unwrap(), ApplicationLoad::ReadyGrouped(_)),
                "{}",
                case.name
            );
            assert!(app.owner_ready_for_load_complete(), "{}", case.name);

            // The transport fixture pins written 04 before frame 2. Drive the
            // real application's matching accepted callbacks here.
            let zero_baseline = case.values == [0];
            assert!(app.advance(1, &[]).unwrap().is_empty());
            for frame in 2..=6 {
                assert!(app.advance(frame, &[]).unwrap().is_empty());
                let replies = app.advance_ready_owner(u64::from(frame), &[]).unwrap();
                let expected = match frame {
                    2 => case.initial_wire,
                    4 if zero_baseline => fixture::EXPERIENCE.decoded,
                    _ => &[],
                };
                let wire: Vec<_> = replies.iter().flat_map(ServerMessage::encode).collect();
                assert_eq!(wire, expected, "{} frame {frame}", case.name);
                assert!(!output.try_exists().unwrap(), "{}", case.name);
            }

            let before = SystemTime::now();
            app.save().unwrap();
            let after = SystemTime::now();
            assert_released(&app);
            if zero_baseline {
                let written = fs::read(&output).unwrap();
                fixture::assert_snapshot(&written, &original, before, after);
            } else {
                assert!(!output.try_exists().unwrap(), "{}", case.name);
            }
            let source = fs::read(&input).unwrap();
            assert_eq!(source, original, "{}", case.name);
            assert_eq!(
                SaveHeader::parse(&source).unwrap().level,
                1,
                "{}",
                case.name
            );
        }
    }
}
