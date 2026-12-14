//! Test cursor drops, trade inventory restoration, failed placements and unresolved runewords.

use std::{path::PathBuf, sync::Arc};

use d2_items::item_codec::{
    Extended, Item as SavedItem, MODE_BELT, MODE_GROUND, MODE_SOCKETED, MODE_STORED, NormalData, Quality,
};

use d2_gs::d2gs_messages::{ServerMessage, s2c};

use super::{
    generate::{self, Item, flag, mode},
    serialize::action,
    ground::{Loot, LootData},
    pickup::PAGE_INVENTORY,
    stack::clear_spell_icon,
};
use crate::egress::frame::Game;
use crate::npc::store;

fn loot_data() -> Arc<LootData> {
    let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    Arc::new(LootData::load(&mut archives).unwrap())
}

fn create(loot: &mut Loot, data: &LootData, code: &[u8; 4]) -> Item {
    let t = &data.tables;
    let class = t.class_from_code(u32::from_le_bytes(*code)).expect("item code");
    store::create_from_template(loot, t, &store::template_context(class, 2, 1, true, 0, 0)).expect("created")
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn drop_item_from_player_clears_cursor_flags_then_drops_the_cursor_item() {
    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 20);
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 1000);
    let staff = create(&mut loot, &data, b"msf ");
    let mut scroll = create(&mut loot, &data, b"isc ");
    scroll.mode = mode::CONTAINER;
    scroll.page = PAGE_INVENTORY;
    scroll.flags |= flag::CURSOR;
    let (staff_guid, scroll_guid) = (staff.guid, scroll.guid);
    loot.inventory(0).items.extend([staff, scroll]);

    // An item not on the cursor stays, but the cursor flags are cleared first.
    let mut game = Game { frame: 50, clients: vec![Default::default()], ..Default::default() };
    loot.drop_item_from_player(&mut map, 0, 1, (10, 10), Some(1), &mut game, scroll_guid);
    let inventory = loot.inventory(0);
    assert_eq!(inventory.direct, vec![clear_spell_icon(scroll_guid)]);
    assert!(inventory.items.iter().all(|item| item.flags & flag::CURSOR == 0));
    assert_eq!(inventory.items.len(), 2);
    assert!(loot.items.is_empty());

    // Attribute the nearby cursor drop to the player.
    loot.inventory(0).direct.clear();
    loot.inventory(0).items.iter_mut().find(|item| item.guid == scroll_guid).unwrap().flags |= flag::CURSOR;
    loot.drop_item_from_player(&mut map, 0, 1, (10, 10), Some(1), &mut game, staff_guid);
    let inventory = loot.inventory(0);
    assert_eq!(inventory.direct, vec![clear_spell_icon(scroll_guid)]);
    assert!(inventory.items.iter().all(|item| item.guid != staff_guid));
    let on_ground = loot.items.iter().find(|ground| ground.item.guid == staff_guid).expect("the staff is on the ground");
    assert_eq!(on_ground.item.mode, mode::GROUND);
    assert_eq!(loot.quest_item_events.len(), 1);
    assert_eq!((loot.quest_item_events[0].client, loot.quest_item_events[0].picked_up), (Some(0), false));
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn dropping_a_cube_reports_each_items_previous_page_before_placement() {
    use super::{cube::PAGE_CUBE, pickup::Status};
    use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage};
    use d2_items::items::{InvPage, ItemAction, ItemLocation, decode_item_packet};

    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 20);
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 1000);
    loot.inventory(0).class_id = Some(0);
    let mut cube = create(&mut loot, &data, b"box ");
    let cube_guid = cube.guid;
    cube.mode = mode::CONTAINER;
    cube.page = PAGE_INVENTORY;
    cube.pos = (0, 0);
    loot.inventory(0).items.push(cube);
    let mut contents = Vec::new();
    for (x, page, expected) in [(0, PAGE_INVENTORY, InvPage::Inventory), (1, StoragePage::Stash as u8, InvPage::Stash)] {
        let mut gem = create(&mut loot, &data, b"gcr ");
        let guid = gem.guid;
        gem.mode = mode::CONTAINER;
        gem.page = page;
        gem.pos = (4, 0);
        loot.inventory(0).items.push(gem);
        loot.take_item_to_cursor(0, guid, true, false, false).unwrap();
        loot.end_frame();
        let place = ItemCommand::PlaceCursorItem {
            item: ItemGuid(guid), cell: GridCell { x, y: 1 }, page: StoragePage::Cube,
        }.encode();
        assert_eq!(loot.item_to_inventory(0, 1, 0, &place, true), Status::Ok);
        loot.end_frame();
        contents.push((guid, x, page, expected));
    }

    loot.take_item_to_cursor(0, cube_guid, false, false, false).unwrap();
    loot.end_frame();
    let mut game = Game { frame: 50, clients: vec![Default::default()], ..Default::default() };
    loot.drop_item_from_player(&mut map, 0, 1, (10, 10), Some(1), &mut game, cube_guid);
    assert_eq!(loot.items[loot.find(cube_guid).unwrap()].item.previous_page, PAGE_CUBE);
    let inv = loot.inventory(0);
    assert_eq!(inv.direct.len(), contents.len());
    for (packet, (guid, x, page, expected)) in inv.direct.iter().zip(contents) {
        let (removed, _) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, guid));
        assert_ne!(removed.item.flags.unwrap().0 & flag::REMOVED, 0);
        let Some(ItemLocation::Stored { x: cell, y: 1, page: source, .. }) = removed.item.location else { panic!("cube cell") };
        assert_eq!((u32::from(cell), source), (x, Some(expected)));
        let placed = inv.items.iter().find(|i| i.guid == guid).unwrap();
        assert_eq!((placed.mode, placed.page, placed.previous_page), (mode::CONTAINER, PAGE_INVENTORY, page));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn cube_drop_keeps_pending_container_moves_in_order_through_spill_and_pickup() {
    use super::{cube::PAGE_CUBE, pickup::{Status, UNIT_ITEM}};
    use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage};
    use d2_items::items::{ItemAction::{GroundToCursor, PutInContainer, RemoveFromContainer}, ItemMode, decode_item_packet};
    use d2_save::item_save::read_item_list;

    let data = loot_data();
    let tables = data.item_save.as_ref().unwrap();
    let mut writer = Loot::new(Arc::clone(&data), 21);
    // Nine caps and the cube fill the backpack. Only the cube's four cells can reopen.
    for slot in 0..10 {
        let mut item = create(&mut writer, &data, if slot == 9 { b"box " } else { b"cap " });
        item.mode = mode::CONTAINER;
        item.page = PAGE_INVENTORY;
        item.pos = (slot % 5 * 2, slot / 5 * 2);
        writer.inventory(0).items.push(item);
    }
    let backpack = read_item_list(&writer.carried_item_list(0), &mut 0, tables).unwrap();
    for (count, reclaim) in [(3, false), (4, false), (5, true)] {
        let mut records = backpack.clone();
        // The last gem goes into the first cube cell but follows the saved gems in list order.
        for cell in (0..count).rev() {
            let gem = compact(b"gcr ", MODE_STORED, 2 - cell / 4, cell % 4);
            records.push(SavedItem { page: u32::from(PAGE_CUBE) + 1, ..gem });
        }
        records.push(compact(b"gcb ", u32::from(mode::CURSOR), 0, 0));
        let mut loot = Loot::new(Arc::clone(&data), 22);
        loot.inventory(0).class_id = Some(0);
        loot.inventory(0).expansion = true;
        let loaded = loot.restore_loaded(0, &records, 0, 1);
        assert_eq!(loaded.len(), records.len());
        let cube = loaded[9].guid;
        let gems: Vec<_> = loaded[10..].iter().map(|r| r.guid).collect();
        let last = *gems.last().unwrap();
        loot.end_frame();
        let mut map = super::drop_spot::open_area(1, (0, 0), 32);
        let mut game = Game { frame: 50, clients: vec![Default::default()], ..Default::default() };
        let place = ItemCommand::PlaceCursorItem {
            item: ItemGuid(last), cell: GridCell { x: 0, y: 0 }, page: StoragePage::Cube,
        }.encode();
        assert_eq!(loot.item_to_inventory(0, 1, 0, &place, true), Status::Ok);
        let take = ItemCommand::PickUpStoredItem { item: ItemGuid(cube) }.encode();
        assert_eq!(loot.pick_up_to_cursor(0, &take, |loot, guid| loot.move_permission(0, guid)), Status::Ok);
        let drop = ItemCommand::DropCursorItem { item: ItemGuid(cube) }.encode();
        assert_eq!(loot.drop_cursor_item(&mut map, 0, 1, (10, 10), Some(1), &mut game, &drop), Status::Ok);
        let decode = |packet: &Vec<u8>| {
            let (msg, _) = decode_item_packet(packet).unwrap().unwrap();
            (msg.item_id, msg.action, msg.item.mode.unwrap())
        };
        let inv = loot.inventory(0);
        let removals: Vec<_> = inv.direct.iter().map(decode).collect();
        assert_eq!(removals, gems.iter().map(|&g| (g, RemoveFromContainer, ItemMode::Stored)).collect::<Vec<_>>());
        assert_eq!(inv.items[9..].iter().map(|i| i.guid).collect::<Vec<_>>(), gems[..4]);
        assert!(inv.hand_item().is_none());
        assert_eq!(loot.quest_item_events.len(), 1);
        assert_eq!((loot.quest_item_events[0].guid, loot.quest_item_events[0].client), (cube, Some(0)));
        assert_eq!(loot.items.iter().map(|g| g.item.guid).collect::<Vec<_>>(), [&[cube][..], &gems[4..]].concat());
        for (index, ground) in loot.items.iter().enumerate() {
            assert!(loot.items[..index].iter().all(|other| other.item.pos != ground.item.pos));
        }
        let first = if reclaim {
            let mut picker = super::pickup_tests::picker();
            picker.pos = loot.items[loot.find(last).unwrap()].item.pos;
            assert_eq!(loot.interact(&mut map, 0, &picker, u32::from(UNIT_ITEM), last, true, &|_, _, _| false), Status::Ok);
            assert!(loot.find(last).is_none());
            (last, GroundToCursor, ItemMode::OnCursor)
        } else {
            (last, PutInContainer, if count >= 4 { ItemMode::OnGround } else { ItemMode::Stored })
        };
        let mut expected = vec![first, (cube, RemoveFromContainer, ItemMode::OnGround)];
        expected.extend(gems[..count.min(4) as usize].iter().map(|&g| (g, PutInContainer, ItemMode::Stored)));
        assert_eq!(loot.updated_item_packets(0, 1).iter().map(decode).collect::<Vec<_>>(), expected);
        loot.end_frame();
        let saved = read_item_list(&loot.carried_item_list(0), &mut 0, tables).unwrap();
        assert_eq!(saved.len(), 13 + usize::from(reclaim));
        assert!(saved.iter().all(|i| i.page <= 1 && i.code != *b"box "));
        assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    }
}

pub(super) fn compact(code: &[u8; 4], record_mode: u32, x: u32, y: u32) -> SavedItem {
    SavedItem {
        flags: flag::IDENTIFIED | (1 << 21),
        format: 101,
        mode: record_mode,
        ground: None,
        body_loc: 0,
        x,
        y,
        page: if record_mode == MODE_STORED { 1 } else { 0 },
        ear: None,
        code: *code,
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: None,
        socketed: Vec::new(),
    }
}

/// A two-socket Short Sword with the runeword flag and the runes `r1`, `r2` nested in it.
fn runeword_sword(r1: &[u8; 4], r2: &[u8; 4], x: u32) -> SavedItem {
    SavedItem {
        flags: flag::IDENTIFIED | flag::SOCKETED | flag::RUNEWORD,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x,
        y: 0,
        page: 1,
        ear: None,
        code: *b"ssd ",
        gold: None,
        quest_diff: None,
        name: None,
        realm: None,
        ext: Some(Extended {
            n_socketed: 2,
            seed: 0x1111_2222,
            ilvl: 25,
            quality: Quality::Normal(NormalData::default()),
            gfx: None,
            auto_affix: None,
            runeword: Some(2717),
            defense: None,
            max_dur: Some(24),
            cur_dur: Some(24),
            gold: None,
            quantity: None,
            sockets: Some(2),
            set_mask: None,
            lists: vec![Vec::new(), Vec::new()],
        }),
        socketed: vec![compact(r1, MODE_SOCKETED, 0, 0), compact(r2, MODE_SOCKETED, 0, 0)],
    }
}

/// Free unplaceable records with their fillers. Remove unresolved runewords with 0x9D action 5.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn save_restore_frees_unplaceable_records_and_unresolved_runewords() {
    const MODE_CURSOR: u32 = 4;
    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 30);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).expansion = true;
    loot.inventory(0).player_guid = 1;
    // The hand records come last, as the save writes them: a stored record placed after a hand
    // record would take the hand item off the player.
    let records = vec![
        compact(b"key ", MODE_BELT, 0, 0),
        compact(b"hp1 ", MODE_BELT, 1, 0),
        compact(b"hp1 ", MODE_BELT, 1, 0),
        compact(b"key ", MODE_STORED, 9, 3),
        compact(b"key ", MODE_STORED, 10, 0),
        compact(b"gcr ", MODE_SOCKETED, 0, 0),
        compact(b"key ", MODE_GROUND, 0, 0),
        runeword_sword(b"r03 ", b"r01 ", 0),
        runeword_sword(b"r01 ", b"r01 ", 2),
        compact(b"key ", MODE_CURSOR, 0, 0),
        compact(b"tsc ", MODE_CURSOR, 0, 0),
    ];
    loot.restore_carried(0, &records, 0);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let inventory = loot.inventory(0);
    let code = |c: &[u8; 4]| u32::from_le_bytes(*c);
    let cursor: Vec<u32> = inventory.items.iter().filter(|i| i.mode == mode::CURSOR).map(|i| i.code).collect();
    assert_eq!(cursor, vec![code(b"tsc ")], "the later cursor record holds the hand");
    let belt: Vec<(u32, i32)> = inventory.items.iter().filter(|i| i.mode == mode::BELT).map(|i| (i.code, i.pos.0)).collect();
    assert_eq!(belt, vec![(code(b"hp1 "), 1)], "a key is not beltable, the second potion finds its slot taken");
    let stored: Vec<(u32, (i32, i32))> = inventory.items.iter().filter(|i| i.mode == mode::CONTAINER).map(|i| (i.code, i.pos)).collect();
    assert_eq!(stored, vec![(code(b"key "), (9, 3)), (code(b"ssd "), (0, 0))], "outside the grid, on the ground and the broken word are gone");
    let steel = inventory.items.iter().find(|i| i.code == code(b"ssd ")).unwrap();
    assert_eq!(steel.socketed.len(), 2);
    assert!(inventory.items.iter().all(|i| i.socketed.iter().all(|f| f.code != code(b"gcr "))), "the freed filler is attached nowhere");
    let removed: Vec<&Vec<u8>> = inventory.direct.iter().filter(|p| p[0] == 0x9D && p[1] == 5).collect();
    assert_eq!(removed.len(), 1, "{:02x?}", inventory.direct);
    // The replaced hand item is no longer the player's but keeps its update-list entry.
    assert_eq!(inventory.removed.iter().map(|i| (i.code, i.mode)).collect::<Vec<_>>(), vec![(code(b"key "), mode::CURSOR)]);
    let replaced = inventory.removed[0].guid;
    let updated: Vec<u32> = inventory.updates.iter().map(|&(g, _)| g).collect();
    assert!(inventory.items.iter().all(|i| updated.contains(&i.guid)));
    assert_eq!(updated.len(), inventory.items.len() + 1, "only the replaced hand item has an update off the player");
    assert!(updated.contains(&replaced));
    // The first update pass sends both hand records to the cursor, the replaced one first.
    let hand = inventory.items.iter().find(|i| i.mode == mode::CURSOR).unwrap().guid;
    let to_cursor: Vec<u32> = loot
        .updated_item_messages(0, 1)
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::ItemWorld(item) if item.action == action::TO_CURSOR => Some(item.item_id),
            _ => None,
        })
        .collect();
    assert_eq!(to_cursor, vec![replaced, hand]);
    loot.end_frame();
    assert!(loot.inventory(0).removed.is_empty(), "the replaced item is gone after the pass");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trade_offer_marks_the_original_after_copying_its_flags() {
    use super::{cube::FLAG_MAGICAL, pickup::{InteractTarget, Status}};
    use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage};
    use d2_items::items::{ItemAction, decode_item_packet};

    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 40);
    for seat in [0, 1] {
        loot.inventory(seat).class_id = Some(0);
        loot.inventory(seat).interact_target = InteractTarget::Player;
    }
    let gem = create(&mut loot, &data, b"gcv ");
    let guid = gem.guid;
    loot.inventory(0).items.push(gem);
    let offer = ItemCommand::PlaceCursorItem {
        item: ItemGuid(guid), cell: GridCell { x: 0, y: 0 }, page: StoragePage::Trade,
    }.encode();
    let marked = |packet: &[u8], id| {
        let (put, _) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!((put.action, put.item_id), (ItemAction::PutInContainer, id));
        put.item.flags.unwrap().0 & FLAG_MAGICAL != 0
    };

    for reoffer in [false, true] {
        if reoffer {
            loot.take_item_to_cursor(0, guid, true, false, false).unwrap();
            loot.take_trade_clone(0, 1, guid);
            loot.end_frame();
        }
        assert_eq!(loot.item_to_inventory(0, 1, 0, &offer, true), Status::Ok);
        let mirror = loot.add_trade_clone(0, 1, guid).unwrap();
        assert!(marked(&loot.updated_item_packets(0, 1)[0], guid));
        assert_eq!(marked(&loot.updated_item_packets(1, 2)[0], mirror), reoffer);
        loot.end_frame();
    }
}

/// Restore trade backup items in save order with fresh IDs. Gold stays with the trade.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trade_restore_reloads_the_backup_stream_with_new_units() {
    const MODE_CURSOR: u32 = 4;
    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 40);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).expansion = true;
    loot.inventory(0).player_guid = 1;
    let records = vec![
        compact(b"key ", MODE_STORED, 4, 1),
        compact(b"hp1 ", MODE_BELT, 2, 0),
        runeword_sword(b"r03 ", b"r01 ", 0),
        compact(b"tsc ", MODE_CURSOR, 0, 0),
    ];
    loot.restore_carried(0, &records, 500);
    let place = |i: &Item| (i.code, i.mode, i.pos, i.socketed.iter().map(|f| f.code).collect::<Vec<_>>());
    let before: Vec<_> = loot.inventory(0).items.iter().map(place).collect();
    let before_guids: Vec<u32> = loot.inventory(0).items.iter().map(|i| i.guid).collect();
    assert_eq!(before.len(), 4);
    loot.inventory(0).updates.clear();
    loot.backup_trade_items(0);
    // The trade moves the key away and changes the gold.
    let key = loot.inventory(0).items.iter().position(|i| i.code == u32::from_le_bytes(*b"key ")).unwrap();
    loot.inventory(0).items.remove(key);
    loot.inventory(0).gold = 300;
    loot.restore_trade_items(0, 1);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let inventory = loot.inventory(0);
    let mut after: Vec<_> = inventory.items.iter().map(place).collect();
    let mut expected = before.clone();
    after.sort();
    expected.sort();
    assert_eq!(after, expected, "the backup's items in their places, the runeword with its runes");
    assert!(inventory.items.iter().all(|i| !before_guids.contains(&i.guid)), "new item units");
    let updated: Vec<u32> = inventory.updates.iter().map(|&(g, _)| g).collect();
    assert_eq!(updated, inventory.items.iter().map(|i| i.guid).collect::<Vec<_>>(), "the load's update list");
    assert_eq!(inventory.gold, 300, "the trade state resets the gold");
    assert!(inventory.items.iter().any(|i| i.mode == mode::CURSOR), "the hand item comes back last");
    assert_eq!(inventory.items.last().map(|i| i.mode), Some(mode::CURSOR));
}

/// A two-socket Short Sword without a runeword holding the records `children` saved after it.
fn socketed_sword(children: Vec<SavedItem>, x: u32) -> SavedItem {
    let mut sword = runeword_sword(b"r01 ", b"r01 ", x);
    sword.flags &= !flag::RUNEWORD;
    let ext = sword.ext.as_mut().unwrap();
    ext.runeword = None;
    ext.lists = vec![Vec::new()];
    ext.n_socketed = children.len() as u32;
    sword.socketed = children;
    sword
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn save_restore_accepts_new_roots_and_fillers_without_hiding_other_changes() {
    let data = loot_data();
    let mut created = Loot::new(Arc::clone(&data), 87);
    let sword = socketed_sword(vec![compact(b"gcr ", MODE_SOCKETED, 0, 0)], 0);
    created.restore_carried(0, &[sword, compact(b"tsc ", MODE_STORED, 3, 0)], 0);
    let items = &mut created.inventory(0).items;
    items[0].socketed[0].flags |= flag::NEW;
    items[1].flags |= flag::NEW;
    let list = created.carried_item_list(0);
    let tables = data.item_save.as_ref().unwrap();
    let records = d2_save::item_save::read_item_list(&list, &mut 0, tables).unwrap();
    assert_eq!(records[0].flags & flag::NEW, 0);
    assert_ne!(records[0].socketed[0].flags & flag::NEW, 0);
    assert_ne!(records[1].flags & flag::NEW, 0);

    let mut loaded = Loot::new(Arc::clone(&data), 88);
    let placed = loaded.restore_loaded(0, &records, 0, 1);
    assert!(loaded.restored_items_match(0, &placed, &records, &list));
    let reloaded = d2_save::item_save::read_item_list(&loaded.carried_item_list(0), &mut 0, tables).unwrap();
    let mut expected = records.clone();
    expected[0].socketed[0].flags &= !flag::NEW;
    expected[1].flags &= !flag::NEW;
    assert_eq!(reloaded, expected);

    loaded.inventory(0).items[0].socketed[0].flags ^= flag::IDENTIFIED;
    assert!(!loaded.restored_items_match(0, &placed, &records, &list));
    loaded.inventory(0).items[0].socketed[0].flags ^= flag::IDENTIFIED;
    loaded.inventory(0).items[1].pos.0 += 1;
    assert!(!loaded.restored_items_match(0, &placed, &records, &list));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn equipped_save_rejoins_at_the_body_cell_and_preserves_the_list_guard() {
    use d2_items::item_codec::MODE_EQUIP;
    use d2_items::items::{BodyLoc, ItemAction, ItemLocation, decode_item_packet};
    use d2_save::item_save::read_item_list;

    let data = loot_data();
    let tables = data.item_save.as_ref().unwrap();
    let mut writer = Loot::new(Arc::clone(&data), 87);
    let mut sword = socketed_sword(vec![compact(b"gcr ", MODE_SOCKETED, 0, 0)], 0);
    sword.mode = MODE_EQUIP;
    sword.body_loc = 4;
    sword.page = 0;
    writer.restore_carried(0, &[sword], 0);
    writer.end_frame();
    let canonical = writer.carried_item_list(0);
    let saved = read_item_list(&canonical, &mut 0, tables).unwrap();
    assert_eq!((saved[0].body_loc, saved[0].x, saved[0].y, saved[0].page), (4, 4, 0, 0));
    assert_eq!(saved[0].socketed.len(), 1);

    // Older saves can have zero or stale container coordinates and NEW on either record.
    let root = &mut writer.inventory(0).items[0];
    root.pos = (0, 0);
    root.flags |= flag::NEW;
    root.socketed[0].flags |= flag::NEW;
    let zero = writer.carried_item_list(0);
    writer.inventory(0).items[0].pos = (7, 2);
    let stale = writer.carried_item_list(0);
    for list in [&zero, &stale, &canonical] {
        let records = read_item_list(list, &mut 0, tables).unwrap();
        let mut loaded = Loot::new(Arc::clone(&data), 88);
        let placed = loaded.restore_loaded(0, &records, 0, 1);
        let packets = loaded.updated_item_packets(0, 1);
        let (equip, _) = decode_item_packet(&packets[0]).unwrap().unwrap();
        assert_eq!((equip.opcode, equip.action), (0x9D, ItemAction::Equip));
        assert_eq!(equip.item.location, Some(ItemLocation::Stored { body_loc: BodyLoc::RightArm, x: 4, y: 0, page: None }));
        loaded.end_frame();
        assert!(loaded.restored_items_match(0, &placed, &records, list));
        assert_eq!(loaded.carried_item_list(0), canonical);

        // The restored body cannot wield the sword. Only the root is disabled.
        loaded.load_corpse_items(0, 0, 2, &records, list, false).unwrap();
        loaded.end_frame();
        let body_list = loaded.corpse_item_list(2).unwrap();
        let body = read_item_list(&body_list, &mut 0, tables).unwrap();
        let mut expected = saved.clone();
        expected[0].flags |= flag::DISABLED;
        assert_eq!(body, expected);
        loaded.load_corpse_items(0, 0, 3, &body, &body_list, false).unwrap();
        loaded.end_frame();
        assert_eq!(loaded.corpse_item_list(3).unwrap(), body_list);

        loaded.inventory(0).items[0].pos = (0, 0);
        assert!(!loaded.restored_items_match(0, &placed, &records, list));
        loaded.inventory(0).items[0].pos = (4, 0);
        loaded.inventory(0).items[0].socketed[0].flags ^= flag::IDENTIFIED;
        assert!(!loaded.restored_items_match(0, &placed, &records, list));
    }

    // Equipment cannot retain a saved inventory page. Neither list may be rewritten.
    let root = &mut writer.inventory(0).items[0];
    root.pos = (0, 0);
    root.page = PAGE_INVENTORY;
    let list = writer.carried_item_list(0);
    let records = read_item_list(&list, &mut 0, tables).unwrap();
    let mut loaded = Loot::new(Arc::clone(&data), 90);
    let placed = loaded.restore_loaded(0, &records, 0, 1);
    loaded.end_frame();
    assert!(!loaded.restored_items_match(0, &placed, &records, &list));
    assert!(loaded.load_corpse_items(0, 0, 2, &records, &list, false).is_none());
    assert!(loaded.corpses.is_empty());
}

/// After a placed parent, each record uses its own mode. Discard children of freed parents. Trade
/// grid 2 lacks a partner (0x77 0x0C), grid 1 keeps the hand item and other pages remove it. Report
/// nested socket records beyond the list count.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn save_restore_places_parented_records_by_mode_and_trade_pages() {
    const MODE_CURSOR: u32 = 4;
    let data = loot_data();
    let code = |c: &[u8; 4]| u32::from_le_bytes(*c);
    let fresh = |seed| {
        let mut loot = Loot::new(Arc::clone(&data), seed);
        loot.inventory(0).class_id = Some(1);
        loot.inventory(0).expansion = true;
        loot.inventory(0).player_guid = 1;
        loot
    };
    let on_page = |record: SavedItem, page: u32| SavedItem { page, ..record };

    let mut loot = fresh(50);
    let records = vec![
        socketed_sword(vec![compact(b"key ", MODE_STORED, 4, 0), compact(b"gcr ", MODE_SOCKETED, 0, 0), compact(b"hp1 ", MODE_BELT, 3, 0)], 0),
        // Outside the 10-column grid: freed, and the stored record after it with it.
        socketed_sword(vec![compact(b"key ", MODE_STORED, 6, 0)], 10),
        on_page(compact(b"key ", MODE_STORED, 0, 0), 3),
        on_page(compact(b"key ", MODE_STORED, 0, 0), 2),
    ];
    let restored = loot.restore_carried(0, &records, 0);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let inventory = loot.inventory(0);
    let placed: Vec<(u32, u8, u8, (i32, i32))> = inventory.items.iter().map(|i| (i.code, i.mode, i.page, i.pos)).collect();
    assert_eq!(
        placed,
        vec![
            (code(b"ssd "), mode::CONTAINER, PAGE_INVENTORY, (0, 0)),
            (code(b"key "), mode::CONTAINER, PAGE_INVENTORY, (4, 0)),
            (code(b"hp1 "), mode::BELT, generate::PAGE_NONE, (3, 0)),
            (code(b"key "), mode::CONTAINER, 2, (0, 0)),
            (code(b"key "), mode::CONTAINER, 1, (0, 0)),
        ],
        "the freed sword and the key saved after it are gone"
    );
    let sword = &inventory.items[0];
    assert_eq!(sword.socketed.iter().map(|f| f.code).collect::<Vec<_>>(), vec![code(b"gcr ")]);
    assert_eq!(inventory.direct, vec![ServerMessage::TradeAction(s2c::TradeAction { action: 0x0C }).encode()]);
    // Stream indices: 0 sword, 1 key, 2 gem, 3 potion, 4 freed sword, 5 freed key, 6 and 7 the trade keys.
    let sources: Vec<(usize, Vec<usize>)> = restored.iter().map(|r| (r.record, r.socketed.clone())).collect();
    assert_eq!(sources, vec![(0, vec![2]), (1, vec![]), (3, vec![]), (6, vec![]), (7, vec![])]);
    assert_eq!(restored.iter().map(|r| r.guid).collect::<Vec<_>>(), inventory.items.iter().map(|i| i.guid).collect::<Vec<_>>());

    // Trade grid 1 keeps the hand item; the inventory page takes it off the player.
    for (page, kept) in [(2, true), (1, false)] {
        let mut loot = fresh(60);
        loot.restore_carried(0, &[compact(b"tsc ", MODE_CURSOR, 0, 0), on_page(compact(b"key ", MODE_STORED, 1, 0), page)], 0);
        let inventory = loot.inventory(0);
        assert_eq!(inventory.hand_item().is_some(), kept, "page {page}");
        assert_eq!(inventory.removed.len(), usize::from(!kept), "page {page}");
        assert_eq!(inventory.updates.len(), 2, "page {page}: both records keep their update");
    }

    // A socket record holding a record of its own: the list counts one record, the load reads
    // the sword and the gem, and the nested record is left unread.
    let mut loot = fresh(70);
    let mut gem = compact(b"gcr ", MODE_SOCKETED, 0, 0);
    gem.ext = records[0].ext.clone().map(|ext| d2_items::item_codec::Extended { n_socketed: 1, ..ext });
    gem.socketed = vec![compact(b"key ", MODE_STORED, 2, 0)];
    loot.restore_carried(0, &[socketed_sword(vec![gem], 0)], 0);
    assert_eq!(loot.inventory(0).items.len(), 1);
    assert_eq!(loot.unported.len(), 1, "{:?}", loot.unported);
}

/// Page fields 0, 6 and 7 each use an independent class-sized grid and retain their saved field.
/// Discard out-of-bounds items. Placed tomes update the owner's skill immediately (0x22).
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn save_restore_places_records_of_the_other_pages_in_grids_of_their_own() {
    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 80);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).expansion = true;
    loot.inventory(0).player_guid = 1;
    let on_page = |record: SavedItem, page: u32| SavedItem { page, ..record };
    let records = vec![
        on_page(compact(b"key ", MODE_STORED, 0, 0), 0),
        on_page(compact(b"key ", MODE_STORED, 0, 0), 6),
        on_page(compact(b"key ", MODE_STORED, 0, 0), 7),
        compact(b"key ", MODE_STORED, 0, 0),
        on_page(compact(b"key ", MODE_STORED, 1, 0), 0),
        // Past the class inventory's ten columns: freed.
        on_page(compact(b"key ", MODE_STORED, 10, 0), 6),
    ];
    let restored = loot.restore_carried(0, &records, 0);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let placed: Vec<(u8, u8, (i32, i32))> = loot.inventory(0).items.iter().map(|i| (i.mode, i.page, i.pos)).collect();
    assert_eq!(
        placed,
        vec![
            (mode::CONTAINER, 0xFF, (0, 0)),
            (mode::CONTAINER, 5, (0, 0)),
            (mode::CONTAINER, 6, (0, 0)),
            (mode::CONTAINER, PAGE_INVENTORY, (0, 0)),
            (mode::CONTAINER, 0xFF, (1, 0)),
        ]
    );
    assert_eq!(restored.iter().map(|r| r.record).collect::<Vec<_>>(), vec![0, 1, 2, 3, 4]);
    let list = loot.carried_item_list(0);
    let written = d2_save::item_save::read_item_list(&list, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    assert_eq!(written.iter().map(|r| r.page).collect::<Vec<_>>(), vec![0, 6, 7, 1, 0], "each record saves its page field");

    // A loaded tome adds its quantity to the owner's item skill with its 0x22 as it is placed.
    let mut loot = Loot::new(Arc::clone(&data), 81);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).expansion = true;
    let mut tome = create(&mut loot, &data, b"tbk ");
    tome.mode = mode::CONTAINER;
    tome.page = PAGE_INVENTORY;
    let record = crate::item::serialize::serialize_item_save(&data.tables, &tome).unwrap();
    let saved = d2_items::item_codec::read_item(&record, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    loot.restore_loaded(0, &[saved.clone()], 0, 7);
    let skills: Vec<&Vec<u8>> = loot.inventory(0).direct.iter().filter(|p| p[0] == 0x22).collect();
    assert_eq!(skills.len(), 1, "{:02x?}", loot.inventory(0).direct);
    assert_eq!(skills[0][3..7], 7u32.to_le_bytes(), "the 0x22 names the owner");
    // Without an owner to apply to, nothing is sent.
    let mut loot = Loot::new(Arc::clone(&data), 82);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).expansion = true;
    loot.restore_carried(0, &[saved.clone()], 0);
    assert!(loot.inventory(0).direct.iter().all(|p| p[0] != 0x22));

    // The trade restore of a tome: the carried tome resets the skill quantity (0x22 of 0), then
    // the reloaded tome adds its quantity back with its 0x22, both naming the owner.
    let mut loot = Loot::new(Arc::clone(&data), 83);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).expansion = true;
    loot.restore_loaded(0, &[saved], 0, 7);
    let loaded: Vec<Vec<u8>> = loot.inventory(0).direct.iter().filter(|p| p[0] == 0x22).cloned().collect();
    loot.inventory(0).direct.clear();
    loot.backup_trade_items(0);
    loot.restore_trade_items(0, 7);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let skills: Vec<&Vec<u8>> = loot.inventory(0).direct.iter().filter(|p| p[0] == 0x22).collect();
    assert_eq!(skills.len(), 2, "{:02x?}", loot.inventory(0).direct);
    assert!(skills.iter().all(|p| p[3..7] == 7u32.to_le_bytes()));
    let mut reset = loaded[0].clone();
    reset[9] = 0;
    assert_eq!(*skills[0], reset, "the reset sends the skill with quantity 0");
    assert_eq!(*skills[1], loaded[0], "the reload sends the loaded quantity again");
}

/// Moving a partner's offer into the grid also clears the recipient's hand.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn a_completed_trade_clears_the_receivers_cursor() {
    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 90);
    for client in [0, 1] {
        loot.inventory(client).class_id = Some(1);
        loot.inventory(client).expansion = true;
    }
    let mut offered = create(&mut loot, &data, b"key ");
    offered.mode = mode::CONTAINER;
    offered.page = super::trade::PAGE_TRADE_OWN;
    loot.inventory(0).items.push(offered);
    let mut held = create(&mut loot, &data, b"tsc ");
    held.mode = mode::CURSOR;
    let held_guid = held.guid;
    loot.inventory(1).items.push(held);
    assert!(loot.move_trade_offer(0, 1, 1, 2));
    let receiver = loot.inventory(1);
    assert!(receiver.hand_item().is_none(), "the hand item left the receiver");
    assert_eq!(receiver.removed.iter().map(|i| i.guid).collect::<Vec<_>>(), vec![held_guid]);
    assert_eq!(receiver.items.iter().map(|i| i.code).collect::<Vec<_>>(), vec![u32::from_le_bytes(*b"key ")]);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn trade_placement_clears_the_icon_and_grants_tome_charges_before_rebuild() {
    use super::stack::{set_skill_level, update_item_skill};

    let data = loot_data();
    let mut loot = Loot::new(Arc::clone(&data), 91);
    let mut key = create(&mut loot, &data, b"key ");
    key.mode = mode::CONTAINER;
    key.page = PAGE_INVENTORY;
    key.flags |= flag::CURSOR;
    let key_guid = key.guid;
    let receiver = loot.inventory(1);
    receiver.class_id = Some(1);
    receiver.expansion = true;
    // Exercise allocation on the first tome and accumulation on the second.
    receiver.skills.clear();
    receiver.items.push(key);
    for quantity in [3, 5] {
        let mut tome = create(&mut loot, &data, b"tbk ");
        tome.mode = mode::CONTAINER;
        tome.page = super::trade::PAGE_TRADE_OWN;
        tome.set(generate::stat::QUANTITY, quantity);
        loot.inventory(0).items.push(tome);
    }

    assert!(loot.move_trade_offer(0, 1, 17, 42));
    let receiver = loot.inventory(1);
    assert_eq!(receiver.items[0].flags & flag::CURSOR, 0);
    assert_eq!(receiver.skills, [(220, 8)]);
    let charges = |n| update_item_skill(0, 42, 220, n);
    assert_eq!(
        std::mem::take(&mut receiver.direct),
        [clear_spell_icon(key_guid), set_skill_level(0, 42, 220, 1, 0, 0), charges(3), charges(8)]
    );
    receiver.rebuild_book_scroll_skill_quantities(&data.tables, &data.skill_rules, 42, &mut Vec::new());
    assert_eq!(receiver.direct, [charges(0), charges(0), charges(3), charges(8)]);
    assert_eq!(receiver.skills, [(220, 8)]);
    assert_eq!(loot.inventory(0).direct[0], update_item_skill(0, 17, 220, 0));
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}
