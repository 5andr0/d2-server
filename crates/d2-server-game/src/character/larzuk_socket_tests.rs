//! Socketing and personalization replace the cursor item with a copy that can still repair itself.

use d2_gs::d2gs_messages::{ClientMessage, c2s};

use super::{LiveWorld, Peer, admit_pair, player};
use crate::{
    item::{
        affix::ModList,
        drop::quality,
        generate::{Item, PAGE_NONE, flag, mode, stat},
        ground::Loot,
        item_save_replenish_tests::make_item,
        pickup::PAGE_INVENTORY,
        replenish::STAT_REPLENISH_DURABILITY,
    },
    quest::{code, qs, real},
    world::generated::COMMITTED_MAP_SEED,
};

fn reward(loot: &Loot, destination: u8) -> &Item {
    let armor = |item: &&Item| item.code == code(b"qui ");
    if destination == mode::GROUND {
        loot.items.iter().map(|g| &g.item).find(armor).expect("dropped reward")
    } else {
        let inventory = loot.inventories.iter().find(|inv| inv.client == 0).unwrap();
        inventory.items.iter().find(armor).expect("carried reward")
    }
}

fn armor_on_cursor(quest: u8, destination: u8, rate: i32) -> (LiveWorld, Peer, u32, u32) {
    let mut hero = player(1, b"Hero", 0);
    hero.act = 4;
    hero.quest_record[usize::from(quest)] = 1 << qs::REWARD_AWAITS;
    let class = match quest {
        real::SIEGE => 0x1ff,
        real::BETRAYAL => {
            hero.quest_record[usize::from(real::PRISON_OF_ICE)] = 1 << qs::COMPLETED;
            0x200
        }
        _ => unreachable!(),
    };
    let mut witness = player(2, b"Witness", 0);
    witness.act = 4;
    let (mut world, [peer, _]) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(class, room, x + 3, y).expect("reward NPC in Harrogath");
    let loot = world.area.st.loot.as_mut().unwrap();
    if destination == mode::GROUND {
        for y in 0..4 {
            for x in 0..10 {
                let (guid, _, _) = loot.create_item_unit();
                let mut potion = make_item(&loot.data.tables, guid, b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, 0);
                potion.pos = (x, y);
                loot.inventory(0).items.push(potion);
            }
        }
    }
    let (item_id, _, _) = loot.create_item_unit();
    let mut armor = make_item(&loot.data.tables, item_id, b"qui ", mode::CURSOR, PAGE_NONE, 0);
    armor.quality = quality::MAGIC;
    armor.flags |= flag::ETHEREAL;
    armor.set(stat::DURABILITY, 3);
    if rate > 0 {
        let mut mods = ModList::default();
        mods.add(STAT_REPLENISH_DURABILITY, 0, rate);
        armor.mods.push(mods);
        // The original was already partway through its repair interval.
        loot.replenish_timers.insert(item_id, world.game.frame + 10);
    }
    loot.inventory(0).items.push(armor);
    (world, peer, npc_id, item_id)
}

fn rework_armor(quest: u8, destination: u8, rate: i32) -> LiveWorld {
    let (mut world, peer, npc_id, item_id) = armor_on_cursor(quest, destination, rate);
    world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id }).encode());

    let quests = world.area.quests().unwrap();
    assert!(quests.qget(0, quest, qs::COMPLETED));
    assert!(!quests.qget(0, quest, qs::REWARD_AWAITS));
    let loot = world.area.st.loot.as_ref().unwrap();
    assert!(!loot.replenish_timers.contains_key(&item_id));
    let copy = reward(loot, destination);
    assert_ne!(copy.guid, item_id);
    assert_eq!(copy.mode, destination);
    assert_ne!(copy.flags & flag::ETHEREAL, 0);
    if quest == real::SIEGE {
        assert_ne!(copy.flags & flag::SOCKETED, 0);
        assert!(copy.stat(stat::ITEM_NUMSOCKETS) > 0);
    } else {
        assert_ne!(copy.flags & flag::PLAYERNAME, 0);
        assert_eq!(copy.named.name.as_slice(), b"Hero");
    }
    assert_eq!(copy.stat(stat::DURABILITY), 3);
    world
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn native_larzuk_and_anya_leave_unidentified_armor_on_cursor_until_identified() {
    for (quest, effect) in [(real::SIEGE, flag::SOCKETED), (real::BETRAYAL, flag::PLAYERNAME)] {
        let (mut world, peer, npc_id, item_id) = armor_on_cursor(quest, mode::CONTAINER, 20);
        world.area.st.rules.native_d2r = true;
        let request = ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id }).encode();
        let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
        let hand = inventory.hand_item().unwrap();
        inventory.items[hand].flags &= !flag::IDENTIFIED;
        let flags = inventory.items[hand].flags;
        world.apply(peer, &request);

        let quests = world.area.quests().unwrap();
        assert!(quests.qget(0, quest, qs::REWARD_AWAITS));
        assert!(!quests.qget(0, quest, qs::COMPLETED));
        let loot = world.area.st.loot.as_mut().unwrap();
        assert_eq!(loot.replenish_timers.get(&item_id), Some(&(world.game.frame + 10)));
        let inventory = loot.inventory(0);
        let hand = inventory.hand_item().expect("unidentified armor stays on cursor");
        let armor = &mut inventory.items[hand];
        assert_eq!((armor.guid, armor.flags, armor.stat(stat::DURABILITY)), (item_id, flags, 3));

        armor.flags |= flag::IDENTIFIED;
        world.apply(peer, &request);
        let quests = world.area.quests().unwrap();
        assert!(!quests.qget(0, quest, qs::REWARD_AWAITS));
        assert!(quests.qget(0, quest, qs::COMPLETED));
        let copy = reward(world.area.st.loot.as_ref().unwrap(), mode::CONTAINER);
        assert_ne!(copy.guid, item_id);
        assert_eq!(copy.mode, mode::CONTAINER);
        assert_ne!(copy.flags & effect, 0);
    }
}

fn check_repair_interval(quest: u8) {
    for destination in [mode::CONTAINER, mode::GROUND] {
        let mut world = rework_armor(quest, destination, 20);
        let due = world.game.frame + 126;
        let loot = world.area.st.loot.as_mut().unwrap();
        let guid = reward(loot, destination).guid;
        assert_eq!(loot.replenish_timers.get(&guid), Some(&due));
        assert!(loot.tick_replenish(due - 1).is_empty());
        assert_eq!(reward(loot, destination).stat(stat::DURABILITY), 3);
        let ticks = loot.tick_replenish(due);
        assert_eq!(reward(loot, destination).stat(stat::DURABILITY), 4);
        assert_eq!(loot.replenish_timers.get(&guid), Some(&(due + 126)));
        if destination == mode::GROUND {
            assert!(ticks.is_empty());
        } else {
            assert_eq!(ticks.len(), 1);
            assert_eq!((ticks[0].client, ticks[0].guid, ticks[0].stat_id, ticks[0].value), (0, guid, stat::DURABILITY, 4));
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn socketed_armor_starts_a_fresh_repair_interval_in_inventory_and_on_the_ground() {
    check_repair_interval(real::SIEGE);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn personalized_armor_starts_a_fresh_repair_interval_in_inventory_and_on_the_ground() {
    check_repair_interval(real::BETRAYAL);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn personalization_links_the_owner_before_monster_timers_only_for_inventory_placement() {
    // Inspect the list just after the menu command. By the end of the frame
    // even a late inventory refresh would have linked the player.
    let stored = rework_armor(real::BETRAYAL, mode::CONTAINER, 0);
    assert_eq!(stored.game.update_list, [0]);
    let dropped = rework_armor(real::BETRAYAL, mode::GROUND, 0);
    assert!(dropped.game.update_list.is_empty());
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn socketed_armor_without_self_repair_stays_damaged() {
    let mut world = rework_armor(real::SIEGE, mode::CONTAINER, 0);
    let loot = world.area.st.loot.as_mut().unwrap();
    let guid = reward(loot, mode::CONTAINER).guid;
    assert!(!loot.replenish_timers.contains_key(&guid));
    assert!(loot.tick_replenish(world.game.frame + 126).is_empty());
    assert_eq!(reward(loot, mode::CONTAINER).stat(stat::DURABILITY), 3);
}
