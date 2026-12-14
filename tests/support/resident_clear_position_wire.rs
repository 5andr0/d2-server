use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

use d2_gs::{d2gs::Position, d2gs_compression::{CLIENT_INFLATE_LIMIT, Inbound}, d2gs_messages::ClientMessage, movement::MoveCommand};

use super::{
    ADMISSION_PING, CharacterFixture, Host, assert_prepared_foreign_player,
    assert_prepared_pair_ready, authored_four_room_character_archives, connect_with_stream,
    expect_saved_character_ready, fs, leave_character, prepared_four_room_pair_command,
    send_character_logon, send_join_act,
};

const RESIDENT: [u8; 14] = [
    0xac, 0x44, 0x33, 0x22, 0x11, 0x34, 0x12, 86, 0, 117, 0, 128, 14, 1,
];
const STATE_ON: [u8; 7] = [0xa7, 1, 0x44, 0x33, 0x22, 0x11, 42];
const STATE_OFF: [u8; 7] = [0xa9, 1, 0x44, 0x33, 0x22, 0x11, 42];
const POSITION: [u8; 22] = [
    0x16, 0x16, 0, 1, 0, 2, 0, 0, 0, 88, 0, 117, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const CLEAR_FRAME: [u8; 9] = [0x09, 0x04, 0x0e, 0x29, 0x88, 0xa1, 0xc9, 0xa8, 0x7e];
const CLEAR_AND_POSITION_FRAME: [u8; 17] = [
    0x11, 0x04, 0x0e, 0x29, 0x88, 0xa1, 0xc9, 0xa8, 0x7e, 0x6c, 0x6d, 0x7a, 0xfc, 0xaf, 0x1b, 0xbf,
    0xf0,
];
const WALK_FRAME: [u8; 9] = [0x09, 0x36, 0x36, 0xbd, 0x7e, 0x57, 0x8d, 0xdf, 0xf8];
const STATE_ON_FRAME: [u8; 9] = [0x09, 0x03, 0xce, 0x29, 0x88, 0xa1, 0xc9, 0xa8, 0x7e];
const PONG_FRAME: [u8; 7] = [0x07, 0x1f, 0x7f, 0xff, 0xff, 0xff, 0xc0];

struct WireStream {
    socket: TcpStream,
    wire: Vec<u8>,
}

impl Read for WireStream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        // Bound Inbound's read-ahead so the recorder exposes exact frame boundaries.
        let limit = output.len().min(1);
        let count = self.socket.read(&mut output[..limit])?;
        self.wire.extend_from_slice(&output[..count]);
        Ok(count)
    }
}

impl Write for WireStream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        self.socket.write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn connect_character(
    address: SocketAddr,
    huffman: bool,
    character: CharacterFixture,
) -> Inbound<WireStream> {
    let mut peer = connect_with_stream(address, huffman, |socket| WireStream {
        socket,
        wire: Vec::new(),
    });
    send_character_logon(&mut peer, character.name, character.class_id);
    expect_saved_character_ready(&mut peer, false);
    peer
}

#[track_caller]
fn expect_group(peer: &mut Inbound<WireStream>, label: &str, decoded: &[u8], compressed: &[u8]) {
    let before_frames = peer.frames();
    let before_wire = peer.get_ref().wire.len();
    let mut actual = [0; CLIENT_INFLATE_LIMIT];
    let actual = if peer.is_compressed() {
        let count = peer
            .read(&mut actual)
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        assert_eq!(peer.frames() - before_frames, 1, "{label}: frame count");
        assert_eq!(
            &peer.get_ref().wire[before_wire..],
            compressed,
            "{label}: complete Huffman wire frame"
        );
        &actual[..count]
    } else {
        peer.read_exact(&mut actual[..decoded.len()])
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        &actual[..decoded.len()]
    };
    assert_eq!(actual, decoded, "{label}: complete decoded group");
}

fn fence(peer: &mut Inbound<WireStream>) {
    let mut pong = [0; 33];
    pong[0] = 0x8f;
    // The second Ping is sent after the first Pong, which may have preceded
    // observations produced in its own frame.
    for _ in 0..2 {
        peer.write_all(&ADMISSION_PING).unwrap();
        expect_group(peer, "exact Pong fence", &pong, &PONG_FRAME);
    }
}

#[test]
fn paired_prepared_executable_appends_idle_position_only_to_the_primary_clear_group() {
    let data = authored_four_room_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let saves = ["primary.d2s", "sibling.d2s"].map(|name| directory.path().join(name));
    let primary_character = CharacterFixture {
        name: "ClearPrimary",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    let sibling_character = CharacterFixture {
        name: "ClearSibling",
        ranks: &[(7, 6)],
        ..primary_character
    };
    let originals = [
        primary_character.realm_save(1),
        sibling_character.realm_save(1),
    ];
    for (path, bytes) in saves.iter().zip(&originals) {
        fs::write(path, bytes).unwrap();
    }

    for (huffman, enabled, visible) in [
        (false, true, true),
        (true, true, true),
        (false, false, true),
        (true, true, false),
    ] {
        let entry = if visible { 87 } else { 95 };
        let mut command =
            prepared_four_room_pair_command(data.path(), [&saves[0], &saves[1]], huffman, 2, entry);
        command.args([
            "--prepared-encounter",
            "resident",
            "86",
            "117",
            "287454020",
            "4660",
            "4096",
            "--prepared-resident-state",
            "42",
            "64",
            "16",
        ]);
        if enabled {
            command.arg("--prepared-resident-position-on-clear");
        }
        let (host, address) = Host::spawn(command);
        let mut primary = connect_character(address, huffman, primary_character);
        let mut sibling = connect_character(address, huffman, sibling_character);
        let setup_started = Instant::now();

        send_join_act(&mut sibling);
        let sibling_rooms: &[u16] = if visible { &[17, 18] } else { &[18, 19, 20] };
        assert_prepared_pair_ready(
            &mut sibling,
            sibling_character,
            2,
            [entry, 117],
            sibling_rooms,
            huffman,
        );
        let mut assignment = [0; RESIDENT.len()];
        if visible {
            sibling.read_exact(&mut assignment).unwrap();
            assert_eq!(assignment, RESIDENT);
        }
        send_join_act(&mut primary);
        assert_prepared_pair_ready(
            &mut primary,
            primary_character,
            1,
            [89, 117],
            &[17, 18],
            huffman,
        );
        if visible {
            assert_prepared_foreign_player(&mut primary, sibling_character, 2, [entry, 117]);
        }
        primary.read_exact(&mut assignment).unwrap();
        assert_eq!(assignment, RESIDENT);
        if visible {
            assert_prepared_foreign_player(&mut sibling, primary_character, 1, [89, 117]);
            // Compare the clear's coordinates with an observed step away from the x=87 spawn.
            sibling
                .write_all(
                    &ClientMessage::Move(MoveCommand::Walk(Position { x: 88, y: 117 })).encode(),
                )
                .unwrap();
            expect_group(
                &mut primary,
                "ordinary committed sibling walk",
                &POSITION,
                &WALK_FRAME,
            );
        }
        fence(&mut primary);
        fence(&mut sibling);
        assert!(
            setup_started.elapsed() < Duration::from_secs(2),
            "setup and written readiness must finish before the 64-frame activation"
        );

        // No input between setup and the complete clear on both viewers.
        expect_group(
            &mut primary,
            "primary activation",
            &STATE_ON,
            &STATE_ON_FRAME,
        );
        if visible {
            expect_group(
                &mut sibling,
                "sibling activation",
                &STATE_ON,
                &STATE_ON_FRAME,
            );
        }
        if enabled && visible {
            expect_group(
                &mut primary,
                "one combined primary clear",
                &[STATE_OFF.as_slice(), POSITION.as_slice()].concat(),
                &CLEAR_AND_POSITION_FRAME,
            );
        } else {
            expect_group(
                &mut primary,
                "primary clear alone",
                &STATE_OFF,
                &CLEAR_FRAME,
            );
        }
        if visible {
            expect_group(
                &mut sibling,
                "sibling clear alone",
                &STATE_OFF,
                &CLEAR_FRAME,
            );
        }
        fence(&mut primary);
        fence(&mut sibling);

        leave_character(&mut sibling);
        if visible {
            expect_group(
                &mut primary,
                "sibling withdrawal",
                &[0x0a, 0, 2, 0, 0, 0],
                &[0x04, 0x49, 0x5f, 0x80],
            );
        }
        leave_character(&mut primary);
        assert_eq!(primary.dropped_frames(), 0);
        assert_eq!(sibling.dropped_frames(), 0);
        host.finish();
        for (path, bytes) in saves.iter().zip(&originals) {
            assert_eq!(fs::read(path).unwrap(), *bytes);
        }
    }
}
