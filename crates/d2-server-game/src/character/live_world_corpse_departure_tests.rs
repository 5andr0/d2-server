//! A departure queues the player and all owned bodies for removal from their rooms.

use std::{collections::BTreeMap, num::NonZeroU32, sync::{Arc, atomic::AtomicU32}};

use d2_gs::{d2gs_messages::ServerMessage, movement::ServerMotion};

use super::{AMAZON, NAME, LiveWorld, created_amazon_session, header_only, messages, test_data};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    data_source::DataSource,
    egress::frame::STATE_IN_GAME,
    monster::ai::UnitId,
    multi_peer::{ConnectionId, LiveDeparture, Peer, PeerIdentity},
    save_transfer::UploadGameSpec,
};

fn join(world: &mut LiveWorld, tables: &PreparedCharacterTables, peer: Peer, guid: u32, name: &str, bytes: &[u8]) {
    let spec = UploadGameSpec { char_name: name, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let mut admission = CharacterAdmission::from_network_save(bytes, &spec, tables).unwrap().unwrap();
    let unit_id = NonZeroU32::new(guid).unwrap();
    admission.load_for_peer(unit_id).unwrap();
    let player = admission.live_player(unit_id).unwrap();
    world.admit(peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients.last_mut().unwrap().connection_state = STATE_IN_GAME;
}

fn pair() -> (LiveWorld, Peer, Peer, CharacterAdmission, PreparedCharacterTables) {
    let data = test_data();
    let (mut world, owner, _, admission) = created_amazon_session(&data);
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let viewer = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };
    join(&mut world, &tables, viewer, 2, "Second", &header_only("Second", AMAZON));
    world.set_player_guid_counter(Arc::new(AtomicU32::new(100)));
    world.frame(1, BTreeMap::new()).unwrap();
    for peer in [owner, viewer] {
        world.flush(peer, false);
    }
    (world, owner, viewer, admission, tables)
}

fn die(world: &mut LiveWorld, client: usize) -> UnitId {
    let unit = world.area.st.units.iter().find(|u| u.client == Some(client)).unwrap().id;
    world.area.player_death(unit);
    world.area.sync_players_out(&mut world.game);
    unit
}

fn check_removal(sent: &[ServerMessage], guid: u32, expected: usize) {
    let removed = sent.iter().filter(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 0 && u.unit_id == guid));
    assert_eq!(removed.count(), expected, "room removal of player unit {guid}");
    for message in sent {
        assert!(!matches!(message, ServerMessage::Motion(ServerMotion::Corpse { player_message: false, assign: false, .. })));
        assert!(!matches!(message, ServerMessage::CreatePlayer(u) if u.unit_id == guid), "retired player unit revealed again");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn voluntary_leave_announces_the_exit_before_the_next_room_removal() {
    let (mut world, viewer, leaver, _, _) = pair();
    world.depart(leaver, LiveDeparture::Left);
    let early = messages(&mut world, viewer);
    let left = early.iter().position(|m| matches!(m, ServerMessage::PlayerLeft(p) if p.unit_id == 2)).unwrap();
    assert!(early[left + 1..].iter().any(|m| matches!(m, ServerMessage::GameEvent(e) if e.event_type == 3)));
    check_removal(&early, 2, 0);

    world.frame(2, BTreeMap::new()).unwrap();
    check_removal(&messages(&mut world, viewer), 2, 1);
    world.frame(3, BTreeMap::new()).unwrap();
    check_removal(&messages(&mut world, viewer), 2, 0);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn leave_then_immediate_rejoin_restores_only_the_serialized_body() {
    let (mut world, owner, viewer, mut admission, tables) = pair();
    die(&mut world, 0);
    world.frame(2, BTreeMap::new()).unwrap();
    let old = world.game.clients[0].corpses[0];
    assert!(messages(&mut world, viewer).iter().any(|m| matches!(m, ServerMessage::CreatePlayer(u) if u.unit_id == old)));
    let saved = world.save_state(owner).corpse.unwrap().unwrap();
    world.depart(owner, LiveDeparture::Left);
    assert!(world.area.st.combat.corpses.is_empty());
    assert!(world.area.st.loot.as_ref().unwrap().corpses.is_empty());
    let final_save = world.save_state(owner);
    assert_eq!(final_save.corpse.as_ref().unwrap().as_ref(), Some(&saved));
    admission.set_live_save(final_save);
    let bytes = admission.network_save().unwrap().unwrap();

    // Load before the next room update. The observer still needs the old body's deletion.
    let back = Peer { identity: owner.identity, connection: ConnectionId(3) };
    join(&mut world, &tables, back, 3, NAME, &bytes);
    let [body] = world.area.st.combat.corpses.as_slice() else { panic!("expected one restored body") };
    let new = body.guid;
    assert_ne!(new, old);
    assert_eq!(world.area.st.units[body.owner as usize].client, Some(2));
    assert_eq!(world.game.clients[2].corpses, [new]);
    let [inventory] = world.area.st.loot.as_ref().unwrap().corpses.as_slice() else { panic!("expected one restored inventory") };
    assert_eq!((inventory.guid, inventory.owner_client, inventory.inventory.items.len()), (new, 2, 2));
    world.frame(3, BTreeMap::new()).unwrap();
    check_removal(&messages(&mut world, viewer), old, 1);
    let read = |list: &[u8]| d2_save::item_save::read_item_list(list, &mut 0, tables.item_save_tables()).unwrap();
    let mut expected = read(&saved.2);
    for arm in &mut expected {
        arm.flags |= crate::item::generate::flag::DISABLED;
    }
    assert_eq!(read(&world.save_state(back).corpse.unwrap().unwrap().2), expected);

    world.depart(back, LiveDeparture::Dropped);
    assert!(world.area.st.combat.corpses.is_empty());
    assert!(world.area.st.loot.as_ref().unwrap().corpses.is_empty());
    world.frame(4, BTreeMap::new()).unwrap();
    let sent = messages(&mut world, viewer);
    check_removal(&sent, old, 0);
    check_removal(&sent, new, 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn departure_queues_each_placed_body_in_its_own_room_and_keeps_other_owners() {
    let (mut world, owner, viewer, _, _) = pair();
    let unit = die(&mut world, 0);
    die(&mut world, 1);
    let first = world.game.clients[0].corpses[0];
    let kept = world.game.clients[1].corpses[0];
    let room = world.area.st.combat.corpses[0].room.unwrap();
    let other = *world.game.clients[1].adjacent_rooms.iter().find(|&&r| r != room).unwrap();
    // A second room holds an empty body without an inventory. An unplaced body
    // has an inventory to free but no room to notify.
    let act = &world.act_slot(0).world;
    let [x, y] = act.rooms[act.local_room(other as usize).unwrap()].origin.map(|tile| tile * 5 + 2);
    world.area.place_loaded_body(unit, 200, (x, y), Some(other));
    world.area.st.loot.as_mut().unwrap().load_corpse_items(0, 0, 201, &[], b"JM\0\0", false).unwrap();
    world.area.place_loaded_body(unit, 201, (0, 0), None);
    world.game.clients[0].corpses.extend([200, 201]);
    world.frame(2, BTreeMap::new()).unwrap();
    messages(&mut world, viewer);
    let saved = world.save_state(owner).corpse.unwrap().unwrap();
    let player_room = world.game.clients[0].current_unit_room();
    world.depart(owner, LiveDeparture::Dropped);
    assert_eq!(world.save_state(owner).corpse, Some(Some(saved)));
    let loot = world.area.st.loot.as_ref().unwrap();
    assert_eq!(loot.corpses.iter().map(|b| b.guid).collect::<Vec<_>>(), [kept]);
    assert_eq!(world.area.st.combat.corpses.iter().map(|b| b.guid).collect::<Vec<_>>(), [kept]);
    let queued: Vec<_> = loot.deleted.iter().copied().filter(|&(_, kind, _)| kind == 0).collect();
    assert_eq!(queued, [(player_room, 0, 1), (Some(room), 0, first), (Some(other), 0, 200)]);
    let early = messages(&mut world, viewer);
    for guid in [first, 200, 201, kept] {
        check_removal(&early, guid, 0);
    }
    world.frame(3, BTreeMap::new()).unwrap();
    let sent = messages(&mut world, viewer);
    for guid in [first, 200] {
        check_removal(&sent, guid, 1);
    }
    for guid in [201, kept] {
        check_removal(&sent, guid, 0);
    }
}
