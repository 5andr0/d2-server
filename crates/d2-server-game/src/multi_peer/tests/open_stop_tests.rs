//! Open-game shutdown while input is already queued in the receive buffer.

use std::net::Shutdown;

use super::*;

struct OpenStop {
    parts: Vec<s2c::SavePart>,
}

impl MultiPeerApplication for OpenStop {
    fn game_flags(&self, _: Peer) -> s2c::GameFlags { unreachable!() }
    fn load(&mut self, _: Peer) -> io::Result<ApplicationLoad> { unreachable!() }
    fn advance(&mut self, _: u32, _: &[PeerInput]) -> io::Result<Vec<PeerReply>> { unreachable!() }
    fn save(&mut self, _: Peer) -> io::Result<()> { unreachable!() }

    fn shutdown_save_parts(&mut self, _: Peer) -> io::Result<Vec<s2c::SavePart>> {
        Ok(std::mem::take(&mut self.parts))
    }

    fn stop_ends_open_game(&self) -> bool { true }
}

fn stop_with_unread_input(compression: Compression, finish_input: bool) {
    let stop = StopHandle::default();
    let catalogue = Catalogue::default();
    // Start the socket worker in the shutdown pass. This makes the late input
    // deterministic even when the owner and the reader run on separate cores.
    stop.request_stop();
    thread::scope(|scope| {
        let (session, mut client) =
            active_peer_with_compression(scope, 1, &stop, &|| 0, &catalogue, compression);
        let id = session.peer.connection;
        let mut sessions = BTreeMap::from([(id, session)]);
        let ping = ClientMessage::Move(MoveCommand::Ping { tick: 500, delay: 0 }).encode();
        client.write_all(&ping).unwrap();
        client.write_all(&ping[..2]).unwrap();
        if finish_input {
            client.shutdown(Shutdown::Write).unwrap();
        }

        let mut transfer = crate::save_transfer::SaveTransfer::default();
        let data = (0..816).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        transfer.save_to_buffer(&data).unwrap();
        let mut application = OpenStop { parts: Vec::new() };
        transfer.drain(|part| {
            application.parts.push(part.clone());
            true
        });
        assert_eq!(application.parts.len(), 4);
        let mut groups = vec![terminated().encode()];
        groups.extend(application.parts.iter().cloned().map(|p| ServerMessage::SavePart(p).encode()));
        groups.push(exit_successful().encode());

        shutdown_open_game(&mut sessions, &mut application).unwrap();
        assert!(application.parts.is_empty());
        let mut session = sessions.remove(&id).unwrap();
        wait_until(|| {
            session.service(&mut application, &stop).unwrap();
            matches!(session.phase, Phase::Closing { .. })
        });
        assert!(!session.loaded);
        wait_until(|| session.io.handler.is_finished());
        let exit = session.io.handler.join().unwrap();
        assert!(exit.live);
        // Delay consumption until the last server-side handle has actually gone away.
        drop(exit);
        let mut observed = Vec::new();
        let end = client.read_to_end(&mut observed);
        assert_eq!(observed, leave_test_wire(compression, &groups));
        end.expect("the complete terminal save must end with EOF");
    });
}

#[test]
fn open_game_stop_preserves_the_final_save_with_a_late_ping_and_fragment() {
    for compression in [Compression::Raw, Compression::Huffman] {
        stop_with_unread_input(compression, true);
    }
}

#[test]
fn open_game_stop_is_bounded_even_if_the_client_keeps_its_write_side() {
    stop_with_unread_input(Compression::Huffman, false);
}
