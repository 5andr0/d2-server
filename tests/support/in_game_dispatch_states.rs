//! Every in-game client id 0x01..=0x66 in each session state, through one host launch.
//!
//! An ID without a width stalls the stream until the 0x5b4-byte receive buffer
//! fills and the connection closes. Outside a game, the host drops in-game
//! commands without disconnecting. In a game, status-only handlers send no reply.

use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    time::Duration,
};

use d2_gs::{d2gs_compression::Inbound, d2gs_messages::{ClientMessage, ServerMessage}, movement::ServerMotion};

use super::{
    ADMISSION_PING, CharacterFixture, Host, SOCKET_TIMEOUT,
    assert_character_bootstrap_with_portal_flags, authored_room, connect,
    expect_saved_character_ready, receive, send_character_logon, send_join_act,
};

/// Client frame widths by ID. A width of -1 comes from the frame and 0 is unsized.
const PINNED_WIDTHS: [i16; 0x67] = [
    0, 5, 9, 5, 9, 5, 9, 9, 5, 9, 9, 1, 5, 9, 9, 5, //
    9, 9, 1, 9, -1, -1, 13, 5, 17, 5, 9, 9, 3, 9, 9, 17, //
    13, 9, 5, 9, 5, 9, 13, 9, 9, 9, 9, 0, 0, 1, 3, 9, //
    9, 9, 17, 17, 5, 17, 9, 5, 13, 5, 3, 3, 9, 5, 5, 3, //
    1, 1, 1, 1, 17, 9, 13, 13, 1, 9, 0, 9, 5, 3, 0, 7, //
    9, 9, 5, 1, 1, 0, 0, 0, 3, 17, 0, 0, 0, 7, 6, 5, //
    1, 3, 5, 5, 0, 0, -1,
];

/// These handlers only report success or bad parameters to the dispatcher.
const STATUS_ONLY: [u8; 10] = [0x0b, 0x22, 0x2d, 0x2e, 0x39, 0x42, 0x43, 0x45, 0x52, 0x66];

const CLIENT_RECEIVE_BUFFER: usize = 0x5b4;

/// Frames have zero bodies except for chat (0x14 and 0x15, message "a", empty
/// target, no trailing data) and an empty Warden reply (0x66).
fn frame(id: u8) -> Option<Vec<u8>> {
    Some(match (id, PINNED_WIDTHS[usize::from(id)]) {
        (_, 0) => return None,
        (0x14 | 0x15, _) => vec![id, 1, 0, b'a', 0, 0, 0],
        (0x66, _) => vec![0x66, 0, 0],
        (_, width) => {
            let mut frame = vec![0; width as usize];
            frame[0] = id;
            frame
        }
    })
}

fn framed_ids() -> impl Iterator<Item = (u8, Vec<u8>)> {
    (1..0x67).filter_map(|id| frame(id).map(|frame| (id, frame)))
}

fn pong_after(peer: &mut (impl Read + Write), id: u8) -> Vec<ServerMessage> {
    let mut others = Vec::new();
    loop {
        match receive(peer) {
            ServerMessage::Motion(ServerMotion::Pong { module: 0 }) => return others,
            message => {
                assert!(others.len() < 64, "{id:#04x}: no Pong after {others:?}");
                others.push(message);
            }
        }
    }
}

#[test]
fn scalar_character_executable_disposes_of_every_in_game_id_by_session_state() {
    const PLACEMENT: [u8; 39] = [
        0x03, 0, 0x67, 0x45, 0x23, 0x81, 1, 0, 0x98, 0xba, 0xdc, 0xfe, 0x53, 3, 0, 0, 0, 61, 0, 0,
        0, 1, 0x07, 19, 0, 29, 0, 1, 0x15, 0, 1, 0, 0, 0, 99, 0, 145, 0, 1,
    ];
    let unsized_ids: Vec<u8> = (1..0x67).filter(|&id| frame(id).is_none()).collect();
    assert_eq!(
        unsized_ids,
        [0x2b, 0x2c, 0x4a, 0x4e, 0x55, 0x56, 0x57, 0x5a, 0x5b, 0x5c, 0x64, 0x65]
    );
    // Framing treats Warden lengths above 0x1FD as zero, but the codec rejects them.
    let oversized_warden = [0x66, 0xfe, 0x01];
    assert!(ClientMessage::decode(&oversized_warden).is_err());
    for (id, bytes) in framed_ids() {
        // Each zero-body frame must decode, or the transport would end the session.
        ClientMessage::decode(&bytes).unwrap_or_else(|error| panic!("{id:#04x}: {error}"));
    }
    let burst: Vec<u8> = framed_ids()
        .flat_map(|(_, frame)| frame)
        .chain(oversized_warden)
        .collect();

    let data = authored_room::authored_character_archives();
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("InletWitness.d2s");
    let character = CharacterFixture {
        name: "InletWitness",
        class_id: 0,
        strength: None,
        ranks: &[(4, 3)],
    };
    fs::write(&input, character.realm_save(1)).unwrap();
    let mut command = Host::character_command(data.path(), &input, false, 1);
    command
        .args(["--prepared-room", "4", "0", "0", "1", "1", "19", "29", "99", "145", "128"])
        .args(["--prepared-act", "2166572391", "4275878552", "3", "61", "1"])
        .args(["--prepared-neighborhood", "single-room"])
        .arg("--save-out")
        .arg(directory.path().join("out.d2s"));
    let (host, address) = Host::spawn(command);
    let mut peer = connect(address, false);

    // Before logon: the client is in no game, so every in-game id is dropped.
    peer.write_all(&burst).unwrap();
    assert_no_reply(&mut peer, "in-game ids before logon");
    send_character_logon(&mut peer, character.name, character.class_id);
    expect_saved_character_ready(&mut peer, false);

    // Admitted, before JoinAct: the connection stays open and JoinAct still loads.
    peer.write_all(&burst).unwrap();
    send_join_act(&mut peer);
    assert_character_bootstrap_with_portal_flags(&mut peer, character, 1, &[], 0);
    let mut placement = [0; PLACEMENT.len()];
    peer.read_exact(&mut placement).unwrap();
    assert_eq!(placement, PLACEMENT, "initial placement after the admitted burst");
    let mut ready = [0];
    peer.read_exact(&mut ready).unwrap();
    assert_eq!(ready, [0x04], "LoadComplete after the admitted burst");

    // Active: the status-only functions leave nothing but the Pong.
    let status_only: Vec<u8> = STATUS_ONLY
        .iter()
        .flat_map(|&id| frame(id).unwrap())
        .chain(oversized_warden)
        .chain(ADMISSION_PING)
        .collect();
    peer.write_all(&status_only).unwrap();
    let mut pong = [0; 33];
    peer.read_exact(&mut pong).unwrap();
    let mut expected = [0; 33];
    expected[0] = 0x8f;
    assert_eq!(pong, expected, "status-only ids are silent");

    // Active: every other framed id keeps the session open.
    let mut replies = Vec::new();
    for (id, bytes) in framed_ids().filter(|(id, _)| !STATUS_ONLY.contains(id)) {
        peer.write_all(&[bytes, ADMISSION_PING.to_vec()].concat()).unwrap();
        let others = pong_after(&mut peer, id);
        if !others.is_empty() {
            replies.push((id, others));
        }
    }
    eprintln!("active replies before the Pong: {replies:?}");

    // An unsized id stops the stream: a later Ping gets no Pong and the connection stays open
    // until the unread bytes fill the receive buffer.
    peer.write_all(&[[0x2b].as_slice(), &ADMISSION_PING].concat()).unwrap();
    assert_no_reply(&mut peer, "a wedged stream");
    // A read with all 0x5b4 bytes still unread closes the connection.
    let filler = vec![0; CLIENT_RECEIVE_BUFFER - 2 - ADMISSION_PING.len()];
    peer.write_all(&filler).unwrap();
    assert_no_reply(&mut peer, "a wedged stream one byte short of the buffer");
    let _ = peer.write_all(&[0]);
    let mut tail = Vec::new();
    match peer.read_to_end(&mut tail) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
        Err(error) => panic!("wedged stream did not close: {error}"),
    }
    drop(host);
}

/// Only act timers may arrive within 100 ms. A cycle change sends 0x53 to every
/// state-4 client in the act, even without input.
fn assert_no_reply(peer: &mut Inbound<TcpStream>, message: &str) {
    loop {
        peer.get_mut()
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut first = [0];
        let read = peer.read(&mut first);
        peer.get_mut()
            .set_read_timeout(Some(SOCKET_TIMEOUT))
            .unwrap();
        match read {
            Ok(1) if first[0] == 0x53 => {
                let mut chained = first.chain(&mut *peer);
                assert!(
                    matches!(receive(&mut chained), ServerMessage::ActTimer(_)),
                    "{message}: a malformed act timer"
                );
            }
            Ok(read) => panic!("{message}: read {read} byte(s) {first:02x?}"),
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return;
            }
            Err(error) => panic!("{message}: {error}"),
        }
    }
}
