use super::*;

#[path = "strength_allocation_fixture.rs"]
mod fixture;

const CHARACTER: CharacterFixture = CharacterFixture {
    name: "StrengthWitness",
    class_id: 0,
    strength: None,
    ranks: &[(4, 3)],
};

#[test]
fn spends_one_point_and_reopens_written_totals_over_tcp() {
    let data = authored_vitals_archives();
    // Replace the vitals table alongside the same two compiled skill members.
    // The higher-priority patch archive owns the room geometry.
    let names = [
        r"data\global\excel\skills.bin",
        r"data\global\excel\charstats.bin",
    ];
    let [skills, classes] = {
        let mut archives = LegacyArchives::open(data.path(), true).unwrap();
        names.map(|name| archives.read(name).unwrap().unwrap().bytes)
    };
    authored_room::write_archive(
        data.path().join("d2exp.mpq"),
        &[
            (names[0], skills.as_slice()),
            (names[1], classes.as_slice()),
            (
                r"data\global\excel\itemstatcost.txt",
                fixture::TABLE.as_bytes(),
            ),
        ],
    );
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input.d2s");
    let first = directory.path().join("first.d2s");
    let second = directory.path().join("second.d2s");
    let exhausted = directory.path().join("exhausted.d2s");
    let mut classic = CHARACTER.realm_save(1);
    classic[0x24] = 0;
    assert!(classic.ends_with(b"JM\0\0JM\0\0jfkf\0"));
    classic.truncate(classic.len() - b"jfkf\0".len());
    let initial = fixture::with_stats(classic, fixture::FUNDED);
    fixture::assert_totals(&initial, 254, 2);
    fs::write(&input, &initial).unwrap();

    // Each subprocess gets only the prior disk image. The final process must
    // keep the already-exhausted character playable without publishing a save.
    for (source, output, huffman, pair, expected, totals) in [
        (
            &input,
            &first,
            false,
            fixture::FIRST_PAIR,
            fixture::AFTER_ONE,
            (255, 1),
        ),
        (
            &first,
            &second,
            true,
            fixture::SECOND_PAIR,
            fixture::AFTER_TWO,
            (256, 0),
        ),
        (
            &second,
            &exhausted,
            true,
            &[][..],
            fixture::AFTER_TWO,
            (256, 0),
        ),
    ] {
        let baseline = fs::read(source).unwrap();
        let mut command = Host::character_command(data.path(), source, huffman, 1);
        command
            .args([
                "--prepared-room",
                "4",
                "0",
                "0",
                "1",
                "1",
                "19",
                "29",
                "99",
                "145",
                "128",
            ])
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
            .args([
                "--prepared-neighborhood",
                "single-room",
                "--prepared-strength-allocation",
                "--save-out",
            ])
            .arg(output);
        let (host, address) = Host::spawn(command);
        let mut peer = connect(address, huffman);
        send_character_logon(&mut peer, CHARACTER.name, CHARACTER.class_id);
        expect_classic_ready(&mut peer, false);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, CHARACTER, 1, &[], 0);
        let placement = [
            0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0,
            0, 0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
        ];
        let mut bytes = [0; 39];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, placement);
        let before_ready = peer.frames();
        expect_load_complete(&mut peer, before_ready, huffman);

        let before_request = peer.frames();
        peer.write_all(&fixture::POINT).unwrap();
        if !pair.is_empty() {
            let mut observed = vec![0; pair.len()];
            peer.read_exact(&mut observed).unwrap();
            assert_eq!(observed, pair);
            assert_eq!(peer.frames() - before_request, usize::from(huffman));
        }
        // Pongs are dispatched before owner output. Two successive replies fence
        // the command's owner pass and expose any trailing or duplicate update.
        expect_character_pong(&mut peer);
        expect_character_pong(&mut peer);
        assert!(!output.try_exists().unwrap());
        let before = SystemTime::now();
        leave_character(&mut peer);
        let after = SystemTime::now();
        assert_eq!(peer.dropped_frames(), 0);
        let lines = host.finish_with_output();
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.as_str() == "session ended: Left")
                .count(),
            1
        );
        assert_eq!(fs::read(source).unwrap(), baseline);
        if pair.is_empty() {
            assert!(!output.try_exists().unwrap());
            fixture::assert_totals(&baseline, totals.0, totals.1);
        } else {
            let written = fs::read(output).unwrap();
            fixture::assert_snapshot(&written, &baseline, expected, before, after);
            fixture::assert_totals(&written, totals.0, totals.1);
        }
    }
}
