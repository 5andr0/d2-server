use super::*;
use crate::{
    character::native_load::NativeTables,
    data_source::DataSource,
    item::{
        affix,
        drop::quality,
        drop_spot::open_area,
        ground::GroundItem,
        pickup::{NO_PARTY, Picker, Status, UNIT_ITEM, UNIT_PLAYER, Update},
        serialize::{self, action},
        socket::recharge_item,
    },
    monster::live::combat,
};
use d2_gs::{
    d2gs_messages::{ClientMessage, FrameLen, c2s, s2c, s2c_frame_len},
    item_commands::{ItemGuid, ItemStat, parse_item_stat},
    layout::item_stat_update::ItemStatUpdate,
};
use d2_items::{
    item_codec::{Stat, TablesData, layout_from_item},
    stream::{ItemForm, decode_item, encode_item},
};
use d2_tables::TxtSaveTables;

const OWNER: u32 = 42;
const CHARGES: u16 = (400 << 6) | 7;

fn check_moves(data: &Arc<LootData>, tables: &TxtSaveTables, saved: &SavedItem) {
    let save = native_save_with_tables(saved, tables);
    let mut loot = Loot::new(Arc::clone(data), 42);
    let join = load(&save, tables).unwrap().restore_player(&mut loot, 0, 0, OWNER).unwrap();
    let guid = loot.inventory(0).items[0].guid;

    // The identified client body has the same stored stats as the saved
    // model, including grouped values, but omits the seed and realm fields.
    let mut expected = layout_from_item(&saved.item, &TablesData(tables)).unwrap().complete.unwrap();
    let rest = expected.rest.as_mut().unwrap();
    rest.seed = None;
    rest.realm = None;
    let check = |packets: &[Vec<u8>], expected_action: u8, mode: u8, page: Option<u8>| {
        let [packet] = packets else { panic!("expected one item update, got {packets:?}") };
        let owned = matches!(expected_action, action::REMOVE_FROM_CONTAINER | action::EQUIP | action::UNEQUIP | action::UPDATE_STATS);
        let (actual, id, bits) = match ServerMessage::decode(packet).unwrap() {
            ServerMessage::ItemWorld(m) if !owned => (m.action, m.item_id, m.bits),
            ServerMessage::ItemOwned(m) if owned => {
                assert_eq!((m.owner_type, m.owner_id), (UNIT_PLAYER, OWNER));
                (m.action, m.item_id, m.bits)
            }
            other => panic!("unexpected item update {other:?}"),
        };
        assert_eq!((actual, id), (expected_action, guid));
        let item = decode_item(&bits, ItemForm::Client, tables).unwrap();
        assert!(item.trailing.is_empty());
        assert_eq!(item.pad_bits, 0);
        assert_eq!(encode_item(&item, tables).unwrap(), bits);
        assert_eq!((item.mode, item.stored.map(|p| p.page)), (mode, page));
        assert_eq!(item.complete.as_ref(), Some(&expected));
    };
    assert_eq!(join.len(), 1);
    check(&[join[0].encode()], action::PUT_IN_CONTAINER, mode::CONTAINER, Some(1));
    loot.inventory(0).upsert(guid, Update::UnitEx(action::UPDATE_STATS));
    check(&loot.updated_item_packets(0, OWNER), action::UPDATE_STATS, mode::CONTAINER, Some(1));
    loot.end_frame();
    let mut map = open_area(1, (0, 0), 32);
    let picker = Picker {
        guid: OWNER,
        pos: (10, 10),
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
    for to_cursor in [false, true] {
        loot.take_item_to_cursor(0, guid, false, false, false).unwrap();
        check(&loot.updated_item_packets(0, OWNER), action::REMOVE_FROM_CONTAINER, mode::CURSOR, Some(1));
        loot.end_frame();
        let drop = ClientMessage::DropItem(c2s::DropItem { item_id: guid }).encode();
        let mut game = crate::egress::frame::Game { frame: 1, clients: vec![Default::default()], ..Default::default() };
        assert_eq!(loot.drop_cursor_item(&mut map, 0, OWNER, picker.pos, picker.room, &mut game, &drop), Status::Ok);
        check(&loot.init_packets(0, &[1]), action::DROPPED_TO_GROUND, mode::GROUND, None);
        loot.end_frame();
        loot.clear_update_data();
        check(&loot.init_packets(1, &[1]), action::ON_GROUND, mode::GROUND, None);
        assert_eq!(loot.interact(&mut map, 0, &picker, u32::from(UNIT_ITEM), guid, to_cursor, &|_, _, _| false), Status::Ok);
        let removed = loot.remove_packets(&[1]);
        assert_eq!(removed.len(), 1);
        assert_eq!(
            ServerMessage::decode(&removed[0]).unwrap(),
            ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: UNIT_ITEM, unit_id: guid }),
        );
        if to_cursor {
            check(&loot.updated_item_packets(0, OWNER), action::PICKED_FROM_GROUND, mode::CURSOR, Some(0));
            let hand = native::snapshot(&data.tables, &loot.inventory(0).items[0]).unwrap();
            let rejoin = native_save_with_tables(&hand, tables);
            let mut fresh = Loot::new(Arc::clone(data), 42);
            let messages = load(&rejoin, tables).unwrap().restore_player(&mut fresh, 0, 0, OWNER).unwrap();
            assert_eq!(messages.len(), 1);
            check(&[messages[0].encode()], action::TO_CURSOR, mode::CURSOR, Some(0));
        } else if saved.item.code == *b"rin " {
            // An empty ring slot takes precedence over backpack placement.
            check(&loot.updated_item_packets(0, OWNER), action::EQUIP, mode::EQUIPMENT, Some(0));
            let loc = loot.inventory(0).items[0].body_loc;
            loot.end_frame();
            assert_eq!(loot.take_item_from_body_loc(0, loc, false), (true, false));
            check(&loot.updated_item_packets(0, OWNER), action::UNEQUIP, mode::CURSOR, Some(0));
        }
        if loot.inventory(0).hand_item().is_some() {
            loot.end_frame();
            let place = ClientMessage::ItemToBuffer(c2s::ItemToBuffer { item_id: guid, x: 0, y: 0, page: 0 }).encode();
            assert_eq!(loot.item_to_inventory(0, OWNER, picker.class_id, &place, false), Status::Ok);
        }
        check(&loot.updated_item_packets(0, OWNER), action::PUT_IN_CONTAINER, mode::CONTAINER, Some(1));
        loot.end_frame();
    }
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let after = native::snapshot(&data.tables, &loot.inventory(0).items[0]).unwrap();
    assert_eq!(after.item.ext, saved.item.ext);
}

fn check_unidentified_drop(data: &Arc<LootData>, tables: &TxtSaveTables, mut item: Item) {
    item.flags &= !flag::IDENTIFIED;
    item.mode = mode::GROUND;
    item.pos = (2, 2);
    item.page = PAGE_NONE;
    let mut loot = Loot::new(Arc::clone(data), 42);
    let mut map = open_area(1, (0, 0), 8);
    loot.put_on_ground(&mut map, GroundItem::new(item, Some(1)));
    let packets = loot.init_packets(0, &[1]);
    assert_eq!(packets.len(), 1);
    let ServerMessage::ItemWorld(world) = ServerMessage::decode(&packets[0]).unwrap() else { panic!("expected ground item") };
    assert_eq!(world.action, action::ADD_TO_GROUND);
    let decoded = decode_item(&world.bits, ItemForm::Client, tables).unwrap();
    assert_eq!(decoded.flags & flag::IDENTIFIED, 0);
    assert!(decoded.trailing.is_empty());
    assert_eq!(encode_item(&decoded, tables).unwrap(), world.bits);
    assert!(decoded.complete.unwrap().rest.unwrap().stats.is_none());
}

#[test]
fn native_live_stats_survive_join_drop_pickup_cursor_and_removal() {
    for path in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
    {
        eprintln!("checking native live items in {}", path.display());
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let native = NativeTables::read(&mut source).unwrap();
        let data = Arc::new(LootData::load(&mut source).unwrap());
        let tables = &data.tables;
        for (row, immunity, resistance) in [
            (426, 187, 43), (428, 189, 39), (429, 190, 41),
            (430, 191, 45), (431, 192, 36), (432, 193, 37),
        ] {
            let mut charm = make_item(tables, 1, b"cm3 ", mode::CONTAINER, 0, 0);
            charm.quality = quality::UNIQUE;
            charm.file_index = row;
            affix::apply_affix_stats(tables, &mut charm, 3, None);
            assert_eq!(affix::mod_total(&charm, immunity), 300);
            assert!(affix::mod_total(&charm, resistance) < 0);
            let saved = native::snapshot(tables, &charm).unwrap();
            check_moves(&data, native.save_tables(), &saved);
            check_unidentified_drop(&data, native.save_tables(), charm);
        }

        // A synthetic list isolates the endpoints of both field widths, a
        // shifted value, grouped followers and the two distinct mastery IDs.
        let ring = make_item(tables, 2, b"rin ", mode::CONTAINER, 0, 0);
        let mut saved = native::snapshot(tables, &ring).unwrap();
        saved.item.ext.as_mut().unwrap().lists[0] = [
            (7, 0, 85), (36, 0, -200), (39, 0, 311), (54, 0, 23), (55, 0, 401),
            (56, 0, 30), (187, 0, 1023), (204, u32::from(CHARGES), 0x1403),
            (212, 0, 11), (213, 0, 22), (366, 0, 5),
        ].map(|(id, param, value)| Stat { id, param, value }).into();
        check_moves(&data, native.save_tables(), &saved);

        // A 16-bit state layer is not necessarily a legal item parameter.
        // Check the two envelope paths and the native writeback together.
        for (id, param, fits) in [(107, 511, true), (107, 512, false), (212, 0x1234, false), (54, 1, false)] {
            let mut item = ring.clone();
            let mut list = affix::ModList { flags: 0x40, ..Default::default() };
            list.set(id, param, 1);
            item.mods.push(list);
            let world = serialize::item_message(tables, &item, action::PUT_IN_CONTAINER, 0);
            let owned = serialize::item_unit_message(tables, &item, action::UPDATE_STATS, 0, (UNIT_PLAYER, OWNER));
            let model = native::snapshot(tables, &item).unwrap();
            assert_eq!(world.is_some(), fits, "world stat {id} layer {param}");
            assert_eq!(owned.is_some(), fits, "owned stat {id} layer {param}");
            assert_eq!(record(&model, native.save_tables()).is_ok(), fits, "save stat {id} layer {param}");
        }
    }
}

#[test]
fn native_live_stats_charge_update_uses_the_full_layer_in_both_writers() {
    let loot = loot();
    let guid = 0x1234_5678;
    let mut item = make_item(&loot.data.tables, guid, b"rin ", mode::CONTAINER, 0, 0);
    let mut list = affix::ModList { flags: 0x40, ..Default::default() };
    list.set(204, u32::from(CHARGES), 0x1403);
    item.mods.push(list);
    let mut direct = Vec::new();
    recharge_item(&mut item, &mut direct);
    let [block] = direct.as_slice() else { panic!("expected one recharge") };
    assert_eq!(*block, combat::update_item_stats(guid, true, 204, 0x1414, u32::from(CHARGES)));
    let FrameLen::Complete(size) = s2c_frame_len(block) else { panic!("incomplete update") };
    let (frame, padding) = block.split_at(size);
    assert!(padding.iter().all(|&b| b == 0));
    let ServerMessage::ItemStats(message) = ServerMessage::decode(frame).unwrap() else { panic!("expected item stats") };
    let update = ItemStatUpdate::decode(&message.data).unwrap();
    assert!(update.equipped);
    assert_eq!(update.layer.word, Some(CHARGES));
    assert_eq!(update.encode(), message.data);
    assert_eq!(parse_item_stat(frame), Some(ItemStat { item: ItemGuid(guid), stat: 204, value: 0x1414, layer: CHARGES }));
}
