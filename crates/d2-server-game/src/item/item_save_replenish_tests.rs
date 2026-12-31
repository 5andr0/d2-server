//! Test socket restoration, quest consumables and drops, replenishment, corpse duplicates and skill
//! allocation.

use std::path::PathBuf;
use std::sync::Arc;

use d2_gs::d2gs_messages::{ServerMessage, s2c};
use d2_items::item_codec::{Extended, Item as SavedItem, MODE_EQUIP, MODE_SOCKETED, MODE_STORED, NormalData, Quality};
use crate::egress::vitals::PlayerVitals;

use super::affix::ModList;
use super::belt_use::Drinker;
use super::body::{FLAG_BROKEN, FLAG_RESTORED};
use super::corpse::CorpseInventory;
use super::drop::{VictimKind, quality};
use super::equip::Wearer;
use super::generate::{Item, PAGE_NONE, flag, mode, stat};
use super::ground::{DropGame, Killer, Loot, LootData, Victim};
use super::pickable::{Pickable, check_if_pickable, quest};
use super::pickup::{PAGE_INVENTORY, Picker, Status, UNIT_PLAYER};
use super::replenish::{STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY};
use super::stats::player_item_stats;
use super::tables::{ItemTables, item_type};
use crate::seed::Seed;

pub(crate) fn installed() -> (Arc<LootData>, crate::character::PreparedCharacterTables) {
    let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let data = Arc::new(LootData::load(&mut archives).unwrap());
    let save_tables = crate::character::PreparedCharacterTables::read(&mut archives).unwrap();
    (data, save_tables)
}

pub(crate) fn make_item(tables: &ItemTables, guid: u32, code: &[u8; 4], item_mode: u8, page: u8, body_loc: u8) -> Item {
    let class_id = tables.class_from_code(u32::from_le_bytes(*code)).expect("item code");
    let row = tables.item(class_id).expect("item row");
    let mut item = Item {
        guid,
        class_id,
        code: row.code(),
        item_type: row.item_type(),
        quality: quality::NORMAL,
        file_index: 0,
        item_level: 50,
        version: 0x65,
        flags: flag::IDENTIFIED | flag::SERVER,
        mode: item_mode,
        page,
        previous_page: 0,
        body_loc,
        pos: (0, 0),
        seed: Seed::from_words(0x1234_5678 ^ guid, 0x9ABC_DEF0),
        item_seed: Seed::from_words(0x2468_ACE0 ^ guid, 0x1357_9BDF),
        init_seed: 0x1234_5678 ^ guid,
        mod_seed: 0x2468_ACE0 ^ guid,
        stats: Default::default(),
        variant: 0,
        prefixes: [0; 3],
        suffixes: [0; 3],
        rare_prefix: 0,
        rare_suffix: 0,
        auto_magic: 0,
        mods: Vec::new(),
        action_stamp: 0,
        unported: Vec::new(),
        socketed: Vec::new(),
        native: None,
        named: Default::default(),
    };
    if tables.is_a(class_id, item_type::ANY_ARMOR) {
        item.set(stat::ARMORCLASS, row.min_ac());
        item.set(stat::MAXDURABILITY, i32::from(row.durability()));
        item.set(stat::DURABILITY, i32::from(row.durability()));
    } else if tables.is_a(class_id, item_type::WEAPON) {
        item.set(stat::MAXDURABILITY, i32::from(row.durability()));
        item.set(stat::DURABILITY, i32::from(row.durability()));
        if row.min_dam() != 0 {
            item.set(stat::MINDAMAGE, i32::from(row.min_dam()));
        }
        if row.max_dam() != 0 {
            item.set(stat::MAXDAMAGE, i32::from(row.max_dam()));
        }
    }
    if row.stackable() {
        item.set(stat::QUANTITY, row.max_stack());
    }
    item
}

fn compact_saved(code: &[u8; 4], mode: u32) -> SavedItem {
    SavedItem {
        flags: flag::IDENTIFIED | (1 << 21), // Compact record.
        format: 101,
        mode,
        ground: None,
        body_loc: 0,
        x: 0,
        y: 0,
        page: if mode == MODE_STORED { 1 } else { 0 },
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

fn test_picker(quest_record: Vec<u16>) -> Picker {
    Picker {
        guid: 1,
        class_id: 1,
        level: 30,
        strength: 80,
        dexterity: 80,
        weapon_req_percent: 0,
        expansion: true,
        pos: (10, 10),
        room: Some(1),
        alive: true,
        quest_record,
        world_busy: false,
        party_id: u16::MAX,
        party: Vec::new(),
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_belt_slot_uses_x_independently_of_saved_body_location() {
    use super::equip::body::RIGHT_ARM;
    use d2_items::item_codec::MODE_BELT;

    // Exercise the two independent fields of a compact record. Belt position
    // comes from X, even when the record carries a different body location.
    let (data, save) = installed();
    let mut source = Loot::new(Arc::clone(&data), 1);
    let mut potion = make_item(&data.tables, 100, b"hp1 ", mode::BELT, PAGE_NONE, RIGHT_ARM);
    potion.flags |= flag::COMPACT;
    potion.pos = (2, 0);
    source.inventory(0).items.push(potion);
    let base = save.empty_save("BeltSlot", 3, false).unwrap();
    let image = save.write_with_carried(&base, false, &source.carried_item_list(0), 0, 0).unwrap();
    let (range, records) = save.player_items(&image).unwrap();
    assert_eq!((records[0].mode, records[0].x, records[0].body_loc), (MODE_BELT, 2, 4));
    let list = &image[range];
    let mut loot = Loot::new(data, 2);
    loot.inventory(0).class_id = Some(3);
    let mut restored = loot.restore_loaded(0, &records, 0, 42);
    assert!(loot.prepare_restored_player(0, &mut restored, &records, list, false, None));
    let inv = loot.inventory(0);
    let [item] = inv.items.as_slice() else { panic!("expected one restored potion") };
    assert_eq!((item.mode, item.pos, item.body_loc), (mode::BELT, (2, 0), RIGHT_ARM));
    assert_eq!(inv.at_body_loc(RIGHT_ARM), None);
    loot.end_frame();
    assert_eq!(loot.carried_item_list(0), list);
}

fn reload_classic_stored_scepter(slot: u8, location: d2_items::items::BodyLoc) {
    use d2_items::items::{InvPage, ItemAction, ItemLocation, ItemMode, decode_item_packet};
    use super::equip::body::RIGHT_ARM;
    use super::skill_select::loaded_grant_updates;
    use super::statlist::{UnitRef, unit_type};
    use super::stats::player_graph;

    const OWNER: u32 = 42;
    const SACRIFICE_BONUS: u32 = (107 << 16) | 96;
    let (data, save) = installed();
    let mut source = Loot::new(Arc::clone(&data), 1);
    let mut scepter = make_item(&data.tables, 100, b"scp ", mode::CONTAINER, PAGE_INVENTORY, slot);
    scepter.mods.push(ModList { state: 0, flags: 0x40, stats: vec![(SACRIFICE_BONUS, 1)] });
    source.inventory(0).items.push(scepter);
    let base = save.empty_save("Scepter", 3, false).unwrap();
    let image = save.write_with_carried(&base, false, &source.carried_item_list(0), 0, 0).unwrap();
    let (range, records) = save.player_items(&image).unwrap();
    let [saved] = records.as_slice() else { panic!("expected one saved scepter") };
    assert_eq!((saved.code, saved.mode, saved.page, saved.body_loc), (*b"scp ", MODE_STORED, 1, u32::from(slot)));
    let list = &image[range];

    let wearer = Wearer { class_id: 3, level: 8, strength: 27, dexterity: 20, weapon_req_percent: 0, expansion: false };
    let mut loot = Loot::new(Arc::clone(&data), 2);
    loot.inventory(0).class_id = Some(3);
    loot.inventory(0).player_guid = OWNER;
    let mut placed = loot.restore_loaded(0, &records, 0, OWNER);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    assert!(loot.prepare_restored_player(0, &mut placed, &records, list, false, Some(&wearer)));
    let inv = loot.inventory(0);
    let [item] = inv.items.as_slice() else { panic!("expected one restored scepter") };
    assert_eq!((item.mode, item.page, item.body_loc), (mode::CONTAINER, PAGE_INVENTORY, slot));
    assert!(item.mods.iter().any(|m| m.stats.contains(&(SACRIFICE_BONUS, 1))));
    assert_eq!(inv.at_body_loc(RIGHT_ARM), None);
    assert_eq!(inv.primary_weapon, None);
    let owner = UnitRef { kind: unit_type::PLAYER, guid: OWNER, class_id: 3 };
    let (graph, root) = player_graph(&data.tables, &inv.items, inv.primary_weapon, &wearer, owner, &Default::default(), Default::default());
    assert!(loaded_grant_updates(&data.skill_rules, 3, &[], &graph, root, &placed).is_empty());

    let guid = item.guid;
    let admission = loot.updated_item_messages(0, OWNER);
    let [message] = admission.as_slice() else { panic!("expected one owner placement") };
    let bytes = message.encode();
    let (packet, _) = decode_item_packet(&bytes).unwrap().unwrap();
    assert_eq!((packet.opcode, packet.action, packet.item_id), (0x9C, ItemAction::PutInContainer, guid));
    assert_eq!(packet.item.mode, Some(ItemMode::Stored));
    assert_eq!(packet.item.location, Some(ItemLocation::Stored {
        body_loc: location, x: 0, y: 0, page: Some(InvPage::Inventory),
    }));
    loot.end_frame();
    assert_eq!(loot.carried_item_list(0), list);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_stored_scepter_reloads_with_retained_right_arm() {
    reload_classic_stored_scepter(4, d2_items::items::BodyLoc::RightArm);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_stored_scepter_reloads_without_body_slot() {
    reload_classic_stored_scepter(0, d2_items::items::BodyLoc::None);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_stored_socketed_cap_reloads_only_on_lift() {
    use d2_gs::item_commands::{ItemCommand, ItemGuid};
    use d2_items::items::decode_item_packet;
    use super::pickup::UNIT_ITEM;
    use super::serialize::action;

    const OWNER: u32 = 42;
    let (data, save) = installed();
    let mut source = Loot::new(Arc::clone(&data), 1);
    let mut cap = make_item(&data.tables, 100, b"cap ", mode::CONTAINER, PAGE_INVENTORY, 0);
    cap.flags |= flag::SOCKETED;
    cap.set(stat::ITEM_NUMSOCKETS, 2);
    for (index, code) in [b"gcv ", b"gcb "].into_iter().enumerate() {
        let mut gem = make_item(&data.tables, 101 + index as u32, code, mode::SOCKETED, PAGE_NONE, 0);
        gem.place_in_socket(index);
        cap.socketed.push(gem);
    }
    source.inventory(0).items.push(cap);
    let base = save.empty_save("Gemcap", 0, false).unwrap();
    let image = save.write_with_carried(&base, false, &source.carried_item_list(0), 0, 0).unwrap();
    let (range, records) = save.player_items(&image).unwrap();

    let mut loot = Loot::new(data, 2);
    loot.inventory(0).class_id = Some(0);
    loot.inventory(0).player_guid = OWNER;
    let mut placed = loot.restore_loaded(0, &records, 0, OWNER);
    assert!(loot.prepare_restored_player(0, &mut placed, &records, &image[range], false, None));
    let [cap] = loot.inventory(0).items.as_slice() else { panic!("expected one restored cap") };
    assert_eq!(cap.quality, quality::NORMAL);
    assert_eq!((cap.code.to_le_bytes(), cap.mode, cap.page), (*b"cap ", mode::CONTAINER, PAGE_INVENTORY));
    let [violet, blue] = cap.socketed.as_slice() else { panic!("expected two restored gems") };
    assert_eq!([violet.code.to_le_bytes(), blue.code.to_le_bytes()], [*b"gcv ", *b"gcb "]);
    let root = cap.guid;
    let gems = [violet.guid, blue.guid];
    assert_ne!(gems[0], gems[1]);
    assert!(!gems.contains(&root));

    let flags = |message: &ServerMessage| {
        let bytes = message.encode();
        let (packet, _) = decode_item_packet(&bytes).unwrap().unwrap();
        packet.item.flags.unwrap().0
    };
    let check_gems = |messages: &[ServerMessage]| {
        assert_eq!(messages.len(), 2);
        for (message, guid) in messages.iter().zip(gems) {
            let ServerMessage::ItemOwned(gem) = message else { panic!("expected socket filler") };
            assert_eq!((gem.action, gem.item_id), (action::ITEM_IN_SOCKET, guid));
            assert_eq!((gem.owner_type, gem.owner_id), (UNIT_ITEM, root));
            assert_eq!(flags(message), 0x00a0_0018);
        }
    };
    let admission = loot.updated_item_messages(0, OWNER);
    let ServerMessage::ItemWorld(stored) = &admission[0] else { panic!("expected stored cap") };
    assert_eq!((stored.action, stored.item_id), (action::PUT_IN_CONTAINER, root));
    assert_eq!(flags(&admission[0]), 0x0080_0810);
    check_gems(&admission[1..]);
    loot.end_frame();

    let take = ItemCommand::PickUpStoredItem { item: ItemGuid(root) }.encode();
    assert_eq!(loot.pick_up_to_cursor(0, &take, |loot, guid| loot.move_permission(0, guid)), Status::Ok);
    assert_eq!(loot.inventory(0).hand_item(), Some(0));
    let lift = loot.updated_item_messages(0, OWNER);
    let ServerMessage::ItemOwned(lifted) = &lift[0] else { panic!("expected lifted cap") };
    assert_eq!((lifted.action, lifted.item_id), (action::REMOVE_FROM_CONTAINER, root));
    assert_eq!((lifted.owner_type, lifted.owner_id), (UNIT_PLAYER, OWNER));
    assert_eq!(flags(&lift[0]), 0x0080_0811);
    check_gems(&lift[1..]);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn classic_stored_saved_leaf_reloads_on_admission_without_rerolling() {
    use d2_items::items::{ItemBase, ItemCode, NormalTypes, SaveWidth, TailLayout, decode_item_packet};
    use super::pickup::UNIT_ITEM;
    use super::runeword::{STATE_RUNEWORD, calculate_runeword};
    use super::serialize::action;

    const OWNER: u32 = 42;
    const RUNES: [[u8; 4]; 2] = [*b"r03 ", *b"r08 "];
    let (data, save) = installed();
    let mut source = Loot::new(Arc::clone(&data), 1);
    let mut staff = make_item(&data.tables, 100, b"sst ", mode::CONTAINER, PAGE_INVENTORY, 0);
    staff.item_level = 20;
    staff.flags |= flag::SOCKETED;
    staff.set(stat::ITEM_NUMSOCKETS, 2);
    for (index, code) in RUNES.iter().enumerate() {
        let mut rune = make_item(&data.tables, 101 + index as u32, code, mode::SOCKETED, PAGE_NONE, 0);
        rune.place_in_socket(index);
        staff.socketed.push(rune);
    }
    // Save an already completed recipe so loading cannot supply the initial roll.
    assert!(super::socket::roll_runeword(&data.tables, &mut staff));
    let leaf = calculate_runeword(&data.tables, &staff).unwrap();
    assert_eq!(leaf.name, b"Runeword72");
    let id = leaf.string_id;
    source.inventory(0).items.push(staff);
    let base = save.empty_save("MapleAsh", 1, false).unwrap();
    let image = save.write_with_carried(&base, false, &source.carried_item_list(0), 0, 0).unwrap();
    let (range, records) = save.player_items(&image).unwrap();
    let stream = super::save::record_stream(&records);
    let [saved, tir, ral] = stream.as_slice() else { panic!("expected Leaf and two runes") };
    assert_eq!([tir.code, ral.code], RUNES);
    let ext = saved.ext.as_ref().unwrap();
    assert_eq!(ext.runeword, Some(u32::from(id)));
    let [base, recipe] = ext.lists.as_slice() else { panic!("expected base and recipe lists") };
    assert!(base.is_empty());
    let bonuses: Vec<_> = recipe.iter().map(|s| ((s.id << 16) | s.param, s.value as i32)).collect();
    assert_eq!(bonuses, [
        (43 << 16, 33), ((107 << 16) | 36, 3), ((107 << 16) | 37, 3),
        ((107 << 16) | 41, 3), ((126 << 16) | 1, 3), (214 << 16, 16),
    ]);

    let mut loot = Loot::new(data, 2);
    loot.inventory(0).class_id = Some(1);
    loot.inventory(0).player_guid = OWNER;
    let mut placed = loot.restore_loaded(0, &records, 0, OWNER);
    assert!(loot.prepare_restored_player(0, &mut placed, &records, &image[range], false, None));
    let [record] = placed.as_slice() else { panic!("expected one placed staff") };
    assert_eq!(record.rolled_skills, Default::default());
    let [staff] = loot.inventory(0).items.as_slice() else { panic!("expected one restored staff") };
    assert_eq!((staff.code.to_le_bytes(), staff.mode, staff.page), (*b"sst ", mode::CONTAINER, PAGE_INVENTORY));
    assert_eq!(staff.prefixes[0], id);
    let [list] = staff.mods.as_slice() else { panic!("expected only the saved Leaf bonuses") };
    assert_eq!((list.state, list.flags), (STATE_RUNEWORD, 0x40));
    assert_eq!(list.stats, bonuses);
    let [tir, ral] = staff.socketed.as_slice() else { panic!("expected two restored runes") };
    assert_eq!([tir.code.to_le_bytes(), ral.code.to_le_bytes()], RUNES);
    let root = staff.guid;
    let runes = [tir.guid, ral.guid];
    let admission = loot.updated_item_messages(0, OWNER);
    assert_eq!(admission.len(), 3);
    let ServerMessage::ItemWorld(stored) = &admission[0] else { panic!("expected stored Leaf") };
    assert_eq!((stored.action, stored.item_id), (action::PUT_IN_CONTAINER, root));
    for ((message, guid), code) in admission[1..].iter().zip(runes).zip(RUNES) {
        let ServerMessage::ItemOwned(rune) = message else { panic!("expected socketed rune") };
        assert_eq!((rune.action, rune.item_id), (action::ITEM_IN_SOCKET, guid));
        assert_eq!((rune.owner_type, rune.owner_id), (UNIT_ITEM, root));
        let bytes = message.encode();
        let (packet, _) = decode_item_packet(&bytes).unwrap().unwrap();
        assert_eq!(packet.item.base, Some(ItemBase::Code(ItemCode(code))));
    }
    let bytes = admission[0].encode();
    let (packet, _) = decode_item_packet(&bytes).unwrap().unwrap();
    let width = |stat: u32| {
        let cost = &loot.data.tables.stat_save[stat as usize];
        SaveWidth { bits: cost.save_bits, add: cost.save_add as u32 }
    };
    let layout = TailLayout {
        weapon: true,
        durability: width(stat::DURABILITY),
        max_durability: width(stat::MAXDURABILITY),
        sockets: SaveWidth { bits: width(stat::ITEM_NUMSOCKETS).bits, add: 0 },
        ..Default::default()
    };
    let full = packet.item.continue_tail(Some(NormalTypes::default()), layout);
    assert_eq!(full.runeword, Some(id));
    assert_eq!(full.flags.unwrap().0, 0x0480_0811);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// Restore socket bonuses for carried and golem items, check slot compatibility and discard
/// unresolved golem runewords.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn save_restore_socket_fillers_equip_and_iron_golem_runeword() {
    let (data, save_tables) = installed();
    let tables = &data.tables;

    // 1. Equipped 1-socket Hand Axe with a Chipped Ruby (`gcr ` -> fire damage on weapon).
    let mut axe = make_item(tables, 100, b"hax ", mode::EQUIPMENT, PAGE_NONE, 4);
    axe.flags |= flag::SOCKETED;
    axe.set(stat::ITEM_NUMSOCKETS, 1);
    let ruby = make_item(tables, 101, b"gcr ", mode::SOCKETED, PAGE_NONE, 0);
    axe.socketed.push(ruby);

    let mut writer_loot = Loot::new(Arc::clone(&data), 1);
    writer_loot.inventory(0).items.push(axe);
    let saved_bytes = writer_loot.carried_item_list(0);
    let base = save_tables.empty_save("Items11", 1, true).unwrap();
    let d2s = save_tables.write_with_carried(&base, true, &saved_bytes, 0, 0).unwrap();
    let (_, records) = save_tables.player_items(&d2s).expect("decode saved list");

    let mut restored = Loot::new(Arc::clone(&data), 2);
    restored.inventory(0).class_id = Some(1);
    restored.restore_carried(0, &records, 0);
    assert!(restored.unported.is_empty(), "expected zero unported on valid restore: {:?}", restored.unported);
    let restored_axe = &restored.inventory(0).items[0];
    assert_eq!(restored_axe.socketed.len(), 1);
    assert!(
        !restored_axe.socketed[0].mods.is_empty(),
        "restored Chipped Ruby filler should apply gems.txt weaponMod stats"
    );
    let wearer = Wearer { class_id: 1, level: 20, strength: 80, dexterity: 80, weapon_req_percent: 0, expansion: true };
    let inv = restored.inventory(0);
    let item_stats = player_item_stats(tables, &inv.items, inv.primary_weapon, &wearer);
    // A chipped ruby adds minimum and maximum fire damage (48 and 49).
    assert!(
        item_stats.get(&(48 << 16)).copied().unwrap_or(0) > 0,
        "equipped socketed Chipped Ruby should contribute weapon fire damage to player_item_stats: {item_stats:?}"
    );

    // 2. Invalid body-location in save data (Hand Axe in helmet slot 1) is rejected cleanly.
    let mut bad_records = records.clone();
    bad_records[0].body_loc = 1; // Head slot.
    bad_records[0].mode = MODE_EQUIP;
    let mut bad_restore = Loot::new(Arc::clone(&data), 3);
    bad_restore.inventory(0).class_id = Some(1);
    bad_restore.restore_carried(0, &bad_records, 0);
    assert!(bad_restore.inventory(0).items.is_empty(), "axe in head slot must not equip");
    assert!(
        !bad_restore.unported.iter().any(|(_, s)| s.contains("requirement checks")),
        "must not emit old unported string: {:?}",
        bad_restore.unported
    );

    // 3. Steel in a two-socket short sword restores with both rune bonuses. Discard a sword marked
    // as a runeword with two El runes.
    let make_golem_rw = |r1: &[u8; 4], r2: &[u8; 4]| SavedItem {
        flags: flag::IDENTIFIED | flag::SOCKETED | flag::RUNEWORD,
        format: 101,
        mode: MODE_STORED,
        ground: None,
        body_loc: 0,
        x: 0,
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
            runeword: Some(2717), // Steel
            defense: None,
            max_dur: Some(24),
            cur_dur: Some(24),
            gold: None,
            quantity: None,
            sockets: Some(2),
            set_mask: None,
            lists: vec![Vec::new(), Vec::new()],
        }),
        socketed: vec![compact_saved(r1, MODE_SOCKETED), compact_saved(r2, MODE_SOCKETED)],
    };

    let mut golem_loot = Loot::new(Arc::clone(&data), 4);
    let valid_rec = make_golem_rw(b"r03 ", b"r01 ");
    let valid_guid = golem_loot.restore_golem_item(&valid_rec, (5, 5), Some(false)).expect("valid Steel golem item restores");
    assert!(golem_loot.unported.is_empty(), "valid golem restore unported: {:?}", golem_loot.unported);
    let golem_item = &golem_loot.items.iter().find(|g| g.item.guid == valid_guid).expect("ground golem").item;
    assert_eq!(golem_item.socketed.len(), 2);
    assert!(
        golem_item.socketed.iter().all(|f| !f.mods.is_empty()),
        "both golem runes should apply gems.txt weaponMod stats"
    );

    let invalid_rec = make_golem_rw(b"r01 ", b"r01 ");
    assert!(
        golem_loot.restore_golem_item(&invalid_rec, (5, 5), Some(false)).is_none(),
        "invalid runeword golem item must be dropped"
    );
    assert!(golem_loot.unported.is_empty(), "invalid golem drop should not record unported: {:?}", golem_loot.unported);
}

/// Check the four quest consumables.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_consumables_special_items_bonuses() {
    let (data, _) = installed();
    let tables = &data.tables;

    let mut loot = Loot::new(Arc::clone(&data), 10);
    let ass = make_item(tables, 200, b"ass ", mode::CONTAINER, PAGE_INVENTORY, 0);
    let xyz = make_item(tables, 201, b"xyz ", mode::CONTAINER, PAGE_INVENTORY, 0);
    let tr2 = make_item(tables, 202, b"tr2 ", mode::CONTAINER, PAGE_INVENTORY, 0);
    let toa = make_item(tables, 203, b"toa ", mode::CONTAINER, PAGE_INVENTORY, 0);
    loot.inventory(0).items.extend([ass, xyz, tr2, toa]);

    let rules = crate::monster::states::StateRules::default();
    let empty_quests = vec![0u16; 48];
    let run_use = |loot: &mut Loot, guid: u32, qrec: &[u16]| {
        let mut v = PlayerVitals { hitpoints: 100 << 8, max_life: 100 << 8, mana: 50 << 8, max_mana: 50 << 8, stamina: 50 << 8, max_stamina: 50 << 8, ..PlayerVitals::default() };
        let mut seed = Seed::from_words(0x1111_2222, 0x3333_4444);
        let mut states = crate::monster::states::UnitStates::default();
        let mut d = Drinker {
            guid: 1,
            class_id: 1,
            stats: std::collections::BTreeMap::from([(0, 25), (1, 35), (2, 25), (3, 25), (12, 20)]),
            base_stats: std::collections::BTreeMap::from([(0, 25), (1, 35), (2, 25), (3, 25), (12, 20)]),
            experience_cap: 0,
            expansion: true,
            seed: &mut seed,
            vitals: &mut v,
            frame: 100,
            in_town: true,
            trade_blocks_use: false,
            states: &mut states,
            state_rules: &rules,
            merc: None,
            blood_golem: None,
            quest_record: qrec,
            other_scroll_bonus: 0,
            town_portal: None,
        };
        let result = loot.use_stored_item(0, &mut d, guid);
        (result, [39, 41, 43, 45].map(|stat| d.states.stat(stat)))
    };

    // 1. Without quest bits, `ass `, `xyz `, `tr2 ` refuse with sound 0x13 and keep the item.
    for guid in [200u32, 201, 202] {
        let (res, resistances) = run_use(&mut loot, guid, &empty_quests);
        assert_eq!(resistances, [0; 4]);
        assert_eq!(res.status, Some(Status::Ok));
        assert_eq!(loot.inventory(0).sound, Some(0x13), "quest gate failure should queue sound 0x13 for guid {guid}");
        assert!(loot.inventory(0).items.iter().any(|i| i.guid == guid), "refused quest item {guid} stays in inventory");
        assert!(loot.unported.is_empty(), "{:?}", loot.unported);
        loot.inventory(0).sound = None;
    }

    // 2. With quest bits enabled, all four succeed with exact state changes and packets.
    let mut qrec = vec![0u16; 48];
    qrec[quest::RADAMENTS_LAIR] = 1 << 5;
    qrec[quest::THE_GOLDEN_BIRD] = 1 << 5;
    qrec[quest::PRISON_OF_ICE] = 1 << 8;

    // The Book of Skill clears quest bit 5, grants a skill point and sends 0x5D for quest 8.
    {
        let (res, _) = run_use(&mut loot, 200, &qrec);
        assert_eq!(res.status, Some(Status::Ok));
        assert_eq!(res.quest_bit_changes, vec![(quest::RADAMENTS_LAIR, 5, false)]);
        assert_eq!(res.base_stat_adds, vec![(5, 1)]);
        assert!(res.packets.iter().any(|p| p == &[0x5D, 8, 2, 0, 0, 0]));
        assert!(res.packets.iter().any(|p| p[0] == 0x9D && p[1] == 5), "consume 0x9D action 5");
        assert!(!loot.inventory(0).items.iter().any(|i| i.guid == 200), "ass consumed");
    }

    // The Potion of Life clears quest bit 5, grants 20 maximum life and sends 0x5D for quest 0x12.
    {
        use d2_gs::item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage};
        use d2_items::items::{InvPage, ItemAction, ItemLocation, decode_item_packet};

        // Withdraw the potion from the stash and use it after the backpack update.
        let place = |page, x| ItemCommand::PlaceCursorItem {
            item: ItemGuid(201), cell: GridCell { x, y: 0 }, page,
        }.encode();
        loot.take_item_to_cursor(0, 201, false, false, false).unwrap();
        loot.end_frame();
        assert_eq!(loot.item_to_inventory(0, 1, 1, &place(StoragePage::Stash, 0), true), Status::Ok);
        loot.end_frame();
        loot.take_item_to_cursor(0, 201, true, false, false).unwrap();
        loot.end_frame();
        assert_eq!(loot.item_to_inventory(0, 1, 1, &place(StoragePage::Inventory, 3), true), Status::Ok);
        loot.end_frame();
        let (res, _) = run_use(&mut loot, 201, &qrec);
        let packet = res.packets.iter().find(|p| p[0] == 0x9D).unwrap();
        let (removed, _) = decode_item_packet(packet).unwrap().unwrap();
        assert_eq!((removed.action, removed.item_id), (ItemAction::RemoveFromContainer, 201));
        assert_ne!(removed.item.flags.unwrap().0 & flag::REMOVED, 0);
        assert!(matches!(removed.item.location, Some(ItemLocation::Stored { x: 3, y: 0, page: Some(InvPage::Stash), .. })));
        assert_eq!(res.status, Some(Status::Ok));
        assert_eq!(res.quest_bit_changes, vec![(quest::THE_GOLDEN_BIRD, 5, false)]);
        assert_eq!(res.base_stat_adds, vec![(7, 20 << 8)]);
        assert!(res.packets.iter().any(|p| p == &[0x5D, 0x12, 2, 0, 0, 0]));
        assert!(!loot.inventory(0).items.iter().any(|i| i.guid == 201), "xyz consumed");
    }

    // The Scroll of Resistance sets bit 7 and sends four +10 updates before 0x5D for quest 0x21.
    {
        let (res, resistances) = run_use(&mut loot, 202, &qrec);
        assert_eq!(resistances, [10; 4]);
        assert_eq!(res.status, Some(Status::Ok));
        assert_eq!(res.quest_bit_changes, vec![(quest::PRISON_OF_ICE, 7, true)]);
        for resist_stat in [0x27u8, 0x29, 0x2B, 0x2D] {
            assert!(res.packets.iter().any(|p| p == &[0x1D, resist_stat, 10]), "missing 0x1D for resist stat {resist_stat:#x}");
        }
        assert!(res.packets.iter().any(|p| p == &[0x5D, 0x21, 2, 0, 0, 0]));
        assert!(res.packets.iter().any(|p| p[0] == 0x9D && p[1] == 5), "consume 0x9D action 5");
        assert!(!loot.inventory(0).items.iter().any(|i| i.guid == 202), "tr2 consumed");
    }

    // The token stays in the inventory until the requested reset has completed.
    {
        let (res, _) = run_use(&mut loot, 203, &qrec);
        assert_eq!(res.status, Some(Status::Ok));
        assert!(res.respec);
        assert!(res.packets.is_empty());
        assert!(loot.inventory(0).items.iter().any(|i| i.guid == 203));
        let removal = loot.consume_respec_token(0, 1, 203);
        assert!(removal.iter().any(|p| p[0] == 0x9D && p[1] == 5), "consume 0x9D action 5");
        assert!(!loot.inventory(0).items.iter().any(|i| i.guid == 203), "toa consumed");
    }
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
}

/// Check pickup and drop events and boss quest treasure selection.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn quest_item_events_and_tc4_boss_quest_drops() {
    let (data, _) = installed();

    // 1. Pick up and drop a quest item (`msf ` Staff of Kings): queues picked_up=true then false.
    let mut loot = Loot::new(Arc::clone(&data), 20);
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 1000);
    let staff_guid = loot.place(&mut map, *b"msf ", (10, 10), 1, true, None).expect("place msf");
    let picker = test_picker(vec![0u16; 48]);
    let status = loot.interact(&mut map, 0, &picker, 4, staff_guid, true, &|_, _, _| false);
    assert_eq!(status, Status::Ok);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    assert_eq!(loot.quest_item_events.len(), 1);
    assert!(loot.quest_item_events[0].picked_up);
    assert_eq!(loot.quest_item_events[0].code, u32::from_le_bytes(*b"msf "));
    assert_eq!(loot.quest_item_events[0].client, Some(0));
    loot.quest_item_events.clear();

    // Drop from cursor (`0x17`): queues picked_up=false with client = Some(0).
    let mut drop_pkt = vec![0x17];
    drop_pkt.extend_from_slice(&staff_guid.to_le_bytes());
    let mut game = crate::egress::frame::Game { frame: 50, clients: vec![Default::default()], ..Default::default() };
    let status = loot.drop_cursor_item(&mut map, 0, picker.guid, (10, 10), Some(1), &mut game, &drop_pkt);
    assert_eq!(status, Status::Ok);
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    assert_eq!(loot.quest_item_events.len(), 1);
    assert!(!loot.quest_item_events[0].picked_up);
    assert_eq!(loot.quest_item_events[0].code, u32::from_le_bytes(*b"msf "));
    assert_eq!(loot.quest_item_events[0].client, Some(0));

    // 2. Andariel uses class 156, quest 6 and checkpoint 2.
    let root = PathBuf::from(std::env::var_os("D2_SERVER_TEST_DATA").expect("set D2_SERVER_TEST_DATA"));
    let mut archives = crate::data_source::DataSource::open_legacy(&root, true).unwrap();
    let monstats = archives.read(r"data\global\excel\monstats.bin").unwrap().unwrap().bytes;
    let monstats2 = archives.read(r"data\global\excel\monstats2.bin").unwrap().unwrap().bytes;
    let anim = crate::monster::tables::AnimData::parse(&archives.read(r"data\global\AnimData.d2").unwrap().unwrap().bytes).unwrap();
    let monster_tables = crate::monster::tables::MonClassTable::parse(&monstats, &monstats2, &anim).unwrap();
    let andariel = monster_tables.class(156).expect("Andariel class 156");
    assert!(andariel.tc_quest_id > 0, "Andariel has TCQuestId");
    assert_ne!(andariel.treasure[0][0], andariel.treasure[0][3], "Andariel normal TC0 != quest TC4");

    let game = DropGame { expansion: true, difficulty: 0, player_count: 1, party_in_level: 1, closed_non_ladder: false };
    let victim = Victim {
        class_id: 156,
        level: 12,
        pos: (20, 20),
        room: Some(1),
        monstats_flags: andariel.flags,
        treasure: andariel.treasure,
        tc_quest_id: andariel.tc_quest_id,
        tc_quest_cp: andariel.tc_quest_cp,
        kind: VictimKind::Normal,
        playercount: Some(1),
        object: false,
    };

    let roll_codes = |record: [u16; 48]| -> Vec<(u32, i32)> {
        let mut l = Loot::new(Arc::clone(&data), 99);
        let killer = Killer { is_player: true, magic_find: 0, gold_bonus: 0, quest_record: Some(record) };
        let mut seed = Seed::from_words(0xCAFE_BABE, 0x1234_5678);
        l.decide_drops(&mut crate::item::drop_spot::open_area(1, (0, 0), 1000), &game, &victim, Some(&killer), &mut seed);
        assert!(l.unported.is_empty(), "decide_drops_with unported: {:?}", l.unported);
        l.items.iter().map(|g| (g.item.code, g.item.quality)).collect()
    };

    let qid = andariel.tc_quest_id as usize;
    let qcp = u32::from(andariel.tc_quest_cp);

    let quest_drop = roll_codes([0u16; 48]);
    let mut prev_done = [0u16; 48];
    prev_done[qid] = 1 << 15; // Finished in a previous game.
    let normal_prev = roll_codes(prev_done);

    let mut reward_awaits = [0u16; 48];
    reward_awaits[qid] = 1 << 1; // Reward pending.
    let normal_reward = roll_codes(reward_awaits);

    let mut cp_set = [0u16; 48];
    cp_set[qid] = 1 << qcp; // Quest checkpoint.
    let normal_cp = roll_codes(cp_set);

    assert_eq!(normal_prev, normal_reward, "FinishedInPreviousGame and RewardAwaits both pick normal TC0");
    assert_eq!(normal_prev, normal_cp, "TCQuestCP bit also picks normal TC0");
    assert_ne!(quest_drop, normal_prev, "incomplete quest killer must select TC4 (Andarielq) instead of TC0");
}

/// Check durability and quantity timers, including corpse pickup and runewords.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn replenish_durability_and_quantity_timers() {
    let (data, _) = installed();
    let tables = &data.tables;

    let mut loot = Loot::new(Arc::clone(&data), 30);

    // 1. Durability replenish (rate = 20 -> initial 2500/20 + 1 = 126 frames, reschedule max(126, 125) = 126).
    let mut armor = make_item(tables, 300, b"qui ", mode::EQUIPMENT, PAGE_NONE, 3);
    armor.set(stat::MAXDURABILITY, 20);
    armor.set(stat::DURABILITY, 18);
    let mut m = ModList::default();
    m.add(STAT_REPLENISH_DURABILITY, 0, 20);
    armor.mods.push(m);
    loot.inventory(0).items.push(armor.clone());
    assert!(loot.refresh_durability(&armor, 100));
    assert_eq!(loot.replenish_timers.get(&300), Some(&226));
    assert!(!loot.refresh_durability(&armor, 150), "existing timer must not be overwritten");

    assert!(loot.tick_replenish(225).is_empty());
    let ticks = loot.tick_replenish(226);
    assert_eq!(ticks.len(), 1);
    assert_eq!((ticks[0].stat_id, ticks[0].value, ticks[0].restored), (stat::DURABILITY, 19, false));
    assert_eq!(loot.replenish_timers.get(&300), Some(&352));
    assert!(loot.inventory(0).direct.iter().any(|p| p[0] == 0x3E), "0x3E durability packet emitted");
    // An ordinary durability increment sends only the private stat update.
    assert!(loot.updated_item_packets(0, 1).is_empty());
    assert!(loot.observer_packets(0, 1, true).is_empty());
    loot.inventory(0).direct.clear();

    // Reaching 20 schedules one final tick because the comparison includes equality.
    let ticks = loot.tick_replenish(352);
    assert_eq!(ticks.len(), 1);
    assert_eq!(ticks[0].value, 20);
    assert_eq!(loot.replenish_timers.get(&300), Some(&478));
    let ticks = loot.tick_replenish(478);
    assert!(ticks.is_empty(), "already at max durability stops");
    assert!(!loot.replenish_timers.contains_key(&300), "timer cleared at max");
    loot.inventory(0).direct.clear();

    // 2. Rate 50 gives a 51-frame first delay and a 125-frame repeat floor. Start broken with zero
    // quantity and durability to exercise repair on the first tick.
    let mut jav = make_item(tables, 301, b"jav ", mode::EQUIPMENT, PAGE_NONE, 4);
    jav.flags |= FLAG_BROKEN;
    jav.set(stat::MAXDURABILITY, 10);
    jav.set(stat::DURABILITY, 0);
    jav.set(stat::QUANTITY, 0);
    let mut qm = ModList::default();
    qm.add(STAT_REPLENISH_QUANTITY, 0, 50);
    jav.mods.push(qm);
    loot.inventory(0).items.push(jav.clone());
    assert!(loot.refresh_quantity(&jav, 10));
    assert_eq!(loot.replenish_timers.get(&301), Some(&61), "initial arm has no 0x7D floor");

    let ticks = loot.tick_replenish(61);
    assert_eq!(ticks.len(), 1);
    assert_eq!((ticks[0].stat_id, ticks[0].value, ticks[0].restored, ticks[0].max_durability), (stat::QUANTITY, 1, true, Some(10)));
    assert_eq!(loot.replenish_timers.get(&301), Some(&186), "subsequent tick enforces 0x7D (125) floor");
    let restored_jav = loot.inventory(0).items.iter().find(|i| i.guid == 301).unwrap();
    assert_eq!(restored_jav.flags & FLAG_BROKEN, 0, "FLAG_BROKEN cleared");
    assert_ne!(restored_jav.flags & FLAG_RESTORED, 0, "FLAG_RESTORED set");
    assert_eq!(restored_jav.stat(stat::DURABILITY), 10, "durability restored to max");
    assert_eq!(loot.inventory(0).direct.iter().filter(|p| p[0] == 0x3E).count(), 2, "0x3E for quantity + durability");
    let restored = ServerMessage::SetItemState(s2c::SetItemState { unit_type: UNIT_PLAYER, unit_id: 1, item_id: 301, flag: 0x200, set: 0x200 });
    assert_eq!(loot.updated_item_packets(0, 1), vec![restored.encode()]);
    assert_eq!(loot.observer_packets(0, 1, true), vec![restored.encode()]);

    // 3. Corpse pickup starts durability replenishment without unsupported steps.
    let mut corpse_armor = make_item(tables, 302, b"qui ", mode::EQUIPMENT, PAGE_NONE, 3);
    corpse_armor.set(stat::MAXDURABILITY, 20);
    corpse_armor.set(stat::DURABILITY, 12);
    let mut cm = ModList::default();
    cm.add(STAT_REPLENISH_DURABILITY, 0, 10);
    corpse_armor.mods.push(cm);
    loot.current_frame = 500;
    let mut body_inv = Loot::new(Arc::clone(&data), 31).inventory(0).clone();
    body_inv.items.push(corpse_armor);
    loot.corpses.push(CorpseInventory { guid: 900, owner_client: 0, room: Some(1), inventory: body_inv });
    let picker = test_picker(vec![0u16; 48]);
    let wearer = Wearer { class_id: 1, level: 30, strength: 80, dexterity: 80, weapon_req_percent: 0, expansion: true };
    assert!(loot.equip_corpse_items(0, &picker, &wearer, 900));
    assert!(loot.unported.is_empty(), "corpse pickup replenish unported: {:?}", loot.unported);
    assert_eq!(loot.replenish_timers.get(&302), Some(&751), "500 + 2500/10 + 1 = 751");
}

/// Check duplicate corpse items and skill allocation for missing item skills.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn check_if_pickable_corpses_and_skill_0x21_alloc() {
    let (data, _) = installed();
    let tables = &data.tables;

    // 1. Check for duplicate quest items on corpses.
    let msf_ground = make_item(tables, 400, b"msf ", mode::GROUND, PAGE_NONE, 0);
    let msf_corpse = make_item(tables, 401, b"msf ", mode::CONTAINER, PAGE_INVENTORY, 0);
    let hst_ground = make_item(tables, 402, b"hst ", mode::GROUND, PAGE_NONE, 0);
    let vip_ground = make_item(tables, 403, b"vip ", mode::GROUND, PAGE_NONE, 0);
    let qrec = vec![0u16; 48];
    let corpse_slice = [msf_corpse];

    assert_eq!(check_if_pickable(tables, &msf_ground, &[], &qrec, &[&corpse_slice]), Pickable::No);
    assert_eq!(
        check_if_pickable(tables, &hst_ground, &[], &qrec, &[&corpse_slice]),
        Pickable::No,
        "Horadric Staff conflicts with Staff of Kings on corpse"
    );
    assert_eq!(
        check_if_pickable(tables, &vip_ground, &[], &qrec, &[&corpse_slice]),
        Pickable::Yes,
        "non-duplicate quest item is pickable even with corpse present"
    );

    // 2. Allocating a missing item skill sends 0x21 before 0x22.
    let mut inv = Loot::new(Arc::clone(&data), 40).inventory(0).clone();
    inv.skills.clear(); // Remove default town portal / identify skills so Scroll of TP must allocate.
    let mut scroll = make_item(tables, 410, b"tsc ", mode::CONTAINER, PAGE_INVENTORY, 0);
    scroll.suffixes[0] = 0; // books.txt line 0 -> Scroll of Town Portal (skill 219)
    scroll.set(stat::QUANTITY, 1);
    let mut unported = Vec::new();
    inv.update_item_skill(tables, &data.skill_rules, 77, true, &scroll, &mut unported);
    assert!(unported.is_empty(), "missing item skill alloc unported: {unported:?}");
    assert_eq!(inv.direct.len(), 2, "expected 0x21 SETSKILLLEVEL followed by 0x22 UpdateItemSkill");
    assert_eq!(inv.direct[0][0], 0x21);
    assert_eq!(inv.direct[0].len(), 12);
    assert_eq!(inv.direct[0][1], UNIT_PLAYER);
    assert_eq!(inv.direct[0][2], 0); // remove = 0
    assert_eq!(u32::from_le_bytes(inv.direct[0][3..7].try_into().unwrap()), 77);
    assert_eq!(u16::from_le_bytes(inv.direct[0][7..9].try_into().unwrap()), 219);
    assert_eq!(inv.direct[0][9], 1); // base level 1
    assert_eq!(inv.direct[1][0], 0x22);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn item_messages_above_the_size_limit_are_refused() {
    use super::serialize::{ITEM_MESSAGE_LIMIT, item_message, item_message_oversized, item_unit_message, socketed_item_messages};

    let (data, _) = installed();
    let tables = &data.tables;
    let mut fails = Vec::new();
    let plain = make_item(tables, 300, b"hax ", mode::CONTAINER, PAGE_INVENTORY, 0);
    if item_message_oversized(tables, &plain) || item_message(tables, &plain, 0, 0).is_none() || item_unit_message(tables, &plain, 0, 0, (UNIT_PLAYER, 1)).is_none() {
        fails.push("a plain axe does not fit its item messages".to_owned());
    }
    // 120 single-skill entries of distinct skills: far more bits than one message holds.
    let mut wide = plain.clone();
    wide.guid = 301;
    wide.mods.push(ModList { state: 0, flags: 0x40, stats: (0..120u32).map(|skill| ((107 << 16) | skill, 1)).collect() });
    if !item_message_oversized(tables, &wide) {
        fails.push("the wide axe is not oversized".to_owned());
    }
    if let Some(message) = item_message(tables, &wide, 0, 0) {
        fails.push(format!("the wide axe's 0x9C was built with {} bytes of {ITEM_MESSAGE_LIMIT}", message.bits.len() + 8));
    }
    if item_unit_message(tables, &wide, 0, 0, (UNIT_PLAYER, 1)).is_some() {
        fails.push("the wide axe's 0x9D was built".to_owned());
    }
    // A socketed parent with an oversized jewel is oversized; the jewel's messages are refused.
    let mut parent = make_item(tables, 302, b"hax ", mode::CONTAINER, PAGE_INVENTORY, 0);
    parent.flags |= flag::SOCKETED;
    parent.set(stat::ITEM_NUMSOCKETS, 1);
    let mut filler = make_item(tables, 303, b"jew ", mode::SOCKETED, PAGE_NONE, 0);
    filler.mods = wide.mods.clone();
    parent.socketed.push(filler);
    if !item_message_oversized(tables, &parent) {
        fails.push("a parent with an oversized filler is not oversized".to_owned());
    }
    if item_message(tables, &parent, 0, 0).is_none() {
        fails.push("the parent's own 0x9C was refused".to_owned());
    }
    if socketed_item_messages(tables, &parent, 0).is_some() {
        fails.push("the oversized filler's 0x9D was built".to_owned());
    }
    assert!(fails.is_empty(), "{fails:#?}");
}
