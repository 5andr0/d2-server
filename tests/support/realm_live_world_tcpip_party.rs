//! A TCP/IP guest leaves and uploads the returned save to the same running game.

use d2_gs::{
    d2gs_events::{GameEvent, PartyScreenEvent},
    party_roster::{NO_PARTY, PartyAction},
};

use super::tcpip::{EXPANSION_GAME_FLAGS, data, open_host, open_leave, open_seat};
use super::tcpip_worlds::until;
use super::*;

fn assignment(player_id: u32, party_id: u16) -> Vec<u8> {
    ServerMessage::AssignParty(s2c::AssignParty { player_id, party_id }).encode()
}

fn updates(seat: &Seat) -> impl Iterator<Item = ServerMessage> + '_ {
    seat.log.as_ref().unwrap().iter()
        .filter(|frame| matches!(frame[0], 0x7F | 0x90))
        .map(|frame| ServerMessage::decode(frame).unwrap())
}

fn form_party(creator: &mut Seat, guest: &mut Seat, party_id: u16) {
    let (owner, member) = (creator.guid.unwrap(), guest.guid.unwrap());
    let seats = &mut [creator, guest];
    until(seats, "mutual roster entries", 100, |seats| {
        seats[0].joined.contains_key(&member) && seats[1].joined.contains_key(&owner)
    });
    let command = |action: PartyAction, player_id| {
        ClientMessage::Party(c2s::Party { action: action.code(), player_id }).encode()
    };
    seats[0].send(&command(PartyAction::Invite, member));
    until(seats, "guest received the invitation", 100, |seats| {
        seats[1].relations.iter().any(|frame| {
            matches!(ServerMessage::decode(frame), Ok(ServerMessage::GameEvent(event))
                if GameEvent::parse(&event).party_screen() == Some((owner, PartyScreenEvent::ReceivedInvite)))
        })
    });
    for seat in seats.iter() {
        assert!(updates(seat).next().is_none(), "{} received party data before acceptance", seat.name);
    }
    seats[1].send(&command(PartyAction::Accept, owner));
    let rows = [owner, member].map(|guid| assignment(guid, party_id));
    until(seats, "both clients saw both party assignments", 100, |seats| {
        seats.iter().all(|seat| rows.iter().all(|row| seat.relations.contains(row)))
    });

    // The guest's first poll is due 250 frames after placement. Each socket
    // has its own ping boundary, so wait for both updates in either order.
    until(seats, "mutual party life", 400, |seats| {
        seats.iter().all(|seat| updates(seat).next().is_some())
    });
    for (seat, ally) in seats.iter().zip([member, owner]) {
        assert_eq!(updates(seat).collect::<Vec<_>>(), [ServerMessage::AllyPartyInfo(s2c::AllyPartyInfo {
            is_player: 1, unit_id: ally as i32, life_percent: 100, area: 1,
        })], "{} in the encampment", seat.name);
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tcpip_party_rejoin_refreshes_both_players_in_the_same_game() {
    let tables = item_tables(Path::new(&data()));
    let (server, address) = open_host(&[]);
    let connect_player = |create, player: CharacterFixture, save: &[u8]| {
        let mut seat = open_seat(address, create, player.name, player.class_id, save, EXPANSION_GAME_FLAGS);
        seat.log = Some(Vec::new());
        seat
    };
    let mut creator = connect_player(true, ALPHA, &live_save(ALPHA, ALPHA_STATS, &[], &tables));
    until_ready(&mut [&mut creator]);
    let mut guest = connect_player(false, BETA, &live_save(BETA, ALPHA_STATS, &[], &tables));
    until_ready(&mut [&mut creator, &mut guest]);
    let owner = creator.guid.unwrap();
    let old = guest.guid.unwrap();
    form_party(&mut creator, &mut guest, 3);

    // Start the survivor's observation before departure so an old roster
    // assignment cannot satisfy the disband check.
    creator.log.as_mut().unwrap().clear();
    let saved = open_leave(&mut guest);
    assert_eq!(SaveHeader::parse(&saved).unwrap().name, BETA.name.as_bytes());
    let left = ServerMessage::PlayerLeft(s2c::PlayerLeft { unit_id: old }).encode();
    let disbanded = assignment(owner, NO_PARTY);
    until(&mut [&mut creator], "guest left and the party dissolved", 100, |seats| {
        let log = seats[0].log.as_ref().unwrap();
        log.contains(&left) && log.contains(&disbanded)
    });

    // The creator's GUID, life and area are unchanged. Reusing the guest's
    // previous life history would suppress its first update about the creator.
    let mut rejoined = connect_player(false, BETA, &saved);
    until_ready(&mut [&mut creator, &mut rejoined]);
    let new = rejoined.guid.unwrap();
    assert!(![old, owner].contains(&new), "the returning player needs a fresh GUID");
    form_party(&mut creator, &mut rejoined, 4);
    assert_eq!(creator.guid, Some(owner));
    assert!(!rejoined.joined.contains_key(&old));
    let flags: Vec<_> = rejoined.relations.iter().filter_map(|frame| {
        match ServerMessage::decode(frame).unwrap() {
            ServerMessage::RelationUpdate(row) => Some((row.player_id, row.other_id)),
            _ => None,
        }
    }).collect();
    assert!(flags.contains(&(owner, new)), "missing current relationship: {flags:?}");
    assert!(flags.iter().all(|&(from, to)| from != old && to != old), "stale relationship: {flags:?}");
    open_leave(&mut rejoined);
    open_leave(&mut creator);
    stop(server, "tcpip party rejoin");
}
