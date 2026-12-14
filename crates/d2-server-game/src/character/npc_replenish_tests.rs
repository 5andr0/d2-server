//! NPC buy, sell, Charsi imbue and quest rewards maintain item replenishment timers.

use d2_gs::d2gs_messages::{ClientMessage, c2s};

use super::{admit_pair, player, step};
use crate::{
    item::{
        affix::ModList,
        drop::quality,
        generate::{GenContext, Item, PAGE_NONE, create_item_instance, flag, mode, stat},
        ground::Loot,
        item_save_replenish_tests::make_item,
        pickup::PAGE_INVENTORY,
        replenish::{STAT_REPLENISH_DURABILITY, STAT_REPLENISH_QUANTITY, item_stat_total},
    },
    npc::store,
    quest::{code, qs, real},
    world::generated::COMMITTED_MAP_SEED,
};

const CHARSI: i32 = 0x9a;

fn make_repair_armor(loot: &mut Loot, item_mode: u8, page: u8, body_loc: u8, pos: (i32, i32), with_filler: bool) -> Item {
    let (guid, _, _) = loot.create_item_unit();
    let mut armor = make_item(&loot.data.tables, guid, b"qui ", item_mode, page, body_loc);
    armor.pos = pos;
    armor.quality = quality::MAGIC;
    armor.flags |= flag::IDENTIFIED | flag::ETHEREAL;
    armor.set(stat::MAXDURABILITY, 20);
    armor.set(stat::DURABILITY, 6);
    let mut mods = ModList { flags: 0x40, ..ModList::default() };
    mods.add(STAT_REPLENISH_DURABILITY, 0, 10);
    armor.mods.push(mods);
    if with_filler {
        armor.flags |= flag::SOCKETED;
        armor.set(stat::ITEM_NUMSOCKETS, 1);
        let (fguid, _, _) = loot.create_item_unit();
        let mut filler = make_item(&loot.data.tables, fguid, b"gcv ", mode::SOCKETED, PAGE_NONE, 0);
        filler.pos = (0, 0);
        let mut fmods = ModList { flags: 0x40, ..ModList::default() };
        fmods.add(STAT_REPLENISH_DURABILITY, 0, 20);
        filler.mods.push(fmods);
        armor.socketed.push(filler);
    }
    armor
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn npc_buy_and_sell_manage_replenish_timers() {
    let hero = player(1, b"Merchant", 50_000);
    let (mut world, [owner, _]) = admit_pair(hero, player(2, b"Watcher", 0), COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();

    // Open Charsi's trade menu with an existing stock item that self-repairs and has a socket filler.
    let (inv_guid, inv_filler, eq_guid, stock_id) = {
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);

        let inv_armor = make_repair_armor(loot, mode::CONTAINER, PAGE_INVENTORY, 0, (0, 0), true);
        let inv_guid = inv_armor.guid;
        let inv_filler = inv_armor.socketed[0].guid;
        loot.refresh_item_and_fillers_replenish(&inv_armor, 10);

        let eq_armor = make_repair_armor(loot, mode::EQUIPMENT, PAGE_NONE, 3, (0, 0), false);
        let eq_guid = eq_armor.guid;
        loot.refresh_item_replenish(&eq_armor, 10);

        loot.inventory(0).items.extend([inv_armor, eq_armor]);

        let stock = make_repair_armor(loot, mode::CURSOR, PAGE_NONE, 0, (0, 0), true);
        let vendor = world.npc.control.npc(CHARSI).unwrap();
        let stock_id = store::stock_item(&data.tables, vendor, stock).unwrap();
        vendor.store_filled = true;
        (inv_guid, inv_filler, eq_guid, stock_id)
    };

    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(owner, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: npc_id }).encode());
    world.apply(owner, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 1, npc_id, item_id: 0 }).encode());
    step(&mut world);

    // 1. Selling container, equipped and cursor items clears every sold item and filler timer.
    for (item_id, item_mode) in [(inv_guid, mode::CONTAINER), (eq_guid, mode::EQUIPMENT)] {
        let sale = c2s::NpcSell { npc_id, item_id, item_mode: u16::from(item_mode), ..Default::default() };
        world.apply(owner, &ClientMessage::NpcSell(sale).encode());
    }
    let (cur_guid, cur_filler) = {
        let loot = world.area.st.loot.as_mut().unwrap();
        let cur_armor = make_repair_armor(loot, mode::CURSOR, PAGE_NONE, 0, (0, 0), true);
        let cur_guid = cur_armor.guid;
        let cur_filler = cur_armor.socketed[0].guid;
        loot.refresh_item_and_fillers_replenish(&cur_armor, 10);
        loot.inventory(0).items.push(cur_armor);
        (cur_guid, cur_filler)
    };
    let cur_sale = c2s::NpcSell { npc_id, item_id: cur_guid, item_mode: u16::from(mode::CURSOR), ..Default::default() };
    world.apply(owner, &ClientMessage::NpcSell(cur_sale).encode());
    {
        let loot = world.area.st.loot.as_ref().unwrap();
        for gone in [inv_guid, inv_filler, cur_guid, cur_filler, eq_guid] {
            assert!(!loot.replenish_timers.contains_key(&gone), "sold item/filler timer {gone} must be cleared");
        }
    }

    // 2. Buying a self-repairing socketed item arms timers on the new item and its cloned filler.
    let buy_frame = world.game.frame;
    world.apply(owner, &ClientMessage::NpcBuy(c2s::NpcBuy { npc_id, item_id: stock_id, ..Default::default() }).encode());
    let loot = world.area.st.loot.as_mut().unwrap();
    let bought = loot
        .inventory(0)
        .items
        .iter()
        .find(|i| i.code == code(b"qui "))
        .cloned()
        .expect("bought armor in inventory");
    assert_ne!(bought.guid, stock_id);
    assert_eq!(bought.socketed.len(), 1);
    let bought_guid = bought.guid;
    let bought_filler = bought.socketed[0].guid;
    // Combined rate = 10 + 20 = 30 -> 2500 / 30 + 1 = 84; filler rate = 20 -> 2500 / 20 + 1 = 126.
    let due = buy_frame + 84;
    assert_eq!(loot.replenish_timers.get(&bought_guid), Some(&due));
    assert_eq!(loot.replenish_timers.get(&bought_filler), Some(&(buy_frame + 126)));

    loot.inventory(0).direct.clear();
    assert!(loot.tick_replenish(due - 1).is_empty());
    let ticks = loot.tick_replenish(due);
    assert_eq!(ticks.len(), 1);
    assert_eq!((ticks[0].guid, ticks[0].stat_id, ticks[0].value), (bought_guid, stat::DURABILITY, 7));
    assert!(loot.inventory(0).direct.iter().any(|p| p.first() == Some(&0x3E)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn charsi_imbue_clears_old_timer_and_arms_replenish_on_imbued_item() {
    let mut hero = player(1, b"Smith", 0);
    hero.client.level = 30;
    hero.quest_record[usize::from(real::TOOLS)] = 1 << qs::REWARD_AWAITS;
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let npc_id = world.spawn_quest_monster(CHARSI, room, x + 3, y).unwrap();

    // Find a deterministic loot RNG state whose Charsi imbue rolls durability replenishment.
    let data = std::sync::Arc::clone(&world.area.st.loot.as_ref().unwrap().data);
    let class_id = data.tables.class_from_code(code(b"qui ")).expect("qui ");
    let ctx = GenContext {
        class_id,
        quality: quality::RARE,
        file_index: 0,
        flags: 0x20 | 4,
        item_level: 34,
        pos: (0, 0),
        item_format: 0x65,
        expansion: true,
        difficulty: 0,
        source_class: None,
        source_is_player: false,
        closed_non_ladder: false,
    };
    let winning_rng = (1u32..50_000)
        .find_map(|seed| {
            let mut probe = Loot::new(std::sync::Arc::clone(&data), seed);
            let snapshot = probe.rng.clone();
            let item = create_item_instance(&data.tables, &mut store::LootUnits(&mut probe), &ctx)?;
            (item_stat_total(&item, STAT_REPLENISH_DURABILITY) > 0).then_some(snapshot)
        })
        .expect("seed rolling self-repairing rare armor");

    let old_guid = {
        let loot = world.area.st.loot.as_mut().unwrap();
        let (item_id, _, _) = loot.create_item_unit();
        let mut armor = make_item(&data.tables, item_id, b"qui ", mode::CURSOR, PAGE_NONE, 0);
        armor.quality = quality::NORMAL;
        armor.flags |= flag::IDENTIFIED | flag::ETHEREAL;
        loot.inventory(0).items.push(armor);
        // Simulate an active replenish timer on the original cursor item.
        loot.replenish_timers.insert(item_id, world.game.frame + 15);
        loot.rng = winning_rng;
        item_id
    };

    let imbue_frame = world.game.frame;
    world.apply(peer, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id, item_id: old_guid }).encode());

    let loot = world.area.st.loot.as_mut().unwrap();
    assert!(!loot.replenish_timers.contains_key(&old_guid), "original cursor item timer cleared");
    let imbued = loot
        .inventory(0)
        .items
        .iter()
        .find(|i| i.code == code(b"qui "))
        .cloned()
        .expect("imbued rare armor in inventory");
    assert_ne!(imbued.guid, old_guid);
    let rate = item_stat_total(&imbued, STAT_REPLENISH_DURABILITY);
    assert!(rate > 0, "expected self-repair stat on imbued armor");
    let due = imbue_frame + (2500 / rate + 1) as u32;
    assert_eq!(loot.replenish_timers.get(&imbued.guid), Some(&due));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn reward_item_in_inventory_arms_replenish_in_inventory_and_on_ground() {
    let mut hero = player(1, b"Rewarded", 0);
    hero.client.level = 60;
    let (mut world, _) = admit_pair(hero, player(2, b"Watcher", 0), COMMITTED_MAP_SEED);
    world.game.frame = 400;

    // 1. Inventory reward (Skullder's Ire, unique "xpl ") arms durability replenishment.
    let (_, inv_guid) = {
        let act_world = world.acts[0].as_ref().map(|slot| &slot.world);
        world
            .area
            .reward_item_in_inventory(&world.game, act_world, 0, code(b"xpl "), 60, quality::UNIQUE as u8, true)
            .expect("inventory reward")
    };
    {
        let loot = world.area.st.loot.as_ref().unwrap();
        let item = loot.inventories.iter().find(|i| i.client == 0).unwrap().items.iter().find(|i| i.guid == inv_guid).unwrap();
        let rate = item_stat_total(item, STAT_REPLENISH_DURABILITY);
        assert!(rate > 0);
        assert_eq!(loot.replenish_timers.get(&inv_guid), Some(&(400 + (2500 / rate + 1) as u32)));
    }

    // Fill the entire 10x4 inventory grid so the next rewards cannot fit.
    {
        let loot = world.area.st.loot.as_mut().unwrap();
        let data = std::sync::Arc::clone(&loot.data);
        loot.inventory(0).items.clear();
        for y in 0..4 {
            for x in 0..10 {
                let (guid, _, _) = loot.create_item_unit();
                let mut potion = make_item(&data.tables, guid, b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, 0);
                potion.pos = (x, y);
                loot.inventory(0).items.push(potion);
            }
        }
    }

    // 2. Optional reward with full inventory is discarded without leaving an orphaned timer.
    let timers_before = world.area.st.loot.as_ref().unwrap().replenish_timers.len();
    {
        let act_world = world.acts[0].as_ref().map(|slot| &slot.world);
        assert!(world
            .area
            .reward_item_in_inventory(&world.game, act_world, 0, code(b"ama "), 60, quality::UNIQUE as u8, false)
            .is_none());
    }
    assert_eq!(world.area.st.loot.as_ref().unwrap().replenish_timers.len(), timers_before);

    // 3. Required reward with full inventory drops to the ground and arms quantity replenishment.
    world.area.st.loot.as_mut().unwrap().unique_spawn.fill(0);
    world.game.frame = 500;
    let (_, ground_guid) = {
        let act_world = world.acts[0].as_ref().map(|slot| &slot.world);
        world
            .area
            .reward_item_in_inventory(&world.game, act_world, 0, code(b"ama "), 60, quality::UNIQUE as u8, true)
            .expect("ground reward")
    };
    let loot = world.area.st.loot.as_ref().unwrap();
    let dropped = loot.items.iter().map(|g| &g.item).find(|i| i.guid == ground_guid).expect("dropped reward on ground");
    let qrate = item_stat_total(dropped, STAT_REPLENISH_QUANTITY);
    assert!(qrate > 0, "expected quantity replenish on unique ama");
    assert_eq!(loot.replenish_timers.get(&ground_guid), Some(&(500 + (2500 / qrate + 1) as u32)));
}
