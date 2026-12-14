//! Locked chest pairs in the generated Maggot Lair.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use d2_gs::{
    d2gs_messages::ServerMessage,
    item_commands::{ItemCommand, ItemGuid, ItemStat, parse_item_stat},
    skill_casts::CastPacket,
};
use d2_items::items::{InvPage, ItemAction, ItemBase, ItemCode, ItemLocation, ItemMode, decode_item_packet};

use super::{LiveWorld, consume_key, itemtail_tests::{carried, messages}};
use crate::{
    data_source::{DataRoot, DataSource},
    egress::frame::{NO_PARTY, STATE_IN_GAME},
    item::{
        generate::{flag, mode, stat},
        ground::{Loot, LootData},
        pickup::PAGE_INVENTORY,
    },
    live_handoff::LiveGame,
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    preset_resources::act1_town::moor_border::room_population::{OBJECT, PopulationStart},
    seed::Seed,
    world::{
        generated::{World, WorldSource},
        object_ops::{ObjectRequest, OperateContext, SOUND_LOCKED, SOUND_UNLOCKED},
    },
};

fn paired_room(world: &World<'_>) -> usize {
    let index = world.population.stage.rooms.iter().position(|r| {
        (0x3e..=0x40).contains(&r.level)
            && matches!(r.preset_units(), [[OBJECT, 0x244, ..], [OBJECT, 0x244, ..]])
    }).expect("paired Maggot Lair chest presets");
    world.town_count + index
}

fn generated_pair(world: &World<'_>, room: usize) -> [u32; 2] {
    // Both are locked and untrapped. The first spark roll is 45 and the second is 63.
    let chest = |class, seed, spark| {
        let unit = world.population.units.iter().find(|u| {
            u.room == room && u.kind == OBJECT && u.resurrect && u.class == class
        }).expect("generated chest");
        assert_eq!(unit.seed, Seed::from_initial(seed));
        let chest = world.object(unit.guid as u32).unwrap();
        assert_eq!((chest.mode, chest.shrine, chest.spark), (0, 0x80, spark));
        chest.guid
    };
    [chest(87, 60117, 1), chest(88, 40516, 0)]
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn generated_locked_lair_pair_consumes_keys_with_and_without_spark() {
    let path = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    let mut data = DataSource::open_legacy(&path, false).unwrap();
    let mut loot = Loot::new(Arc::new(LootData::load(&mut data).unwrap()), 139);
    let mut keys = carried(&mut loot, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    keys.set(stat::QUANTITY, 2);
    let rng = &loot.rng;
    let (source, stage) = WorldSource::generate_act2(&mut data, rng.map_seed()).unwrap();
    let start = PopulationStart {
        game_seed: rng.game(),
        region_seed: rng.monster_seed(),
        control_draw: rng.object_seed(),
        guids: [0; 3],
    };

    // Populate this room first, as for a destination loaded on demand. A walk through
    // earlier rooms consumes a different prefix of the game's object stream.
    let game = LiveGame { difficulty: 0, expansion: false, multiplayer: true };
    let mut world = World::new(&source, stage, start, game).unwrap();
    world.add_players(1);
    let mut map = world.map.take().unwrap();
    let room = paired_room(&world);
    world.init_room_ex(&mut map, room).unwrap();
    world.set_some_room_flags(&mut map, room).unwrap();

    let [first, second] = generated_pair(&world, room);

    let mut open = |world: &mut World<'_>, loot: &mut Loot, guid| {
        let mut packets = Vec::new();
        let mut context = OperateContext {
            client: 0,
            player_guid: 1,
            player_class: 0,
            hand_item: false,
            trade_busy: false,
            in_town: false,
            tick: 9000,
            has_gem: false,
            consume_key: &mut || consume_key(loot, 0, 1, &mut packets),
            apply_well_healing: &mut |_| unreachable!(),
        };
        world.operate_object(&mut map, guid, &mut context).unwrap()
    };

    let mut expected = world.population.control_seed().clone();
    let before = world.object_requests.len();
    let refused = open(&mut world, &mut loot, first);
    assert_eq!(refused.sounds, [SOUND_LOCKED]);
    assert_eq!(world.object(first).unwrap().mode, 0);
    assert_eq!(world.object_requests.len(), before);
    assert_eq!(*world.population.control_seed(), expected);

    let key_id = keys.guid;
    loot.inventory(0).items.push(keys);
    for (guid, spark, quantity) in [(first, true, Some(1)), (second, false, None)] {
        let before = world.object_requests.len();
        let quality = if spark {
            if expected.draw() % 100 < 5 { 6 } else { 4 }
        } else {
            -1
        };
        expected.draw(); // Even a guaranteed drop attempt consumes the gate.
        let opened = open(&mut world, &mut loot, guid);
        assert_eq!(opened.sounds, [SOUND_UNLOCKED]);
        let object = world.object(guid).unwrap();
        assert_eq!((object.mode, object.targetable), (1, false));
        assert_eq!(*world.population.control_seed(), expected);
        assert_eq!(&world.object_requests[before..], &[ObjectRequest::ChestDrops {
            guid, client: Some(0), count: 2, quality, retry_magic: spark,
        }]);
        let remaining = loot.inventory(0).items.iter().find(|item| item.guid == key_id);
        assert_eq!(remaining.map(|item| item.stat(stat::QUANTITY)), quantity);
    }
}

fn step(live: &mut LiveWorld) {
    live.frame(live.game.frame + 1, BTreeMap::new()).unwrap();
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn last_key_removal_keeps_the_withdrawn_page_across_updates() {
    use crate::item::pickup::Status;
    use d2_gs::item_commands::{GridCell, StoragePage};

    let path = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    let mut data = DataSource::open_legacy(&path, false).unwrap();
    let mut loot = Loot::new(Arc::new(LootData::load(&mut data).unwrap()), 139);
    let mut map = crate::path::CollisionMap::default();
    let guid = loot.place(&mut map, *b"key ", (100, 100), 1, false, None).unwrap();
    let index = loot.find(guid).unwrap();
    let mut key = loot.take_from_ground(&mut map, index);
    key.set(stat::QUANTITY, 1);
    key.mode = mode::CURSOR;
    loot.inventory(0).items.push(key);
    let place = |page, x| ItemCommand::PlaceCursorItem {
        item: ItemGuid(guid), cell: GridCell { x, y: 0 }, page,
    }.encode();
    assert_eq!(loot.item_to_inventory(0, 1, 0, &place(StoragePage::Stash, 0), true), Status::Ok);
    loot.end_frame();
    // Take the key with the bank open, then put it in a different backpack cell.
    loot.take_item_to_cursor(0, guid, true, false, false).unwrap();
    loot.end_frame();
    assert_eq!(loot.item_to_inventory(0, 1, 0, &place(StoragePage::Inventory, 2), true), Status::Ok);
    loot.end_frame();

    let mut packets = Vec::new();
    assert!(consume_key(&mut loot, 0, 1, &mut packets));
    assert!(loot.inventory(0).items.is_empty());
    let [packet] = packets.as_slice() else { panic!("expected one key removal") };
    let (removed, _) = decode_item_packet(packet).unwrap().unwrap();
    assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, guid));
    assert_ne!(removed.item.flags.unwrap().0 & flag::REMOVED, 0);
    assert!(matches!(removed.item.location, Some(ItemLocation::Stored { x: 2, y: 0, page: Some(InvPage::Stash), .. })));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn reoffered_key_does_not_transfer_the_sellers_withdrawal_page() {
    use crate::item::pickup::{InteractTarget, Status};
    use d2_gs::item_commands::{GridCell, StoragePage};

    let path = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory"));
    let mut data = DataSource::open_legacy(&path, false).unwrap();
    let mut loot = Loot::new(Arc::new(LootData::load(&mut data).unwrap()), 139);
    for seat in [0, 1] {
        loot.inventory(seat).class_id = Some(0);
        loot.inventory(seat).interact_target = InteractTarget::Player;
    }
    let mut map = crate::path::CollisionMap::default();
    let guid = loot.place(&mut map, *b"key ", (100, 100), 1, false, None).unwrap();
    let index = loot.find(guid).unwrap();
    let mut key = loot.take_from_ground(&mut map, index);
    key.set(stat::QUANTITY, 1);
    key.mode = mode::CURSOR;
    loot.inventory(0).items.push(key);
    let offer = ItemCommand::PlaceCursorItem {
        item: ItemGuid(guid), cell: GridCell { x: 0, y: 0 }, page: StoragePage::Trade,
    }.encode();
    let check = |packet: &[u8], id, page, deleted| {
        let (removed, _) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, id));
        assert_eq!(removed.item.flags.unwrap().0 & flag::REMOVED != 0, deleted);
        assert!(matches!(removed.item.location, Some(ItemLocation::Stored { page: Some(p), .. }) if p == page));
    };

    assert_eq!(loot.item_to_inventory(0, 1, 0, &offer, true), Status::Ok);
    let mirror = loot.add_trade_clone(0, 1, guid).unwrap();
    loot.end_frame();
    loot.take_item_to_cursor(0, guid, true, false, false).unwrap();
    loot.take_trade_clone(0, 1, guid);
    check(&loot.updated_item_packets(0, 1)[0], guid, InvPage::Trade, false);
    check(&loot.updated_item_packets(1, 2)[0], mirror, InvPage::TradeOffer, true);
    loot.end_frame();

    assert_eq!(loot.item_to_inventory(0, 1, 0, &offer, true), Status::Ok);
    let mirror = loot.add_trade_clone(0, 1, guid).unwrap();
    loot.end_frame();
    assert!(loot.move_trade_offer(0, 1, 1, 2));
    assert!(loot.move_trade_offer(1, 0, 2, 1));
    check(&loot.inventory(0).direct[0], guid, InvPage::Trade, true);
    check(&loot.inventory(1).direct[0], mirror, InvPage::TradeOffer, true);
    loot.inventory(1).direct.clear();
    loot.inventory(1).interact_target = InteractTarget::None;
    loot.end_frame();
    let received = loot.inventory(1).items[0].guid;
    assert_ne!(received, guid);
    let mut packets = Vec::new();
    assert!(consume_key(&mut loot, 1, 2, &mut packets));
    check(&packets[0], received, InvPage::Inventory, true);
}

fn pick_up_keys(live: &mut LiveWorld, peer: Peer, count: i32) -> u32 {
    let client = live.index(peer).unwrap();
    let path = &live.slots[client].as_ref().unwrap().walker.path;
    let [x, y] = path.subtile().map(i32::from);
    let st = &mut live.area.st;
    let loot = st.loot.as_mut().unwrap();
    let guid = loot.place(&mut st.map, *b"key ", (x, y), path.room.unwrap() as u32, false, None).unwrap();
    let index = loot.find(guid).unwrap();
    loot.items[index].item.set(stat::QUANTITY, count);
    live.apply(peer, &ItemCommand::PickUpFromGround { item: ItemGuid(guid), to_cursor: false }.encode());
    let inventory = live.area.st.loot.as_mut().unwrap().inventory(client);
    let key = inventory.items.iter().find(|item| item.guid == guid).unwrap();
    assert_eq!((key.mode, key.page, key.stat(stat::QUANTITY)), (mode::CONTAINER, PAGE_INVENTORY, count));
    guid
}

fn operate(live: &mut LiveWorld, client: usize, guid: u32) {
    live.with_frame_state(|s, a, g| super::operate_world_object(s, a, g, client, guid)).unwrap().unwrap();
}

fn chest_seed(live: &LiveWorld, guid: u32) -> Seed {
    live.act_slot(1).world.population.units.iter()
        .find(|unit| unit.kind == OBJECT && unit.guid as u32 == guid).unwrap().seed.clone()
}

fn check_key_messages(sent: &[ServerMessage], key: u32, spare: u32, remaining: Option<i32>, opener: bool) {
    let mut updates = Vec::new();
    let mut removals = 0;
    for message in sent {
        match message {
            ServerMessage::ItemStats(_) => {
                let update = parse_item_stat(&message.encode()).unwrap();
                assert_ne!(update.item, ItemGuid(spare));
                if update.item == ItemGuid(key) {
                    updates.push(update);
                }
            }
            ServerMessage::ItemOwned(item) if item.item_id == key || item.item_id == spare => {
                assert_eq!((item.item_id, item.owner_type, item.owner_id), (key, 0, 1));
                let (removed, _) = decode_item_packet(&message.encode()).unwrap().unwrap();
                assert_eq!(removed.action, ItemAction::RemoveFromContainer);
                assert_eq!(removed.item.mode, Some(ItemMode::Stored));
                assert!(matches!(removed.item.location, Some(ItemLocation::Stored { page: Some(InvPage::Inventory), .. })));
                assert_eq!(removed.item.base, Some(ItemBase::Code(ItemCode(*b"key "))));
                assert_ne!(removed.item.flags.unwrap().0 & flag::REMOVED, 0);
                removals += 1;
            }
            ServerMessage::ItemWorld(item) => assert!(![key, spare].contains(&item.item_id)),
            _ => {}
        }
    }
    let expected = remaining.filter(|_| opener).map(|value| ItemStat {
        item: ItemGuid(key), stat: stat::QUANTITY as u16, value: value as u32, layer: 0,
    });
    assert_eq!(updates, expected.as_slice());
    assert_eq!(removals, usize::from(opener && remaining.is_none()));
}

fn chest_sounds(messages: &[ServerMessage]) -> Vec<(u32, u16)> {
    messages.iter().filter_map(|m| match m {
        ServerMessage::PlaySound(s) if s.unit_type == 0 && matches!(s.sound, 0x0b | 0x16) => Some((s.unit_id, s.sound)),
        _ => None,
    }).collect()
}

fn check_room_messages(packets: &[ServerMessage], guid: u32, loot: &Loot, ids: &[u32]) {
    assert!(packets.iter().any(|m| matches!(m,
        ServerMessage::Cast(CastPacket::ObjectState { unit_type: 2, unit_id, targetable: false, anim_mode: 1 | 2, .. })
            if *unit_id == guid
    )));
    for &id in ids {
        let item = &loot.items[loot.find(id).unwrap()].item;
        let mut shown = packets.iter().filter(|m| matches!(m, ServerMessage::ItemWorld(i) if i.item_id == id));
        let message = shown.next().unwrap_or_else(|| panic!("missing drop {id} from chest {guid}"));
        assert!(shown.next().is_none(), "duplicate drop {id}");
        let (wire, _) = decode_item_packet(&message.encode()).unwrap().unwrap();
        assert_eq!(wire.action, ItemAction::AddToGround);
        assert_eq!(wire.item.mode, Some(ItemMode::OnGround));
        assert_eq!(wire.item.base, Some(ItemBase::Code(ItemCode(item.code.to_le_bytes()))));
        assert_eq!(wire.item.location, Some(ItemLocation::Ground { x: item.pos.0 as u16, y: item.pos.1 as u16 }));
    }
}

fn live_pair() -> (LiveWorld, [Peer; 2], [u32; 2], [u32; 2]) {
    let path = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let mut live = LiveWorld::create_game(None, &DataRoot::legacy(&path), false, 0, false, 139).unwrap();
    // Populate before town admission draws from the shared object stream.
    live.ensure_act(1).unwrap();
    let world = &mut live.acts[1].as_mut().unwrap().world;
    let local = paired_room(world);
    let room = world.global_room(local);
    live.area.map_mut().with_act_slice(world.room_base, world.rooms.len(), 1, |map| {
        world.init_room_ex(map, local).unwrap();
        world.set_some_room_flags(map, local).unwrap();
    });
    let pair = generated_pair(world, local);
    let at = world.object(pair[0]).unwrap().position;

    let peers = [1, 2].map(|n| Peer { identity: PeerIdentity(n), connection: ConnectionId(u64::from(n)) });
    for (peer, guid, name) in [(peers[0], 1, "Opener"), (peers[1], 2, "Watcher")] {
        let (client, mut player) = super::clone_tests::player(guid, name.as_bytes(), 0, 0);
        player.expansion = false;
        player.act = 1;
        live.admit(peer, client, &player, &[], None, &|_, _, _| Ok(())).unwrap();
    }
    for client in &mut live.game.clients {
        client.connection_state = STATE_IN_GAME;
    }
    step(&mut live);
    // Both living players count for the chest's no-drop roll. The second player
    // has a key too, so a competing use would be able to unlock a fresh chest.
    live.party_screen(0, 6, 2, 0);
    live.party_screen(1, 8, 1, 0);
    assert_ne!(live.game.clients[0].party_id, NO_PARTY);
    assert_eq!(live.game.clients[0].party_id, live.game.clients[1].party_id);
    let key = pick_up_keys(&mut live, peers[0], 2);
    let spare = pick_up_keys(&mut live, peers[1], 1);
    for client in 0..2 {
        live.with_frame_state(|s, a, g| {
            super::relocate(s, a, g, client, room, at)?;
            super::room_change(s, a, g, client)
        }).unwrap().unwrap();
        assert_eq!(live.game.clients[client].room, Some(room as u32));
    }
    step(&mut live);
    for peer in peers {
        live.flush(peer, false);
    }
    (live, peers, pair, [key, spare])
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn generated_locked_lair_pair_shares_drops_and_keeps_key_updates_private() {
    let (mut live, peers, pair, [key, spare]) = live_pair();
    for (guid, remaining) in [(pair[0], Some(1)), (pair[1], None)] {
        let world = &live.act_slot(1).world;
        let spark = world.object(guid).unwrap().spark != 0;
        let mut control = world.population.control.read();
        if spark {
            control.draw();
        }
        control.draw();
        let initial = chest_seed(&live, guid);
        let before = live.area.st.loot.as_ref().unwrap().items.len();
        operate(&mut live, 0, guid);
        let rolled = chest_seed(&live, guid);
        assert_ne!(rolled, initial);
        let loot = live.area.st.loot.as_ref().unwrap();
        let drops = &loot.items[before..];
        assert!(!drops.is_empty(), "chest {guid}, spark {spark}");
        if spark {
            assert!(drops.iter().any(|ground| (4..=9).contains(&ground.item.quality)), "no magic item from chest {guid}");
        }
        let ids: Vec<_> = drops.iter().map(|ground| ground.item.guid).collect();
        let mut sent = peers.map(|peer| messages(&mut live, peer));

        // A second use before the room update must see the chest already operating.
        operate(&mut live, 1, guid);
        operate(&mut live, 0, guid);
        let world = &live.act_slot(1).world;
        let object = world.object(guid).unwrap();
        assert_eq!((object.mode, object.targetable), (1, false));
        assert_eq!(world.population.control.read(), control);
        assert_eq!(chest_seed(&live, guid), rolled);
        assert!(!world.object_requests.iter().any(|r| matches!(r, ObjectRequest::ChestDrops { .. })));
        let loot = live.area.st.loot.as_mut().unwrap();
        assert_eq!(loot.items.len(), before + ids.len());
        let quantity = |item: &crate::item::generate::Item| item.stat(stat::QUANTITY);
        assert_eq!(loot.inventory(0).items.iter().find(|i| i.guid == key).map(quantity), remaining);
        assert_eq!(loot.inventory(1).items.iter().find(|i| i.guid == spare).map(quantity), Some(1));

        step(&mut live);
        for (client, peer) in peers.into_iter().enumerate() {
            let packets = &mut sent[client];
            let expected = (client == 0).then_some((1, u16::from(SOUND_UNLOCKED)));
            assert_eq!(chest_sounds(packets), expected.as_slice());
            let update = messages(&mut live, peer);
            assert_eq!(chest_sounds(&update), expected.as_slice());
            packets.extend(update);
            check_key_messages(packets, key, spare, remaining, client == 0);
            check_room_messages(packets, guid, live.area.st.loot.as_ref().unwrap(), &ids);
        }
    }
}
