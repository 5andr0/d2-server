use super::*;
use d2_save::save_sections::CharStat;
use std::io::Write;

#[path = "../../../../../tests/support/strength_allocation_fixture.rs"]
mod fixture;

// Delay the readiness signal until the generic frame pass has seen the first
// request. The session still owns the 04 write and every ready-owner dispatch.
struct ReadinessProbe<'a> {
    app: &'a mut CharacterAdmission,
    first_request_frame: Option<u32>,
    paid_frame: Option<u64>,
}

impl Application for ReadinessProbe<'_> {
    fn game_flags(&self) -> s2c::GameFlags {
        self.app.game_flags()
    }

    fn load(&mut self) -> io::Result<ApplicationLoad> {
        self.app.load()
    }

    fn advance(
        &mut self,
        frame: u32,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        let output = self.app.advance(frame, commands)?;
        assert!(output.is_empty());
        if !commands.is_empty() {
            assert_eq!(commands.len(), 1);
            assert_eq!(commands[0].encode(), fixture::POINT);
            self.first_request_frame.get_or_insert(frame);
        }
        Ok(output)
    }

    fn owner_ready_for_load_complete(&self) -> bool {
        self.first_request_frame.is_some() && self.app.owner_ready_for_load_complete()
    }

    fn advance_ready_owner(
        &mut self,
        frame: u64,
        commands: &[ClientMessage],
    ) -> io::Result<Vec<ServerMessage>> {
        assert!(frame > u64::from(self.first_request_frame.unwrap()));
        let output = self.app.advance_ready_owner(frame, commands)?;
        if commands.is_empty() {
            assert!(output.is_empty());
        } else {
            assert_eq!(commands.len(), 1);
            assert_eq!(commands[0].encode(), fixture::POINT);
            assert_eq!(wire(&output), fixture::FIRST_PAIR);
            assert!(self.paid_frame.replace(frame).is_none());
        }
        Ok(output)
    }

    fn queue_active_pongs(&self) -> bool {
        self.app.queue_active_pongs()
    }
    fn queue_graceful_leave_replies(&self) -> bool {
        self.app.queue_graceful_leave_replies()
    }
    fn leave_precedes_pending_hotkeys(&self) -> bool {
        self.app.leave_precedes_pending_hotkeys()
    }
    fn save_periodic(&mut self) -> io::Result<()> {
        self.app.save_periodic()
    }
    fn save(&mut self) -> io::Result<()> {
        self.app.save()
    }
}

fn wire(messages: &[ServerMessage]) -> Vec<u8> {
    messages.iter().flat_map(ServerMessage::encode).collect()
}

#[test]
fn only_a_request_after_written_readiness_spends_a_point() {
    let data = authored_character_archives();
    add_authored_selection_tables(data.path(), Some(fixture::TABLE.as_bytes()));
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("input.d2s");
    let original = fixture::with_stats(save(), fixture::FUNDED);
    fs::write(&source, &original).unwrap();
    for compression in [Compression::Raw, Compression::Huffman] {
        let output = directory.path().join(format!("{compression:?}.d2s"));
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let (ticket, mut app) = CharacterAdmission::open_with_prepared_room(
            &source,
            Some(&output),
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        app.configure_prepared_strength_allocation().unwrap();
        let mut probe = ReadinessProbe {
            app: &mut app,
            first_request_frame: None,
            paid_frame: None,
        };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = host::StopHandle::until_owner_panics();
        let (before, after) = thread::scope(|scope| {
            let server = scope.spawn(|| {
                host::serve_with_stop(
                    listener,
                    compression,
                    &ticket,
                    &mut probe,
                    NonZeroUsize::new(1),
                    &stop,
                )
            });
            let (mut peer, unit) =
                begin_hosted_assignment(address, compression, NAME, 1, Some(AUTHORED_ACT), |_| {});
            expect_room_visibility(&mut peer, COMPLETE_ROOM.tile, true);
            expect_reassign(&mut peer, unit, COMPLETE_ROOM.entry);
            peer.write_all(&fixture::POINT).unwrap();
            let frames = peer.frames();
            assert_eq!(receive_frame(&mut peer), [0x04]);
            assert_eq!(
                peer.frames() - frames,
                usize::from(compression == Compression::Huffman)
            );
            expect_pong(&mut peer);
            expect_pong(&mut peer);
            peer.write_all(&fixture::POINT).unwrap();
            let mut observed = [0; 7];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed.as_slice(), fixture::FIRST_PAIR);
            expect_pong(&mut peer);
            assert!(!output.try_exists().unwrap());
            let before = SystemTime::now();
            leave_host(&mut peer);
            assert_eq!(peer.dropped_frames(), 0);
            server.join().unwrap().unwrap();
            (before, SystemTime::now())
        });
        assert!(probe.paid_frame.is_some());
        assert_released(&app);
        let written = fs::read(output).unwrap();
        fixture::assert_snapshot(&written, &original, fixture::AFTER_ONE, before, after);
        fixture::assert_totals(&written, 255, 1);
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}

fn block(stats: &[(u32, u32)]) -> Vec<u8> {
    let records: Vec<_> = stats
        .iter()
        .map(|&(id, value)| CharStat {
            id,
            param: 0,
            value,
        })
        .collect();
    encode_stats(&records, fixture::widths).unwrap()
}

#[test]
fn ready_owner_coalesces_affordable_requests_and_rejects_ineligible_inputs() {
    let funded = [(0, 254), (4, 2)];
    let data = authored_character_archives();
    add_authored_selection_tables(data.path(), Some(fixture::TABLE.as_bytes()));
    let directory = tempfile::tempdir().unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    // Both positive cases use the opposite saved record order to the TCP case.
    // Batch one reaches zero points. Batch two reaches the saved Strength cap.
    let pair_at_cap: &[u8] = &[0x1e, 0, 0xff, 3, 0x1d, 4, 2];
    for (name, stats, enabled, inputs, reply, expected_stats) in [
        (
            "funds",
            &funded[..],
            true,
            &[0, 0, 0][..],
            fixture::SECOND_PAIR,
            &[(0, 256), (4, 0)][..],
        ),
        (
            "cap",
            &[(0, 1022), (4, 3)],
            true,
            &[0, 0],
            pair_at_cap,
            &[(0, 1023), (4, 2)],
        ),
        ("full", &[(0, 1023), (4, 1)], true, &[0], &[], &[]),
        ("no-points", &[(0, 26), (4, 0)], true, &[0], &[], &[]),
        ("other-stat", &funded, true, &[1, 2, 3], &[], &[]),
        ("packed-repeat", &funded, true, &[0x0100, 0x6300], &[], &[]),
        ("missing-points", &[(0, 254)], true, &[0], &[], &[]),
        ("missing-strength", &[(4, 2)], true, &[0], &[], &[]),
        (
            "duplicate-points",
            &[(0, 254), (4, 2), (4, 2)],
            true,
            &[0],
            &[],
            &[],
        ),
        (
            "duplicate-strength",
            &[(0, 254), (0, 253), (4, 2)],
            true,
            &[0],
            &[],
            &[],
        ),
        ("unopted", &funded, false, &[0], &[], &[]),
    ] {
        let source = directory.path().join(format!("{name}.d2s"));
        let output = directory.path().join(format!("{name}-out.d2s"));
        let stat_block = block(stats);
        let original = fixture::with_stats(save(), &stat_block);
        fs::write(&source, &original).unwrap();
        let (_, mut app) = CharacterAdmission::open_with_prepared_room(
            &source,
            Some(&output),
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        if enabled {
            app.configure_prepared_strength_allocation().unwrap();
        }
        assert!(
            matches!(app.load().unwrap(), ApplicationLoad::ReadyGrouped(_)),
            "{name}"
        );
        assert!(app.owner_ready_for_load_complete());
        let commands: Vec<_> = inputs
            .iter()
            .map(|&stat| {
                let cmd = ClientMessage::StatPoint(c2s::StatPoint { stat });
                let [lo, hi] = stat.to_le_bytes();
                assert_eq!(cmd.encode(), [0x3a, lo, hi]);
                cmd
            })
            .collect();
        assert!(app.advance(1, &commands).unwrap().is_empty());
        assert!(app.advance_ready_owner(2, &[]).unwrap().is_empty());
        assert!(app.advance(3, &commands).unwrap().is_empty());
        assert_eq!(
            wire(&app.advance_ready_owner(3, &commands).unwrap()),
            reply,
            "{name}"
        );
        assert!(app.advance_ready_owner(4, &[]).unwrap().is_empty());
        assert!(!output.try_exists().unwrap());
        let before = SystemTime::now();
        app.save().unwrap();
        let after = SystemTime::now();
        assert_released(&app);
        if !expected_stats.is_empty() || !enabled {
            let expected = if enabled {
                block(expected_stats)
            } else {
                stat_block
            };
            fixture::assert_snapshot(
                &fs::read(output).unwrap(),
                &original,
                &expected,
                before,
                after,
            );
        } else {
            assert!(!output.try_exists().unwrap(), "{name}");
        }
        assert_eq!(fs::read(source).unwrap(), original, "{name}");
    }
}

#[test]
fn malformed_or_unsupported_stat_metadata_leaves_the_writable_save_untouched() {
    let tables = [
        ("renamed", fixture::TABLE.replace("4\tstatpts", "4\tother")),
        (
            "unsaved",
            fixture::TABLE.replace("statpts\t5\t0\t1", "statpts\t5\t0\t0"),
        ),
        (
            "malformed-saved",
            fixture::TABLE.replace("strength\t10\t0\t1", "strength\t10\t0\tx"),
        ),
        (
            "zero-width",
            fixture::TABLE.replace("statpts\t5\t", "statpts\t0\t"),
        ),
        (
            "duplicate-schema",
            format!(
                "{}{}",
                fixture::TABLE,
                fixture::TABLE.lines().nth(2).unwrap()
            ),
        ),
        ("no-skill-proof", fixture::TABLE.to_owned()),
    ];
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("input.d2s");
    let original = fixture::with_stats(save(), fixture::FUNDED);
    fs::write(&source, &original).unwrap();
    for (name, table) in tables {
        let data = authored_character_archives();
        if name == "no-skill-proof" {
            crate::preset_resources::fixtures::write_archive(
                data.path().join("d2exp.mpq"),
                &[(r"data\global\excel\itemstatcost.txt", table.as_bytes())],
            );
        } else {
            assert_ne!(table, fixture::TABLE);
            add_authored_selection_tables(data.path(), Some(table.as_bytes()));
        }
        let output = directory.path().join(format!("{name}.d2s"));
        let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
        let (_, mut app) = CharacterAdmission::open_with_prepared_room(
            &source,
            Some(&output),
            HASH,
            TOKEN,
            &mut archives,
            COMPLETE_ROOM.spec(Some(AUTHORED_ACT)),
        )
        .unwrap();
        app.configure_prepared_strength_allocation().unwrap();
        if name == "zero-width" {
            assert!(matches!(
                app.load().unwrap(),
                ApplicationLoad::Refused(s2c::SystemError { error_code: 4 })
            ));
            assert!(!app.owner_ready_for_load_complete());
            assert!(!output.try_exists().unwrap());
            assert_eq!(fs::read(&source).unwrap(), original);
            continue;
        }
        assert!(
            matches!(app.load().unwrap(), ApplicationLoad::ReadyGrouped(_)),
            "{name}"
        );
        let request = ClientMessage::StatPoint(c2s::StatPoint { stat: 0 });
        assert!(app.advance(1, &[]).unwrap().is_empty());
        assert!(
            app.advance(2, std::slice::from_ref(&request))
                .unwrap()
                .is_empty()
        );
        assert!(
            app.advance_ready_owner(2, &[request]).unwrap().is_empty(),
            "{name}"
        );
        app.save().unwrap();
        assert_released(&app);
        assert!(!output.try_exists().unwrap(), "{name}");
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}

#[test]
fn opt_in_requires_an_unloaded_writable_single_room_with_an_act() {
    for (room, act, snapshot) in [
        (Some(COMPLETE_ROOM), Some(AUTHORED_ACT), false),
        (Some(FIRST_ROOM), None, true),
        (Some(FIRST_ROOM), Some(AUTHORED_ACT), true),
        (None, None, true),
    ] {
        let (_directory, result) = super::fixture(room, act, snapshot);
        let (_, mut app) = result.unwrap();
        assert_eq!(
            app.configure_prepared_strength_allocation()
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    let (_directory, result) = super::fixture(Some(COMPLETE_ROOM), Some(AUTHORED_ACT), true);
    let (_, mut loaded) = result.unwrap();
    assert!(matches!(
        loaded.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert_eq!(
        loaded
            .configure_prepared_strength_allocation()
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidInput
    );

    let data = authored_character_archives();
    add_authored_selection_tables(data.path(), Some(fixture::TABLE.as_bytes()));
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("fresh.d2s");
    let template = directory.path().join("template.d2s");
    let output = directory.path().join("initialized.d2s");
    let spent = directory.path().join("allocated.d2s");

    let mut fresh = save()[..HEADER_LEN].to_vec();
    fresh[0x24] = NEW_CHARACTER_STATUS;
    fresh[0x34..0x38].copy_from_slice(&0x1234_5678_u32.to_le_bytes());
    fresh[8..12].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
    update_checksum(&mut fresh);
    fs::write(&source, &fresh).unwrap();
    let profile = fixture::with_stats(saved_character("FreshProfile"), fixture::FUNDED);
    fixture::assert_totals(&profile, 254, 2);
    fs::write(&template, &profile).unwrap();
    let mut archives = DataSource::open_legacy(data.path(), true).unwrap();
    let room = || COMPLETE_ROOM.spec(Some(AUTHORED_ACT));
    let request = ClientMessage::StatPoint(c2s::StatPoint { stat: 0 });
    let commands = std::slice::from_ref(&request);
    let (_, mut initialized) = CharacterAdmission::open_with_fresh_template(
        &source,
        &template,
        Some(&output),
        HASH,
        TOKEN,
        &mut archives,
        Some(room()),
    )
    .unwrap();
    assert!(
        !initialized
            .owner_room
            .as_ref()
            .unwrap()
            .strength_allocation_enabled
    );
    let refusal = initialized
        .configure_prepared_strength_allocation()
        .unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        refusal.to_string(),
        "strength allocation requires an existing character save"
    );
    assert!(
        !initialized
            .owner_room
            .as_ref()
            .unwrap()
            .strength_allocation_enabled
    );
    assert!(matches!(
        initialized.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(initialized.owner_ready_for_load_complete());
    assert!(initialized.advance(1, &[]).unwrap().is_empty());
    assert!(initialized.advance(2, commands).unwrap().is_empty());
    assert!(
        initialized
            .advance_ready_owner(2, commands)
            .unwrap()
            .is_empty()
    );
    assert!(!output.try_exists().unwrap());
    let before = SystemTime::now();
    initialized.save().unwrap();
    let after = SystemTime::now();
    assert_released(&initialized);
    drop(initialized);

    // Initialization copies stat values, producing fresh zero padding, resets
    // hotkeys and hands, and selects Act I. The original source supplies the name.
    let saved = fs::read(&output).unwrap();
    let initial_block = b"gf\x04\x04\x00\x7f\xfe\x03";
    let mut expected = fixture::with_stats(save(), initial_block);
    for slot in expected[0x38..0x88].chunks_exact_mut(4) {
        slot.copy_from_slice(&[0xff, 0xff, 0, 0]);
    }
    expected[0xa8] = 0x80;
    update_checksum(&mut expected);
    fixture::assert_snapshot(&saved, &expected, initial_block, before, after);
    fixture::assert_totals(&saved, 254, 2);
    assert_eq!(fs::read(&source).unwrap(), fresh);
    assert_eq!(fs::read(&template).unwrap(), profile);

    // The identical published image now arrives through existing-save admission.
    // One point must be spendable with the same archive, room and request.
    let (_, mut reopened) = CharacterAdmission::open_with_prepared_room(
        &output,
        Some(&spent),
        HASH,
        TOKEN,
        &mut archives,
        room(),
    )
    .unwrap();
    reopened.configure_prepared_strength_allocation().unwrap();
    assert!(matches!(
        reopened.load().unwrap(),
        ApplicationLoad::ReadyGrouped(_)
    ));
    assert!(reopened.owner_ready_for_load_complete());
    assert!(reopened.advance(1, &[]).unwrap().is_empty());
    assert!(reopened.advance(2, commands).unwrap().is_empty());
    assert_eq!(
        wire(&reopened.advance_ready_owner(2, commands).unwrap()),
        fixture::FIRST_PAIR
    );
    assert!(reopened.advance_ready_owner(3, &[]).unwrap().is_empty());
    assert!(!spent.try_exists().unwrap());
    let before = SystemTime::now();
    reopened.save().unwrap();
    let after = SystemTime::now();
    assert_released(&reopened);
    let result = fs::read(spent).unwrap();
    fixture::assert_snapshot(
        &result,
        &saved,
        b"gf\x04\x02\x80\x7f\xfe\x03",
        before,
        after,
    );
    fixture::assert_totals(&result, 255, 1);
    assert_eq!(fs::read(output).unwrap(), saved);
}
