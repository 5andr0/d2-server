use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
};

use d2_gs::d2gs_compression::Inbound;

use super::{
    ADMISSION_PING, CharacterFixture, Host, assert_prepared_foreign_player,
    assert_prepared_pair_ready, authored_four_room_character_archives, leave_character,
    prepared_four_room_pair_command, ready_saved_character, send_join_act,
};

#[test]
fn paired_prepared_executable_retires_timed_cue_marker_while_both_peers_are_idle() {
    // Authored caster 0x24681357 (class 0x1234), marker 0x10203040 (class 0x0345),
    // and skill 0x2143 at level 9. The expected packet bytes are literal.
    const CASTER: [u8; 14] = [
        0xac, 0x57, 0x13, 0x68, 0x24, 0x34, 0x12, 88, 0, 117, 0, 128, 14, 1,
    ];
    const MARKER: [u8; 14] = [
        0xac, 0x40, 0x30, 0x20, 0x10, 0x45, 0x03, 96, 0, 119, 0, 128, 14, 1,
    ];
    const STEP: [u8; 16] = [
        0x67, 0x57, 0x13, 0x68, 0x24, 1, 88, 0, 118, 0, 1, 0, 7, 75, 0, 5,
    ];
    const POINT_CUE: [u8; 17] = [
        0x9a, 1, 0x57, 0x13, 0x68, 0x24, 0x43, 0x21, 0, 0, 9, 96, 0, 119, 0, 0, 0,
    ];
    const TARGET_CUE: [u8; 16] = [
        0x99, 1, 0x57, 0x13, 0x68, 0x24, 0x43, 0x21, 9, 1, 0x40, 0x30, 0x20, 0x10, 0, 0,
    ];
    const MARKER_WITHDRAWAL: [u8; 6] = [0x0a, 1, 0x40, 0x30, 0x20, 0x10];

    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let primary_save = directory.path().join("first.d2s");
    let secondary_save = directory.path().join("second.d2s");
    let primary_character = CharacterFixture {
        name: "IdleCueAlpha",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let secondary_character = CharacterFixture {
        name: "IdleCueBeta",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let primary_bytes = primary_character.realm_save(1);
    let secondary_bytes = secondary_character.realm_save(1);
    fs::write(&primary_save, &primary_bytes).unwrap();
    fs::write(&secondary_save, &secondary_bytes).unwrap();

    for huffman in [false, true] {
        let mut command = prepared_four_room_pair_command(
            data.path(),
            [&primary_save, &secondary_save],
            huffman,
            2,
            94,
        );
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
            .args(["--prepared-actor-step", "24", "88", "118"])
            .args([
                "--prepared-actor-cue",
                "24",
                "8515",
                "9",
                "96",
                "119",
                "270544960",
                "837",
            ])
            .args(["--prepared-actor-cue-marker-lifetime", "3"]);
        let (host, address) = Host::spawn(command);
        let join = |character, unit_id, entry, rooms: &[u16]| {
            let mut peer = ready_saved_character(address, huffman, false, character);
            send_join_act(&mut peer);
            assert_prepared_pair_ready(&mut peer, character, unit_id, entry, rooms, huffman);
            peer
        };

        // Fence the observer's readiness before the primary binds the caster clock.
        let mut secondary = join(secondary_character, 2, [94, 117], &[17, 18, 19]);
        expect_pong(&mut secondary, "observer readiness");
        let mut primary = join(primary_character, 1, [89, 117], &[17, 18]);

        // Both peers now only read, through expiry. Only room 18's observer can
        // see both room 17's caster and room 19's marker.
        assert_prepared_foreign_player(&mut primary, secondary_character, 2, [94, 117]);
        expect_wire(&mut primary, "primary caster assignment", CASTER);
        expect_wire(&mut primary, "primary private life", [0x1e, 6, 0, 4]);
        assert_prepared_foreign_player(&mut secondary, primary_character, 1, [89, 117]);
        expect_wire(&mut secondary, "observer caster assignment", CASTER);
        expect_wire(&mut secondary, "observer marker assignment", MARKER);

        expect_wire(&mut primary, "primary actor step", STEP);
        expect_wire(&mut primary, "primary point cue", POINT_CUE);
        expect_wire(&mut secondary, "observer actor step", STEP);
        expect_wire(&mut secondary, "observer unit cue", TARGET_CUE);
        expect_wire(
            &mut secondary,
            "observer marker withdrawal",
            MARKER_WITHDRAWAL,
        );

        // The next packets must be Pongs. This also catches a withdrawal sent
        // to the primary, a repeated cue, or a duplicate observer withdrawal.
        expect_pong(&mut primary, "primary after expiry");
        expect_pong(&mut secondary, "observer after expiry");

        leave_character(&mut secondary);
        expect_wire(
            &mut primary,
            "observer player withdrawal",
            [0x0a, 0, 2, 0, 0, 0],
        );
        leave_character(&mut primary);
        assert_eq!(primary.dropped_frames(), 0, "primary dropped Huffman frames");
        assert_eq!(secondary.dropped_frames(), 0, "observer dropped Huffman frames");
        host.finish();
        assert_eq!(fs::read(&primary_save).unwrap(), primary_bytes);
        assert_eq!(fs::read(&secondary_save).unwrap(), secondary_bytes);
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}

#[track_caller]
fn expect_wire<const N: usize>(peer: &mut Inbound<TcpStream>, context: &str, expected: [u8; N]) {
    let mut actual = [0; N];
    let compressed = peer.is_compressed();
    peer.read_exact(&mut actual)
        .unwrap_or_else(|error| panic!("{context} (Huffman={compressed}): {error}"));
    assert_eq!(actual, expected, "{context} (Huffman={compressed})");
}

#[track_caller]
fn expect_pong(peer: &mut Inbound<TcpStream>, context: &str) {
    let mut pong = [0; 33];
    pong[0] = 0x8f;
    peer.write_all(&ADMISSION_PING).unwrap();
    expect_wire(peer, context, pong);
}

#[path = "authored_target_run.rs"]
mod target_run;
