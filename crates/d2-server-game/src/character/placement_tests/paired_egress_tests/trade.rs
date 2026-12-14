//! Check both players' TCP streams during a gold trade. Request and confirmation use 0x77 before
//! partner details (0x78). A request within five seconds of the target's acceptance instead sends a
//! named refusal to the initiator.
//!
//! An offer reaches the partner before the sender (0x79). The second acceptance transfers gold and
//! confirms completion to both players. Cancellation removes trade copies (0x92) before 0x77
//! subtype 0x0C. Departure also aborts the trade.
//!
//! Gold changes arrive through vitals and persist at checkpoints and departure.

use super::*;
use d2_save::save_sections::CountedCharacterSections;
use crate::egress::writers;

const GOLD: [u32; 2] = [5000, 0];
const OFFER: u32 = 1234;

/// Advance past the five-second acceptance window. The host allows at most two catch-up frames per
/// jump.
fn pass_accept_window(host: &Harness<'_>) {
    host.elapsed.fetch_add(5000, Ordering::AcqRel);
    host.step();
}

fn interact(seat: usize) -> ClientMessage {
    ClientMessage::Interact(c2s::Interact {
        unit_type: 0,
        unit_id: unit_id(seat),
    })
}

fn button(button: u16, gold: u32) -> ClientMessage {
    ClientMessage::UiButton(c2s::UiButton {
        button,
        param_high: (gold >> 16) as u16,
        param_low: gold as u16,
    })
}

fn action(action: u8) -> Vec<u8> {
    vec![0x77, action]
}

fn accepted(seat: usize) -> Vec<u8> {
    let mut frame = vec![0x78];
    let mut name = [0; 16];
    name[..NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    frame.extend(name);
    frame.extend(unit_id(seat).to_le_bytes());
    frame
}

fn offer(own: u8, gold: u32) -> Vec<u8> {
    let mut frame = vec![0x79, own];
    frame.extend(gold.to_le_bytes());
    frame
}

fn removal(seat: usize) -> Vec<u8> {
    let mut frame = vec![0x92, 0];
    frame.extend(unit_id(seat).to_le_bytes());
    frame
}

/// A trade event (0x5A) uses color zero and puts the name in the first string.
fn event(event_type: u8, name: Option<usize>) -> Vec<u8> {
    let mut frame = vec![0; 40];
    frame[..2].copy_from_slice(&[0x5a, event_type]);
    if let Some(seat) = name {
        frame[8..8 + NAMES[seat].len()].copy_from_slice(NAMES[seat].as_bytes());
    }
    frame
}

/// Match the variable-width gold update for the gold stat.
fn is_gold(frame: &[u8]) -> bool {
    frame[0] == 0x19 || (matches!(frame[0], 0x1d..=0x1f) && frame[1] == 14)
}

/// A client reader that keeps the vitals gold updates apart from the other output.
struct Reader {
    peer: Inbound<TcpStream>,
    gold: Vec<Vec<u8>>,
}

impl Reader {
    /// Ping and return everything before the Pong. Requests go through
    /// [`Harness::submit`], so their output was flushed before the Ping was read.
    fn drain(&mut self, host: &Harness<'_>) -> Vec<Vec<u8>> {
        let frames = host.ping(&mut self.peer);
        let (gold, frames): (Vec<_>, Vec<_>) =
            frames.into_iter().partition(|frame| is_gold(frame));
        self.gold.extend(gold);
        frames
    }
}

fn saved_gold(path: &Path) -> u32 {
    let bytes = fs::read(path).unwrap();
    CountedCharacterSections::parse(&bytes, saved_width)
        .unwrap()
        .stats
        .iter()
        .find(|stat| stat.id == 14)
        .map_or(0, |stat| stat.value)
}

#[test]
fn prepared_pair_gold_trade_over_tcp() {
    let data = authored_partition_archives([4, 1]);
    let paths = write_saves_with_gold(data.path(), GOLD);
    with_host(data.path(), &paths, |host| {
        let mut first = host.join(0);
        assert_eq!(host.step(), 1);
        let frames = read_join_flush(&mut first);
        assert_eq!(frames[0], create_player(0, [0, 0]));
        host.step();
        let mut first = Reader {
            peer: first,
            gold: Vec::new(),
        };
        first.drain(host);
        let mut second_peer = host.join(1);
        host.step();
        read_join_flush(&mut second_peer);
        host.step();
        let mut second = Reader {
            peer: second_peer,
            gold: Vec::new(),
        };
        first.drain(host);
        second.drain(host);
        // The load's forced vitals priming already carried the saved gold.
        assert!(first.gold.is_empty());
        assert!(second.gold.is_empty());

        // A request in town: initiator 0x77 0, target 0x77 1.
        host.submit(&mut first.peer, interact(1));
        assert_eq!(first.drain(host), [action(0)]);
        assert_eq!(second.drain(host), [action(1)]);

        // The target confirms the request window.
        host.submit(&mut second.peer, button(3, 0));
        assert_eq!(second.drain(host), [action(6), accepted(0)]);
        assert_eq!(first.drain(host), [action(6), accepted(1)]);

        // The initiator offers gold; both accept.
        host.submit(&mut first.peer, button(8, OFFER));
        assert_eq!(first.drain(host), [offer(1, OFFER)]);
        assert_eq!(second.drain(host), [offer(0, OFFER)]);
        host.submit(&mut first.peer, button(4, 0));
        assert_eq!(second.drain(host), [action(5)]);
        assert!(first.drain(host).is_empty());
        host.submit(&mut second.peer, button(4, 0));
        assert_eq!(first.drain(host), [action(5), action(0x0d)]);
        assert_eq!(second.drain(host), [action(0x0d)]);
        // The moved gold follows with the vitals.
        for _ in 0..24 {
            host.step();
        }
        first.drain(host);
        second.drain(host);
        assert_eq!(first.gold, [writers::gold(GOLD[0] - OFFER, GOLD[0])]);
        assert_eq!(second.gold, [writers::gold(OFFER, 0)]);

        // Within 5000 ms of the partner's accept tick: the 0x5A type 9 refusal, named.
        host.submit(&mut first.peer, interact(1));
        assert_eq!(first.drain(host), [event(9, Some(1))]);
        assert!(second.drain(host).is_empty());

        // After the window, a request cancelled by the target before it accepts.
        pass_accept_window(host);
        first.drain(host);
        second.drain(host);
        host.submit(&mut first.peer, interact(1));
        first.drain(host);
        second.drain(host);
        host.submit(&mut second.peer, button(2, 0));
        assert_eq!(second.drain(host), [action(0x0c)]);
        assert_eq!(first.drain(host), [action(0x0c)]);

        // An accepted window cancelled with an offer on the table: each copy's 0x92 removal
        // to both players (the canceller's first), then 0x77 0xc; the offer never moved.
        pass_accept_window(host);
        first.drain(host);
        second.drain(host);
        host.submit(&mut first.peer, interact(1));
        first.drain(host);
        second.drain(host);
        host.submit(&mut second.peer, button(3, 0));
        second.drain(host);
        first.drain(host);
        host.submit(&mut first.peer, button(8, 100));
        first.drain(host);
        second.drain(host);
        host.submit(&mut second.peer, button(2, 0));
        let cancelled = [removal(1), removal(0), action(0x0c)];
        assert_eq!(second.drain(host), cancelled);
        assert_eq!(first.drain(host), cancelled);

        // A departure in an accepted window: the survivor's abort output follows the 0x5C
        // and precedes the departed unit's removal.
        pass_accept_window(host);
        first.drain(host);
        second.drain(host);
        host.submit(&mut first.peer, interact(1));
        first.drain(host);
        second.drain(host);
        host.submit(&mut second.peer, button(3, 0));
        second.drain(host);
        first.drain(host);
        let gold_frames = (first.gold.len(), second.gold.len());
        let mut second_peer = second.peer;
        second_peer.get_mut().shutdown(Shutdown::Both).unwrap();
        drop(second_peer);
        (0..32)
            .find_map(|_| {
                host.step();
                host.departures.try_recv().ok()
            })
            .expect("the closed target departs");
        host.step();
        let survivor = first.drain(host);
        assert_eq!(
            survivor,
            [
                super::dropped_event(1),
                ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: 2 }).encode(),
                removal(1),
                removal(0),
                action(0x0c),
                remove_player(1),
            ]
        );
        assert_eq!(first.gold.len(), gold_frames.0);
    });
    assert_eq!(saved_gold(&paths[0]), GOLD[0] - OFFER);
    assert_eq!(saved_gold(&paths[1]), OFFER);
}
