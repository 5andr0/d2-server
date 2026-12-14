//! Kick damage from the player's carried equipment.

use super::inventory_moves::{equipped, install_arms, loot_area, loot_data, on_cursor, run};
use super::*;
use crate::item::generate::flag;
use crate::item::ground::Loot;
use crate::item::pickup::{Status, UNIT_ITEM};
use d2_gs::item_commands::{BodyLoc::Feet, GridCell, ItemCommand, ItemGuid, StoragePage};
use d2_gs::ui_commands::UiCommand;

fn bounds(area: &mut Area) -> (i32, i32, i32) {
    area.with_ctx(|ctx| ctx.kick_damage_bounds(0))
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn kick_bounds_follow_boot_swaps_breakage_and_removal() {
    let (mut area, ids) = loot_area(&[
        (b"lbt ", |i| {
            equipped(Feet as u8)(i);
            i.flags |= flag::DISABLED;
        }),
        (b"vbt ", |i| on_cursor(None)(i)),
        (b"ssd ", |i| equipped(4)(i)),
    ]);
    let unit = &mut area.st.units[0];
    unit.class_id = 6;
    unit.set(stat::STRENGTH, 50);
    unit.set(stat::DEXTERITY, 40);
    unit.set(137, 2); // item_kickdamage counts twice with boots and once without.
    let leather = ItemGuid(ids[0]);
    let heavy = ItemGuid(ids[1]);
    assert_eq!(bounds(&mut area), (7, 12, 60));

    let swap = ItemCommand::SwapCursorWithBody { item: heavy, loc: Feet };
    assert_eq!(run(&mut area, swap.encode()), Status::Ok);
    assert_eq!(bounds(&mut area), (8, 14, 60));
    let store = ItemCommand::PlaceCursorItem { item: leather, cell: GridCell { x: 0, y: 0 }, page: StoragePage::Inventory };
    assert_eq!(run(&mut area, store.encode()), Status::Ok);
    assert_eq!(run(&mut area, UiCommand::SwapWeaponSets.encode()), Status::Ok);
    assert!(area.st.combat.arms[&0].weapon.is_none());
    assert_eq!(bounds(&mut area), (8, 14, 60));

    area.with_ctx(|ctx| ctx.break_item_guid(0, heavy.0));
    let boots = area.st.combat.arms[&0].boots.as_ref().unwrap();
    assert!(boots.broken && boots.guid == heavy.0);
    assert_eq!(bounds(&mut area), (8, 14, 60));
    assert_eq!(run(&mut area, ItemCommand::UnequipToCursor { loc: Feet }.encode()), Status::Ok);
    assert_eq!(bounds(&mut area), (2, 2, 0));
    assert_eq!(run(&mut area, ItemCommand::EquipCursorItem { item: heavy, loc: Feet }.encode()), Status::Ok);
    assert_eq!(bounds(&mut area), (8, 14, 60));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn kick_bounds_follow_ground_pickup_and_inventory_restore() {
    let (mut area, _) = loot_area(&[]);
    area.st.units[0].class_id = 6;
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    game.clients[0].class = 6;
    let loot = area.st.loot.as_mut().unwrap();
    let guid = loot.place(&mut area.st.map, *b"lbt ", (100, 100), 1, true, None).unwrap();
    loot.clear_update_data();
    assert_eq!(area.interact(&mut game, 0, u32::from(UNIT_ITEM), guid, false), Some(Status::Ok));
    assert_eq!(bounds(&mut area), (3, 8, 24));

    let loot = area.st.loot.as_mut().unwrap();
    loot.end_frame();
    let list = loot.carried_item_list(0);
    let data = loot_data();
    let records = d2_save::item_save::read_item_list(&list, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    let mut restored = Loot::new(data, 42);
    restored.inventory(0).class_id = Some(6);
    restored.inventory(0).expansion = true;
    let placed = restored.restore_loaded(0, &records, 0, ARCHER_GUID);
    restored.end_frame();
    assert_eq!(placed.len(), 1);
    assert!(restored.restored_items_match(0, &placed, &records, &list));
    area.st.loot = Some(restored);
    install_arms(&mut area);
    assert_eq!(area.st.combat.arms[&0].boots.as_ref().unwrap().guid, placed[0].guid);
    assert_eq!(bounds(&mut area), (3, 8, 24));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn kick_bounds_follow_corpse_recovery() {
    let (mut area, ids) = loot_area(&[(b"lbt ", |i| equipped(Feet as u8)(i))]);
    let mut game = Game { clients: vec![archer_client(0xFFFF, 0).client], ..Default::default() };
    area.player_death(0);
    let corpse = area.st.combat.corpses.last().unwrap().guid;
    assert_eq!(bounds(&mut area), (0, 0, 0));
    assert!(area.resurrect(&mut game, 0, 1));
    area.st.loot.as_mut().unwrap().end_frame();
    assert_eq!(area.interact(&mut game, 0, UNIT_PLAYER, corpse, false), Some(Status::Ok));
    assert_ne!(area.st.combat.arms[&0].boots.as_ref().unwrap().guid, ids[0]);
    assert_eq!(bounds(&mut area), (3, 8, 24));
}
