use super::*;

#[test]
fn prepared_emotes_after_owner_life_reaches_zero_on_raw_and_huffman() {
    let data = authored_four_room_character_archives();
    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("first.d2s"), dir.path().join("second.d2s")];
    let primary = CharacterFixture {
        name: "EmoteAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary = CharacterFixture {
        name: "EmoteBeta",
        ranks: &[(7, 6)],
        ..primary
    };
    let saves = [primary.realm_save(1), secondary.realm_save(1)];
    for (path, save) in paths.iter().zip(&saves) {
        fs::write(path, save).unwrap();
    }

    for huffman in [false, true] {
        let mut command =
            prepared_four_room_pair_command(data.path(), [&paths[0], &paths[1]], huffman, 2, 94);
        command
            .args([
                "--prepared-player-emotes",
                "--prepared-encounter",
                "88",
                "117",
                "4",
                "256",
                "8",
                "3",
                "1",
                "0",
            ])
            .args(["--prepared-target", "37", "2", "2", "1", "1"]);
        let (host, address) = Host::spawn(command);
        let join = |character, unit_id, position, rooms: &[u16]| {
            let mut peer = ready_saved_character(address, huffman, false, character);
            send_join_act(&mut peer);
            assert_prepared_pair_ready(&mut peer, character, unit_id, position, rooms, huffman);
            peer
        };
        // The first connection owns unit 2. Only the later primary starts the encounter.
        let mut second = join(secondary, 2, [94, 117], &[17, 18, 19]);
        expect_character_pong(&mut second);
        let mut first = join(primary, 1, [89, 117], &[17, 18]);
        assert_prepared_foreign_player(&mut first, secondary, 2, [94, 117]);
        assert_prepared_foreign_player(&mut second, primary, 1, [89, 117]);
        let expect = |peer: &mut Inbound<TcpStream>, expected: &[u8]| {
            let mut bytes = vec![0; expected.len()];
            peer.read_exact(&mut bytes).unwrap();
            assert_eq!(bytes, expected, "Huffman={huffman}");
        };
        for peer in [&mut first, &mut second] {
            expect(peer, &[0xac, 37, 0, 0, 0, 2, 0, 88, 0, 117, 0, 128, 14, 1]);
        }
        expect(&mut first, &[0x1e, 6, 0, 1]);
        expect(&mut first, &[0x1d, 6, 0]);
        for peer in [&mut first, &mut second] {
            expect(peer, &[0x0a, 1, 37, 0, 0, 0]);
        }
        first.write_all(&[0x3f, 0x19, 0]).unwrap();
        // A second queued Pong is a FIFO witness beyond the frame processing the command.
        expect_character_pong(&mut first);
        expect_character_pong(&mut first);
        second.write_all(&[0x3f, 0x20, 0]).unwrap();
        for peer in [&mut first, &mut second] {
            expect(peer, &[0x2c, 0, 2, 0, 0, 0, 0x20, 0]);
            expect_character_pong(peer);
            assert_eq!(peer.dropped_frames(), 0);
        }
        leave_character(&mut second);
        expect(&mut first, &[0x0a, 0, 2, 0, 0, 0]);
        leave_character(&mut first);
        host.finish();
        for (path, save) in paths.iter().zip(&saves) {
            assert_eq!(&fs::read(path).unwrap(), save);
        }
    }
}
