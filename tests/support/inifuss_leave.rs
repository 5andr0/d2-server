//! An open host saves the departing player before advancing the live world.

use super::*;
use d2_server::multi_peer::queued_leave;

fn hand_in_and_leave(save: &[u8], expected_scroll: [u8; 4]) -> Vec<u8> {
    let (arm, requested) = mpsc::channel();
    let server = Server::start_with_setup(
        None, 1, Some(CLOCK_SCALE), ROUTE_GAME_SEED, DataRoot::legacy(data_dir()),
        move || queued_leave::install(requested),
    );
    let (mut alpha, _, npc_id, _) = visit_akara(&server, save, expected_scroll);
    alpha.set_pinging(false);
    let (paused, ready) = mpsc::channel();
    let (collected, batch) = mpsc::channel();
    arm.send(queued_leave::Request { paused, collected }).unwrap();
    ready.recv_timeout(SOCKET_TIMEOUT).expect("host paused before collecting input");
    let decipher = ClientMessage::QuestMessage(c2s::QuestMessage { npc_id, message: 0x70 });
    alpha.send(decipher.clone());
    alpha.send(decipher.clone());
    alpha.leave();
    let commands = batch.recv_timeout(SOCKET_TIMEOUT).expect("input drain ending in EndGame");
    assert!(commands.ends_with(&[decipher.clone(), decipher]), "gossip retries in one drain: {commands:?}");

    let returned = alpha.expect_save("the queued leave save", SOCKET_TIMEOUT);
    let tail = alpha.expect_closed("orderly leave");
    assert!(tail.iter().any(|m| matches!(m, ServerMessage::Motion(ServerMotion::Terminated))));
    assert!(!tail.iter().any(|m| matches!(m, ServerMessage::SavePart(_))));
    server.finished();
    returned
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn akara_deciphers_once_when_gossip_and_leave_share_a_frame() {
    let tables = item_tables();
    let list = player_list(&[saved_item(b"bks ", MODE_STORED, 0, 0, 0, None)], &tables);
    let mut save = character_save_with("Alpha", 0, &vitals(50, 0), &list);
    // Upload the exact returned bytes to a fresh host and retry without the original scroll.
    for expected in [*b"bks ", *b"bkd "] {
        save = hand_in_and_leave(&save, expected);
        SaveHeader::parse(&save).expect("complete leave save with valid checksum");
        let (items, corpses) = saved_items(&save, &tables);
        assert_eq!(codes(&items), [*b"bkd "], "the exchange consumes exactly one original");
        assert_eq!(items[0].mode, MODE_STORED);
        assert!(corpses.is_empty());
    }
}
