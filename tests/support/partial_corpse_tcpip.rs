//! The creator stays in town while the guest leaves with a partially recovered body and rejoins.

use super::*;
use d2_items::items::{InvPage, ItemAction};

const AXE: [u8; 4] = *b"hax ";
const POTION: [u8; 4] = *b"hp1 ";
const GEM: [u8; 4] = *b"gcr ";
const RIGHT_ARM: u32 = 4;

fn restored_body(client: &mut Client, owner: u32, already_present: bool) -> u32 {
    let assignment = client.expect("body assignment", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::Motion(ServerMotion::Corpse { player_message: false, .. }))
    });
    let ServerMessage::Motion(ServerMotion::Corpse { corpse, .. }) = assignment else { unreachable!() };
    assert_ne!(corpse, owner);
    assert_eq!(assignment, ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: true, owner, corpse }));
    if already_present {
        client.expect("second assignment at placement", SOCKET_TIMEOUT, |m| *m == assignment);
    }
    client.expect("body in town", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == corpse));
    // The restored body's player message has a clear flag even though the body is assigned.
    let reveal = ServerMessage::Motion(ServerMotion::Corpse { player_message: true, assign: false, owner, corpse });
    client.expect("restored body flag", SOCKET_TIMEOUT, |m| *m == reveal);
    corpse
}

fn join_owner(address: SocketAddr, viewer: &mut Client, save: &[u8]) -> (Client, u32, u32) {
    let mut guest = Client::connect("guest", address);
    guest.join_with_upload("Beta", 0, save);
    guest.expect_ready(EXPANSION_CLIENT_UPDATE);
    guest.join_act();
    let owner = guest.expect_player("Beta");
    assert_eq!(viewer.expect_player("Beta"), owner);
    let body = restored_body(&mut guest, owner, false);
    assert_eq!(restored_body(viewer, owner, true), body);
    (guest, owner, body)
}

fn equipped_axe(client: &mut Client, unit: u32) -> u32 {
    let packet = client.expect("equipped axe", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemOwned(i) if i.owner_type == 0 && i.owner_id == unit && i.action == ItemAction::Equip.raw())
    });
    let (id, _, code, mode) = item_message(&packet).unwrap();
    assert_eq!((code, mode), (Some(AXE), Some(ItemMode::Equip)));
    id
}

fn first_cell(client: &mut Client, expected: [u8; 4]) -> u32 {
    let packet = client.expect("placement in the first backpack cell", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemWorld(i) if i.action == ItemAction::PutInContainer.raw()
            && matches!(decode_item_bits(&i.bits).location, Some(ItemLocation::Stored { x: 0, y: 0, page: Some(InvPage::Inventory), .. })))
    });
    let (id, _, code, mode) = item_message(&packet).unwrap();
    assert_eq!((code, mode), (Some(expected), Some(ItemMode::Stored)));
    id
}

fn pickup(guest: &mut Client, owner: u32, body: u32, sound: u16) {
    guest.send(ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: body, to_cursor: 0 }));
    guest.expect("pickup result", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == owner && s.sound == sound)
    });
}

fn removed(m: &ServerMessage, body: u32) -> bool {
    matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 0 && u.unit_id == body)
}

// All expected body messages and public equipment have already been consumed. Inspect the
// rest through EOF, including packets queued before the pickup result or after room deletion.
fn check_tail(client: &mut Client, bodies: &[u32], remaining_potions: usize) {
    let mut potions = 0;
    for m in client.expect_closed("departure") {
        for &body in bodies {
            check_private_body_inventory(&m, body);
        }
        assert!(!matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. })), "unexpected body message: {m:?}");
        assert!(!bodies.iter().any(|&body| removed(&m, body)), "unexpected room deletion: {m:?}");
        if let Some((_, _, code, mode)) = item_message(&m) {
            assert!(matches!(&m, ServerMessage::ItemWorld(i) if i.action == ItemAction::PutInContainer.raw()), "unexpected item: {m:?}");
            assert_eq!((code, mode), (Some(POTION), Some(ItemMode::Stored)));
            potions += 1;
        }
    }
    assert_eq!(potions, remaining_potions, "{}: private backpack placements", client.label);
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn partial_pickup_keeps_the_gem_private_until_the_owner_rejoins_and_makes_space() {
    let tables = item_tables();
    let grid: Vec<_> = (0..40).map(|i| saved_item(&POTION, MODE_STORED, 0, i % 10, i / 10, None)).collect();
    let axe = saved_item(&AXE, MODE_EQUIP, RIGHT_ARM, 0, 0, Some(28));
    let gem = saved_item(&GEM, MODE_STORED, 0, 0, 0, None);
    // Recovery requires positive strength and dexterity even for a hand axe.
    // Give the Amazon her starting values so only the full grid blocks recovery.
    let mut stats = vec![CharStat { id: 0, param: 0, value: 20 }, CharStat { id: 2, param: 0, value: 25 }];
    stats.extend(vitals(50, 0));
    let save = character_save_with("Beta", 0, &stats, &player_list(&grid, &tables));
    let save = with_corpse(save, 5_000, 5_000, &player_list(&[axe, gem], &tables));
    let server = Server::start_with(None, 2, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let mut viewer = Client::connect("viewer", server.address);
    viewer.create("BodyGame", "Alpha", 0);
    viewer.expect_ready(EXPANSION_CLIENT_UPDATE);
    viewer.upload(&character_save("Alpha", 0));
    viewer.join_act();
    viewer.expect_player("Alpha");

    let (mut guest, owner, old) = join_owner(server.address, &mut viewer, &save);
    pickup(&mut guest, owner, old, 0x17);
    let axe = equipped_axe(&mut guest, owner);
    assert_eq!(equipped_axe(&mut viewer, owner), axe);
    // A second click while still full must find the same body.
    pickup(&mut guest, owner, old, 0x17);
    guest.leave();
    let partial = guest.expect_save("partial recovery save", SOCKET_TIMEOUT);
    check_tail(&mut guest, &[old], 40);
    assert_eq!(saved_name(&partial), b"Beta");
    let (items, bodies) = saved_items(&partial, &tables);
    assert_eq!(items.len(), 41);
    assert_eq!(items.iter().filter(|i| i.code == POTION && i.mode == MODE_STORED).count(), 40);
    assert!(items.iter().any(|i| (i.code, i.mode, i.body_loc) == (AXE, MODE_EQUIP, RIGHT_ARM)));
    assert_eq!(bodies.len(), 1);
    assert_eq!(codes(&bodies[0].items), [GEM]);
    assert_eq!(bodies[0].items[0].mode, MODE_STORED);

    // Departure deletes the old body from the viewer's room without a successful pickup.
    let first = viewer.expect("owner departure before body deletion", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::PlayerLeft(u) if u.unit_id == owner) || removed(m, old)
    });
    assert!(matches!(first, ServerMessage::PlayerLeft(_)), "premature body deletion: {first:?}");
    viewer.expect("guest left the game", SOCKET_TIMEOUT, |m| departure_event(m, "Beta") == Some(3));
    viewer.expect("departed owner's body deletion", SOCKET_TIMEOUT, |m| removed(m, old));

    let (mut back, new_owner, body) = join_owner(server.address, &mut viewer, &partial);
    assert_ne!(new_owner, owner);
    assert_ne!(body, old);
    assert_eq!(equipped_axe(&mut back, new_owner), equipped_axe(&mut viewer, new_owner));
    let potion = first_cell(&mut back, POTION);
    back.send(ClientMessage::ShiftClickToBelt(c2s::ShiftClickToBelt { item_id: potion }));
    back.expect("potion removed from the backpack", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemOwned(i) if i.item_id == potion && i.action == ItemAction::RemoveFromContainer.raw())
    });
    back.expect("potion moved to the belt", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemWorld(i) if i.item_id == potion && i.action == ItemAction::PutInBelt.raw())
    });
    for client in [&back, &viewer] {
        for m in &client.pending {
            assert!(!removed(m, body) && !matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. })), "early cleanup: {m:?}");
            assert!(!matches!(item_message(m), Some((_, _, Some(GEM), _))), "early gem: {m:?}");
        }
    }
    pickup(&mut back, new_owner, body, 0x5d);
    assert_ne!(first_cell(&mut back, GEM), potion);
    let unlink = ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: false, owner: new_owner, corpse: body });
    for client in [&mut back, &mut viewer] {
        let next = |m: &ServerMessage| *m == unlink || removed(m, body);
        assert_eq!(client.expect("unassignment before deletion", SOCKET_TIMEOUT, next), unlink);
        assert!(removed(&client.expect("recovered body deletion", SOCKET_TIMEOUT, next), body));
    }
    back.leave();
    let recovered = back.expect_save("complete recovery save", SOCKET_TIMEOUT);
    check_tail(&mut back, &[body], 39);
    viewer.expect_departure(new_owner, "Beta", Some(3));
    viewer.leave();
    check_tail(&mut viewer, &[old, body], 0);
    server.finished();

    assert_eq!(saved_name(&recovered), b"Beta");
    let (items, bodies) = saved_items(&recovered, &tables);
    assert!(bodies.is_empty());
    assert_eq!(items.len(), 42);
    assert_eq!(items.iter().filter(|i| i.code == POTION && i.mode == MODE_STORED).count(), 39);
    assert!(items.iter().any(|i| (i.code, i.mode) == (POTION, MODE_BELT)));
    assert!(items.iter().any(|i| (i.code, i.mode, i.body_loc) == (AXE, MODE_EQUIP, RIGHT_ARM)));
    assert!(items.iter().any(|i| (i.code, i.mode, i.page, i.x, i.y) == (GEM, MODE_STORED, 1, 0, 0)));
}
