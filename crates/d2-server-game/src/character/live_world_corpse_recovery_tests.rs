//! A full grid leaves the cursor gem on the body while the Amazon recovers her arms.

use std::{
    collections::BTreeMap,
    num::NonZeroU32,
    sync::{Arc, atomic::AtomicU32},
};

use d2_gs::{
    d2gs_messages::{ClientMessage, ClientOwnerLayout, ServerMessage, c2s},
    movement::ServerMotion,
};

use super::{ACTION_EQUIP_ON_BODY, AMAZON, LiveWorld, NAME, carried, created_amazon_session, header_only, messages, test_data};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables, live_world::LivePlayer},
    data_source::DataSource,
    egress::frame::STATE_IN_GAME,
    item::{
        generate::{PAGE_NONE, mode},
        pickup::{Inventory, PAGE_INVENTORY},
    },
    multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
    save_transfer::UploadGameSpec,
};

const RUBY: u32 = u32::from_le_bytes(*b"gcr ");

#[path = "live_world_corpse_room_tests.rs"]
mod room;

fn load(tables: &PreparedCharacterTables, name: &str, guid: u32, bytes: &[u8]) -> (CharacterAdmission, LivePlayer) {
    let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(bytes, &spec, tables).unwrap().unwrap();
    let id = NonZeroU32::new(guid).unwrap();
    admission.load_for_peer(id).unwrap();
    let player = admission.live_player(id).unwrap();
    (admission, player)
}

fn join(world: &mut LiveWorld, peer: Peer, player: &LivePlayer) {
    world.admit(peer, player.client.clone(), player, &[], None, &|client, packets, _| {
        for packet in packets {
            client.queue_packet(&packet.encode());
        }
        Ok(())
    }).unwrap();
    world.game.clients.last_mut().unwrap().connection_state = STATE_IN_GAME;
}

fn frame(world: &mut LiveWorld, peers: [Peer; 2]) -> [Vec<ServerMessage>; 2] {
    world.frame(world.game.frame + 1, BTreeMap::new()).unwrap();
    peers.map(|peer| messages(world, peer))
}

/// Town placement may leave a short walk before the interaction completes.
fn pickup(world: &mut LiveWorld, peers: [Peer; 2], body: u32, sound: u16) -> [Vec<ServerMessage>; 2] {
    let owner = world.game.clients[world.index(peers[0]).unwrap()].guid;
    let request = ClientMessage::PickupItem(c2s::PickupItem { unit_type: 0, unit_id: body, to_cursor: 0 });
    world.apply(peers[0], &request.encode());
    let mut sent = [Vec::new(), Vec::new()];
    for _ in 0..60 {
        let [mine, theirs] = frame(world, peers);
        let done = mine.iter().any(|m| matches!(m, ServerMessage::PlaySound(s) if s.unit_type == 0 && s.unit_id == owner && s.sound == sound));
        sent[0].extend(mine);
        sent[1].extend(theirs);
        if done {
            return sent;
        }
    }
    panic!("no pickup sound {sound:#x} for body {body}");
}

fn arms(inventory: &Inventory) -> [u32; 2] {
    [4, 5].map(|loc| inventory.items[inventory.at_body_loc(loc).unwrap()].guid)
}

fn check_equipment(sent: &[ServerMessage], owner: u32, expected: [u32; 2]) {
    let equipped: Vec<_> = sent.iter().filter_map(|m| match m {
        ServerMessage::ItemOwned(i) if i.action == ACTION_EQUIP_ON_BODY && i.owner_type == 0 && i.owner_id == owner => Some(i.item_id),
        _ => None,
    }).collect();
    assert_eq!(equipped.len(), 2);
    assert!(expected.iter().all(|id| equipped.contains(id)), "equipment of {owner}: {equipped:?}");
}

fn check_hidden(sent: &[ServerMessage], guid: u32) {
    for packet in sent {
        match packet {
            ServerMessage::ItemWorld(i) => assert_ne!(i.item_id, guid, "private grid action {}", i.action),
            ServerMessage::ItemOwned(i) => assert_ne!(i.item_id, guid, "private owned action {}", i.action),
            _ => {}
        }
    }
}

fn check_reveal(sent: &[ServerMessage], owner: u32, body: u32, fresh: bool, expected_assignments: usize) {
    // Both kinds are assigned, but only the death frame sets the player message flag.
    super::check_private_body_inventory(sent, body);
    let mut assignments = 0;
    let mut flags = Vec::new();
    for m in sent {
        if let ServerMessage::Motion(ServerMotion::Corpse { player_message, assign, owner: who, corpse }) = m {
            assert_eq!((*who, *corpse), (owner, body));
            if *player_message {
                flags.push(*assign);
            } else {
                assert!(*assign);
                assignments += 1;
            }
        }
    }
    assert_eq!(assignments, expected_assignments);
    assert_eq!(flags, [fresh]);
    assert_eq!(sent.iter().filter(|m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == body)).count(), 1);
}

fn removal(m: &ServerMessage, body: u32) -> bool {
    matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 0 && u.unit_id == body)
}

fn check_unlink(sent: &[ServerMessage], owner: u32, body: u32) {
    let unlink = ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: false, owner, corpse: body });
    let events: Vec<_> = sent.iter().filter(|m| **m == unlink || removal(m, body)).collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], &unlink);
    assert!(removal(events[1], body));
}

fn pair() -> (LiveWorld, [Peer; 2], CharacterAdmission, PreparedCharacterTables) {
    let data = test_data();
    let (mut world, owner, _, admission) = created_amazon_session(&data);
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let viewer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    let (_, second) = load(&tables, "Second", 2, &header_only("Second", AMAZON));
    join(&mut world, viewer, &second);
    world.set_player_guid_counter(Arc::new(AtomicU32::new(100)));
    let peers = [owner, viewer];
    frame(&mut world, peers);
    (world, peers, admission, tables)
}

fn fill_grid_with_ruby_on_cursor(world: &mut LiveWorld) -> ([u32; 2], u32) {
    // Keep the starter javelin and buckler. Leave the belt empty for the later shift-click.
    let loot = world.area.st.loot.as_mut().unwrap();
    loot.inventory(0).items.retain(|i| i.mode == mode::EQUIPMENT);
    let originals = arms(loot.inventory(0));
    for cell in 0..40 {
        let potion = carried(loot, *b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, (cell % 10, cell / 10));
        loot.inventory(0).items.push(potion);
    }
    let ruby = carried(loot, *b"gcr ", mode::CURSOR, PAGE_NONE, (0, 0));
    let cursor = ruby.guid;
    loot.inventory(0).items.push(ruby);
    (originals, cursor)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn partial_recovery_saves_only_the_retained_gem_and_awards_experience_once_across_rejoin() {
    let (mut world, peers, mut admission, tables) = pair();
    let [owner, viewer] = peers;
    let (originals, cursor) = fill_grid_with_ruby_on_cursor(&mut world);
    let unit = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let start = world.game.clients[0].unit.unwrap().experience;
    world.area.st.combat.exp_loss.insert(unit, 400);
    world.area.player_death(unit);
    world.area.sync_players_out(&mut world.game);
    let death = frame(&mut world, peers);
    let old = world.game.clients[0].corpses[0];
    let corpse = &world.area.st.combat.corpses[0];
    assert_eq!((corpse.guid, corpse.owner, corpse.experience), (old, unit, 300));
    assert_eq!(world.game.clients[0].unit.unwrap().experience, start);
    let body = &world.area.st.loot.as_ref().unwrap().corpses[0];
    assert_eq!((body.guid, body.owner_client), (old, 0));
    let clones = arms(&body.inventory);
    let retained = body.inventory.items.iter().find(|i| i.code == RUBY).unwrap().guid;
    assert_ne!(retained, cursor);
    assert!(clones.iter().all(|id| !originals.contains(id)));
    for sent in &death {
        check_reveal(sent, 1, old, true, 1);
        for clone in clones {
            check_hidden(sent, clone);
        }
        check_hidden(sent, retained);
    }

    world.apply(owner, &ClientOwnerLayout::Resurrect(c2s::Resurrect {}).encode());
    for sent in frame(&mut world, peers) {
        check_hidden(&sent, retained);
    }
    // The second attempt still has no space and must not pay the experience again.
    for first in [true, false] {
        let partial = pickup(&mut world, peers, old, 0x17);
        for sent in &partial {
            if first {
                check_equipment(sent, 1, clones);
                assert!(sent.iter().any(|m| matches!(m, ServerMessage::Relator1(u) if u.unit_type == 0 && u.unit_id == 1)));
                assert!(sent.iter().any(|m| matches!(m, ServerMessage::Relator2(u) if u.unit_type == 0 && u.unit_id == 1)));
            }
            check_hidden(sent, retained);
            assert!(!sent.iter().any(|m| removal(m, old) || matches!(m, ServerMessage::Motion(ServerMotion::Corpse { .. }))));
        }
        assert_eq!(world.game.clients[0].corpses, [old]);
        assert_eq!(world.game.clients[0].unit.unwrap().experience, start + 300);
        assert_eq!(world.area.st.combat.corpses[0].experience, 0);
        let loot = world.area.st.loot.as_mut().unwrap();
        assert_eq!(arms(loot.inventory(0)), clones);
        let [left] = loot.corpses[0].inventory.items.as_slice() else { panic!("only the gem should remain") };
        assert_eq!((left.guid, left.code, left.mode), (retained, RUBY, mode::CONTAINER));
    }

    // Rejoin before the next room update, while the viewer still knows the old body.
    world.depart(owner, LiveDeparture::Left);
    let save = world.save_state(owner);
    let saved_list = save.corpse.as_ref().unwrap().as_ref().unwrap().2.clone();
    admission.set_live_save(save);
    let bytes = admission.network_save().unwrap().unwrap();
    let (mut resumed, player) = load(&tables, NAME, 3, &bytes);
    let (records, list) = player.corpse.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(list, &saved_list);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].code, *b"gcr ");
    assert_eq!(records[0].mode, u32::from(mode::CONTAINER));
    assert!(!player.items.as_ref().unwrap().0.iter().any(|i| i.code == *b"gcr "));
    assert_eq!(player.client.unit.unwrap().experience, start + 300);

    let back = Peer { identity: owner.identity, connection: ConnectionId(3) };
    join(&mut world, back, &player);
    let peers = [back, viewer];
    let joined = frame(&mut world, peers);
    let [body] = world.area.st.combat.corpses.as_slice() else { panic!("expected one restored body") };
    let new = body.guid;
    assert!(![1, 2, 3, old].contains(&new));
    assert_eq!(world.area.st.units[body.owner as usize].guid, 3);
    assert_eq!(world.game.clients[2].corpses, [new]);
    assert_eq!(body.experience, 0);
    let loot = world.area.st.loot.as_mut().unwrap();
    let [restored] = loot.corpses.as_slice() else { panic!("expected one restored inventory") };
    assert_eq!((restored.guid, restored.owner_client, restored.inventory.player_guid), (new, 2, new));
    let [gem] = restored.inventory.items.as_slice() else { panic!("expected the saved gem alone") };
    assert_eq!(gem.code, RUBY);
    let gem = gem.guid;
    assert_ne!(gem, retained);
    let inventory = loot.inventory(2);
    let reloaded = arms(inventory);
    assert!(reloaded.iter().all(|id| !clones.contains(id)));
    assert_eq!(inventory.items.iter().filter(|i| i.mode == mode::CONTAINER).count(), 40);
    let potion = inventory.items.iter().find(|i| i.mode == mode::CONTAINER && i.pos == (0, 0)).unwrap().guid;
    check_reveal(&joined[0], 3, new, false, 1);
    check_reveal(&joined[1], 3, new, false, 2);
    for sent in &joined {
        check_equipment(sent, 3, reloaded);
        check_hidden(sent, gem);
    }
    assert_eq!(joined[1].iter().filter(|m| removal(m, old)).count(), 1);
    assert!(joined[0].iter().any(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == potion && i.action == 4)));
    check_hidden(&joined[1], potion);

    // Only the owner sees the belt move and the gem filling the vacated cell.
    world.apply(back, &ClientMessage::ShiftClickToBelt(c2s::ShiftClickToBelt { item_id: potion }).encode());
    let recovered = pickup(&mut world, peers, new, 0x5d);
    for sent in &recovered {
        check_unlink(sent, 3, new);
    }
    check_hidden(&recovered[1], potion);
    check_hidden(&recovered[1], gem);
    assert!(recovered[0].iter().any(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == potion && i.action == 0x0e)));
    let mine = &recovered[0];
    let removed = mine.iter().position(|m| removal(m, new)).unwrap();
    let stored = mine.iter().position(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == gem && i.action == 4)).unwrap();
    assert!(removed < stored);
    let tail: Vec<_> = mine[stored..].iter().filter_map(|m| match m {
        ServerMessage::ItemWorld(i) if i.item_id == gem => Some(0x9C),
        ServerMessage::Relator1(u) if u.unit_id == 3 => Some(0x47),
        ServerMessage::Relator2(u) if u.unit_id == 3 => Some(0x48),
        ServerMessage::PlaySound(s) if s.unit_id == 3 && s.sound == 0x5D => Some(0x2C),
        _ => None,
    }).collect();
    assert_eq!(tail, [0x9C, 0x47, 0x48, 0x2C]);
    assert!(!recovered[1].iter().any(|m| matches!(m, ServerMessage::PlaySound(s) if s.unit_id == 3 && s.sound == 0x5D)));
    assert_eq!(world.game.clients[2].unit.unwrap().experience, start + 300);
    assert!(world.game.clients[2].corpses.is_empty());
    assert!(world.area.st.combat.corpses.is_empty());
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(loot.corpses.is_empty());
    let inventory = loot.inventory(2);
    assert_eq!(arms(inventory), reloaded);
    assert!(inventory.items.iter().any(|i| i.guid == potion && i.mode == mode::BELT));
    let ruby = inventory.items.iter().find(|i| i.guid == gem).unwrap();
    assert_eq!((ruby.code, ruby.mode, ruby.page, ruby.pos), (RUBY, mode::CONTAINER, PAGE_INVENTORY, (0, 0)));

    resumed.set_live_save(world.save_state(back));
    let (_, saved) = load(&tables, NAME, 4, &resumed.network_save().unwrap().unwrap());
    assert!(matches!(saved.corpse, Some(None)));
    assert_eq!(saved.items.unwrap().0.iter().filter(|i| i.code == *b"gcr ").count(), 1);
    assert_eq!(saved.client.unit.unwrap().experience, start + 300);
}
