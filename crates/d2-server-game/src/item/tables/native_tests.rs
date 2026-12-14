use super::*;
use crate::data_source::DataSource;
use crate::item::{
    affix,
    drop::quality,
    equip::Wearer,
    generate::{Item, flag, mode},
    ground::LootData,
    item_save_replenish_tests::make_item,
    pickable::{Pickable, check_if_pickable},
    pickup::PAGE_INVENTORY,
    skill_select::SkillRule,
    skill_use::Gear,
    stats::player_item_stats,
};
use crate::seed::Seed;

#[test]
fn native_advanced_stash_flags_follow_combined_item_classes() {
    let mut source = |file: &str| {
        let text = match file {
            "weapons.txt" => "code\tAdvancedStashStackable\r\nabc\t1\r\n",
            "armor.txt" => "code\tAdvancedStashStackable\r\ndef\t0\r\nghi\t1\r\n",
            "misc.txt" => "code\tAdvancedStashStackable\r\njkl\t1\r\nmno\t0\r\n",
            _ => "*comment\r\nrow\r\n",
        };
        Some(text.as_bytes().to_vec())
    };
    let compiled = crate::data_tables::compile_native(&mut source, &|_| 0);
    assert_eq!(compiled.error, None);
    let mut tables = ItemTables::synthetic(vec![ItemRow(vec![0; ITEMS_STRIDE]); 5], vec![], vec![]);
    tables.weapons = 1;
    tables.armor = 2;
    tables.items[4].0[0x132] = 1;
    assert!(!tables.advanced_stash_stackable(4));
    tables.load_native_items(&[0; 4]).unwrap();
    let mut read = |name: &str| Ok(compiled.bins[name.rsplit('\\').next().unwrap()].clone());
    tables.load_native_stash_flags(&mut read).unwrap();
    assert_eq!([-1, 0, 1, 2, 3, 4, 5].map(|class| tables.advanced_stash_stackable(class)),
        [false, true, false, true, true, false, false]);
    tables.weapons = 2;
    assert_eq!(tables.load_native_stash_flags(&mut read).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn native_type_codes_preserve_ancestry_and_never_fall_back_to_legacy_slots() {
    let mut types = vec![ItemTypeRow(vec![0; ITEMTYPES_STRIDE]); 110];
    for (index, code) in [(7, b"h2h "), (8, b"rune"), (67, b"warl"), (74, b"cloa"), (76, b"circ")] {
        types[index].0[..4].copy_from_slice(code);
    }
    types[109].0[4..6].copy_from_slice(&7i16.to_le_bytes());
    types[109].0[6..8].copy_from_slice(&67i16.to_le_bytes());
    let items = [67i16, 74, 76, 109, 8].map(|id| {
        let mut row = ItemRow(vec![0; ITEMS_STRIDE]);
        row.0[0x11e..0x120].copy_from_slice(&id.to_le_bytes());
        row
    });
    let mut tables = ItemTables::synthetic(items.into(), types, vec![]);
    assert!(tables.is_hand_to_hand(0));
    assert!(tables.is_rune(1));
    assert!(tables.is_hireling_potion(2));
    tables.load_native_items(&[0; 4]).unwrap();
    assert!(!tables.is_hand_to_hand(0));
    assert!(!tables.is_rune(1));
    assert!(!tables.is_hireling_potion(2));
    assert!(tables.is_hand_to_hand(3) && tables.is_a(3, 67));
    assert!(tables.is_rune(4));
    let gear = Gear { tables: &tables, items: &[], primary: None, class_id: 6, skills: &[] };
    let rule = |id| SkillRule { itypea: [id, 0, 0], ..Default::default() };
    assert!(gear.weapon_requirements(&rule(7), 1));
    assert!(!gear.weapon_requirements(&rule(67), 1));
}

#[test]
fn levitation_mastery_combines_weapon_and_socket_percent_before_ethereal_discount() {
    use crate::item::equip::check_equip_requirements;

    let mut types = vec![ItemTypeRow(vec![0; ITEMTYPES_STRIDE]); 5];
    types[2].0[..4].copy_from_slice(b"weap");
    types[3].0[4] = 2;
    types[3].0[0x21] = 0xff;
    types[4].0[0x21] = 0xff;
    let items = [(b"test", 3), (b"helm", 4)].map(|(code, ty)| {
        let mut row = ItemRow(vec![0; ITEMS_STRIDE]);
        row.0[0x80..0x84].copy_from_slice(code);
        row.0[0x11e] = ty;
        row.0[0x10a] = 55;
        row.0[0x10c] = 39;
        row.0[0x13f] = 12;
        row
    });
    let mut tables = ItemTables::synthetic(items.into(), types, vec![]);
    let mut weapon = make_item(&tables, 1, b"test", mode::CONTAINER, 0, 0);
    let helmet = make_item(&tables, 2, b"helm", mode::CONTAINER, 0, 0);
    let wearer = Wearer { class_id: 7, level: 12, strength: 50, dexterity: 36, weapon_req_percent: -10, expansion: true };
    assert!(!check_equip_requirements(&tables, &weapon, &[], &wearer, false));
    tables.load_native_items(&[0; 4]).unwrap();
    let meets = |item: &Item, w: Wearer| check_equip_requirements(&tables, item, &item.socketed, &w, true);
    assert!(meets(&weapon, wearer));
    assert!(!meets(&helmet, wearer));
    assert!(!meets(&weapon, Wearer { strength: 49, ..wearer }));
    assert!(!meets(&weapon, Wearer { dexterity: 35, ..wearer }));
    assert!(!meets(&weapon, Wearer { level: 11, ..wearer }));

    weapon.set(91, -5);
    let mut filler = helmet;
    filler.set(91, -5);
    weapon.socketed.push(filler);
    weapon.flags |= flag::ETHEREAL;
    let reduced = Wearer { strength: 34, dexterity: 22, ..wearer };
    assert!(meets(&weapon, reduced));
    assert!(!meets(&weapon, Wearer { strength: 33, ..reduced }));
    assert!(!meets(&weapon, Wearer { dexterity: 21, ..reduced }));
    weapon.flags &= !flag::IDENTIFIED;
    assert!(!meets(&weapon, reduced));
}

#[test]
fn native_property_groups_link_after_properties_and_draw_on_the_item() {
    let mut source = |file: &str| {
        let text = match file {
            "itemstatcost.txt" => "Stat\r\nfirst\r\nsecond\r\n",
            "properties.txt" => "code\tfunc1\tstat1\r\na\t1\tfirst\r\nb\t1\tsecond\r\n",
            "propertygroups.txt" => concat!(
                "code\tPickMode\tProp1\tModMin1\tModMax1\tChance1\tProp2\tModMin2\tModMax2\tChance2\r\n",
                "all\t0\ta\t-2\t-2\t0\tb\t3\t3\t0\r\n",
                "repeat\t1\ta\t4\t4\t1\tb\t5\t5\t0\r\n",
                "distinct\t2\ta\t6\t6\t1\tb\t7\t7\t3\r\n",
            ),
            "uniqueitems.txt" => "prop1\tprop2\tprop3\r\nall\trepeat\tdistinct\r\n",
            _ => "*comment\r\nrow\r\n",
        };
        Some(text.as_bytes().to_vec())
    };
    let compiled = crate::data_tables::compile_native(&mut source, &|_| 0);
    assert_eq!(compiled.error, None);
    let bins = compiled.bins;
    let mut tables = ItemTables::synthetic(vec![ItemRow(vec![0; ITEMS_STRIDE])], vec![], vec![]);
    tables.stat_save = vec![StatSave::default(); 2];
    tables.affix.properties = bins["properties.bin"][4..].chunks_exact(PROPERTIES_STRIDE)
        .map(|r| PropertyRow(r.to_vec())).collect();
    tables.load_native_items(&bins["propertygroups.bin"]).unwrap();
    let unique = &bins["uniqueitems.bin"][4..];
    for (slot, expected) in [[-2, 3], [8, 0], [6, 7]].into_iter().enumerate() {
        let mut item = make_item(&tables, 1, &[0; 4], mode::CONTAINER, PAGE_INVENTORY, 0);
        let mut prop = Property::at(unique, 0x8c + 16 * slot);
        assert_eq!(prop.code, 2 + slot as i32);
        prop.min = 2;
        prop.max = 2;
        affix::apply_property(&tables, &mut item, 3, prop, 0, 0x40);
        assert_eq!([0, 1].map(|id| affix::mod_total(&item, id)), expected);
    }
}

fn rolled_charm(tables: &ItemTables, index: usize, seed: u32) -> Item {
    let code = tables.uniques[index].code.to_le_bytes();
    let mut item = make_item(tables, index as u32, &code, mode::CONTAINER, PAGE_INVENTORY, 0);
    item.quality = quality::UNIQUE;
    item.file_index = index as i32;
    item.item_seed = Seed::from_initial(seed);
    affix::apply_affix_stats(tables, &mut item, 3, None);
    item
}

fn check_sunders(tables: &ItemTables) {
    let wearer = Wearer { class_id: 1, level: 75, strength: 50, dexterity: 50, weapon_req_percent: 0, expansion: true };
    let bonuses = |item: &Item, level| player_item_stats(tables, std::slice::from_ref(item), None, &Wearer { level, ..wearer });
    // Original, pre-crafted and crafted rows, immunity, penalty and optional passive pierce.
    for (indices, immunity, resist, low, high, pierce) in [
        ([401, 426, 427], 187u32, 43u32, -90, -70, 335u32),
        ([402, 428, 433], 189, 39, -90, -70, 333),
        ([403, 429, 434], 190, 41, -90, -70, 334),
        ([404, 430, 435], 191, 45, -90, -70, 336),
        ([405, 431, 436], 192, 36, -20, -10, 366),
        ([406, 432, 437], 193, 37, -65, -45, 358),
    ] {
        for index in indices {
            let charm = rolled_charm(tables, index, 1);
            let active = bonuses(&charm, 75);
            assert_eq!(active[&(immunity << 16)], 300);
            assert!((low..=high).contains(&active[&(resist << 16)]));
            if index == indices[2] {
                assert_eq!(charm.item_type, 108);
                assert_eq!(active[&(resist << 16)], high);
                // The last group still rolls after a blank or unknown property slot.
                let reduction = [34u32, 35].map(|id| active.get(&(id << 16)).copied().unwrap_or(0));
                assert!((5..=10).contains(&reduction.into_iter().sum::<i32>()));
                assert!((5..=10).contains(&active[&(pierce << 16)]));
                let alternate = rolled_charm(tables, index, 2);
                assert!(!bonuses(&alternate, 75).contains_key(&(pierce << 16)));
            }
            assert!(bonuses(&charm, 74).is_empty());
            for page in [1, 3, 4] {
                assert!(bonuses(&Item { page, ..charm.clone() }, 75).is_empty());
            }
            for mode in [mode::CURSOR, mode::GROUND, mode::BELT] {
                assert!(bonuses(&Item { mode, ..charm.clone() }, 75).is_empty());
            }
            for flags in [charm.flags & !flag::IDENTIFIED, charm.flags | flag::BROKEN, charm.flags | flag::DISABLED] {
                assert!(bonuses(&Item { flags, ..charm.clone() }, 75).is_empty());
            }
        }
    }
    let cold = rolled_charm(tables, 427, 1);
    let fire = rolled_charm(tables, 433, 1);
    let ordinary = rolled_charm(tables, 426, 1);
    assert_eq!(check_if_pickable(tables, &cold, &[fire], &[], &[]), Pickable::No);
    assert_eq!(check_if_pickable(tables, &cold, &[ordinary], &[], &[]), Pickable::Yes);
}

#[test]
fn native_installed_item_types_and_carried_sunder_properties() {
    for path in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .filter(|path| !path.as_os_str().is_empty())
    {
        eprintln!("checking native items in {}", path.display());
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let data = LootData::load(&mut source).unwrap();
        let t = &data.tables;
        for (code, id) in [
            (b"warl", 67), (b"h2h ", 68), (b"phlm", 72), (b"rune", 75),
            (b"hpot", 77), (b"apot", 81), (b"wpot", 82), (b"csch", 108),
        ] {
            assert_eq!(t.type_from_code(code), Some(id));
        }
        let class = |code| t.class_from_code(u32::from_le_bytes(code)).unwrap();
        for code in [b"r01 ", b"rvl ", b"gcv ", b"pk1 "] {
            assert!(t.advanced_stash_stackable(class(*code)));
        }
        for code in [b"hp1 ", b"key ", b"wa1 ", b"ba1 "] {
            assert!(!t.advanced_stash_stackable(class(*code)));
        }
        for id in 0..=7 {
            assert_eq!(t.inventory_grids.page(id, 4, true, true), Some((10, 10)));
            assert_eq!(t.inventory_grids.page(id, 4, true, false), (id != 7).then_some((10, 10)));
        }
        assert!(t.is_a(class(*b"wa1 "), 67));
        assert!(!t.is_hand_to_hand(class(*b"wa1 ")));
        assert!(t.is_hand_to_hand(class(*b"ktr ")) && t.is_hand_to_hand(class(*b"9cs ")));
        assert!(t.is_primal_helm(class(*b"ba1 ")) && !t.is_primal_helm(class(*b"pa1 ")));
        let mut rune = make_item(t, 1, b"r01 ", mode::CONTAINER, 0, 0);
        assert_eq!(rune.item_type, 75);
        assert!(affix::apply_gem_stats(t, &mut rune, 0));
        assert!(!rune.mods.is_empty());
        for code in [b"hp1 ", b"rvs ", b"yps ", b"wms "] {
            assert!(t.is_hireling_potion(class(*code)));
        }
        for code in [b"mp1 ", b"vps ", b"ci0 "] {
            assert!(!t.is_hireling_potion(class(*code)));
        }
        check_sunders(t);
    }
}
