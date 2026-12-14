//! Check party command packet order for two level-20 players and a level-5 observer. Client
//! indices 0, 1 and 2 correspond to GUIDs 1, 2 and 3 in visitation order.

use crate::egress::{
    frame::{Client, Game, NO_PARTY, relation},
    queue::PacketQueue,
    vitals::PlayerVitals,
};

use super::{PartyControl, ScreenInputs, ScreenOutcome, dispatch_action, flags_masked, has_hostile_player};

const LEVELS: [i32; 3] = [20, 20, 5];

fn game() -> Game {
    let client = |guid: u32| Client {
        guid,
        class: 0,
        party_id: NO_PARTY,
        unit: Some(PlayerVitals::default()),
        ..Client::default()
    };
    Game { clients: vec![client(1), client(2), client(3)], ..Game::default() }
}

fn inputs(in_town: bool, now: u32) -> ScreenInputs {
    ScreenInputs { levels: LEVELS.to_vec(), in_town, now }
}

/// The packets queued for each client since the last call, then cleared.
fn sent(game: &mut Game) -> [Vec<Vec<u8>>; 3] {
    std::array::from_fn(|index| {
        let chain = game.clients[index].queue.chain();
        game.clients[index].queue = PacketQueue::new();
        split(&chain.concat())
    })
}

/// Splits the 0x5A / 0x75 / 0x8B / 0x8C / 0x8D stream by their fixed sizes.
fn split(mut bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(&id) = bytes.first() {
        let size = match id {
            0x5A => 40,
            0x75 => 13,
            0x8B => 6,
            0x8C => 11,
            0x8D => 7,
            _ => panic!("unexpected packet {bytes:02x?}"),
        };
        out.push(bytes[..size].to_vec());
        bytes = &bytes[size..];
    }
    out
}

fn flags(unit: u32, other: u32, flags: u16) -> Vec<u8> {
    let mut out = vec![0x8C];
    out.extend_from_slice(&unit.to_le_bytes());
    out.extend_from_slice(&other.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out
}

fn party(guid: u32, id: u16) -> Vec<u8> {
    let mut out = vec![0x8D];
    out.extend_from_slice(&guid.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out
}

fn relationship(guid: u32, state: u8) -> Vec<u8> {
    let mut out = vec![0x8B];
    out.extend_from_slice(&guid.to_le_bytes());
    out.push(state);
    out
}

/// A type-7 0x5A event carries the code's color, GUID and code with empty names.
fn event(color: u8, guid: u32, code: u8) -> Vec<u8> {
    let mut out = vec![0x5A, 7, color];
    out.extend_from_slice(&guid.to_le_bytes());
    out.push(code);
    out.extend_from_slice(&[0; 32]);
    out
}

fn roster(guid: u32, party: u16, level: u16, flags: u16, partied: u16) -> Vec<u8> {
    let mut out = vec![0x75];
    out.extend_from_slice(&guid.to_le_bytes());
    out.extend_from_slice(&party.to_le_bytes());
    out.extend_from_slice(&level.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&partied.to_le_bytes());
    out
}

#[test]
fn hostility_needs_town_and_level_nine_and_waits_a_minute_to_redeclare() {
    let mut game = game();
    let mut control = PartyControl::default();
    let bad = ScreenOutcome { bad_params: true, ..Default::default() };

    // Requests outside town or against the level-5 observer fail silently with invalid parameters.
    assert_eq!(dispatch_action(&mut game, &mut control, &inputs(false, 1000), 0, 4, 2, 1), bad);
    assert_eq!(dispatch_action(&mut game, &mut control, &inputs(true, 1000), 0, 4, 3, 1), bad);
    assert_eq!(sent(&mut game), <[Vec<Vec<u8>>; 3]>::default());
    // A missing target is no error.
    assert_eq!(dispatch_action(&mut game, &mut control, &inputs(true, 1000), 0, 4, 9, 1), ScreenOutcome::default());

    // Broadcast 0x8C both ways, send event 3 to the target, then destroy the portal pair.
    let outcome = dispatch_action(&mut game, &mut control, &inputs(true, 1000), 0, 4, 2, 1);
    assert_eq!(outcome, ScreenOutcome { destroy_portal_pair: true, ..Default::default() });
    let both = vec![flags(1, 2, 8), flags(2, 1, 8)];
    let [first, second, observer] = sent(&mut game);
    assert_eq!(first, both);
    assert_eq!(second, [both.clone(), vec![event(8, 1, 3)]].concat());
    assert_eq!(observer, both);
    assert!(has_hostile_player(&game, 0) && has_hostile_player(&game, 1) && !has_hostile_player(&game, 2));
    assert_eq!(game.clients[0].hostile_delay_tick, 1000);

    // Clearing is one way: the unit's flag, event 4 (color 0) to the target.
    dispatch_action(&mut game, &mut control, &inputs(true, 2000), 0, 4, 2, 0);
    let [first, second, observer] = sent(&mut game);
    assert_eq!(first, vec![flags(1, 2, 0)]);
    assert_eq!(second, vec![flags(1, 2, 0), event(0, 1, 4)]);
    assert_eq!(observer, vec![flags(1, 2, 0)]);
    assert_eq!(flags_masked(&game, 1, 0, relation::HOSTILE), relation::HOSTILE);

    // Within 60 s of the declaration: 0x5A 0x10 and sound 0x13 to the unit, the current flags
    // both ways, no change.
    let outcome = dispatch_action(&mut game, &mut control, &inputs(true, 60_999), 0, 4, 2, 1);
    assert_eq!(outcome, ScreenOutcome { sound: Some(0x13), ..Default::default() });
    let refused = {
        let mut out = vec![0x5A, 0x10, 0];
        out.extend_from_slice(&[0; 37]);
        out
    };
    let [first, second, _] = sent(&mut game);
    assert_eq!(first, vec![refused, flags(1, 2, 0), flags(2, 1, 8)]);
    assert_eq!(second, vec![flags(1, 2, 0), flags(2, 1, 8)]);

    // The cooldown expired, so the declaration succeeds.
    let outcome = dispatch_action(&mut game, &mut control, &inputs(true, 61_000), 0, 4, 2, 1);
    assert!(outcome.destroy_portal_pair);
    assert_eq!(flags_masked(&game, 0, 1, relation::HOSTILE), relation::HOSTILE);

    // A repeated request with the flag set: the masked flag 8 never equals 1, the delay refuses.
    sent(&mut game);
    dispatch_action(&mut game, &mut control, &inputs(true, 62_000), 0, 4, 2, 1);
    assert_eq!(sent(&mut game)[0][0][..2], [0x5A, 0x10]);
}

#[test]
fn a_declaration_against_a_party_member_leaves_the_party_and_peace_allows_a_new_party() {
    let mut game = game();
    let mut control = PartyControl::default();
    let town = inputs(true, 1000);

    // The invite: 4 / 2 relationship, event 5 (color 2) to the target, 0x8B to both.
    dispatch_action(&mut game, &mut control, &town, 0, 6, 2, 0);
    let [first, second, observer] = sent(&mut game);
    assert_eq!(first, vec![relationship(2, 4)]);
    assert_eq!(second, vec![event(2, 1, 5), relationship(1, 2)]);
    assert!(observer.is_empty());

    // The accept: party 3 created, the inviter then the acceptor added (0x8D to everyone).
    dispatch_action(&mut game, &mut control, &town, 1, 8, 1, 0);
    assert_eq!(game.clients.iter().map(|c| c.party_id).collect::<Vec<_>>(), [3, 3, NO_PARTY]);
    let [_, second, observer] = sent(&mut game);
    assert!(second.contains(&event(2, 1, 8)), "{second:02x?}");
    assert_eq!(observer[..2], [party(1, 3), party(2, 3)]);

    // Declare hostility toward each eligible member (event 3), then leave with event 9, removal
    // and disbanding.
    let outcome = dispatch_action(&mut game, &mut control, &town, 0, 4, 2, 1);
    assert!(outcome.destroy_portal_pair);
    assert_eq!(game.clients.iter().map(|c| c.party_id).collect::<Vec<_>>(), [NO_PARTY; 3]);
    assert_eq!(flags_masked(&game, 0, 1, relation::HOSTILE), relation::HOSTILE);
    assert_eq!(flags_masked(&game, 1, 0, relation::HOSTILE), relation::HOSTILE);
    let [first, second, observer] = sent(&mut game);
    let declared = vec![flags(1, 2, 8), flags(2, 1, 8)];
    assert_eq!(second[..3], [declared.clone(), vec![event(8, 1, 3)]].concat());
    assert_eq!(second[3], event(9, 1, 9));
    assert_eq!(first[..2], declared);
    assert_eq!(observer[..2], declared);
    // Refresh everyone's roster, then send each member's own 0x8D with no party.
    assert!(first.contains(&party(1, NO_PARTY)) && second.contains(&party(2, NO_PARTY)));
    assert!(first.contains(&roster(2, NO_PARTY, 20, 8, 0)), "{first:02x?}");

    // Both sides clear their flag (each clear is one way), then the two players party again.
    dispatch_action(&mut game, &mut control, &town, 0, 4, 2, 0);
    dispatch_action(&mut game, &mut control, &town, 1, 4, 1, 0);
    assert!(!has_hostile_player(&game, 0) && !has_hostile_player(&game, 1));
    sent(&mut game);
    dispatch_action(&mut game, &mut control, &town, 0, 6, 2, 0);
    dispatch_action(&mut game, &mut control, &town, 1, 8, 1, 0);
    // The next party ID has advanced past 3.
    assert_eq!(game.clients.iter().map(|c| c.party_id).collect::<Vec<_>>(), [4, 4, NO_PARTY]);

    // Leave requires a placed target. The other member receives event 9 and the pair disbands.
    sent(&mut game);
    dispatch_action(&mut game, &mut control, &town, 1, 9, 0, 0);
    assert_eq!(game.clients[1].party_id, 4);
    dispatch_action(&mut game, &mut control, &town, 1, 9, 1, 0);
    assert_eq!(game.clients.iter().map(|c| c.party_id).collect::<Vec<_>>(), [NO_PARTY; 3]);
    assert_eq!(sent(&mut game)[0][0], event(9, 2, 9));
}

#[test]
fn loot_mute_and_squelch_set_their_relation_bits() {
    let mut game = game();
    let mut control = PartyControl::default();
    let town = inputs(true, 1000);

    // The corpse loot permission is a hardcore client's: a softcore request does nothing.
    dispatch_action(&mut game, &mut control, &town, 0, 1, 2, 1);
    assert_eq!(sent(&mut game), <[Vec<Vec<u8>>; 3]>::default());
    game.clients[0].hardcore = true;
    dispatch_action(&mut game, &mut control, &town, 0, 1, 2, 1);
    let [first, second, observer] = sent(&mut game);
    // Broadcast 0x8C, send 0x75 both ways, then event 2 for class 0 granting access.
    assert_eq!(observer, vec![flags(1, 2, 1)]);
    assert_eq!(first, vec![flags(1, 2, 1), roster(2, NO_PARTY, 20, 1, 0)]);
    assert_eq!(second, vec![flags(1, 2, 1), roster(1, NO_PARTY, 20, 0, 0), event(4, 1, 2)]);
    // A sorceress (class 1) revoking: code 0xB, color 9.
    game.clients[0].class = 1;
    dispatch_action(&mut game, &mut control, &town, 0, 1, 2, 0);
    assert_eq!(sent(&mut game)[1].last(), Some(&event(9, 1, 0xB)));

    // Mute (2) and squelch (4): no event, the flag only when the masked value differs.
    dispatch_action(&mut game, &mut control, &town, 1, 2, 1, 1);
    dispatch_action(&mut game, &mut control, &town, 1, 3, 1, 1);
    assert_eq!(flags_masked(&game, 1, 0, 0xff), 2 | 4);
    let [first, second, _] = sent(&mut game);
    assert_eq!(second, vec![flags(2, 1, 2), roster(1, NO_PARTY, 20, 2, 0), flags(2, 1, 6), roster(1, NO_PARTY, 20, 6, 0)]);
    assert_eq!(first, vec![flags(2, 1, 2), roster(2, NO_PARTY, 20, 0, 0), flags(2, 1, 6), roster(2, NO_PARTY, 20, 0, 0)]);
    dispatch_action(&mut game, &mut control, &town, 1, 2, 1, 0);
    assert_eq!(flags_masked(&game, 1, 0, 0xff), 4);
    // Actions 0, 5 and 10 change nothing.
    sent(&mut game);
    for action in [0, 5, 10] {
        assert_eq!(dispatch_action(&mut game, &mut control, &town, 1, action, 1, 1), ScreenOutcome::default());
    }
    assert_eq!(sent(&mut game), <[Vec<Vec<u8>>; 3]>::default());
}

/// Unused actions 0 and 5 and out-of-table action 10 leave state and queues unchanged.
#[test]
fn empty_slots_and_action_ten_do_nothing() {
    let mut game = game();
    let mut control = PartyControl::default();
    let town = inputs(true, 1000);
    for action in [0, 5, 10] {
        assert_eq!(dispatch_action(&mut game, &mut control, &town, 0, action, 2, 1), ScreenOutcome::default());
    }
    assert_eq!(sent(&mut game), <[Vec<Vec<u8>>; 3]>::default());
    assert!(game.clients.iter().all(|c| c.party_id == NO_PARTY));
}
