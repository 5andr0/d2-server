use super::flush::{GameType, flush_client};
use super::frame::STATE_IN_GAME;
use super::queue::PacketQueue;
use super::writers;

fn flush(queue: &mut PacketQueue, expected: &[Vec<u8>], load_complete: bool) {
    let mut sent = Vec::new();
    let outcome = flush_client(
        queue,
        GameType::OpenHost,
        false,
        STATE_IN_GAME,
        &mut |_| {},
        &mut |bytes| {
            sent.push(bytes.to_vec());
            bytes.len()
        },
    );
    assert_eq!(sent, expected);
    assert_eq!(outcome.sent, expected.len());
    assert_eq!(outcome.load_complete, load_complete);
    assert!(!outcome.disconnect);
    assert_eq!(queue.packets_in_list, 0);
}

#[test]
fn lan_backlog_grows_then_drains_and_reuses_nodes_while_a_sibling_keeps_up() {
    let mut busy = PacketQueue::new();
    let mut sibling = PacketQueue::new();
    let mut pending = Vec::new();
    let mut score = 0;

    for frame in 1..=7 {
        let (incoming, sent, allocated) = match frame {
            1..=4 => (4, 3, frame + 3), // One more node pending each frame.
            5 => (0, 3, 7),
            6 => (0, 1, 7), // The marked tail is released last.
            _ => (1, 1, 7), // Reuse it without its marker.
        };
        for _ in 0..incoming {
            // 73 seven-byte commands leave one byte. The next score must roll over intact.
            let mut node = Vec::new();
            for _ in 0..73 {
                score += 1;
                let packet = writers::score_update(1, score);
                busy.queue(&packet);
                node.extend(packet);
            }
            pending.push(node);
        }
        if frame == 4 {
            let command = writers::state_command(0x04);
            busy.queue_load_complete(&command);
            pending.last_mut().unwrap().extend(command);
        }
        let update = writers::score_update(2, frame as u16);
        sibling.queue(&update);

        flush(&mut busy, &pending[..sent], frame == 6);
        pending.drain(..sent);
        assert_eq!(busy.chain(), pending);
        assert_eq!(busy.allocated(), allocated);
        assert_eq!(busy.free_nodes(), allocated - pending.len());

        flush(&mut sibling, &[update], false);
        assert!(!sibling.has_dispatch_head());
        assert_eq!(sibling.allocated(), 1);
    }
}
