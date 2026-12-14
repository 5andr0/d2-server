//! Saved arm requirements and primary weapon selection across joins.

use super::{LiveWorld, NAME, carried, header_only, test_data};
use crate::{
    character::{CharacterAdmission, PreparedCharacterTables},
    data_source::{DataRoot, DataSource},
    egress::frame::STATE_IN_GAME,
    item::{
        equip::{Wearer, body},
        generate::{Item, PAGE_NONE, flag, mode, stat},
        ground::{Loot, LootData},
        pickup::PAGE_INVENTORY,
        stats::equipped_weapon,
    },
    multi_peer::{ConnectionId, Peer, PeerIdentity},
    save_transfer::UploadGameSpec,
};
use std::{num::NonZeroU32, sync::Arc};

fn worn(loot: &mut Loot, code: [u8; 4], loc: u8) -> Item {
    let mut item = carried(loot, code, mode::EQUIPMENT, PAGE_NONE, (i32::from(loc), 0));
    item.body_loc = loc;
    item
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn saved_arm_checks_affix_level_before_owner_and_observer_equips() {
    use d2_gs::d2gs_messages::ServerMessage;
    use d2_items::items::{ItemAction, decode_item_packet};
    use d2_save::item_save::read_item_list;

    let data = test_data();
    let (mut original, peer, _, admission) = super::created_amazon_session(&data);
    let mut player = admission.live_player(NonZeroU32::new(1).unwrap()).unwrap();
    player.created = false;
    let loot = original.area.st.loot.as_mut().unwrap();
    let mut knife = worn(loot, *b"tkf ", body::RIGHT_ARM);
    knife.flags |= flag::IDENTIFIED;
    knife.quality = crate::item::drop::quality::MAGIC;
    knife.prefixes[0] = (loot.data.tables.affix.prefix_start + 593) as u16;
    let required = loot.data.tables.affix.magic_line(knife.prefixes[0]).unwrap().level_req();
    assert_eq!(required, 12);
    loot.inventory(0).items = vec![knife];
    let mut list = loot.carried_item_list(0);
    let tables = Arc::clone(&loot.data);
    drop(original);

    // Load once below the requirement, then reload the disabled item on either
    // side of the threshold. Only the initial owner update carries RELOAD.
    for (level, was_disabled) in [(required - 1, false), (required - 1, true), (required, true)] {
        let disabled = level < required;
        let records = read_item_list(&list, &mut 0, tables.item_save.as_ref().unwrap()).unwrap();
        assert_eq!(records[0].flags & flag::DISABLED != 0, was_disabled);
        player.items = Some((records, list));
        player.client.level = u16::from(level);
        let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();
        let owner = std::cell::RefCell::new(Vec::new());
        world.admit(peer, player.client.clone(), &player, &[], None, &|_, messages, _| {
            owner.borrow_mut().extend(messages.iter().filter(|m| matches!(m, ServerMessage::ItemOwned(_))).map(|m| m.encode()));
            Ok(())
        }).unwrap();
        let loot = world.area.st.loot.as_ref().unwrap();
        let inv = &loot.inventories[0];
        assert_eq!(inv.items.len(), 1);
        let arm = &inv.items[0];
        assert_eq!(arm.body_loc, body::RIGHT_ARM);
        assert_eq!(arm.flags & flag::DISABLED != 0, disabled);
        assert_eq!(inv.primary_weapon, (!disabled).then_some(arm.guid));
        for (packets, reload) in [(owner.into_inner(), true), (loot.all_items_for_observer(0, player.client.guid), false)] {
            assert_eq!(packets.len(), 1);
            let (equip, _) = decode_item_packet(&packets[0]).unwrap().unwrap();
            assert_eq!(equip.action, ItemAction::Equip);
            let flags = equip.item.flags.unwrap().0;
            assert_eq!(flags & flag::DISABLED != 0, disabled);
            assert_eq!(flags & flag::RELOAD != 0, reload);
        }
        list = world.area.st.loot.as_mut().unwrap().carried_item_list(0);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn live_rejoin_keeps_either_primary_arm_on_both_weapon_sets() {
    let data = test_data();
    let mut archives = DataSource::open_legacy(&data, true).unwrap();
    let tables = PreparedCharacterTables::read(&mut archives).unwrap();
    let spec = UploadGameSpec { char_name: NAME, expansion: true, hardcore: false, difficulty: 0, ladder: false, is_bnet: false };
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let id = NonZeroU32::new(1).unwrap();
    let join = |bytes: &[u8]| {
        let mut admission = CharacterAdmission::from_network_save(bytes, &spec, &tables).unwrap().unwrap();
        admission.load_for_peer(id).unwrap();
        let player = admission.live_player(id).unwrap();
        let mut world = LiveWorld::create(&DataRoot::legacy(&data), &player, 1).unwrap();
        world.admit(peer, player.client.clone(), &player, &[], None, &|_, _, _| Ok(())).unwrap();
        world.game.clients[0].connection_state = STATE_IN_GAME;
        (world, admission)
    };
    let wearer = Wearer { class_id: 4, level: 1, strength: 30, dexterity: 20, weapon_req_percent: 0, expansion: true };
    let (mut world, mut admission) = join(&header_only(NAME, 4));
    for swapped in [false, true] {
        for primary in [body::LEFT_ARM, body::RIGHT_ARM] {
            let loot = world.area.st.loot.as_mut().unwrap();
            let mut axe = carried(loot, *b"hax ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
            axe.flags |= flag::SOCKETED;
            axe.set(stat::ITEM_NUMSOCKETS, 1);
            axe.socketed.push(carried(loot, *b"gcr ", mode::SOCKETED, PAGE_NONE, (0, 0)));
            let sword = carried(loot, *b"ssd ", mode::CONTAINER, PAGE_INVENTORY, (2, 0));
            let (axe_id, sword_id) = (axe.guid, sword.guid);
            let inv = loot.inventory(0);
            inv.items = vec![axe, sword];
            inv.primary_weapon = None;
            inv.hands.weapon_swapped = swapped;
            let mut arms = [(axe_id, body::LEFT_ARM, *b"hax "), (sword_id, body::RIGHT_ARM, *b"ssd ")];
            if primary == body::RIGHT_ARM {
                arms.reverse();
            }
            for (guid, slot, _) in arms {
                assert!(loot.equip_stored_item(0, guid, slot, &wearer));
            }
            loot.finish_item_updates();

            // Put the secondary first in the carried list and interleave both sets with other roots.
            let key = carried(loot, *b"key ", mode::CONTAINER, PAGE_INVENTORY, (3, 0));
            let shield = worn(loot, *b"buc ", body::SWAP_LEFT);
            let potion = carried(loot, *b"hp1 ", mode::BELT, PAGE_NONE, (0, 0));
            let club = worn(loot, *b"clb ", body::SWAP_RIGHT);
            let cursor = carried(loot, *b"isc ", mode::CURSOR, PAGE_NONE, (0, 0));
            let cap = worn(loot, *b"cap ", 1);
            let inv = loot.inventory(0);
            assert_eq!(inv.primary_weapon, Some(arms[0].0));
            let second = inv.items.pop().unwrap();
            let first = inv.items.pop().unwrap();
            inv.items = vec![key, second, shield, potion, first, club, cursor, cap];

            let save = world.save_state(peer);
            let list = save.carried.as_ref().unwrap().0.clone();
            admission.set_live_save(save);
            let bytes = admission.network_save().unwrap().unwrap();
            assert_eq!(bytes[0x10], u8::from(swapped));
            let (range, records) = tables.player_items(&bytes).unwrap();
            assert_eq!(&list[..4], b"JM\x08\x00");
            assert_eq!(list, bytes[range.clone()]);
            let order: Vec<_> = records.iter().map(|r| (r.code, r.body_loc as u8)).collect();
            let mut expected = vec![(*b"key ", 0), (*b"buc ", 12), (*b"hp1 ", 0), (*b"clb ", 11), (*b"cap ", 1)];
            for (_, slot, code) in arms {
                expected.push((code, slot));
                if slot == body::LEFT_ARM {
                    expected.push((*b"gcr ", 0));
                }
            }
            expected.push((*b"isc ", 0));
            assert_eq!(order, expected);
            for record in records.iter().filter(|r| r.body_loc != 0) {
                assert_eq!((record.x, record.y), (record.body_loc, 0), "body cell for {:?}", record.code);
            }
            drop(world);
            (world, admission) = join(&bytes);
            let loot = world.area.st.loot.as_ref().unwrap();
            let inv = &loot.inventories[0];
            assert_eq!(inv.hands.weapon_swapped, swapped);
            assert_eq!(inv.items.len(), 8);
            let weapon = equipped_weapon(&loot.data.tables, &inv.items, inv.primary_weapon).unwrap();
            assert_eq!((weapon.code.to_le_bytes(), weapon.body_loc), (arms[0].2, primary));
            let axe = inv.items.iter().find(|i| i.body_loc == body::LEFT_ARM).unwrap();
            assert_eq!(axe.socketed[0].code.to_le_bytes(), *b"gcr ");
            assert_eq!(world.save_state(peer).carried.unwrap().0, bytes[range]);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn only_a_matching_active_weapon_overrides_right_before_left() {
    let mut archives = DataSource::open_legacy(&test_data(), true).unwrap();
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let mut loot = Loot::new(Arc::clone(&data), 1);
    let left = worn(&mut loot, *b"ssd ", body::LEFT_ARM);
    let right = worn(&mut loot, *b"buc ", body::RIGHT_ARM);
    let swap = worn(&mut loot, *b"hax ", body::SWAP_RIGHT);
    let (weapon, shield, alternate) = (left.guid, right.guid, swap.guid);
    loot.inventory(0).items = vec![left, swap, right];
    for primary in [None, Some(u32::MAX), Some(shield), Some(alternate), Some(weapon)] {
        loot.inventory(0).primary_weapon = primary;
        let list = loot.carried_item_list(0);
        let records = d2_save::item_save::read_item_list(&list, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
        let slots: Vec<_> = records.iter().map(|r| r.body_loc).collect();
        assert_eq!(slots, if primary == Some(weapon) { [11, 5, 4] } else { [11, 4, 5] });
    }
}
