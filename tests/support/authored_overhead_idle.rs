use std::{
    fs,
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant, SystemTime},
};

use d2_gs::{d2gs_compression::Inbound, d2gs_messages::{ClientMessage, c2s}};

use super::{
    ADMISSION_PING, CharacterFixture, Host, SOCKET_TIMEOUT,
    assert_character_bootstrap_with_portal_flags, assert_terminal_snapshot, authored_room,
    expect_load_complete_unframed, ready_saved_character, send_join_act,
};

#[test]
fn scalar_character_executable_clears_overhead_while_owner_is_idle() {
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, // Act I, town 1.
        // At rate 0x80, cycle 3 stays in phase and the base drifts by at most 16
        // during this run. Only the overhead timer produces idle output.
        0x53, 3, 0, 0, 0, 61, 0, 0, 0, 0,
        0x07, 19, 0, 29, 0, 1, // Room (19, 29).
        0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1, // Owner 1 at (99, 145).
    ];
    const DISPLAY: [u8; 13] = [0x26, 5, 7, 0, 1, 0, 0, 0, 0, 0, 0, b'A', 0];
    const CLEAR: [u8; 6] = [0x76, 0, 1, 0, 0, 0];
    // Controlled tests check frame F+132. This deadline checks delivery over TCP.
    const MIN_CLEAR_LATENCY: Duration = Duration::from_secs(4);
    const MAX_CLEAR_LATENCY: Duration = Duration::from_secs(10);

    let data = authored_room::authored_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("IdleOverhead.d2s");
    let character = CharacterFixture {
        name: "IdleOverhead",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let original = character.realm_save(1);
    fs::write(&input, &original).unwrap();

    let overhead = ClientMessage::OverheadMessage(c2s::OverheadMessage {
        language: 7,
        message: vec![b'A'],
        ..Default::default()
    })
    .encode();
    assert_eq!(overhead, [0x14, 0, 7, b'A', 0, 0, 0]);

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
            .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "0"])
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

        let sent_at = Instant::now();
        peer.write_all(&overhead).unwrap();
        expect_wire(&mut peer, "overhead display", DISPLAY);

        // Keep the socket read-only until the host delivers the timer clear.
        let remaining = MAX_CLEAR_LATENCY.saturating_sub(sent_at.elapsed());
        assert!(
            !remaining.is_zero(),
            "{output_name}: display used the clear budget"
        );
        peer.set_read_timeout(Some(remaining)).unwrap();
        expect_wire(&mut peer, "idle overhead clear", CLEAR);
        let elapsed = sent_at.elapsed();
        assert!(
            (MIN_CLEAR_LATENCY..=MAX_CLEAR_LATENCY).contains(&elapsed),
            "{output_name}: overhead clear arrived after {elapsed:?}"
        );
        peer.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();

        peer.write_all(&ADMISSION_PING).unwrap();
        let mut pong = [0; 33];
        pong[0] = 0x8f;
        expect_wire(&mut peer, "Pong after clear", pong);

        peer.write_all(&ClientMessage::EndGame(c2s::EndGame {}).encode())
            .unwrap();
        expect_wire(&mut peer, "session terminated", [0xb0]);
        expect_wire(&mut peer, "grouped unload and exit", [0x05, 0x06]);
        let after_leave = peer.frames();
        assert_eq!(peer.read(&mut [0]).unwrap(), 0, "{output_name}: EOF");
        assert_eq!(
            peer.frames(),
            after_leave,
            "{output_name}: frames after exit"
        );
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
}

#[track_caller]
fn expect_wire<const N: usize>(peer: &mut Inbound<TcpStream>, context: &str, expected: [u8; N]) {
    let huffman = peer.is_compressed();
    let before = peer.frames();
    // A single compressed read stops at the current block. The extra byte exposes
    // a block that also contains the beginning of the next expected packet.
    let mut actual = vec![0; N + usize::from(huffman)];
    let result = if huffman {
        peer.read(&mut actual)
    } else {
        peer.read_exact(&mut actual).map(|()| N)
    };
    let count = result.unwrap_or_else(|error| panic!("{context} (Huffman={huffman}): {error}"));
    assert_eq!(count, N, "{context} (Huffman={huffman}): byte count");
    assert_eq!(
        &actual[..N],
        expected.as_slice(),
        "{context} (Huffman={huffman}): payload"
    );
    assert_eq!(
        peer.frames() - before,
        usize::from(huffman),
        "{context} (Huffman={huffman}): frame count"
    );
}
