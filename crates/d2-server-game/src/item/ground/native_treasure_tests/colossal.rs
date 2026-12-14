use super::*;
use crate::character::native_load::NativeTables;
use crate::item::{
    affix, equip,
    generate::{flag, mode},
    native::snapshot,
    pickup::{NO_PARTY, Picker, Status, UNIT_ITEM},
};
use d2_gs::d2gs_messages::ServerMessage;
use d2_items::{
    d2r_item_codec::{d2r_from_item, item_from_d2r},
    item_codec::{Quality, TablesData, layout_from_item},
    layout::d2r_item::{D2rItem, Params},
    stream::{ItemForm, decode_item},
};
use d2_tables::TxtSaveTables;

#[test]
fn installed_native_colossal_summit_jewels() {
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        let Some(paths) = std::env::var_os(variable) else { continue };
        for path in std::env::split_paths(&paths).filter(|path| !path.as_os_str().is_empty()) {
            eprintln!("checking Colossal Summit drops in {}", path.display());
            let mut source = DataSource::open_native_d2r(&path).unwrap();
            let native = NativeTables::read(&mut source).unwrap();
            let classes = ClassTables::read(&mut source).unwrap();
            let data = Arc::new(LootData::load(&mut source).unwrap());
            let game = LiveGame { difficulty: 2, expansion: true, multiplayer: true };
            for (id, expected) in [(745, [420, 423]), (746, [425, 421]), (747, [424, 422])] {
                let class = classes.rules(id, game).unwrap().class;
                let last = Victim {
                    class_id: class.id, level: i32::from(class.level[2]), monstats_flags: class.flags,
                    treasure: class.treasure, tc_quest_id: class.tc_quest_id, tc_quest_cp: class.tc_quest_cp,
                    ..victim(Normal)
                };
                assert_eq!(last.level, 110);
                for row in &last.treasure[..2] {
                    assert!(data.tcs.by_level(row[0] as u16, 0).is_none());
                }
                let tc = &data.tcs.classes[last.treasure[2][0] as usize];
                assert_eq!((tc.picks, tc.nodrop, tc.total_expansion, tc.entries.len()), (1, 0, 2, 2));
                for (pick, index) in expected.into_iter().enumerate() {
                    let entry = tc.entries[pick];
                    assert_eq!((entry.flags, entry.cumulative_expansion), (TC_UNIQUE, pick as i32));
                    assert_eq!(i32::from(entry.item_link_node_id), index);
                    for (players, magic_find) in [(1, 0), (8, 700)] {
                        let last = Victim { playercount: Some(players), ..last };
                        check_drop(&data, native.save_tables(), last, pick as u32, index, magic_find);
                    }
                }
            }
        }
    }
}

fn check_drop(data: &Arc<LootData>, tables: &TxtSaveTables, last: Victim, pick: u32, index: i32, magic_find: i32) {
    let players = last.playercount.unwrap();
    let game = DropGame { expansion: true, difficulty: 2, player_count: players, party_in_level: players, closed_non_ladder: false };
    let killer = Killer { is_player: true, magic_find, gold_bonus: 0, quest_record: None };
    let mut loot = Loot::new(Arc::clone(data), 42 + players as u32);
    let mut map = drop_spot::open_area(1, (0, 0), 100);
    // Both names are direct entries. The victim spends exactly one draw,
    // independently of the rolls on the new item's modifier seed.
    let mut seed = Seed::from_words(0, 2 + pick);
    let mut after = seed.clone();
    assert_eq!(after.draw_below(2), pick);
    let conditions = DropConditions { open_host: true, ..Default::default() };
    let drops = loot.decide_drops_with(&mut map, &game, &last, Some(&killer), &mut seed, conditions);
    assert_eq!(seed, after);
    assert_eq!(drops, [0]);
    let item = &loot.items[0].item;
    assert_eq!((item.code.to_le_bytes(), item.quality, item.file_index), (*b"cjw ", quality::UNIQUE, index));
    assert_eq!((item.item_level, item.flags & flag::IDENTIFIED), (110, 0));
    assert_ne!(loot.unique_spawn[index as usize / 32] & (1 << (index % 32)), 0);
    check_modifiers(item);

    // A named entry bypasses ordinary spawnability but still needs level 110.
    let mut probe = item.clone();
    for (level, requested) in [(109, index + 1), (110, 0)] {
        probe.item_level = level;
        let ctx = generate::drop_context(item.class_id, quality::UNIQUE, requested, 0, last.class_id, level, last.pos, true, 2);
        assert!(!affix::roll_unique(&data.tables, &mut probe, &ctx, None));
    }
    check_pickup(&mut loot, &mut map, tables);
}

fn check_pickup(loot: &mut Loot, map: &mut CollisionMap, tables: &TxtSaveTables) {
    let data = Arc::clone(&loot.data);
    let item = &loot.items[0].item;
    let index = item.file_index;
    let picker = Picker {
        guid: 12, pos: item.pos, room: loot.items[0].room, level: 75, class_id: 7, expansion: true,
        strength: 100, dexterity: 100, weapon_req_percent: 0, quest_record: vec![],
        world_busy: false, alive: true, party_id: NO_PARTY, party: vec![],
    };
    assert_eq!(equip::required_level(&data.tables, item, &[], &picker.wearer()), 75);
    let guid = item.guid;
    let ground = snapshot(&data.tables, item).unwrap();
    loot.set_native_inventory_owner(0, 7, 3).unwrap();
    let check_hidden = |packets: Vec<Vec<u8>>, expected_action| {
        let [packet] = packets.as_slice() else { panic!("expected one jewel message") };
        let ServerMessage::ItemWorld(world) = ServerMessage::decode(packet).unwrap() else { panic!("expected item") };
        assert_eq!((world.item_id, world.action), (guid, expected_action));
        let decoded = decode_item(&world.bits, ItemForm::Client, tables).unwrap();
        assert_eq!(decoded.flags & flag::IDENTIFIED, 0);
        let rest = decoded.complete.unwrap().rest.unwrap();
        assert_eq!((rest.ilvl, rest.quality), (110, quality::UNIQUE as u8));
        assert!(rest.stats.is_none());
    };
    check_hidden(loot.init_packets(0, &[1]), action::ADD_TO_GROUND);
    assert_eq!(loot.interact(map, 0, &picker, u32::from(UNIT_ITEM), guid, false, &|_, _, _| false), Status::Ok);
    assert!(loot.items.is_empty());
    check_hidden(loot.updated_item_packets(0, picker.guid), action::PUT_IN_CONTAINER);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let carried = &loot.inventory(0).items[0];
    assert_eq!((carried.guid, carried.mode), (guid, mode::CONTAINER));
    let saved = snapshot(&data.tables, carried).unwrap();
    assert_eq!(saved.item.ext, ground.item.ext);
    let ext = saved.item.ext.as_ref().unwrap();
    assert_eq!((ext.ilvl, &ext.quality), (110, &Quality::Unique(index as u32)));
    let record = d2r_from_item(&saved.item, &saved.d2r, saved.pad_bits, 105, tables).unwrap();
    let bytes = record.encode(tables).unwrap();
    let decoded = D2rItem::decode(&bytes, &Params { version: 105 }, tables).unwrap();
    assert_eq!(item_from_d2r(&decoded, tables).unwrap(), (saved.item.clone(), saved.d2r));

    // Once revealed, the live record must carry every saved modifier.
    let bits = serialize::serialize_item(&data.tables, carried, flag::IDENTIFIED).unwrap();
    let revealed = decode_item(&bits, ItemForm::Client, tables).unwrap();
    let mut expected = layout_from_item(&saved.item, &TablesData(tables)).unwrap().complete.unwrap();
    let rest = expected.rest.as_mut().unwrap();
    rest.seed = None;
    rest.realm = None;
    assert_eq!(revealed.complete, Some(expected));

    let mut boundary = carried.clone();
    boundary.item_level = 127;
    let bits = serialize::serialize_item(&data.tables, &boundary, 0).unwrap();
    let decoded = decode_item(&bits, ItemForm::Client, tables).unwrap();
    assert_eq!(decoded.complete.unwrap().rest.unwrap().ilvl, 127);
    boundary.item_level = 128;
    assert!(serialize::serialize_item(&data.tables, &boundary, 0).is_none());
}

fn check_modifiers(item: &Item) {
    let (skill, level, mastery, pierce, damage, min, max) = match item.file_index {
        420 => (68, 25, 332, 336, 57, 975, 975),
        421 => (235, 25, 330, 334, 50, 1, 75),
        422 => (40, 25, 331, 335, 54, 10, 30),
        423 => (46, 25, 329, 333, 48, 20, 60),
        424 => (267, 15, 17, 366, 21, 10, 30),
        425 => (387, 25, 357, 358, 52, 15, 35),
        other => panic!("unexpected jewel {other}"),
    };
    assert_eq!(item.mods[0].get(201, (skill << 6) | level), 1);
    assert_eq!((mod_total(item, damage), mod_total(item, damage + 1)), (min, max));
    let mut rolls = Seed::from_initial(item.mod_seed);
    let bonus = if mastery == 17 {
        assert_eq!(mod_total(item, 18), mod_total(item, 17));
        30 + rolls.draw_below(21) as i32
    } else {
        5 + rolls.draw_below(6) as i32
    };
    assert_eq!(mod_total(item, mastery), bonus);
    if damage == 57 {
        assert_eq!(mod_total(item, 59), 25);
    } else if damage == 54 {
        assert_eq!(mod_total(item, 56), 125);
    }
    for (stat, low, count) in [(pierce, 5, 6), (85, 3, 3), (80, 15, 21), (79, 25, 26)] {
        assert_eq!(mod_total(item, stat), low + rolls.draw_below(count) as i32, "stat {stat}");
    }
    assert_eq!(item.item_seed, rolls);
}
