use super::*;
use crate::item::{
    generate::{PAGE_NONE, flag, stat},
    ground::LootData,
    inventory_grid::{InventoryGrids, Layout},
    item_save_replenish_tests::make_item,
    tables::{ITEMS_STRIDE, ItemRow, StatSave},
    trade::PAGE_TRADE_OWN,
};
use d2_save::layout::{char_stats::CharStat, d2r_head as head, d2r_item_lists::DemonSection};
use d2_tables::{BaseColumns, StatColumns};

mod live_stats;
pub(in crate::character) mod mosaic;
mod transfers;

struct Tables;

impl SaveTables for Tables {
    fn base(&self, code: [u8; 4]) -> Option<BaseColumns> {
        matches!(&code, b"rin " | b"r01 ").then_some(BaseColumns::default())
    }

    fn stat(&self, id: u16) -> Option<StatColumns> {
        (u32::from(id) == stat::ITEM_NUMSOCKETS).then_some(StatColumns { save_bits: 4, ..Default::default() })
    }
}

fn loot() -> Loot {
    let row = |code: &[u8; 4], compact: bool| {
        let mut bytes = vec![0; ITEMS_STRIDE];
        bytes[0x80..0x84].copy_from_slice(code);
        bytes[0x10f..=0x110].copy_from_slice(&[1, 1]);
        bytes[0x137] = u8::from(!compact);
        bytes[0x143] = u8::from(compact);
        ItemRow(bytes)
    };
    let mut tables = ItemTables::synthetic(vec![row(b"rin ", false), row(b"r01 ", true)], vec![], vec![]);
    let mut grids = vec![0; 4 + 30 * 0xf0];
    grids[..4].copy_from_slice(&30u32.to_le_bytes());
    for grid in grids[4..].chunks_exact_mut(0xf0) {
        grid[0x10..=0x11].copy_from_slice(&[10, 4]);
    }
    tables.inventory_grids = InventoryGrids::from_bin(&grids, Layout::Native).unwrap();
    tables.stat_save = vec![StatSave::default(); 195];
    tables.stat_save[194].save_bits = 4;
    Loot::new(Arc::new(LootData::new(tables)), 42)
}

fn tree(tables: &ItemTables) -> SavedItem {
    let mut root = make_item(tables, 81, b"rin ", mode::CONTAINER, 0, 0);
    root.flags |= flag::SOCKETED;
    root.set(stat::ITEM_NUMSOCKETS, 1);
    root.socketed.push(make_item(tables, 82, b"r01 ", mode::SOCKETED, PAGE_NONE, 0));
    let mut saved = native::snapshot(tables, &root).unwrap();
    saved.d2r.realm = Some(vec![1, 2, 3, 4]);
    saved.socketed[0].d2r.realm = Some(vec![5, 6, 7, 8]);
    saved.socketed[0].d2r.stash_stack = Some(7);
    saved
}

fn native_save(item: &SavedItem) -> D2rSave {
    native_save_with_tables(item, &Tables)
}

pub(in crate::character) fn trade_binding_fixture() -> (Loot, D2rSave, impl SaveTables) {
    let loot = loot();
    let first = tree(&loot.data.tables);
    let mut second = first.clone();
    second.item.x = 1;
    let mut save = native_save(&first);
    save.items.player = list(&[first, second], &Tables).unwrap();
    (loot, save, Tables)
}

fn native_save_with_tables(item: &SavedItem, tables: &dyn SaveTables) -> D2rSave {
    let mut save = D2rSave::default();
    let h = &mut save.head.header;
    h.version = VERSION;
    h.stats = 16;
    h.skills = 30;
    h.class = 7;
    h.skill_keys = vec![Default::default(); 16];
    h.selected_skills = vec![Default::default(); 4];
    h.component = vec![0; 16];
    h.comp_color = vec![0; 16];
    h.town = vec![0; 3];
    h.preview_items = vec![Default::default(); 4];
    h.preview_name = vec![0; 96];
    h.ladder = head::HeaderLadder::LadderV104(head::LadderV104 {
        game_version: 3,
        save_times: vec![0; 6],
        experiences: vec![0; 6],
        ..Default::default()
    });
    save.head.quests = head::Quests { version: 6, size: 298, records: vec![head::QuestRecord { words: vec![0; 48] }; 3] };
    save.head.waypoints =
        head::Waypoints { unk_02: 1, size: 80, records: vec![head::WaypointRecord { history: vec![0; 8], ..Default::default() }; 3] };
    save.head.intro = head::PlayerIntro { size: 52, quest_intro: vec![vec![0; 8]; 3], npc_intro: vec![vec![0; 8]; 3] };
    save.skills.ranks = vec![0; 30];
    save.stats.stats.push(CharStat { id: 511, ..Default::default() });
    save.items.player = list(std::slice::from_ref(item), tables).unwrap();
    save.items.tail.get_or_insert_default().demon = Some(DemonSection { section_version: 1, padding: 9, ..Default::default() });
    save.items.trailing = vec![0x51, 0x37];
    let bytes = save.encode_native(tables).unwrap();
    D2rSave::parse_native(&bytes, tables).unwrap()
}

fn live(item: SavedItem) -> LiveSave {
    live_items(vec![item])
}

fn live_items(player: Vec<SavedItem>) -> LiveSave {
    let snapshot = Snapshot { player, corpse: None, merc: None, equipment: Vec::new(), golem: None };
    LiveSave { native_items: Some(Ok(snapshot)), ..Default::default() }
}

#[test]
fn native_trade_rollback_and_transfer_keep_socket_metadata_with_new_guids() {
    let mut loot = loot();
    let data = Arc::clone(&loot.data);
    let original = tree(&data.tables);
    let save = native_save(&original);
    let loaded = load(&save, &Tables).unwrap();
    loaded.restore_player(&mut loot, 0, 20, 1).unwrap();
    let before = loot.inventory(0).items[0].clone();
    assert_eq!(native::snapshot(&data.tables, &before).unwrap(), original);
    loot.backup_trade_items(0);
    loot.inventory(0).items.clear();
    loot.restore_trade_items(0, 1);
    loot.free_trade_items(0);
    let restored = &mut loot.inventory(0).items[0];
    assert_ne!(before.guid, restored.guid);
    assert_ne!(before.socketed[0].guid, restored.socketed[0].guid);
    assert_eq!(native::snapshot(&data.tables, restored).unwrap(), original);
    restored.page = PAGE_TRADE_OWN;
    let mut receiver = loaded.clone();
    receiver.player.clear();
    receiver.restore_player(&mut loot, 1, 0, 2).unwrap();
    assert!(loot.move_trade_offer(0, 1, 1, 2));
    assert!(loot.inventory(0).items.is_empty());
    let transferred = native::snapshot(&data.tables, &loot.inventory(1).items[0]).unwrap();
    assert_eq!(transferred.d2r, original.d2r);
    assert_eq!(transferred.socketed, original.socketed);
}

#[test]
fn native_write_rejects_loss_and_keeps_unrelated_sections() {
    let loot = loot();
    let original = tree(&loot.data.tables);
    let mut save = native_save(&original);
    let untouched = save.clone();
    let baseline = live(original.clone());
    let mut moved = original;
    moved.item.x = 256;
    assert!(apply(&mut save, &baseline, &live(moved.clone()), &Tables).is_err());
    assert_eq!(save, untouched);
    moved.item.x = 4;
    let mut live = live(moved.clone());
    let state = live.native_items.as_mut().unwrap().as_mut().unwrap();
    state.merc = Some(MercSaveData { guid: 10, seed: 1, name_index: 2, hireling_id: 3, experience: 4, dead: true });
    let mut equipped = moved.clone();
    equipped.item.mode = u32::from(mode::EQUIPMENT);
    equipped.item.body_loc = 4;
    equipped.item.page = 0;
    state.equipment.push(equipped.clone());
    state.golem = Some(equipped.clone());
    state.corpse = Some(Body { guid: 9, x: 7, y: 8, items: vec![equipped.clone()] });
    apply(&mut save, &baseline, &live, &Tables).unwrap();
    assert_eq!(save.items.trailing, untouched.items.trailing);
    assert_eq!(save.items.tail.as_ref().unwrap().demon, untouched.items.tail.unwrap().demon);
    assert_eq!(save.head.header.merc.flags, MERC_DEAD);
    let loaded = load(&save, &Tables).unwrap();
    assert_eq!(loaded.player, [moved]);
    assert_eq!(loaded.corpse.as_deref(), Some(std::slice::from_ref(&equipped)));
    assert_eq!(loaded.equipment, [equipped.clone()]);
    assert_eq!(loaded.golem, Some(equipped));
}

#[test]
fn native_restore_rejects_overlaps_and_invalid_socket_modes() {
    let mut loot = loot();
    let original = tree(&loot.data.tables);
    let mut save = native_save(&original);
    let mut loaded = load(&save, &Tables).unwrap();
    loaded.player.push(original);
    assert!(loaded.restore_player(&mut loot, 0, 0, 1).is_err());
    save.items.player.items[0].socketed[0].item.mode = mode::CURSOR;
    assert!(load(&save, &Tables).is_err());
}

#[test]
fn native_death_and_room_retirement_keep_the_filler_record() {
    let mut loot = loot();
    let data = Arc::clone(&loot.data);
    let mut original = tree(&data.tables);
    original.item.mode = u32::from(mode::CURSOR);
    original.item.page = 0;
    let loaded = load(&native_save(&original), &Tables).unwrap();
    loaded.restore_player(&mut loot, 0, 0, 1).unwrap();
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 8);
    let death = loot.create_corpse_items(&mut map, 0, 1, 7, 2, (2, 2), Some(1), 10);
    assert_eq!(death.in_body.len(), 1);
    let item = loot.corpses[0].inventory.items.pop().unwrap();
    let body = native::snapshot(&data.tables, &item).unwrap();
    assert_eq!(body.socketed, original.socketed);
    assert_eq!(body.d2r, original.d2r);
    let guid = item.guid;
    loot.drop_item_at(&mut map, None, item, (1, (2, 2)), 11);
    assert_eq!(loot.save_inactive_items(1, 12), 1);
    let ids = loot.restore_inactive_items(&mut map, 1, 13);
    assert_ne!(ids[0], guid);
    let recovered = native::snapshot(&data.tables, &loot.items[0].item).unwrap();
    assert_eq!(recovered.socketed, original.socketed);
    assert_eq!(recovered.d2r, original.d2r);
}

#[test]
fn an_item_picked_from_the_ground_saves_while_on_the_cursor() {
    let loot = loot();
    let mut held = make_item(&loot.data.tables, 81, b"rin ", mode::CURSOR, PAGE_NONE, 0);
    held.pos = (4890, 4246);
    let saved = native::snapshot(&loot.data.tables, &held).unwrap();
    record(&saved, &Tables).unwrap();
}

/// Swordguard carries 64 of stat 214, whose field holds 63 at most.
#[test]
fn every_installed_unique_and_set_item_saves_and_reloads() {
    use crate::character::native_load::NativeTables;
    use crate::item::{drop::quality, generate::{create_item_instance, drop_context}};

    let paths = ["D2_SERVER_TEST_DATA_D2R", "D2_SERVER_TEST_DATA_D2R_INSTALL"].into_iter().filter_map(std::env::var_os);
    for path in paths.flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>()) {
        let mut source = crate::data_source::DataSource::open_native_d2r(&path).unwrap();
        let native = NativeTables::read(&mut source).unwrap();
        let save = native.save_tables();
        let mut loot = Loot::new(Arc::new(LootData::load(&mut source).unwrap()), 42);
        let data = Arc::clone(&loot.data);
        let tables = &data.tables;
        let mut failed = Vec::new();
        for (kind, rows) in [(quality::UNIQUE, &tables.uniques), (quality::SET, &tables.sets)] {
            for (index, row) in rows.iter().enumerate() {
                let Some(class_id) = tables.class_from_code(row.code) else { continue };
                let ctx = drop_context(class_id, kind, index as i32 + 1, 0, 0, 99, (0, 0), true, 2);
                let Some(mut item) = create_item_instance(tables, &mut loot, &ctx).filter(|item| item.quality == kind) else { continue };
                item.flags |= flag::IDENTIFIED;
                (item.mode, item.page) = (mode::CONTAINER, 0);
                let stored = native::snapshot(tables, &item).map_err(|e| e.to_string()).and_then(|saved| {
                    let bytes = record(&saved, save).map_err(|e| e.to_string())?;
                    assert_eq!(read_record(&bytes, false, save).unwrap(), saved);
                    Ok(())
                });
                if let Err(e) = stored {
                    failed.push(format!("{} (rolled row {}): {e}", String::from_utf8_lossy(&row.name), item.file_index));
                }
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }
}
