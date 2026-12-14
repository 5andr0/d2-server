use std::{
    fs,
    io::{Read, Write},
    time::SystemTime,
};

use d2_gs::{d2gs_messages::{ClientMessage, c2s}, movement::MoveCommand};

use super::{
    ADMISSION_PING, CharacterFixture, Host, assert_character_bootstrap_with_portal_flags,
    assert_terminal_snapshot, authored_room, expect_load_complete_unframed, ready_saved_character,
    send_join_act,
};

#[path = "ignored_command_inputs.rs"]
mod ignored_command_inputs;

#[test]
fn scalar_character_executable_keeps_valid_ignored_commands_silent() {
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
    ];
    let data = authored_room::authored_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("InletWitness.d2s");
    let character = CharacterFixture {
        name: "InletWitness",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let original = character.realm_save(1);
    fs::write(&input, &original).unwrap();

    let (_, mut burst) = ignored_command_inputs::ignored_commands();
    let ping = ClientMessage::Move(MoveCommand::Ping {
        tick: 234,
        delay: 0,
    });
    let encoded_ping = ping.encode();
    assert_eq!(encoded_ping, ADMISSION_PING);
    burst.extend(encoded_ping);

    for (huffman, output_name) in [(false, "raw.d2s"), (true, "huffman.d2s")] {
        let output = directory.path().join(output_name);
        let mut command = Host::character_command(data.path(), &input, huffman, 1);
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
            .args(["--prepared-neighborhood", "single-room"])
            .arg("--save-out")
            .arg(&output);

        let before_save = SystemTime::now();
        let (host, address) = Host::spawn(command);
        let mut peer = ready_saved_character(address, huffman, false, character);
        send_join_act(&mut peer);
        assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
        let mut placement = [0; PLACEMENT.len()];
        peer.read_exact(&mut placement).unwrap();
        assert_eq!(placement, PLACEMENT, "{output_name}: initial placement");
        expect_load_complete_unframed(&mut peer);

        let after_ready = peer.frames();
        peer.write_all(&burst).unwrap();
        let mut pong = [0; 33];
        peer.read_exact(&mut pong).unwrap();
        let mut expected = [0; 33];
        expected[0] = 0x8f;
        assert_eq!(pong, expected, "{output_name}: only the ordinary Pong");
        assert_eq!(peer.frames() - after_ready, usize::from(huffman));

        peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
            .unwrap();
        let after_pong = peer.frames();
        for (opcode, frames) in [(0xb0, 1), (0x05, 2), (0x06, 2)] {
            let mut leave = [0];
            peer.read_exact(&mut leave).unwrap();
            assert_eq!(leave, [opcode], "{output_name}: clean leave");
            assert_eq!(
                peer.frames() - after_pong,
                frames * usize::from(huffman),
                "{output_name}: framing at opcode {opcode:#04x}"
            );
        }
        assert_eq!(peer.read(&mut [0]).unwrap(), 0, "{output_name}: EOF");
        assert_eq!(peer.dropped_frames(), 0, "{output_name}: dropped frames");
        host.finish();

        assert_terminal_snapshot(
            &fs::read(&output).unwrap(),
            &original,
            &[],
            before_save,
            SystemTime::now(),
        );
        assert_eq!(fs::read(&input).unwrap(), original);
    }
    let mut files: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    assert_eq!(
        files,
        ["InletWitness.d2s", "huffman.d2s", "huffman.d2s.lock", "raw.d2s", "raw.d2s.lock"]
    );
}
