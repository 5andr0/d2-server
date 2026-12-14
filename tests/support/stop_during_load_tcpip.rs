//! Stop inside the successful load callback, before the host places the player.

use super::*;
use std::cell::RefCell;
use tcpip::{LeaveCause, PlayerReport, SaveReason, SessionEnd, SessionEvents};

struct StopOnLoad {
    stop: StopHandle,
    target: &'static str,
    saved: RefCell<Vec<Vec<u8>>>,
}

impl SessionEvents for StopOnLoad {
    fn player_joined(&self, player: &PlayerReport) {
        if player.name == self.target.as_bytes() {
            self.stop.request_stop();
        }
    }

    fn debug_commands(&self, _: &mut tcpip::DebugRun<'_>) {
        assert!(!self.stop.is_requested(), "gameplay advanced after the load requested stop");
    }

    fn save_sent(&self, name: &[u8], _: usize, reason: SaveReason) {
        assert_eq!(reason, SaveReason::End);
        self.saved.borrow_mut().push(name.to_vec());
    }

    fn player_left(&self, _: &PlayerReport, cause: LeaveCause) {
        assert_eq!(cause, LeaveCause::Ended);
    }
}

fn expect_shutdown(client: &mut Client, name: &str, loading: bool) {
    client.set_pinging(false);
    // The existing player may have game output in flight. The entrant cannot
    // have had even its first bootstrap flush.
    let first = client.expect("shutdown", LOAD_TIMEOUT, |message| {
        loading || matches!(message, ServerMessage::Motion(ServerMotion::Terminated))
    });
    assert!(matches!(first, ServerMessage::Motion(ServerMotion::Terminated)));
    if !loading {
        assert!(!client.pending.iter().any(|message| matches!(message, ServerMessage::SavePart(_))));
        client.pending.clear();
    }
    let tail = client.expect_closed("one save and the exit byte");
    let [parts @ .., ServerMessage::GameExitSuccessful(_)] = tail.as_slice() else {
        panic!("{name}: missing exit byte after the save");
    };
    let mut assembler = ReturnAssembler::new();
    let mut saved = None;
    for message in parts {
        let ServerMessage::SavePart(part) = message else {
            panic!("{name}: unexpected message during shutdown: {message:?}");
        };
        assert!(saved.is_none(), "{name}: a second save followed the first");
        saved = assembler.push(part).unwrap();
    }
    let save = saved.expect("complete shutdown save");
    assert_eq!(saved_name(&save), name.as_bytes());
    assert!(save.len() > HEADER_LEN);
    assert_eq!(save[SAVED_STATUS_OFFSET], 0x20);
    // Only the placed player has the world's map seed in its live snapshot.
    assert_eq!(save[0xab..0xaf], ROUTE_GAME_SEED.to_le_bytes());
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn stop_during_successful_load_saves_the_fresh_creator_or_guest_once() {
    let data = tcpip::Preloaded::load(&DataRoot::legacy(data_dir())).unwrap();
    let loading = Arc::new(tcpip::Loading::loaded(Arc::new(data)));
    // Stop the Open Battle.net creator, then a LAN guest with the creator in play.
    for (game_type, target) in [(1, "Alpha"), (2, "Beta")] {
        let loading = Arc::clone(&loading);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopHandle::until_owner_panics();
        let host_stop = stop.clone();
        let done = thread::spawn(move || {
            let events = StopOnLoad { stop: host_stop, target, saved: RefCell::default() };
            let session = tcpip::Session { seats: 4, game_seed: Some(ROUTE_GAME_SEED), hosted: None };
            let end = tcpip::serve_session(
                &loading, listener, session, &events.stop, &|_| Ok(()), None, &events, None,
            )?;
            assert_eq!(end, SessionEnd::Stopped);
            let mut saved = events.saved.into_inner();
            saved.sort();
            let mut expected = vec![b"Alpha".to_vec()];
            if target == "Beta" {
                expected.push(b"Beta".to_vec());
            }
            assert_eq!(saved, expected);
            Ok(())
        });
        let server = Server { address, stop, done };
        let mut creator = Client::connect("creator", address);
        creator.create_with_type("StopGame", "Alpha", 1, game_type);
        creator.expect_ready(EXPANSION_CLIENT_UPDATE);
        if target == "Alpha" {
            creator.set_pinging(false);
            creator.upload(&new_character_save("Alpha", 1));
            creator.send(ClientMessage::JoinAct(c2s::JoinAct {}));
            expect_shutdown(&mut creator, "Alpha", true);
        } else {
            creator.upload(&character_save("Alpha", 1));
            creator.join_act();

            let mut refused = Client::connect("refused", address);
            refused.join("Empty", 2);
            refused.expect_ready(EXPANSION_CLIENT_UPDATE);
            refused.set_pinging(false);
            refused.send(ClientMessage::JoinAct(c2s::JoinAct {}));
            refused.expect_refusal(0x0e);

            // A complete upload alone supplies no player to save.
            let mut pending = Client::connect("pending", address);
            pending.join("Pending", 0);
            pending.expect_ready(EXPANSION_CLIENT_UPDATE);
            pending.set_pinging(false);
            pending.upload(&new_character_save("Pending", 0));
            pending.send(ClientMessage::Move(MoveCommand::Ping { tick: 1, delay: 0 }));
            pending.expect("Pong after upload", SOCKET_TIMEOUT, |message| {
                matches!(message, ServerMessage::Motion(ServerMotion::Pong { .. }))
            });

            let mut guest = Client::connect("guest", address);
            guest.join("Beta", 0);
            guest.expect_ready(EXPANSION_CLIENT_UPDATE);
            guest.set_pinging(false);
            guest.upload(&new_character_save("Beta", 0));
            guest.send(ClientMessage::JoinAct(c2s::JoinAct {}));
            expect_shutdown(&mut guest, "Beta", true);
            expect_shutdown(&mut creator, "Alpha", false);
            assert!(matches!(
                pending.expect_closed("shutdown before JoinAct").as_slice(),
                [ServerMessage::Motion(ServerMotion::Terminated), ServerMessage::GameExitSuccessful(_)]
            ));
        }
        server.finished();
    }
}
