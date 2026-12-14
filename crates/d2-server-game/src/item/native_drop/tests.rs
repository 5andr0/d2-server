use super::{Condition, DropRules, conditions};
use crate::data_source::DataSource;
use crate::item::{
    affix::mod_total,
    drop::quality,
    generate::{ItemUnits, create_item_instance, drop_context},
    ground::LootData,
    tables::{ITEMS_STRIDE, ItemRow, ItemTables, NamedItem, SETITEMS_STRIDE, SetDef, UNIQUEITEMS_STRIDE},
};
use crate::seed::Seed;

struct Units(u32);

impl ItemUnits for Units {
    fn create_item_unit(&mut self) -> (u32, Seed, Seed) {
        (1, Seed::initial_default(), Seed::from_words(0, self.0))
    }
}

#[test]
fn native_drop_extensions_keep_row_order_and_reject_unknown_conditions() {
    let mut bytes = 3u32.to_le_bytes().to_vec();
    bytes.resize(4 + 3 * 0x118, 0);
    let rule = br#""cond('Difficulty', hell)""#;
    bytes[4..4 + rule.len()].copy_from_slice(rule);
    bytes[4 + 0x118 + 0x100] = 2;
    bytes[4 + 0x118 + 0x104] = 2;
    bytes[4 + 2 * 0x118 + 0x108] = 1;
    assert_eq!(conditions(&bytes, "unique", 3, true).unwrap(), [Condition::Hell, Condition::Always, Condition::Disabled]);
    assert!(conditions(&bytes, "unique", 2, true).is_err());
    bytes[5] = b'?';
    assert!(conditions(&bytes, "unique", 3, true).is_err());
}

fn tables() -> ItemTables {
    let mut base = ItemRow(vec![0; ITEMS_STRIDE]);
    base.0[0xFC] = 3;
    base.0[0x1A6..].copy_from_slice(&999u16.to_le_bytes());
    let mut tables = ItemTables::synthetic(vec![base], vec![], vec![]);
    let mut unique = NamedItem { name: vec![], code: 0, row: vec![0; UNIQUEITEMS_STRIDE] };
    unique.row[0x2C] = 1;
    unique.row[0x30] = 1;
    tables.uniques = vec![unique; 4];
    tables.uniques[0].row[0x2C] = 0;
    tables.uniques[1].row[0x30] = 15;
    tables.uniques[1].row[0x32..0x34].copy_from_slice(&1001u16.to_le_bytes());
    tables.uniques[3].row[0x34] = 75;
    tables.native_drops = Some(DropRules {
        bases: vec![Condition::Always],
        uniques: vec![Condition::Always, Condition::Always, Condition::Disabled, Condition::Hell],
        sets: vec![],
    });
    tables
}

#[test]
fn native_unique_roll_separates_rarity_from_carry_group_and_keeps_source_indices() {
    let mut tables = tables();
    let ctx = drop_context(0, quality::UNIQUE, 0, 0, 0, 75, (0, 0), true, 2);
    assert_eq!(tables.base_rarity(&tables.items[0]), 999);
    for (draw, expected) in [(0, 1), (14, 1), (15, 3), (16, 1)] {
        let item = create_item_instance(&tables, &mut Units(draw), &ctx).unwrap();
        assert_eq!((item.quality, item.file_index), (quality::UNIQUE, expected));
    }
    for (difficulty, level) in [(0, 75), (1, 75), (2, 74)] {
        let mut gated = ctx;
        gated.difficulty = difficulty;
        gated.item_level = level;
        assert_eq!(create_item_instance(&tables, &mut Units(15), &gated).unwrap().file_index, 1);
        gated.file_index = 4;
        assert_ne!(create_item_instance(&tables, &mut Units(15), &gated).unwrap().quality, quality::UNIQUE);
    }
    let mut named = ctx;
    named.file_index = 1;
    let item = create_item_instance(&tables, &mut Units(15), &named).unwrap();
    assert_eq!((item.quality, item.file_index, item.item_seed.words()), (quality::UNIQUE, 0, (0, 15)));
    named.file_index = 3;
    assert_ne!(create_item_instance(&tables, &mut Units(15), &named).unwrap().quality, quality::UNIQUE);
    named.file_index = 5;
    assert_ne!(create_item_instance(&tables, &mut Units(15), &named).unwrap().quality, quality::UNIQUE);
    tables.native_drops.as_mut().unwrap().bases[0] = Condition::Hell;
    named.difficulty = 1;
    assert!(create_item_instance(&tables, &mut Units(15), &named).is_none());
    tables.native_drops = None;
    assert_eq!(tables.base_rarity(&tables.items[0]), 3);
    assert_eq!(create_item_instance(&tables, &mut Units(15), &ctx).unwrap().file_index, 1);
}

#[test]
fn native_set_roll_uses_spawnable_and_parent_version() {
    let mut tables = tables();
    let mut set = NamedItem { name: vec![], code: 0, row: vec![0; SETITEMS_STRIDE] };
    set.row[0x34] = 1;
    tables.sets = vec![set; 2];
    tables.sets[1].row[0x24] = 1;
    tables.set_defs.push(SetDef { version: 100, ..Default::default() });
    tables.native_drops.as_mut().unwrap().sets = vec![Condition::Always; 2];
    let mut ctx = drop_context(0, quality::SET, 0, 0, 0, 75, (0, 0), true, 2);
    assert_eq!(create_item_instance(&tables, &mut Units(0), &ctx).unwrap().file_index, 1);
    ctx.file_index = 1;
    assert_eq!(create_item_instance(&tables, &mut Units(0), &ctx).unwrap().file_index, 0);
    ctx.item_format = 2;
    ctx.expansion = false;
    assert_ne!(create_item_instance(&tables, &mut Units(0), &ctx).unwrap().quality, quality::SET);
}

#[test]
fn installed_native_sunder_treasure_and_cube_outputs_keep_their_named_rows() {
    let mut paths = Vec::new();
    for variable in ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"] {
        if let Some(value) = std::env::var_os(variable) {
            paths.extend(std::env::split_paths(&value));
        }
    }
    for path in paths {
        let mut source = DataSource::open_native_d2r(&path).unwrap();
        let data = LootData::load(&mut source).unwrap();
        let tables = &data.tables;
        let cm3 = tables.class_from_code(u32::from_le_bytes(*b"cm3 ")).unwrap();
        let cs2 = tables.class_from_code(u32::from_le_bytes(*b"cs2 ")).unwrap();
        let mut random = drop_context(cm3, quality::UNIQUE, 0, 0, 0, 75, (0, 0), true, 2);
        // Gheed's Fortune occupies the first 15 slots. The six spawnable
        // grand charms follow, skipping the interleaved crafted row.
        for (draw, index) in (14..=21).zip([359, 426, 428, 429, 430, 431, 432, 359]) {
            assert_eq!(create_item_instance(tables, &mut Units(draw), &random).unwrap().file_index, index);
        }
        random.difficulty = 1;
        assert_eq!(create_item_instance(tables, &mut Units(15), &random).unwrap().file_index, 359);
        let tc = &data.tcs.classes[data.tcs.find("Sunder Charms").unwrap()];
        assert_eq!(tc.entries.len(), 6);
        for (pre, crafted, stat) in [(426, 427, 187), (428, 433, 189), (429, 434, 190), (430, 435, 191), (431, 436, 192), (432, 437, 193)] {
            let entry = tc.entries.iter().find(|e| i32::from(e.item_link_node_id) == pre).unwrap();
            assert_eq!(i32::from(entry.item_class_id), cm3);
            let mut ctx = drop_context(cm3, quality::UNIQUE, pre + 1, 0, 0, 75, (0, 0), true, 2);
            let item = create_item_instance(tables, &mut Units(1), &ctx).unwrap();
            assert_eq!((item.quality, item.file_index, mod_total(&item, stat)), (quality::UNIQUE, pre, 300));
            ctx.difficulty = 1;
            assert_ne!(create_item_instance(tables, &mut Units(1), &ctx).unwrap().quality, quality::UNIQUE);
            let recipe = data.cube_recipes.iter().find(|r| i32::from(r.inputs[0].unique_id) == pre + 1 && i32::from(r.inputs[0].quality) == quality::UNIQUE).unwrap();
            let out = recipe.outputs[0];
            assert_eq!((i32::from(out.class), i32::from(out.unique_id)), (cs2, crafted + 1));
            let mut ctx = drop_context(cs2, i32::from(out.quality), i32::from(out.unique_id), 0, 0, i32::from(out.lvl), (0, 0), true, 2);
            ctx.source_is_player = true;
            let item = create_item_instance(tables, &mut Units(1), &ctx).unwrap();
            assert_eq!((item.quality, item.file_index, mod_total(&item, stat)), (quality::UNIQUE, crafted, 300));
        }
        let random = drop_context(cs2, quality::UNIQUE, 0, 0, 0, 99, (0, 0), true, 2);
        assert_ne!(create_item_instance(tables, &mut Units(1), &random).unwrap().quality, quality::UNIQUE);
    }
}
