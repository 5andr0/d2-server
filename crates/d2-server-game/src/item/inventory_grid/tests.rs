use std::sync::Arc;

use d2_gs::d2gs_messages::{ClientMessage, c2s};
use d2_items::item_codec::MODE_STORED;

use super::*;
use crate::item::{
    generate::{PAGE_NONE, mode},
    ground::{GroundItem, Loot, LootData},
    item_save_replenish_tests::make_item,
    itemtail_tests::compact,
    pickup::{PAGE_INVENTORY, Status},
    tables::{ITEMS_STRIDE, ItemRow, ItemTables},
};

fn binary(count: u8) -> Vec<u8> {
    let mut bytes = vec![0; 4 + usize::from(count) * 0xf0];
    bytes[..4].copy_from_slice(&u32::from(count).to_le_bytes());
    for row in 0..count {
        let start = 0x14 + usize::from(row) * 0xf0;
        bytes[start..start + 2].copy_from_slice(&[row + 1, 4]);
    }
    bytes
}

#[test]
fn native_rows_keep_their_indices_in_both_screen_layouts() {
    let mut text = String::from("class\tgridX\tgridY\n");
    for row in 0..30 {
        if row == 10 {
            text.push_str("Expansion\t\t\n");
        }
        text.push_str(&format!("row{row}\t{}\t4\n", row + 1));
    }
    let table = Table::parse("inventory.txt", text.as_bytes());
    assert_eq!(InventoryGrids::from_table(&table, Layout::Legacy).for_class(0), None);
    for grids in [
        InventoryGrids::from_table(&table, Layout::Native),
        InventoryGrids::from_bin(&binary(30), Layout::Native).unwrap(),
    ] {
        for (class, row) in [0, 1, 2, 3, 4, 12, 13, 14].into_iter().enumerate() {
            let class = class as u8;
            let expected = Some([row as u8 + 1, 4]);
            assert_eq!(grids.native_backpack(class, 3), expected);
            assert_eq!(grids.native_backpack(class, 2), expected.filter(|_| class < 7));
            assert_eq!(grids.native_backpack(class, 1), expected.filter(|_| class < 5));
            assert_eq!(grids.for_class(class), expected.filter(|_| class < 7));
            let second = grids.layout.class_row(i32::from(class), true, true).unwrap();
            assert_eq!(second, row + 15);
            assert_eq!(grids.dimensions(second), Some((row as u8 + 16, 4)));
        }
        assert_eq!(grids.layout.hireling_row(false), 11);
        assert_eq!(grids.layout.hireling_row(true), 26);
        assert_eq!(grids.dimensions(26), None);
        assert_eq!(grids.native_backpack(8, 3), None);
        assert_eq!(grids.native_backpack(7, 4), None);
        assert_eq!(grids.page(7, 4, true, false), None);
        assert_eq!(grids.page(7, 0, false, true), None);
        for (page, width) in [(0, 15), (1, 7), (2, 8), (3, 10), (4, 11), (5, 15), (255, 15)] {
            assert_eq!(grids.page(7, page, true, true), Some((width, 4)));
        }
        assert_eq!(grids.page(0, 4, false, false), Some((9, 4)));
    }
}

#[test]
fn inventory_layout_comes_from_the_source_and_rejects_bad_record_counts() {
    let legacy = InventoryGrids::from_bin(&binary(32), Layout::Legacy).unwrap();
    assert_eq!(legacy.native_backpack(7, 3), None);
    assert_eq!(legacy.page(7, PAGE_INVENTORY, true, true), None);
    assert_eq!(legacy.page(7, 4, true, true), None);
    assert_eq!(legacy.page(5, 4, true, false), Some((13, 4)));
    assert_eq!(legacy.page(-1, 3, true, false), Some((10, 4)));
    assert_eq!(legacy.layout.class_row(6, false, true), Some(31));
    assert!(InventoryGrids::from_bin(&binary(32), Layout::Native).is_err());
    let mut bytes = binary(30);
    assert!(InventoryGrids::from_bin(&bytes, Layout::Legacy).is_err());
    assert!(InventoryGrids::from_bin(&bytes[..bytes.len() - 1], Layout::Native).is_err());
    bytes[0] = 32;
    assert!(InventoryGrids::from_bin(&bytes, Layout::Native).is_err());
    bytes[0] = 30;
    bytes[0x14 + 14 * 0xf0] = 0;
    assert_eq!(InventoryGrids::from_bin(&bytes, Layout::Native).unwrap().native_backpack(7, 3), None);
}

const CODE: &[u8; 4] = b"qpt ";

fn native_loot() -> Loot {
    let mut row = vec![0; ITEMS_STRIDE];
    row[0x80..0x84].copy_from_slice(CODE);
    row[0x10f..=0x110].copy_from_slice(&[1, 1]);
    let mut tables = ItemTables::synthetic(vec![ItemRow(row)], vec![], vec![]);
    let mut grids = InventoryGrids::from_bin(&binary(30), Layout::Native).unwrap();
    grids.rows[10] = (10, 10);
    grids.rows[14] = (10, 4);
    tables.inventory_grids = grids;
    Loot::new(Arc::new(LootData::new(tables)), 42)
}

#[test]
fn ground_pickup_uses_each_native_class_grid() {
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 8);
    for (class, width) in [(5, 13), (6, 14), (7, 10)] {
        let mut loot = native_loot();
        let mut picker = crate::item::pickup_tests::picker();
        picker.class_id = i32::from(class);
        loot.set_native_inventory_owner(0, class, 3).unwrap();
        let mut item = make_item(&loot.data.tables, 100, CODE, mode::GROUND, PAGE_NONE, 0);
        item.pos = (2, 2);
        loot.items.push(GroundItem::new(item, Some(1)));
        loot.pick_to_inventory(&mut map, 0, &picker, 100);
        assert!(loot.items.is_empty());
        assert_eq!(loot.inventory(0).items[0].pos, (width - 1, 3));
    }
}

#[test]
fn native_restore_and_cursor_placement_share_the_warlock_and_stash_bounds() {
    let mut loot = native_loot();
    let stored = |page, x, y| {
        let mut item = compact(CODE, MODE_STORED, x, y);
        item.page = page;
        item
    };
    assert_eq!(loot.set_native_inventory_owner(0, 7, 2), None);
    assert!(loot.restore_carried(0, &[stored(1, 0, 0)], 0).is_empty());
    assert_eq!(loot.set_native_inventory_owner(0, 7, 3), Some([10, 4]));
    let records = [
        stored(1, 9, 3), stored(1, 10, 3), stored(1, 9, 4),
        stored(5, 9, 9), stored(5, 10, 9), stored(5, 9, 10), stored(5, 9, 9),
    ];
    let restored = loot.restore_carried(0, &records, 0);
    assert_eq!(restored.iter().map(|r| r.record).collect::<Vec<_>>(), [0, 3]);
    let cursor = make_item(&loot.data.tables, 100, CODE, mode::CURSOR, PAGE_NONE, 0);
    loot.inventory(0).items.push(cursor);
    for (x, y, result) in [(10, 8, Status::BadParams), (9, 9, Status::BadParams), (9, 8, Status::Ok)] {
        let packet = ClientMessage::ItemToBuffer(c2s::ItemToBuffer { item_id: 100, x, y, page: 4 }).encode();
        assert_eq!(loot.item_to_inventory(0, 1, 7, &packet, true), result);
    }
    let placed = loot.inventory(0).items.last().unwrap();
    assert_eq!((placed.page, placed.pos), (4, (9, 8)));
}

#[test]
fn installed_native_inventory_matches_the_top_level_text_table() {
    let Some(paths) = std::env::var_os("D2_SERVER_TEST_DATA_D2R") else { return };
    for path in std::env::split_paths(&paths) {
        let mut archives = DataSource::open_native_d2r(&path).unwrap();
        let grids = InventoryGrids::read(&mut archives).unwrap();
        let member = archives.read(r"data\global\excel\inventory.txt").unwrap().unwrap();
        let text = InventoryGrids::from_table(&Table::parse("inventory.txt", &member.bytes), Layout::Native);
        for row in 0..30 {
            assert_eq!(grids.dimensions(row), text.dimensions(row), "row {row}");
        }
        assert_eq!(grids.native_backpack(7, 3), Some([10, 4]));
        assert_eq!(grids.page(0, 4, false, false), Some((6, 4)));
        assert_eq!(grids.page(7, 4, true, true), Some((10, 10)));
        assert_eq!(grids.dimensions(25), Some((10, 10)));
        assert_eq!(grids.page(7, 3, true, true), Some((3, 4)));
        assert!(archives.later_report().notes().is_empty());
    }
}
