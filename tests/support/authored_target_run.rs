use super::*;
#[path = "target_run_wire.rs"]
mod wire;

#[test]
fn paired_executable_routes_one_idle_target_run_before_the_later_cast() {
    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let paths = [
        directory.path().join("first.d2s"),
        directory.path().join("second.d2s"),
    ];
    let first = CharacterFixture {
        name: "RunAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let second = CharacterFixture {
        name: "RunBeta",
        ranks: &[(7, 6)],
        ..first
    };
    let saves = [first, second].map(|character| character.realm_save(1));
    for (path, save) in paths.iter().zip(&saves) {
        fs::write(path, save).unwrap();
    }

    for huffman in [false, true] {
        let mut command =
            prepared_four_room_pair_command(data.path(), [&paths[0], &paths[1]], huffman, 2, 94);
        command
            .args([
                "--prepared-encounter",
                "88",
                "117",
                "4",
                "1024",
                "4096",
                "64",
                "1",
                "0",
            ])
            .args(["--prepared-target", "610800471", "4660", "4", "1", "3"])
            .args(["--prepared-actor-target-run", "24"])
            .args([
                "--prepared-actor-cue",
                "32",
                "8515",
                "9",
                "96",
                "119",
                "270544960",
                "837",
            ]);
        let (host, address) = Host::spawn(command);
        let join = |character, unit_id, entry, rooms: &[u16]| {
            let mut peer = ready_saved_character(address, huffman, false, character);
            send_join_act(&mut peer);
            assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, huffman);
            peer
        };
        let mut secondary = join(second, 2, [94, 117], &[17, 18, 19]);
        expect_pong(&mut secondary, "secondary ready before primary binds");
        let mut primary = join(first, 1, [89, 117], &[17, 18]);

        assert_prepared_foreign_player(&mut primary, second, 2, [94, 117]);
        expect_wire(&mut primary, "primary actor assignment", wire::ACTOR);
        expect_wire(&mut primary, "primary private life", [0x1e, 6, 0, 4]);
        assert_prepared_foreign_player(&mut secondary, first, 1, [89, 117]);
        expect_wire(&mut secondary, "secondary actor assignment", wire::ACTOR);
        expect_wire(&mut secondary, "secondary marker assignment", wire::MARKER);

        // Only reads from admission through the independent cast deadline.
        expect_wire(&mut primary, "primary point Run", wire::PRIMARY_RUN);
        expect_wire(
            &mut secondary,
            "secondary targeted Run",
            wire::SECONDARY_RUN,
        );
        expect_wire(&mut primary, "primary point cast", wire::PRIMARY_CAST);
        expect_wire(
            &mut secondary,
            "secondary targeted cast",
            wire::SECONDARY_CAST,
        );

        leave_character(&mut secondary);
        expect_wire(&mut primary, "secondary leaves", [0x0a, 0, 2, 0, 0, 0]);
        leave_character(&mut primary);
        assert_eq!(
            [primary.dropped_frames(), secondary.dropped_frames()],
            [0, 0]
        );
        host.finish();
        for (path, save) in paths.iter().zip(&saves) {
            assert_eq!(fs::read(path).unwrap(), *save);
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}
