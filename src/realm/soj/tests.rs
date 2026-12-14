use super::super::{ConnectionId, PeerIdentity};
use super::*;

const EXPANSION: SojScope = SojScope {
    expansion: true,
    ladder: false,
    hardcore: false,
};

fn cursor(sold: u32, epoch: u32) -> SojCursor {
    SojCursor { sold, epoch }
}

fn relay() -> Relay {
    Relay::new(NonZeroU32::new(3).unwrap())
}

fn notices(game: &mut Participant) -> Vec<(u32, bool)> {
    let mut received = Vec::new();
    game.receive(|sold, spawn| received.push((sold, spawn)));
    received
}

fn peer(seat: u16, connection: u64) -> Peer {
    Peer {
        identity: PeerIdentity(seat),
        connection: ConnectionId(connection),
    }
}

fn occupancy(events: &Receiver<Lifecycle>) -> Occupied {
    let Lifecycle::SojOccupied(entry) = events.try_recv().unwrap() else {
        panic!("missing occupancy event");
    };
    entry
}

#[test]
fn delayed_pages_keep_counts_but_only_walk_after_the_first_player_enters() {
    let (mut sub, mut game) = relay().subscribe(EXPANSION, HELL, 1, cursor(4, 1));
    let (send, events) = sync_channel(1);
    let first = peer(1, 1);
    // One page races the entry frame. Another threshold is still unread in the store.
    fan_out([&mut sub].into_iter(), |_, _| Ok(vec![cursor(5, 1), cursor(6, 2)])).unwrap();
    game.entered(&[first], &send).unwrap();
    assert!(game.awaiting_entry(first));
    assert!(notices(&mut game).is_empty());
    occupancy(&events)
        .resolve(|scope| {
            assert_eq!(scope, EXPANSION);
            Ok(cursor(10, 3))
        })
        .unwrap();
    assert!(!game.awaiting_entry(first));
    assert_eq!(notices(&mut game), [(5, false), (6, false)]);

    // Neither another player nor a returning traveler resets the entry epoch.
    let second = peer(2, 2);
    game.entered(&[first, second], &send).unwrap();
    game.departed(first);
    assert!(events.try_recv().is_err());
    fan_out([&mut sub].into_iter(), |_, after| {
        assert_eq!(after, cursor(6, 2));
        Ok((7..=13).map(|sold| cursor(sold, sold / 3)).collect())
    })
    .unwrap();
    assert_eq!(
        notices(&mut game),
        [(7, false), (8, false), (9, false), (10, false), (11, false), (12, true), (13, false)]
    );
}

#[test]
fn a_reused_seat_cannot_inherit_a_pending_walk_or_entry_reply() {
    let (mut sub, mut game) = relay().subscribe(EXPANSION, HELL, 1, cursor(2, 0));
    let (send, events) = sync_channel(2);
    let first = peer(1, 1);
    let next = peer(1, 2);
    game.entered(&[first], &send).unwrap();
    occupancy(&events)
        .resolve(|_| {
            // The sole player leaves while control is reading the head.
            game.departed(first);
            game.entered(&[next], &send).unwrap();
            Ok(cursor(2, 0))
        })
        .unwrap();
    assert!(game.awaiting_entry(next));
    assert!(!game.awaiting_entry(first));
    occupancy(&events).resolve(|_| Ok(cursor(3, 1))).unwrap();
    fan_out([&mut sub].into_iter(), |_, _| {
        Ok(vec![cursor(3, 1), cursor(4, 1), cursor(5, 1), cursor(6, 2)])
    })
    .unwrap();
    assert_eq!(notices(&mut game), [(3, false), (4, false), (5, false), (6, true)]);

    game.departed(next);
    game.entered(&[peer(1, 3)], &send).unwrap();
    drop(game);
    occupancy(&events)
        .resolve(|_| panic!("shutdown read the store"))
        .unwrap();
}

#[test]
fn only_walk_candidates_wait_for_an_entry_epoch() {
    let (send, events) = sync_channel(1);
    let first = peer(1, 1);
    for (scope, difficulty) in [
        (EXPANSION, 0),
        (EXPANSION, 1),
        (SojScope { expansion: false, ..EXPANSION }, HELL),
    ] {
        let (_, mut game) = relay().subscribe(scope, difficulty, 1, cursor(2, 0));
        game.entered(&[first], &send).unwrap();
        assert!(!game.awaiting_entry(first));
        assert!(events.try_recv().is_err());
    }
}

#[test]
fn realm_sales_require_a_writable_live_game() {
    assert!(check_options(false, false).is_err());
    assert!(check_options(false, true).is_err());
    assert!(check_options(true, false).is_err());
    assert!(check_options(true, true).is_ok());
}

#[test]
fn closed_sellers_keep_their_ids_through_lost_replies_and_shutdown() {
    let relay = relay();
    let first = 0x8000_0000_0000_0001;
    let (_, seller) = relay.subscribe(EXPANSION, 0, first, cursor(0, 0));
    let pending = seller.contribution(u64::MAX).unwrap();
    drop(seller);
    let (_, replacement) = relay.subscribe(EXPANSION, 0, 2, cursor(0, 0));
    let replacement = replacement.contribution(u64::MAX).unwrap();
    assert_ne!(pending.sale.id, replacement.sale.id);
    let mut attempts = Vec::new();
    let expected = SojSale {
        id: (u128::from(first) << 64) | u128::from(u64::MAX),
        weight: 1,
        threshold: 3,
    };
    retry(|| {
        attempts.push((pending.scope, pending.sale));
        if attempts.len() == 1 {
            Err(io::Error::from(io::ErrorKind::UnexpectedEof))
        } else {
            Ok(())
        }
    })
    .unwrap();
    assert_eq!(attempts, [(EXPANSION, expected); 2]);
}

#[test]
fn pending_sale_slots_are_bounded_and_released_by_controller_drain() {
    let (_, game) = relay().subscribe(EXPANSION, 0, 1, cursor(0, 0));
    let mut pending = (1..=SALE_CAPACITY as u64)
        .map(|sequence| game.contribution(sequence).unwrap())
        .collect::<Vec<_>>();
    assert!(game.contribution(99).is_err());
    pending.pop();
    assert!(game.contribution(99).is_ok());
}

#[test]
fn a_receipt_never_skips_an_intervening_walk_or_replays_it_to_a_new_game() {
    let relay = relay();
    let (mut origin, mut seller) = relay.subscribe(EXPANSION, 0, 1, cursor(5, 1));
    let (mut remote, mut observer) = relay.subscribe(EXPANSION, HELL, 2, cursor(5, 1));
    let sale = seller.contribution(1).unwrap();
    assert_eq!(sale.scope, EXPANSION);
    // A reply, even for sale seven, must never advance either cursor past sale six.
    assert_eq!(origin.after, cursor(5, 1));
    let (mut late, mut newcomer) = relay.subscribe(EXPANSION, HELL, 3, cursor(6, 2));
    let mut reads = Vec::new();
    fan_out(
        [&mut origin, &mut remote, &mut late].into_iter(),
        |scope, after| {
            assert_eq!(scope, EXPANSION);
            reads.push(after);
            Ok(match after.sold {
                5 => vec![cursor(6, 2), cursor(7, 2)],
                6 => vec![cursor(7, 2)],
                _ => unreachable!(),
            })
        },
    )
    .unwrap();
    assert_eq!(reads, [cursor(5, 1), cursor(6, 2)]);
    assert_eq!(notices(&mut seller), [(6, false), (7, false)]);
    assert_eq!(notices(&mut observer), [(6, true), (7, false)]);
    assert_eq!(notices(&mut newcomer), [(7, false)]);
}

#[test]
fn a_full_inbox_resumes_in_order_without_stalling_another_game() {
    let relay = relay();
    let (mut left, mut fast) = relay.subscribe(EXPANSION, HELL, 1, cursor(0, 0));
    let (mut right, mut slow) = relay.subscribe(EXPANSION, HELL, 2, cursor(0, 0));
    let read = |_: SojScope, after: SojCursor| {
        Ok(match after.sold {
            0 => vec![cursor(1, 0), cursor(2, 0)],
            2 => vec![cursor(3, 1), cursor(4, 1)],
            4 => vec![],
            _ => unreachable!(),
        })
    };
    for expected in [[(1, false), (2, false)], [(3, true), (4, false)]] {
        assert!(fan_out([&mut left, &mut right].into_iter(), read).unwrap());
        assert_eq!(notices(&mut fast), expected);
    }
    assert_eq!(left.after, cursor(4, 1));
    assert_eq!(right.after, cursor(2, 0));
    assert_eq!(notices(&mut slow), [(1, false), (2, false)]);
    assert!(fan_out([&mut left, &mut right].into_iter(), read).unwrap());
    assert!(notices(&mut fast).is_empty());
    assert_eq!(notices(&mut slow), [(3, true), (4, false)]);
    assert!(!fan_out([&mut left, &mut right].into_iter(), read).unwrap());
}

#[test]
fn partitions_stay_separate_and_an_empty_game_consumes_its_walk() {
    let relay = relay();
    let classic = SojScope {
        expansion: false,
        ..EXPANSION
    };
    let ladder = SojScope {
        ladder: true,
        ..EXPANSION
    };
    let hardcore = SojScope {
        hardcore: true,
        ..EXPANSION
    };
    let (mut a, mut empty) = relay.subscribe(EXPANSION, HELL, 1, cursor(2, 0));
    let (mut b, mut old) = relay.subscribe(classic, HELL, 2, cursor(2, 0));
    let (mut c, mut ranked) = relay.subscribe(ladder, HELL, 3, cursor(2, 0));
    let (mut d, mut mortal) = relay.subscribe(hardcore, HELL, 4, cursor(2, 0));
    fan_out([&mut a, &mut b, &mut c, &mut d].into_iter(), |scope, _| {
        Ok(if scope == ladder || scope == hardcore {
            vec![]
        } else {
            vec![cursor(3, 1)]
        })
    })
    .unwrap();
    assert!(notices(&mut ranked).is_empty());
    assert!(notices(&mut mortal).is_empty());
    assert_eq!(notices(&mut old), [(3, false)]);
    empty.deliver(None);
    fan_out([&mut a].into_iter(), |_, after| {
        assert_eq!(after, cursor(3, 1));
        Ok(vec![cursor(4, 1)])
    })
    .unwrap();
    assert_eq!(notices(&mut empty), [(4, false)]);
}
