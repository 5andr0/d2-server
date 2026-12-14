//! An equipped player dies in the Blood Moor with a gem on the cursor. One peer stays
//! beside the body and the creator stays in town through the recovery and rejoin.

use super::*;
use d2_gs::{movement::PlayerMessage, skill_casts::CastPacket};
use d2_items::items::ItemAction;

const AXE: [u8; 4] = *b"hax ";
const GEM: [u8; 4] = *b"gcr ";
const RIGHT_ARM: u32 = 4;
const DIED: u8 = 8;
const MAX_LIFE: u32 = 400;

fn duelist(name: &str, strength: u32, life: u32, items: &[u8]) -> Vec<u8> {
    // Both players must be level 9 or higher to declare hostility. A low current
    // life keeps the fight short, while full life lets the owner run back safely.
    let mut stats = vitals(life, 0);
    for stat in &mut stats {
        match stat.id {
            STAT_MAX_LIFE => stat.value = MAX_LIFE << 8,
            STAT_LEVEL => stat.value = 20,
            _ => {}
        }
    }
    stats.insert(0, CharStat { id: 2, param: 0, value: 100 });
    stats.insert(0, CharStat { id: 0, param: 0, value: strength });
    let mut save = character_save_with(name, 0, &stats, items);
    save[SAVED_LEVEL_OFFSET] = 20;
    let sum = checksum(&save);
    save[12..16].copy_from_slice(&sum.to_le_bytes());
    save
}

fn join(address: SocketAddr, name: &'static str, save: &[u8]) -> (Client, u32) {
    let mut client = Client::connect(name, address);
    client.join_with_upload(name, 0, save);
    client.expect_ready(EXPANSION_CLIENT_UPDATE);
    client.join_act();
    let id = client.expect_player(name);
    (client, id)
}

fn run_from_town(client: &mut Client, id: u32, goal: [i32; 2], reach: i32) {
    let warp = client.expect("placement in town", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::Reassign(u) if u.unit_type == 0 && u.unit_id == id && u.reassign == 1)
    });
    let start = own_position(&warp, id).unwrap();
    assert!(start.into_iter().zip(LIVE_TOWN_START).all(|(a, b)| (a - i32::from(b)).abs() <= 2));
    // The pending queue can still contain the owner's last position at death.
    // The town placement supersedes those samples before the first run order.
    client.pending.retain(|m| own_position(m, id).is_none());
    let mut route: Vec<_> = LIVE_ROUTE[..=LIVE_ROUTE_MOOR_FROM].iter().map(|p| p.map(i32::from)).collect();
    route.push(goal);
    let (_, seen) = walk_until(client, id, Some(start), &route, None, Duration::from_secs(60), |m| {
        own_position(m, id).filter(|p| (p[0] - goal[0]).abs().max((p[1] - goal[1]).abs()) <= reach)
    });
    // Preserve the wire order for later assertions, including the body reveal on the return trip.
    client.pending.extend(seen.into_iter().filter(|m| own_position(m, id).is_none()));
}

fn equipped(client: &mut Client, owner: u32, expected: Option<u32>) -> u32 {
    let msg = client.expect("right arm equipment", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemOwned(i) if i.owner_type == 0 && i.owner_id == owner
            && i.action == ItemAction::Equip.raw() && expected.is_none_or(|id| id == i.item_id))
    });
    let (id, _, code, mode) = item_message(&msg).unwrap();
    assert_eq!((code, mode), (Some(AXE), Some(ItemMode::Equip)));
    let ServerMessage::ItemOwned(i) = msg else { unreachable!() };
    assert!(matches!(decode_item_bits(&i.bits).location, Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, .. })));
    id
}

fn backpack_gem(client: &mut Client) -> u32 {
    let msg = client.expect("gem in the backpack", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemWorld(i) if i.action == ItemAction::PutInContainer.raw())
    });
    let (id, _, code, mode) = item_message(&msg).unwrap();
    assert_eq!((code, mode), (Some(GEM), Some(ItemMode::Stored)));
    id
}

fn mode(m: &ServerMessage, player: u32, wanted: PlayerMessage) -> bool {
    matches!(m, ServerMessage::Cast(CastPacket::PlayerHit { unit_type: 0, unit_id, hit_class, .. })
        if *unit_id == player && PlayerMessage::of(*hit_class) == wanted)
}

fn fight(viewer: &mut Client, attacker: u32, guest: &mut Client, owner: u32) {
    // Repeat after the attacker's animation ends. A ping reply allows a retry if
    // the approach was interrupted before the first swing.
    guest.pending.retain(|m| !mode(m, attacker, PlayerMessage::Neutral) && !matches!(m, ServerMessage::Motion(ServerMotion::Pong { .. })));
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    loop {
        viewer.send(ClientMessage::Cast(CastCommand {
            hand: CastHand::Left,
            repeat: CastRepeat::Press,
            stand: false,
            target: CastTarget::Unit { unit_type: 0, unit_id: owner },
        }));
        let next = guest.expect("attack completion or death", deadline.saturating_duration_since(Instant::now()), |m| {
            mode(m, owner, PlayerMessage::Death) || mode(m, attacker, PlayerMessage::Neutral)
                || matches!(m, ServerMessage::Motion(ServerMotion::Pong { .. }))
        });
        if mode(&next, owner, PlayerMessage::Death) {
            break;
        }
    }
    viewer.expect("witnessed death", SOCKET_TIMEOUT, |m| mode(m, owner, PlayerMessage::Death));
    for client in [guest, viewer] {
        client.expect("dead player", SOCKET_TIMEOUT, |m| mode(m, owner, PlayerMessage::Dead));
    }
}

fn assignment(client: &mut Client, owner: u32) -> u32 {
    let link = client.expect("fresh body assignment", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. })));
    let ServerMessage::Motion(ServerMotion::Corpse { corpse, .. }) = link else { unreachable!() };
    assert_ne!(corpse, owner);
    assert_eq!(link, ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: true, owner, corpse }));
    corpse
}

fn reveal(client: &mut Client, owner: u32, corpse: u32, fresh: bool, phase: &'static str) -> [i32; 2] {
    let create = client.expect(phase, SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == corpse));
    let ServerMessage::CreatePlayer(u) = create else { unreachable!() };
    assert_eq!(trimmed(&u.name), b"Beta");
    let flag = client.expect("body flag", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::Motion(ServerMotion::Corpse { player_message: true, .. })));
    assert_eq!(flag, ServerMessage::Motion(ServerMotion::Corpse { player_message: true, assign: fresh, owner, corpse }), "{phase}");
    [i32::from(u.x), i32::from(u.y)]
}

fn removed(m: &ServerMessage, corpse: u32) -> bool {
    matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 0 && u.unit_id == corpse)
}

fn check_tail<'a>(messages: impl IntoIterator<Item = &'a ServerMessage>, corpse: u32, gem_ids: &[u32]) {
    for m in messages {
        assert!(!matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. }) | ServerMessage::ClearCursor(_)), "unexpected: {m:?}");
        assert!(!matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == corpse) && !removed(m, corpse), "unexpected: {m:?}");
        check_private_body_inventory(m, corpse);
        if let Some((id, _, code, _)) = item_message(m) {
            assert!(code != Some(GEM) && !gem_ids.contains(&id), "unexpected private item: {m:?}");
        }
    }
}

fn check_items(items: &[Item]) {
    assert_eq!(items.len(), 2);
    assert!(items.iter().any(|i| (i.code, i.mode, i.body_loc) == (AXE, MODE_EQUIP, RIGHT_ARM)));
    // A one-cell item auto-places from the bottom right on both empty grids.
    assert!(items.iter().any(|i| (i.code, i.mode, i.page, i.x, i.y) == (GEM, MODE_STORED, 1, 9, 3)));
}

fn leave_recovered(client: &mut Client, corpse: u32, tables: &ItemSaveTables) -> Vec<u8> {
    let before_leave = client.pending.len();
    client.leave();
    let tail = client.expect_closed("orderly departure");
    check_tail(&tail, corpse, &[]);
    // A periodic image can precede the forced leave save on the accelerated clock.
    // Require a new transfer and take the last complete image before termination.
    let end = tail.iter().position(|m| matches!(m, ServerMessage::Motion(ServerMotion::Terminated))).expect("termination after leave");
    let sent = &tail[before_leave..end];
    let first = sent.iter().rposition(|m| matches!(m, ServerMessage::SavePart(p) if p.first_part != 0)).expect("new departure save");
    let mut assembler = ReturnAssembler::new();
    let mut save = None;
    for m in &sent[first..] {
        if let ServerMessage::SavePart(part) = m {
            save = assembler.push(part).unwrap();
        }
    }
    let save = save.expect("complete save before termination");
    assert_eq!(saved_name(&save), b"Beta");
    assert_ne!(save[SAVED_STATUS_OFFSET] & DIED, 0);
    let (items, bodies) = saved_items(&save, tables);
    assert!(bodies.is_empty());
    check_items(&items);
    save
}

#[test]
#[ignore = "requires an installed Legacy Diablo II directory in D2_SERVER_TEST_DATA"]
fn live_death_and_recovery_keep_the_cursor_gem_private_across_rejoin() {
    let tables = item_tables();
    let items = player_list(&[
        saved_item(&GEM, MODE_STORED, 0, 0, 0, None),
        saved_item(&AXE, MODE_EQUIP, RIGHT_ARM, 0, 0, Some(28)),
    ], &tables);
    let server = Server::start_with(None, 3, Some(CLOCK_SCALE), ROUTE_GAME_SEED);
    let mut town = Client::connect("town", server.address);
    town.create("FreshBody", "Alpha", 0);
    town.expect_ready(EXPANSION_CLIENT_UPDATE);
    town.upload(&character_save("Alpha", 0));
    town.join_act();
    let host = town.expect_player("Alpha");
    let (mut viewer, attacker) = join(server.address, "Gamma", &duelist("Gamma", 500, MAX_LIFE, &[]));
    let (mut guest, owner) = join(server.address, "Beta", &duelist("Beta", 25, 8, &items));
    let original = equipped(&mut guest, owner, None);
    let gem = backpack_gem(&mut guest);
    for client in [&mut viewer, &mut town] {
        assert_eq!(client.expect_player("Beta"), owner);
        equipped(client, owner, Some(original));
    }

    viewer.send(ClientMessage::SquelchHostile(c2s::SquelchHostile { relation: 4, toggle: 1, player_id: owner }));
    guest.expect("hostility in town", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::RelationUpdate(r) if r.player_id == attacker && r.other_id == owner && r.flags & 8 != 0)
    });
    run_from_town(&mut viewer, attacker, LIVE_ROUTE[LIVE_ROUTE_MOOR_FROM + 2].map(i32::from), 2);
    run_from_town(&mut guest, owner, LIVE_ROUTE[LIVE_ROUTE_MOOR_FROM + 1].map(i32::from), 2);
    // Holding the gem blocks new movement orders, so take it only after reaching the Moor.
    guest.send(ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: gem }));
    guest.expect("gem on cursor", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ItemOwned(i) if i.item_id == gem && i.action == ItemAction::RemoveFromContainer.raw())
    });
    fight(&mut viewer, attacker, &mut guest, owner);

    let corpse = assignment(&mut guest, owner);
    assert!(![host, attacker].contains(&corpse));
    assert_eq!(assignment(&mut viewer, owner), corpse);
    assert_eq!(assignment(&mut town, owner), corpse);
    guest.expect("clear the owner's cursor", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::ClearCursor(u) if u.unit_type == 0 && u.unit_id == owner)
    });
    let at = reveal(&mut guest, owner, corpse, true, "body at death");
    assert_eq!(reveal(&mut viewer, owner, corpse, true, "body seen by the attacker"), at);
    for client in [&mut guest, &mut viewer] {
        client.expect("original axe removed", SOCKET_TIMEOUT, |m| {
            matches!(m, ServerMessage::ItemOwned(i) if i.owner_type == 0 && i.owner_id == owner
                && i.item_id == original && i.action == ItemAction::Unequip.raw())
        });
    }

    // The walk can span a periodic save. Only the death image has the died flag.
    let deadline = Instant::now() + SOCKET_TIMEOUT;
    let death = loop {
        let save = guest.expect_save("death save", deadline.saturating_duration_since(Instant::now()));
        assert_eq!(saved_name(&save), b"Beta");
        if save[SAVED_STATUS_OFFSET] & DIED != 0 {
            break save;
        }
    };
    let (player, bodies) = saved_items(&death, &tables);
    assert!(player.is_empty());
    assert_eq!(bodies.len(), 1);
    check_items(&bodies[0].items);
    assert_eq!(&bodies[0].head[4..8], &at[0].to_le_bytes());
    assert_eq!(&bodies[0].head[8..], &at[1].to_le_bytes());
    check_tail(&guest.pending, corpse, &[gem]);

    // Losing the room removes the visible unit without breaking the global assignment.
    guest.send(ClientMessage::Move(MoveCommand::Resurrect));
    guest.expect("life restored", SOCKET_TIMEOUT, |m| matches!(m, ServerMessage::StatDword(s)
        if u32::from(s.stat) == STAT_LIFE && s.value == (MAX_LIFE << 8) as i32));
    let hidden = guest.expect("body left behind", SOCKET_TIMEOUT, |m| {
        removed(m, corpse) || matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. }))
    });
    assert!(removed(&hidden, corpse), "early unassignment: {hidden:?}");
    run_from_town(&mut guest, owner, at, 5);
    assert_eq!(reveal(&mut guest, owner, corpse, false, "body on return from town"), at);
    let mut before_pickup = Vec::new();
    for client in [&guest, &viewer] {
        check_tail(&client.pending, corpse, &[gem]);
        before_pickup.extend(client.pending.iter().filter_map(item_message).map(|(id, ..)| id));
    }

    guest.send(ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: corpse, to_cursor: 0 }));
    let unlink = ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: false, owner, corpse });
    for client in [&mut guest, &mut viewer, &mut town] {
        let next = client.expect("unassignment before deletion", SOCKET_TIMEOUT, |m| {
            removed(m, corpse) || matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. }))
        });
        assert_eq!(next, unlink, "{}", client.label);
    }
    for client in [&mut guest, &mut viewer] {
        client.expect("room deletion", SOCKET_TIMEOUT, |m| removed(m, corpse));
    }
    // The clone first appears on the picker. The viewer can still have an older
    // reveal of the original axe from walking out.
    let clone = equipped(&mut guest, owner, None);
    assert_ne!(clone, original);
    assert!(!before_pickup.contains(&clone), "axe returned before pickup");
    equipped(&mut viewer, owner, Some(clone));
    guest.expect("successful pickup", SOCKET_TIMEOUT, |m| {
        matches!(m, ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == owner && s.sound == 0x5d)
    });
    let recovered = backpack_gem(&mut guest);
    assert_ne!(recovered, gem);
    let saved = leave_recovered(&mut guest, corpse, &tables);
    for client in [&mut town, &mut viewer] {
        client.expect_departure(owner, "Beta", Some(3));
    }

    let (mut back, new_owner) = join(server.address, "Beta", &saved);
    assert_ne!(new_owner, owner);
    assert_eq!(town.expect_player("Beta"), new_owner);
    let restored_axe = equipped(&mut back, new_owner, None);
    equipped(&mut town, new_owner, Some(restored_axe));
    let restored = backpack_gem(&mut back);
    leave_recovered(&mut back, corpse, &tables);
    town.expect_departure(new_owner, "Beta", Some(3));
    viewer.leave();
    let nearby = viewer.expect_closed("viewer departure");
    town.leave();
    let distant = town.expect_closed("creator departure");
    server.finished();
    for messages in [&nearby, &distant] {
        check_tail(messages, corpse, &[gem, recovered, restored]);
    }
    for m in &distant {
        assert!(!matches!(m, ServerMessage::ItemOwned(i) if i.item_id == clone
            || (i.item_id == original && i.action == ItemAction::Unequip.raw())), "equipment change reached town: {m:?}");
    }
}
