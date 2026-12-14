use super::{Loot, ReplenishTick, STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY, stat, update_item_stats};
use crate::item::{
    affix::ModList,
    generate::{Item, PAGE_NONE, flag, mode},
    item_save_replenish_tests::{installed, make_item},
    pickup::Picker,
};
use crate::path::CollisionMap;
use d2_save::item_save::read_item_list;

const OWNER: usize = 1;
const OBSERVER: usize = 0;
const BODY: u32 = 900;

fn leave_on_body(loot: &mut Loot, mut item: Item, rate_stat: u32) -> u32 {
    let original = item.guid;
    let mut list = ModList { flags: 0x40, ..ModList::default() };
    list.add(rate_stat, 0, 10);
    item.mods.push(list);
    loot.refresh_item_replenish(&item, 400);
    loot.inventory(OBSERVER);
    loot.inventory(OWNER).items.push(item);
    let death = loot.create_corpse_items(&mut CollisionMap::default(), OWNER, 42, 1, BODY, (10, 10), Some(1), 500);
    let clone = death.in_body[0].1;
    assert_ne!(clone, original);
    assert!(!loot.replenish_timers.contains_key(&original));
    assert_eq!(loot.replenish_timers.get(&clone), Some(&751));
    loot.end_frame();
    clone
}

fn check_repair(loot: &mut Loot, guid: u32, due: u32, value: i32) {
    assert!(loot.tick_replenish(due - 1).is_empty());
    assert_eq!(loot.corpses[0].inventory.items[0].stat(stat::DURABILITY), value - 1);
    let tick = ReplenishTick { client: OWNER, guid, stat_id: stat::DURABILITY, value, restored: false, max_durability: None };
    assert_eq!(loot.tick_replenish(due), [tick]);
    assert_eq!(loot.replenish_timers.get(&guid), Some(&(due + 251)));
    assert_eq!(loot.corpses[0].inventory.items[0].stat(stat::DURABILITY), value);
    let direct = std::mem::take(&mut loot.inventory(OWNER).direct);
    assert_eq!(direct, [update_item_stats(guid, true, stat::DURABILITY, value as u32, 0)]);
    assert!(loot.inventory(OBSERVER).direct.is_empty());
    let body = &loot.corpses[0].inventory;
    assert!(!body.refresh);
    assert!(body.updates.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn armor_repairs_on_fresh_and_loaded_bodies_and_keeps_its_deadline_on_pickup() {
    let (data, _) = installed();
    let mut loot = Loot::new(data.clone(), 30);
    let mut armor = make_item(&data.tables, 300, b"qui ", mode::EQUIPMENT, PAGE_NONE, 3);
    armor.set(stat::MAXDURABILITY, 20);
    armor.set(stat::DURABILITY, 12);
    let guid = leave_on_body(&mut loot, armor, STAT_REPLENISH_DURABILITY);
    check_repair(&mut loot, guid, 751, 13);

    let saved = loot.corpse_item_list(BODY).unwrap();
    let records = read_item_list(&saved, &mut 0, data.item_save.as_ref().unwrap()).unwrap();
    assert_eq!(records[0].ext.as_ref().unwrap().cur_dur, Some(13));

    let picker = Picker {
        guid: 42, pos: (10, 10), room: Some(1), level: 30, class_id: 1, expansion: true,
        strength: 80, dexterity: 80, weapon_req_percent: 0, quest_record: vec![0; 48],
        world_busy: false, alive: true, party_id: u16::MAX, party: Vec::new(),
    };
    assert!(loot.tick_replenish(800).is_empty());
    assert!(loot.equip_corpse_items(OWNER, &picker, &picker.wearer(), BODY));
    assert!(loot.corpses.is_empty());
    assert_eq!(loot.replenish_timers.get(&guid), Some(&1002));
    assert!(loot.tick_replenish(1001).is_empty());
    let ticks = loot.tick_replenish(1002);
    assert_eq!(ticks.len(), 1);
    assert_eq!((ticks[0].guid, ticks[0].value), (guid, 14));
    assert_eq!(loot.inventory(OWNER).items[0].stat(stat::DURABILITY), 14);

    let mut loaded = Loot::new(data, 31);
    loaded.current_frame = 1200;
    loaded.inventory(OBSERVER);
    loaded.inventory(OWNER).expansion = true;
    // A rejected restore must discard the timer armed during placement.
    assert!(loaded.load_corpse_items(OWNER, 1, BODY, &records, &saved[..4], false).is_none());
    assert!(loaded.replenish_timers.is_empty());
    loaded.load_corpse_items(OWNER, 1, BODY, &records, &saved, false).unwrap();
    loaded.end_frame();
    let restored = loaded.corpses[0].inventory.items[0].guid;
    assert_eq!(loaded.replenish_timers.get(&restored), Some(&1451));
    check_repair(&mut loaded, restored, 1451, 14);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn replenishing_a_broken_stack_refreshes_only_the_body_equipment() {
    let (data, _) = installed();
    let mut loot = Loot::new(data, 32);
    let mut stack = make_item(&loot.data.tables, 301, b"jav ", mode::EQUIPMENT, PAGE_NONE, 4);
    stack.flags |= flag::BROKEN;
    stack.set(stat::QUANTITY, 0);
    stack.set(stat::DURABILITY, 0);
    stack.set(stat::MAXDURABILITY, 10);
    let guid = leave_on_body(&mut loot, stack, STAT_REPLENISH_QUANTITY);
    let ticks = loot.tick_replenish(751);
    assert_eq!(ticks.len(), 1);
    assert!(!ticks[0].restored, "the live player's equipment did not change");
    let body = &loot.corpses[0].inventory;
    assert!(body.refresh);
    assert_eq!(body.items[0].flags & flag::BROKEN, 0);
    assert_eq!(body.items[0].stat(stat::QUANTITY), 1);
    assert_eq!(body.items[0].stat(stat::DURABILITY), 10);
    assert!(!loot.inventory(OWNER).refresh);
    assert_eq!(loot.inventory(OWNER).direct, [
        update_item_stats(guid, true, stat::QUANTITY, 1, 0),
        update_item_stats(guid, true, stat::DURABILITY, 10, 0),
    ]);
    assert!(loot.inventory(OBSERVER).direct.is_empty());
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn seventeenth_death_restarts_repair_only_for_a_placed_ground_clone() {
    let (data, _) = installed();
    for placed in [true, false] {
        let mut loot = Loot::new(data.clone(), 32);
        let mut armor = make_item(&data.tables, 300, b"qui ", mode::EQUIPMENT, PAGE_NONE, 3);
        armor.set(stat::MAXDURABILITY, 20);
        armor.set(stat::DURABILITY, 12);
        let mut list = ModList { flags: 0x40, ..ModList::default() };
        list.add(STAT_REPLENISH_DURABILITY, 0, 10);
        armor.mods.push(list);
        loot.refresh_item_replenish(&armor, 400);
        let original = armor.guid;
        assert_eq!(loot.replenish_timers.get(&original), Some(&651));
        loot.inventory(OWNER).items.push(armor);
        let mut map = if placed {
            crate::item::drop_spot::open_area(1, (0, 0), 200)
        } else {
            CollisionMap::default()
        };
        let result = loot.drop_all_items(&mut map, OWNER, 42, (100, 100), Some(1), 500);
        assert!(!loot.replenish_timers.contains_key(&original));
        if !placed {
            assert!(result.dropped.is_empty());
            assert!(loot.replenish_timers.is_empty());
            continue;
        }
        let [(source, clone, ..)] = result.dropped[..] else { panic!("expected one dropped item") };
        assert_eq!(source, original);
        assert_ne!(clone, original);
        assert_eq!(loot.replenish_timers.get(&clone), Some(&751));
        assert!(loot.tick_replenish(750).is_empty());
        assert_eq!(loot.items[0].item.stat(stat::DURABILITY), 12);
        assert!(loot.tick_replenish(751).is_empty());
        assert_eq!(loot.items[0].item.stat(stat::DURABILITY), 13);
        assert_eq!(loot.replenish_timers.get(&clone), Some(&1002));
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn superior_enhanced_durability_repairs_and_restores_to_enhanced_max() {
    const STAT_ITEM_MAXDURABILITY_PERCENT: u32 = 75;

    let (data, _) = installed();
    let mut loot = Loot::new(data.clone(), 33);

    // 1. Superior +15% max durability (base 20 -> enhanced 23) self-repairing armor repairs past
    // base 20 up to 23 and stops at 23.
    let mut armor = make_item(&data.tables, 400, b"qui ", mode::EQUIPMENT, PAGE_NONE, 3);
    armor.set(stat::MAXDURABILITY, 20);
    armor.set(stat::DURABILITY, 20);
    let mut mods = ModList { flags: 0x40, ..ModList::default() };
    mods.add(STAT_ITEM_MAXDURABILITY_PERCENT, 0, 15);
    mods.add(STAT_REPLENISH_DURABILITY, 0, 20);
    armor.mods.push(mods);
    assert_eq!(crate::item::affix::max_durability(&data.tables, &armor), 23);
    loot.refresh_durability(&armor, 100);
    loot.inventory(OWNER).items.push(armor);

    let mut frame = 100;
    for expected in [21, 22, 23] {
        frame += 126;
        let ticks = loot.tick_replenish(frame);
        assert_eq!(ticks, [ReplenishTick { client: OWNER, guid: 400, stat_id: stat::DURABILITY, value: expected, restored: false, max_durability: None }]);
        assert_eq!(loot.inventory(OWNER).items[0].stat(stat::DURABILITY), expected);
        let direct = std::mem::take(&mut loot.inventory(OWNER).direct);
        assert_eq!(direct, [update_item_stats(400, true, stat::DURABILITY, expected as u32, 0)]);
    }
    frame += 126;
    assert!(loot.tick_replenish(frame).is_empty(), "stops at enhanced max durability 23");
    assert!(!loot.replenish_timers.contains_key(&400));

    // 2. Broken superior +15% max durability (base 20 -> enhanced 23) replenishing stack recovers
    // to enhanced max durability 23 rather than base 20.
    let mut jav = make_item(&data.tables, 401, b"jav ", mode::EQUIPMENT, PAGE_NONE, 4);
    jav.flags |= flag::BROKEN;
    jav.set(stat::MAXDURABILITY, 20);
    jav.set(stat::DURABILITY, 0);
    jav.set(stat::QUANTITY, 0);
    let mut qmods = ModList { flags: 0x40, ..ModList::default() };
    qmods.add(STAT_ITEM_MAXDURABILITY_PERCENT, 0, 15);
    qmods.add(STAT_REPLENISH_QUANTITY, 0, 50);
    jav.mods.push(qmods);
    assert_eq!(crate::item::affix::max_durability(&data.tables, &jav), 23);
    loot.refresh_quantity(&jav, 10);
    loot.inventory(OWNER).items.push(jav);

    let ticks = loot.tick_replenish(61);
    assert_eq!(ticks, [ReplenishTick { client: OWNER, guid: 401, stat_id: stat::QUANTITY, value: 1, restored: true, max_durability: Some(23) }]);
    let restored = loot.inventory(OWNER).items.iter().find(|i| i.guid == 401).unwrap();
    assert_eq!(restored.flags & flag::BROKEN, 0);
    assert_eq!(restored.stat(stat::DURABILITY), 23);
    let direct = std::mem::take(&mut loot.inventory(OWNER).direct);
    assert_eq!(direct, [
        update_item_stats(401, true, stat::QUANTITY, 1, 0),
        update_item_stats(401, true, stat::DURABILITY, 23, 0),
    ]);
}
