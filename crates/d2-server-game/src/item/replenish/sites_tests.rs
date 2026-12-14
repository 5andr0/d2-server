use super::{Loot, STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY, item_stat_total, stat};
use crate::item::{
    affix::ModList,
    drop::quality,
    generate::{PAGE_NONE, drop_context, flag, mode},
    item_save_replenish_tests::{installed, make_item},
    pickup::{PAGE_INVENTORY, Picker},
};

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn fresh_ground_drops_arm_replenish_timers_on_creation_and_keep_them_on_pickup() {
    let (data, _) = installed();
    let mut loot = Loot::new(data.clone(), 41);
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 200);
    loot.current_frame = 200;

    // Skullder's Ire (unique Russet Armor, "xpl ") always rolls durability replenishment.
    let xpl = data.tables.class_from_code(u32::from_le_bytes(*b"xpl ")).expect("xpl ");
    let ctx = drop_context(xpl, quality::UNIQUE, -1, 0, -1, 60, (100, 100), true, 0);
    let item = loot.generate_ground_item(&ctx).expect("unique russet armor");
    let rate = item_stat_total(&item, STAT_REPLENISH_DURABILITY);
    assert!(rate > 0, "expected durability replenish rate on unique xpl");
    let guid = item.guid;
    let due = 200 + (2500 / rate + 1) as u32;
    assert_eq!(loot.replenish_timers.get(&guid), Some(&due));
    loot.put_treasure(&mut map, item, 1);

    // Damage the ground drop so ticking repairs it on the ground and reschedules.
    let max_dur = loot.items[0].item.stat(stat::MAXDURABILITY);
    loot.items[0].item.set(stat::DURABILITY, max_dur - 2);
    assert!(loot.tick_replenish(due - 1).is_empty());
    assert_eq!(loot.items[0].item.stat(stat::DURABILITY), max_dur - 2);
    assert!(loot.tick_replenish(due).is_empty());
    assert_eq!(loot.items[0].item.stat(stat::DURABILITY), max_dur - 1);
    let next_due = due + ((2500 / rate) + 1).max(125) as u32;
    assert_eq!(loot.replenish_timers.get(&guid), Some(&next_due));

    // Titan's Revenge (unique Ceremonial Javelin, "ama ") always rolls quantity replenishment.
    loot.current_frame = 300;
    let ama = data.tables.class_from_code(u32::from_le_bytes(*b"ama ")).expect("ama ");
    let jav_ctx = drop_context(ama, quality::UNIQUE, -1, 0, -1, 60, (101, 100), true, 0);
    let jav = loot.generate_ground_item(&jav_ctx).expect("unique ceremonial javelin");
    let qrate = item_stat_total(&jav, STAT_REPLENISH_QUANTITY);
    assert!(qrate > 0, "expected quantity replenish rate on unique ama");
    let jav_guid = jav.guid;
    let jav_due = 300 + (2500 / qrate + 1) as u32;
    assert_eq!(loot.replenish_timers.get(&jav_guid), Some(&jav_due));
    loot.put_treasure(&mut map, jav, 1);

    // Picking up the ground item later keeps its original creation timer intact.
    loot.current_frame = 350;
    let picker = Picker {
        guid: 42, pos: (101, 100), room: Some(1), level: 60, class_id: 0, expansion: true,
        strength: 80, dexterity: 120, weapon_req_percent: 0, quest_record: vec![0; 48],
        world_busy: false, alive: true, party_id: u16::MAX, party: Vec::new(),
    };
    assert!(!loot.pick_to_inventory(&mut map, 0, &picker, jav_guid));
    assert_eq!(loot.replenish_timers.get(&jav_guid), Some(&jav_due));
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn clear_cursor_and_delete_item_clears_item_and_filler_timers() {
    let (data, _) = installed();
    let mut loot = Loot::new(data.clone(), 42);
    let mut armor = make_item(&data.tables, 500, b"qui ", mode::CURSOR, PAGE_NONE, 0);
    armor.flags |= flag::SOCKETED;
    armor.set(stat::ITEM_NUMSOCKETS, 1);
    let mut mods = ModList { flags: 0x40, ..ModList::default() };
    mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
    armor.mods.push(mods);
    let mut filler = make_item(&data.tables, 501, b"gcv ", mode::SOCKETED, PAGE_NONE, 0);
    filler.place_in_socket(0);
    let mut fmods = ModList { flags: 0x40, ..ModList::default() };
    fmods.add(STAT_REPLENISH_DURABILITY, 0, 20);
    filler.mods.push(fmods);
    armor.socketed.push(filler);

    loot.refresh_item_and_fillers_replenish(&armor, 100);
    assert!(loot.replenish_timers.contains_key(&500));
    assert!(loot.replenish_timers.contains_key(&501));
    loot.inventory(0).items.push(armor);

    let deleted = loot.clear_cursor_and_delete_item(0, 42).expect("deleted cursor item");
    assert_eq!(deleted.guid, 500);
    assert!(!loot.replenish_timers.contains_key(&500));
    assert!(!loot.replenish_timers.contains_key(&501));
    assert!(loot.replenish_timers.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn belt_steal_clears_source_timer_and_arms_stolen_ground_clone() {
    let (data, _) = installed();
    let mut loot = Loot::new(data.clone(), 43);
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 200);
    let mut potion = make_item(&data.tables, 600, b"hp1 ", mode::BELT, PAGE_NONE, 0);
    potion.pos = (0, 0);
    let mut mods = ModList { flags: 0x40, ..ModList::default() };
    mods.add(STAT_REPLENISH_QUANTITY, 0, 10);
    potion.mods.push(mods);
    loot.refresh_item_replenish(&potion, 100);
    assert_eq!(loot.replenish_timers.get(&600), Some(&351));
    loot.inventory(0).items.push(potion);

    let stolen = loot.steal_potion_from_belt(&mut map, 0, (100, 100), Some(1), 500).expect("stolen");
    assert_eq!(stolen.original, 600);
    assert_ne!(stolen.clone, 600);
    assert!(!loot.replenish_timers.contains_key(&600), "consumed belt item timer cleared");
    assert_eq!(loot.replenish_timers.get(&stolen.clone), Some(&(500 + 251)), "cloned ground item armed");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn stack_merge_and_auto_stack_clear_destroyed_source_timers() {
    let (data, _) = installed();
    let mut loot = Loot::new(data.clone(), 44);
    let mut map = crate::item::drop_spot::open_area(1, (0, 0), 200);

    let make_jav = |guid: u32, m: u8, page: u8, pos: (i32, i32), qty: i32| {
        let mut item = make_item(&data.tables, guid, b"jav ", m, page, 0);
        item.pos = pos;
        item.set(stat::QUANTITY, qty);
        let mut mods = ModList { flags: 0x40, ..ModList::default() };
        mods.add(STAT_REPLENISH_QUANTITY, 0, 10);
        item.mods.push(mods);
        item
    };

    // 1. Carried stack merge (0x21) destroys cursor stack and clears its timer.
    let dst = make_jav(700, mode::CONTAINER, PAGE_INVENTORY, (0, 0), 5);
    let src = make_jav(701, mode::CURSOR, PAGE_NONE, (0, 0), 3);
    loot.refresh_item_replenish(&dst, 100);
    loot.refresh_item_replenish(&src, 120);
    loot.inventory(0).items.extend([dst, src]);
    let mut pkt = vec![0x21];
    pkt.extend_from_slice(&701u32.to_le_bytes());
    pkt.extend_from_slice(&700u32.to_le_bytes());
    assert_eq!(loot.merge_stackables(0, 42, &pkt), crate::item::pickup::Status::Ok);
    assert!(!loot.replenish_timers.contains_key(&701));
    assert_eq!(loot.replenish_timers.get(&700), Some(&351));

    // 2. Ground auto-stack pickup destroys the ground stack and clears its timer.
    let ground_jav = make_jav(702, mode::GROUND, PAGE_NONE, (100, 100), 4);
    loot.refresh_item_replenish(&ground_jav, 150);
    loot.put_on_ground(&mut map, crate::item::ground::GroundItem::new(ground_jav, Some(1)));
    let picker = Picker {
        guid: 42, pos: (100, 100), room: Some(1), level: 30, class_id: 0, expansion: true,
        strength: 80, dexterity: 80, weapon_req_percent: 0, quest_record: vec![0; 48],
        world_busy: false, alive: true, party_id: u16::MAX, party: Vec::new(),
    };
    assert!(!loot.pick_to_inventory(&mut map, 0, &picker, 702));
    assert!(!loot.replenish_timers.contains_key(&702));
    assert_eq!(loot.inventory(0).items[0].stat(stat::QUANTITY), 12);
}
