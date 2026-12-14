use super::*;
use crate::{
    character::native_write::write_native,
    item::{
        pickup::{InteractTarget, NO_PARTY, Picker, Status, UNIT_ITEM},
        serialize::action,
    },
};
use d2_gs::d2gs_messages::{ClientMessage, c2s};
use d2_items::{
    d2r_item_codec::{F_CHRONICLE, F_CHRONICLE_COMPACT},
    item_codec::Quality,
    layout::d2r_item::{Chronicle, ChronicleCompact, ChronicleEntry},
};

fn tagged(tables: &ItemTables, tag: u8) -> SavedItem {
    let mut saved = tree(tables);
    saved.item.flags |= F_CHRONICLE | F_CHRONICLE_COMPACT;
    let ext = saved.item.ext.as_mut().unwrap();
    ext.seed = 0xfe00_0000 | u32::from(tag);
    ext.quality = Quality::Magic { prefix: 1501, suffix: 1602 };
    saved.d2r.chronicle = Some(Chronicle {
        source: 60001,
        entry: ChronicleEntry::ChronicleCompact(ChronicleCompact { recipient: 0x1234_5678_0000_0000 | u64::from(tag) }),
    });
    saved.d2r.realm = Some(vec![1, 2, 3, u32::from(tag)]);
    saved.socketed[0].d2r.realm = Some(vec![5, 6, 7, u32::from(tag)]);
    saved.socketed[0].d2r.stash_stack = Some(tag);
    saved
}

fn carried(loot: &mut Loot, client: usize) -> Vec<SavedItem> {
    let inv = loot.inventory(client);
    let items = native::ordered(&inv.items, inv.primary_weapon);
    inventory(&loot.data.tables, &items).unwrap()
}

// Check the returned bytes and a fresh placement, including the socket children.
fn rejoin(loot: &mut Loot, client: usize, save: &D2rSave, expected: &[SavedItem]) {
    let before = live_items(load(save, &Tables).unwrap().player);
    let items = carried(loot, client);
    assert_eq!(items, expected);
    let bytes = write_native(save, &before, &live_items(items), 0, &Tables).unwrap();
    let parsed = D2rSave::parse_native(&bytes, &Tables).unwrap();
    let loaded = load(&parsed, &Tables).unwrap();
    assert_eq!(loaded.player, expected);
    let mut fresh = Loot::new(Arc::clone(&loot.data), 93);
    loaded.restore_player(&mut fresh, 0, 0, 1).unwrap();
    assert_eq!(carried(&mut fresh, 0), expected);
}

#[test]
fn native_ground_transfer_waits_for_trade_rollback_and_survives_rejoin() {
    for to_cursor in [false, true] {
        let mut loot = loot();
        let mut dropped = tagged(&loot.data.tables, 3);
        let held = tagged(&loot.data.tables, 4);
        let source = native_save(&dropped);
        let target = native_save(&held);
        load(&source, &Tables).unwrap().restore_player(&mut loot, 0, 0, 1).unwrap();
        load(&target, &Tables).unwrap().restore_player(&mut loot, 1, 0, 2).unwrap();
        let guid = loot.inventory(0).items[0].guid;
        loot.take_item_to_cursor(0, guid, false, false, false).unwrap();
        let mut map = crate::item::drop_spot::open_area(1, (0, 0), 16);
        let drop = ClientMessage::DropItem(c2s::DropItem { item_id: guid }).encode();
        let mut game = crate::egress::frame::Game { frame: 1, clients: vec![Default::default()], ..Default::default() };
        assert_eq!(loot.drop_cursor_item(&mut map, 0, 1, (8, 8), Some(1), &mut game, &drop), Status::Ok);
        loot.end_frame();
        let picker = Picker {
            guid: 2,
            pos: loot.items[0].item.pos,
            room: Some(1),
            level: 99,
            class_id: 7,
            expansion: true,
            strength: 100,
            dexterity: 100,
            weapon_req_percent: 0,
            quest_record: vec![],
            world_busy: false,
            alive: true,
            party_id: NO_PARTY,
            party: vec![],
        };
        let mut pick = |loot: &mut Loot| {
            assert_eq!(loot.interact(&mut map, 1, &picker, u32::from(UNIT_ITEM), guid, to_cursor, &|_, _, _| false), Status::Ok);
        };
        loot.backup_trade_items(1);
        pick(&mut loot);
        assert_eq!(loot.items.len(), 1);
        assert_eq!(loot.items[0].item.guid, guid);
        assert!(loot.deleted.is_empty());
        loot.restore_trade_items(1, 2);
        loot.free_trade_items(1);
        loot.end_frame();
        rejoin(&mut loot, 1, &target, std::slice::from_ref(&held));

        pick(&mut loot);
        assert!(loot.items.is_empty());
        // A cursor pickup keeps the ground position until the owner update.
        let picked_pos = |loot: &mut Loot| loot.inventory(1).items.iter().find(|item| item.guid == guid).unwrap().pos;
        if to_cursor {
            assert_eq!(picked_pos(&mut loot), picker.pos);
        }
        let messages = loot.updated_item_messages(1, picker.guid);
        if to_cursor {
            assert!(messages.iter().any(|message| matches!(
                message,
                ServerMessage::ItemWorld(item) if item.item_id == guid && item.action == action::PICKED_FROM_GROUND
            )));
            assert_eq!(picked_pos(&mut loot), (0, 0));
        }
        loot.end_frame();
        rejoin(&mut loot, 0, &source, &[]);
        if to_cursor {
            dropped.item.mode = u32::from(mode::CURSOR);
            dropped.item.page = 0;
        } else {
            (dropped.item.x, dropped.item.y) = (9, 3);
        }
        rejoin(&mut loot, 1, &target, &[held, dropped]);
    }
}

#[test]
fn native_trade_rejoins_same_base_items_in_both_orders_without_exchanging_socket_data() {
    let mut loot = loot();
    let first = tagged(&loot.data.tables, 1);
    let mut second = tagged(&loot.data.tables, 2);
    let mut third = tagged(&loot.data.tables, 3);
    let mut fourth = tagged(&loot.data.tables, 4);
    // At each destination the incoming and retained items even share a seed.
    third.item.ext.as_mut().unwrap().seed = second.item.ext.as_ref().unwrap().seed;
    fourth.item.ext.as_mut().unwrap().seed = first.item.ext.as_ref().unwrap().seed;
    second.item.x = 1;
    third.item.x = 1;
    let mut left = native_save(&first);
    left.items.player = list(&[first.clone(), second.clone()], &Tables).unwrap();
    let mut right = native_save(&third);
    right.items.player = list(&[third.clone(), fourth.clone()], &Tables).unwrap();
    for (client, save) in [(0, &left), (1, &right)] {
        let bytes = save.encode_native(&Tables).unwrap();
        let parsed = D2rSave::parse_native(&bytes, &Tables).unwrap();
        load(&parsed, &Tables).unwrap().restore_player(&mut loot, client, 0, client as u32 + 1).unwrap();
    }

    for cancel in [true, false] {
        for seat in [0, 1] {
            loot.backup_trade_items(seat);
            loot.inventory(seat).interact_target = InteractTarget::Player;
        }
        for seat in [0, 1] {
            let guid = loot.inventory(seat).items[0].guid;
            loot.take_item_to_cursor(seat, guid, true, false, false).unwrap();
            let packet = ClientMessage::ItemToBuffer(c2s::ItemToBuffer { item_id: guid, x: 0, y: 0, page: 2 }).encode();
            assert_eq!(loot.item_to_inventory(seat, seat as u32 + 1, 7, &packet, true), Status::Ok);
            loot.add_trade_clone(seat, 1 - seat, guid).unwrap();
        }
        loot.end_frame();
        if cancel {
            loot.restore_trade_items(0, 1);
            loot.restore_trade_items(1, 2);
        } else {
            loot.can_items_be_traded(0, 1).unwrap();
            assert!(loot.move_trade_offer(0, 1, 1, 2));
            assert!(loot.move_trade_offer(1, 0, 2, 1));
        }
        loot.free_trade_items(0);
        loot.free_trade_items(1);
        loot.end_frame();
        if cancel {
            rejoin(&mut loot, 0, &left, &[first.clone(), second.clone()]);
            rejoin(&mut loot, 1, &right, &[third.clone(), fourth.clone()]);
        }
    }
    // The left backpack retains a ring at (1, 0), so (0, 0) touches two
    // walls and a neighbor. On the right, two-wall ties go to (9, 3).
    (third.item.x, third.item.y) = (0, 0);
    let mut incoming = first;
    (incoming.item.x, incoming.item.y) = (9, 3);
    rejoin(&mut loot, 0, &left, &[second, third]);
    rejoin(&mut loot, 1, &right, &[fourth, incoming]);
}
