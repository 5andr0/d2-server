//! Saved items start a fresh replenishment interval when their live units are created.

use super::super::itemtail_tests::carried;
use super::{ConnectionId, LiveWorld, Peer, PeerIdentity, interact, player, step, two_players};
use crate::item::{
    affix::ModList,
    equip::body,
    generate::{Item, mode, stat},
    ground::Loot,
    pickup::PAGE_INVENTORY,
    replenish::{STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY},
};
use d2_gs::{
    d2gs_messages::{ClientMessage, c2s},
    item_commands::{ItemCommand, ItemGuid},
};

const RATE: i32 = 10;
const INTERVAL: u32 = 2500 / RATE as u32 + 1;

fn stack(loot: &mut Loot) -> Item {
    let mut item = carried(loot, *b"jav ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    item.set(stat::QUANTITY, 3);
    let mut mods = ModList { flags: 0x40, ..ModList::default() };
    mods.add(STAT_REPLENISH_QUANTITY, 0, RATE);
    item.mods.push(mods);
    item
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn player_and_body_stacks_start_at_admission_before_the_first_tick() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").unwrap();
    let mut hero = player(1, b"Guide", 0);
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &hero, 1).unwrap();
    let mut saved = Loot::new(world.area.st.loot.as_ref().unwrap().data.clone(), 1);
    let mut item = stack(&mut saved);
    item.place_on_body(body::RIGHT_ARM);
    saved.inventory(0).items.push(item);
    let list = saved.carried_item_list(0);
    let records = d2_save::item_save::read_item_list(&list, &mut 0, saved.data.item_save.as_ref().unwrap()).unwrap();
    hero.items = Some((records, list));
    hero.corpse = Some(hero.items.clone());

    // The host has already run for longer than a full refill interval.
    let start = 400;
    world.set_initial_frame(start);
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(loot.unported.is_empty(), "{:?}", loot.unported);
    let arm = loot.inventory(0).items[0].guid;
    let body = loot.corpses[0].inventory.items[0].guid;
    let due = start + INTERVAL;
    assert!(loot.tick_replenish(due - 1).is_empty());
    let ticks = loot.tick_replenish(due);
    assert_eq!(ticks.len(), 2);
    for guid in [arm, body] {
        let tick = ticks.iter().find(|tick| tick.guid == guid).unwrap();
        assert_eq!((tick.stat_id, tick.value), (stat::QUANTITY, 4));
        assert_eq!(loot.replenish_timers[&guid], due + INTERVAL);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn saved_hireling_and_iron_golem_repair_silently_before_leave() {
    use crate::monster::live::combat::merc_load::SKILL_IRON_GOLEM;
    use d2_save::{item_save::read_item_list, save_header::SavedHireling};

    let data = std::env::var_os("D2_SERVER_TEST_DATA").unwrap();
    let mut hero = player(1, b"Keeper", 0);
    hero.client.class = 2;
    hero.skills.push((SKILL_IRON_GOLEM, 4));
    hero.hireling = Some(SavedHireling { seed: 0x1234, name_index: 3, hireling_id: 1, experience: 100_000, dead: false });
    let mut world = LiveWorld::create(&crate::data_source::DataRoot::legacy(&data), &hero, 1).unwrap();
    let tables = world.area.st.loot.as_ref().unwrap().data.clone();
    let read = |list: &[u8]| read_item_list(list, &mut 0, tables.item_save.as_ref().unwrap()).unwrap();
    let mut saved = Loot::new(tables.clone(), 1);
    let mut gear = |code, loc, durability| {
        let mut item = carried(&mut saved, code, mode::CONTAINER, PAGE_INVENTORY, (0, 0));
        item.place_on_body(loc);
        item.set(stat::DURABILITY, durability);
        let mut mods = ModList { flags: 0x40, ..ModList::default() };
        mods.add(STAT_REPLENISH_DURABILITY, 0, RATE);
        item.mods.push(mods);
        read(&saved.golem_item_list(&item))
    };
    hero.hireling_items = gear(*b"qui ", 3, 5);
    hero.golem = gear(*b"ssd ", body::RIGHT_ARM, 8).pop();

    let start = 400;
    world.set_initial_frame(start);
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    let merc = world.area.merc_save_data(0).unwrap().guid;
    let queued = world.game.clients[0].queue.chain();
    let due = start + INTERVAL;
    for (frame, repairs) in [(due - 1, 0), (due, 1), (due + INTERVAL, 2)] {
        world.game.frame = frame;
        world.area.tick_loot_replenish(&mut world.game);
        let loot = world.area.st.loot.as_ref().unwrap();
        let armor = &loot.hireling_items(merc)[0];
        let sword = world.area.golem_save_item(0).unwrap();
        for (item, initial) in [(armor, 5), (sword, 8)] {
            assert_eq!(item.stat(stat::DURABILITY), initial + repairs);
            assert_eq!(loot.replenish_timers[&item.guid], due + repairs as u32 * INTERVAL);
        }
        assert_eq!(world.game.clients[0].queue.chain(), queued);
    }

    let armor = world.area.st.loot.as_ref().unwrap().hireling_items(merc)[0].guid;
    world.remove(peer);
    assert!(!world.area.st.loot.as_ref().unwrap().replenish_timers.contains_key(&armor));
    let pets = world.save_state(peer).pets.unwrap();
    assert_eq!(read(&pets.merc.unwrap().1)[0].ext.as_ref().unwrap().cur_dur, Some(7));
    assert_eq!(read(&pets.golem.unwrap())[0].ext.as_ref().unwrap().cur_dur, Some(10));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn timed_trade_rollback_starts_the_stack_timer_on_the_restore_frame() {
    let (mut world, [seller, buyer]) = two_players();
    let loot = world.area.st.loot.as_mut().unwrap();
    let item = stack(loot);
    let old = item.guid;
    loot.inventory(0).items.push(item);
    let accept = ClientMessage::UiButton(c2s::UiButton { button: 3, param_high: 0, param_low: 0 }).encode();
    world.apply(seller, &interact(0, 2));
    world.apply(buyer, &accept);
    step(&mut world);

    // A second confirmation while the pickup is pending defers cancellation
    // through the two lock transitions and the five-frame wait.
    world.apply(seller, &ItemCommand::PickUpStoredItem { item: ItemGuid(old) }.encode());
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).items[0].mode, mode::CURSOR);
    world.apply(seller, &accept);
    for _ in 0..6 {
        step(&mut world);
    }
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).items[0].guid, old);
    step(&mut world);
    let loot = world.area.st.loot.as_mut().unwrap();
    let restored = loot.inventory(0).items[0].guid;
    assert_ne!(restored, old);
    assert_eq!(loot.replenish_timers[&restored], world.game.frame + INTERVAL);
}
