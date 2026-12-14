//! Report each send synchronously so pacing and empty flushes can be checked independently.

use super::{ConnectionId, DataRoot, LiveWorld, Peer, PeerIdentity, SEED, STATE_IN_GAME, data, player};
use crate::{
    egress::{
        flush::{FlushOutcome, GameType, flush_client_with_save},
        queue::{NODE_BYTES, PacketQueue},
    },
    save_transfer::{DrainEnd, SavePartStep, SaveTransfer},
};

fn flush(queue: &mut PacketQueue, save: &mut SaveTransfer, accept: bool) -> FlushOutcome {
    flush_client_with_save(
        queue,
        GameType::OpenHost,
        false,
        STATE_IN_GAME,
        &mut |_| unreachable!(),
        &mut |bytes| if accept { bytes.len() } else { 0 },
        Some(save),
    )
}

fn skip_five(save: &mut SaveTransfer) {
    for _ in 0..5 {
        assert_eq!(save.send_save_part(|_| unreachable!()), SavePartStep::Paced);
    }
}

#[test]
fn queue_save_queue_failures_restore_only_the_failed_head() {
    let mut queue = PacketQueue::new();
    let mut save = SaveTransfer::default();
    save.save_to_buffer(&[7]).unwrap();
    skip_five(&mut save);
    queue.queue(&[1; NODE_BYTES]);
    queue.queue(&[2]);
    assert!(!flush(&mut queue, &mut save, false).disconnect);
    assert_eq!(queue.chain(), [vec![1; NODE_BYTES]]);

    assert_eq!(save.send_save_part(|_| false), SavePartStep::Failed);
    assert!(flush(&mut queue, &mut save, false).disconnect);
    assert_eq!(queue.chain(), [vec![1; NODE_BYTES]]);
    assert_eq!(queue.free_nodes(), 0);
    assert!(save.has_save_data());
}

#[test]
fn idle_pacing_and_replacement_preserve_failures_until_the_save_disconnects() {
    let mut queue = PacketQueue::new();
    let mut save = SaveTransfer::default();
    queue.queue(&[1]);
    assert!(!flush(&mut queue, &mut save, false).disconnect);
    assert_eq!(save.send_save_part(|_| unreachable!()), SavePartStep::Idle);
    save.save_to_buffer(&[8]).unwrap();
    skip_five(&mut save);
    assert_eq!(save.send_save_part(|_| false), SavePartStep::Failed);
    save.save_to_buffer(&[9]).unwrap();
    skip_five(&mut save);
    let step = save.send_save_part(|part| {
        assert_eq!(part.first_part, 1);
        assert_eq!(part.data, [9]);
        false
    });
    assert_eq!(step, SavePartStep::Disconnect);
    assert_eq!(save.accumulated(), None);
    assert!(!save.has_save_data());
    assert_eq!(queue.chain(), [vec![1]]);
}

#[test]
fn queued_success_resets_save_failures_and_empty_flushes_preserve_them() {
    let mut queue = PacketQueue::new();
    let mut save = SaveTransfer::default();
    save.save_to_buffer(&[4]).unwrap();
    for _ in 0..2 {
        skip_five(&mut save);
        assert_eq!(save.send_save_part(|_| false), SavePartStep::Failed);
    }
    queue.queue(&[1]);
    assert_eq!(flush(&mut queue, &mut save, true).sent, 1);
    for expected in [SavePartStep::Failed, SavePartStep::Failed, SavePartStep::Disconnect] {
        skip_five(&mut save);
        assert_eq!(save.send_save_part(|_| false), expected);
        if save.has_save_data() {
            assert_eq!(flush(&mut queue, &mut save, true).sent, 0);
        }
    }
}

#[test]
fn save_success_resets_queued_failures_even_before_the_last_part() {
    for size in [1, 256] {
        let mut queue = PacketQueue::new();
        let mut save = SaveTransfer::default();
        save.save_to_buffer(&vec![4; size]).unwrap();
        skip_five(&mut save);
        queue.queue(&[3]);
        for _ in 0..2 {
            assert!(!flush(&mut queue, &mut save, false).disconnect);
        }
        assert_eq!(save.send_save_part(|_| true), SavePartStep::Sent { last: size == 1 });
        for expected in [false, false, true] {
            assert_eq!(flush(&mut queue, &mut save, false).disconnect, expected);
        }
    }
}

#[test]
fn uncapped_character_flush_counts_only_failures_after_its_last_success() {
    let mut queue = PacketQueue::new();
    let mut save = SaveTransfer::default();
    save.save_to_buffer(&[7]).unwrap();
    skip_five(&mut save);
    assert_eq!(save.send_save_part(|_| false), SavePartStep::Failed);
    for tag in 1..=5 {
        queue.queue(&[tag; NODE_BYTES]);
    }
    let outcome = flush_client_with_save(
        &mut queue,
        GameType::Closed,
        false,
        STATE_IN_GAME,
        &mut |_| unreachable!(),
        &mut |bytes| if bytes[0] == 5 { 0 } else { bytes.len() },
        Some(&mut save),
    );
    assert_eq!(outcome.sent, 4);
    assert!(!outcome.disconnect);
    assert_eq!(queue.chain(), [vec![5; NODE_BYTES]]);
    skip_five(&mut save);
    assert_eq!(save.send_save_part(|_| false), SavePartStep::Failed);
    skip_five(&mut save);
    assert_eq!(save.send_save_part(|_| false), SavePartStep::Disconnect);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_open_pong_pending_tracks_each_carrying_node() {
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let (client, player) = player(1, b"Mira", 1);
    let mut world = LiveWorld::create(&DataRoot::legacy(&data()), &player, SEED).unwrap();
    world.set_open_host(true);
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.flush(peer, false);
    let mut save = SaveTransfer::default();
    let pong = crate::session::pong();
    // Pongs land on nodes four and seven. Node ten still waits after both go out.
    for tag in 1..=8 {
        world.game.clients[0].queue_packet(&[tag; NODE_BYTES]);
        if tag == 3 || tag == 5 {
            world.queue(peer, std::slice::from_ref(&pong));
        }
    }
    assert!(world.pong_pending(peer));
    assert!(!world.pong_pending(Peer { connection: ConnectionId(2), ..peer }));
    for (round, pending) in [true, true, false].into_iter().enumerate() {
        let mut nodes = Vec::new();
        let outcome = world.flush_open(peer, &mut save, false, &mut |bytes| {
            nodes.push(bytes.to_vec());
            bytes.len()
        });
        assert_eq!(outcome.sent, 3);
        if round != 0 {
            assert_eq!(nodes[0], pong.encode());
        }
        assert_eq!(world.pong_pending(peer), pending);
    }
    assert_eq!(world.game.clients[0].queue.chain(), [vec![8; NODE_BYTES]]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_open_flush_shares_failures_with_immediate_save_drains() {
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let (client, player) = player(1, b"Mira", 1);
    let mut world = LiveWorld::create(&DataRoot::legacy(&data()), &player, SEED).unwrap();
    world.set_open_host(true);
    world.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.flush(peer, false);
    let mut save = SaveTransfer::default();
    for tag in 1..=4 {
        world.game.clients[0].queue_packet(&[tag; NODE_BYTES]);
    }
    let outcome = world.flush_open(peer, &mut save, false, &mut |bytes| bytes.len());
    assert_eq!(outcome.sent, 3);
    for _ in 0..2 {
        let outcome = world.flush_open(peer, &mut save, false, &mut |bytes| {
            assert_eq!(bytes, &[4; NODE_BYTES]);
            0
        });
        assert!(!outcome.disconnect);
    }
    save.save_to_buffer(&[7]).unwrap();
    let mut attempts = 0;
    let end = save.drain(|_| {
        attempts += 1;
        false
    });
    assert_eq!(end, DrainEnd::Disconnect { parts: 0 });
    assert_eq!(attempts, 1);
}
