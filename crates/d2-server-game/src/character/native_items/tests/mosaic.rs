use super::*;
use crate::{
    character::native_load::NativeTables,
    data_source::DataSource,
    item::{
        affix,
        pickup::Status,
        skill_select::{OWN, skill_level},
        stats::{self, WeaponStats},
    },
    monster::{
        live::{combat::item_bridge, stat as player_stat},
        live_tests::kill_award_area,
        tables::{EXPERIENCE_MEMBER, ExperienceTable},
    },
    player_classes::PlayerClasses,
};
use d2_gs::d2gs_messages::{ClientMessage, c2s};

const ASSASSIN: u8 = 6;
const NO_CONSUME: u32 = 200;
const RUNES: [[u8; 4]; 3] = [*b"r23 ", *b"r25 ", *b"r11 "];

fn add_base(loot: &mut Loot, guid: u32, code: &[u8; 4]) {
    let mut claw = make_item(&loot.data.tables, guid, code, mode::CONTAINER, 0, 0);
    claw.flags |= flag::SOCKETED;
    claw.set(stat::ITEM_NUMSOCKETS, 3);
    loot.inventory(0).items.push(claw);
}

fn socket(loot: &mut Loot, guid: u32, runes: [[u8; 4]; 3], ladder: bool, open: bool) {
    for (index, rune) in runes.iter().enumerate() {
        let cursor_item_id = guid + index as u32 + 1;
        let filler = make_item(&loot.data.tables, cursor_item_id, rune, mode::CURSOR, PAGE_NONE, 0);
        loot.inventory(0).items.push(filler);
        let packet = ClientMessage::InsertSocket(c2s::InsertSocket { cursor_item_id, item_id: guid }).encode();
        assert_eq!(loot.socket_item_in_game(0, &packet, ladder, open), Status::Ok);
        let item = loot.inventory(0).items.iter().find(|i| i.guid == guid).unwrap();
        assert_eq!(item.socketed.len(), index + 1);
        if index < 2 {
            assert_eq!(item.flags & flag::RUNEWORD, 0);
        }
    }
}

/// Keep both weapon bases and the dual-claw animation identical across combat cases.
pub(in crate::character) fn equipped_claws(data: &Arc<LootData>, tables: &dyn SaveTables, mosaics: u8) -> ItemList {
    let mut loot = Loot::new(Arc::clone(data), 42);
    loot.set_native_inventory_owner(0, ASSASSIN, 3).unwrap();
    loot.inventory(0).native = true;
    let wearer = crate::item::equip::Wearer {
        class_id: i32::from(ASSASSIN), level: 60, strength: 100, dexterity: 100, weapon_req_percent: 0, expansion: true,
    };
    for (guid, slot) in [(100, 4), (200, 5)] {
        add_base(&mut loot, guid, b"9tw ");
        if slot - 4 < mosaics {
            socket(&mut loot, guid, RUNES, false, true);
        }
        assert!(loot.equip_stored_item(0, guid, slot, &wearer));
    }
    let items = inventory(&data.tables, &loot.inventories[0].items).unwrap();
    list(&items, tables).unwrap()
}

fn effective(area: &Area, claws: i32) {
    let owner = &area.st.units[0];
    assert_eq!(owner.stat(NO_CONSUME), 50 * claws);
    assert_eq!(owner.stat((50 << 16) | 188), 2 * claws);
    for skill in [254, 255] {
        assert_eq!(skill_level(&area.st, 0, skill, OWN), Some(1 + 2 * claws));
    }
    assert_eq!(skill_level(&area.st, 0, 252, OWN), Some(1));
}

fn check_equipment(source: &mut DataSource, data: &Arc<LootData>, tables: &dyn SaveTables, edition: u8) {
    let mut area = kill_award_area();
    area.st.rules.native_d2r = true;
    area.st.rules.expansion = true;
    let experience = source.read_gameplay(EXPERIENCE_MEMBER).unwrap().unwrap().bytes;
    area.st.rules.experience = ExperienceTable::parse_for(&experience, PlayerClasses::RotW).unwrap();
    let unit = &mut area.st.units[0];
    unit.class_id = i32::from(ASSASSIN);
    unit.set(player_stat::LEVEL, 90);
    unit.set(player_stat::STRENGTH, 150);
    unit.set(player_stat::DEXTERITY, 150);
    for skill in [252, 254, 255] {
        area.st.combat.set_player_skill(0, skill, 1);
    }
    let mut loot = Loot::new(Arc::clone(data), 42);
    loot.set_native_inventory_owner(0, ASSASSIN, edition).unwrap();
    loot.inventory(0).native = true;
    area.st.loot = Some(loot);
    for (guid, code, slot) in [(100, b"9tw ", 4), (200, b"7tw ", 5)] {
        let wearer = item_bridge::wearer(&area.st, 0);
        let loot = area.st.loot.as_mut().unwrap();
        add_base(loot, guid, code);
        if slot == 5 {
            assert!(loot.equip_stored_item(0, guid, slot, &wearer));
            loot.inventory(0).validate_skills = false;
        }
        socket(loot, guid, RUNES, false, true);
        let item = loot.inventory(0).items.last().unwrap();
        assert_ne!(item.flags & flag::RUNEWORD, 0);
        assert_eq!(affix::mod_total(item, NO_CONSUME), 50);
        assert_eq!(affix::mod_total(item, 93), 20);
        assert!((200..=250).contains(&affix::mod_total(item, 17)));
        for element in [329, 330, 331] {
            assert!((8..=15).contains(&affix::mod_total(item, element)));
        }
        if slot == 4 {
            assert!(loot.equip_stored_item(0, guid, slot, &wearer));
        } else {
            assert!(loot.inventory(0).validate_skills);
        }
        stats::recalc_equipment(&mut area.st, 0, 0, None);
        effective(&area, i32::from(slot) - 3);
    }
    for guid in [200, 100] {
        stats::update_weapon_stats(&mut area.st, 0, WeaponStats::Damage { selected: Some(guid), reset: true });
        effective(&area, 2);
    }

    // Write both rolls and all six fillers, then join a game where new
    // crafting is restricted. Existing rolls must not change on re-entry.
    let saved = inventory(&data.tables, &area.st.loot.as_ref().unwrap().inventories[0].items).unwrap();
    let mut save = native_save_with_tables(&saved[0], tables);
    save.head.header.class = ASSASSIN;
    let head::HeaderLadder::LadderV104(header) = &mut save.head.header.ladder else { panic!() };
    header.game_version = edition;
    if edition == 2 {
        save.items.tail.as_mut().unwrap().demon = None;
    }
    save.items.player = list(&saved, tables).unwrap();
    let bytes = save.encode_native(tables).unwrap();
    let parsed = D2rSave::parse_native(&bytes, tables).unwrap();
    let mut fresh = Loot::new(Arc::clone(data), 77);
    load(&parsed, tables).unwrap().restore_player(&mut fresh, 0, 0, area.st.units[0].guid).unwrap();
    assert_eq!(inventory(&data.tables, &fresh.inventory(0).items).unwrap(), saved);
    area.st.loot = Some(fresh);
    area.st.ladder = true;
    // Greater Talons require less dexterity than Runic Talons.
    area.st.units[0].set(player_stat::DEXTERITY, 100);
    assert!(item_bridge::sync_loaded_equipment(&mut area.st, 0, 0));
    effective(&area, 1);
    assert_ne!(area.st.loot.as_ref().unwrap().inventories[0].items[1].flags & flag::DISABLED, 0);
    area.st.units[0].set(player_stat::DEXTERITY, 150);
    stats::recalc_equipment(&mut area.st, 0, 0, None);
    effective(&area, 2);
    for count in [0, 2] {
        area.st.loot.as_mut().unwrap().weapon_swap_items(0).unwrap();
        stats::recalc_equipment(&mut area.st, 0, 0, None);
        effective(&area, count);
    }
    let after = inventory(&data.tables, &area.st.loot.as_ref().unwrap().inventories[0].items).unwrap();
    for (before, now) in saved.iter().zip(&after) {
        assert_eq!(before.item.ext, now.item.ext);
        assert_eq!(before.socketed, now.socketed);
    }
    area.st.loot.as_mut().unwrap().inventory(0).items[0].flags |= flag::BROKEN;
    stats::recalc_equipment(&mut area.st, 0, 0, None);
    effective(&area, 1);
    area.st.units[0].set(player_stat::LEVEL, 1);
    stats::recalc_equipment(&mut area.st, 0, 0, None);
    effective(&area, 0);
}

#[test]
#[ignore = "requires installed native tables via D2_SERVER_TEST_DATA_D2R"]
fn native_mosaic_socket_save_and_active_claw_bonuses() {
    let paths: Vec<_> = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    assert!(!paths.is_empty(), "set D2_SERVER_TEST_DATA_D2R or D2_SERVER_TEST_DATA_D2R_INSTALL");
    for path in paths {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        eprintln!("checking Mosaic in {} build {:?}", path.display(), source.data_build().unwrap());
        let native = NativeTables::read(&mut source).unwrap();
        let data = Arc::new(LootData::load(&mut source).unwrap());
        assert_eq!(data.tables.stat_save[NO_CONSUME as usize].save_bits, 7);
        let mut loot = Loot::new(Arc::clone(&data), 3);
        assert!(loot.set_native_inventory_owner(0, ASSASSIN, 1).is_none());
        for edition in [2, 3] {
            for (ladder, open) in [(true, true), (true, false), (false, false)] {
                let mut loot = Loot::new(Arc::clone(&data), 4);
                loot.set_native_inventory_owner(0, ASSASSIN, edition).unwrap();
                loot.inventory(0).native = true;
                add_base(&mut loot, 100, b"9tw ");
                socket(&mut loot, 100, RUNES, ladder, open);
                assert_eq!(loot.inventory(0).items[0].flags & flag::RUNEWORD, 0);
            }
            let mut reversed = RUNES;
            reversed.reverse();
            let mut loot = Loot::new(Arc::clone(&data), 5);
            loot.set_native_inventory_owner(0, ASSASSIN, edition).unwrap();
            loot.inventory(0).native = true;
            add_base(&mut loot, 100, b"9tw ");
            socket(&mut loot, 100, reversed, false, true);
            add_base(&mut loot, 200, b"crs ");
            socket(&mut loot, 200, RUNES, false, true);
            assert!(loot.inventory(0).items.iter().all(|i| i.flags & flag::RUNEWORD == 0));
            check_equipment(&mut source, &data, native.save_tables(), edition);
        }
    }
}
