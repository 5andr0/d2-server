//! Regression tests for live quest-item ownership synchronization on trades,
//! ground pickups and monster kill callbacks.

use d2_gs::{
    d2gs_messages::{ClientMessage, ServerMessage, c2s},
    item_commands::{GridCell, ItemCommand, ItemGuid, StoragePage},
};

use super::super::itemtail_tests::messages;
use super::{
    ConnectionId, LiveWorld, Peer, PeerIdentity, STATE_IN_GAME, admit_pair, durance_stair_tests::populate, player, step,
};
use crate::{
    data_source::DataRoot,
    item::{
        generate::{Item, mode, stat::QUESTITEMDIFFICULTY},
        ground::GroundItem,
        item_save_replenish_tests::make_item,
        pickup::PAGE_INVENTORY,
        stack,
    },
    quest::{QuestItem, code, int, qs, real},
    world::generated::COMMITTED_MAP_SEED,
};

const ACT_III: u8 = 2;
const TRAVINCAL: i32 = 83;
const FLAIL: u32 = code(b"qf1 ");
const BOX: u32 = code(b"box ");

fn act3_player(guid: u32, name: &[u8], difficulty: u8) -> super::LivePlayer {
    let mut hero = player(guid, name, 0);
    hero.act = ACT_III;
    hero.difficulty = difficulty;
    hero.client.level = 25;
    let vitals = hero.client.unit.as_mut().unwrap();
    vitals.hitpoints = 1000 << 8;
    vitals.max_life = vitals.hitpoints;
    hero
}

fn act3_pair(difficulty: u8) -> (LiveWorld, [Peer; 2]) {
    let seller = act3_player(1, b"Seller", difficulty);
    let buyer = act3_player(2, b"Buyer", difficulty);
    let (mut world, peers) = admit_pair(seller, buyer, COMMITTED_MAP_SEED);
    if let Some(loot) = world.area.st.loot.as_mut() {
        loot.inventory(0).class_id = Some(0);
        loot.inventory(1).class_id = Some(0);
    }
    populate(&mut world, TRAVINCAL);
    for peer in peers {
        world.flush(peer, false);
    }
    (world, peers)
}

fn act3_solo(difficulty: u8) -> (LiveWorld, Peer) {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let peer = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };
    let hero = act3_player(1, b"Solo", difficulty);
    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &hero, COMMITTED_MAP_SEED).unwrap();
    world.admit(peer, hero.client.clone(), &hero, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    if let Some(loot) = world.area.st.loot.as_mut() {
        loot.inventory(0).class_id = Some(0);
    }
    step(&mut world);
    populate(&mut world, TRAVINCAL);
    world.flush(peer, false);
    (world, peer)
}

fn council_guids(world: &LiveWorld) -> Vec<u32> {
    let q = world.area.quests().unwrap();
    let data = &q.quest(int::TEMPLE).sp.a3q5;
    let count = data.council_kill_count.max(0) as usize;
    let guids = data.council_killer_guids[..count].to_vec();
    assert!(guids.len() >= 2, "Travincal should populate at least two High Council members");
    guids
}

fn quest_item(world: &LiveWorld, guid: u32, code_bytes: &[u8; 4], difficulty: i32) -> Item {
    let loot = world.area.st.loot.as_ref().unwrap();
    let mut item = make_item(&loot.data.tables, guid, code_bytes, mode::CONTAINER, PAGE_INVENTORY, 0);
    item.pos = (0, 0);
    item.set(QUESTITEMDIFFICULTY, difficulty);
    item
}

fn complete_trade(world: &mut LiveWorld, seller: Peer, buyer: Peer, item_guid: u32) {
    let click = |button| ClientMessage::UiButton(c2s::UiButton { button, param_high: 0, param_low: 0 }).encode();
    let buyer_guid = world.game.clients[1].guid;
    world.apply(seller, &ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: buyer_guid }).encode());
    world.apply(buyer, &click(3));
    step(world);
    for peer in [seller, buyer] {
        assert!(
            messages(world, peer).iter().any(|m| matches!(m, ServerMessage::TradeAccepted(_))),
            "trade window should open"
        );
    }

    let item = ItemGuid(item_guid);
    world.apply(seller, &ItemCommand::PickUpStoredItem { item }.encode());
    step(world);
    step(world);
    world.apply(seller, &ItemCommand::PlaceCursorItem { item, cell: GridCell { x: 0, y: 0 }, page: StoragePage::Trade }.encode());
    step(world);
    step(world);
    for peer in [seller, buyer] {
        world.flush(peer, false);
    }

    world.apply(seller, &click(4));
    world.apply(buyer, &click(4));
}

fn ground_code_count(world: &LiveWorld, item_code: u32) -> usize {
    world.area.st.loot.as_ref().unwrap().items.iter().filter(|g| g.item.code == item_code).count()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn traded_quest_item_updates_council_drop_needs_without_intervening_sync() {
    let (mut world, [seller, buyer]) = act3_pair(0);
    let council = council_guids(&world);

    // Seller already completed Khalim's Will and carries a flail; buyer still needs one.
    // Trading the flail to buyer leaves nobody needing a flail.
    let flail = quest_item(&world, 9001, b"qf1 ", 0);
    let flail_quest = world.area.st.loot.as_ref().unwrap().data.tables.item(flail.class_id).unwrap().quest_id();
    world.area.st.loot.as_mut().unwrap().inventory(0).items.push(flail);
    {
        let q = world.area.quests_mut().unwrap();
        q.qset(0, real::KHALIM, qs::COMPLETED);
        q.players[0].items.push(QuestItem { guid: 9001, code: FLAIL, quest: flail_quest });
        assert!(q.has_item(0, FLAIL));
        assert!(!q.has_item(1, FLAIL));
    }

    complete_trade(&mut world, seller, buyer, 9001);

    // Immediately after trade, without any NPC/object/area change, quest items reflect the transfer.
    let loot = world.area.st.loot.as_ref().unwrap();
    assert!(!loot.inventories.iter().any(|inv| inv.client == 0 && inv.items.iter().any(|i| i.code == FLAIL)));
    assert!(loot.inventories.iter().any(|inv| inv.client == 1 && inv.items.iter().any(|i| i.code == FLAIL)));
    {
        let q = world.area.quests().unwrap();
        assert!(!q.has_item(0, FLAIL), "seller should no longer own flail in quest state");
        assert!(q.has_item(1, FLAIL), "buyer should immediately own flail in quest state");
    }

    let before = ground_code_count(&world, FLAIL);
    assert!(world.area.kill_scripted(council[0], 0));
    assert_eq!(world.area.quests().unwrap().quest(int::TEMPLE).sp.a3q5.flail_drop_player_count, 0);
    assert_eq!(ground_code_count(&world, FLAIL), before, "receiver must not trigger a duplicate flail drop");

    // Now test the reverse direction on on_monster_killed directly even with stale cached quest items:
    // seller needs the flail and no longer has it in live loot, while buyer has completed Khalim's Will
    // and holds the flail.
    {
        let q = world.area.quests_mut().unwrap();
        q.qunset(0, real::KHALIM, qs::COMPLETED);
        q.qset(1, real::KHALIM, qs::COMPLETED);
        // Force stale cached ownership to verify on_monster_killed refreshes from live st.loot.
        q.players[0].items = vec![QuestItem { guid: 9001, code: FLAIL, quest: flail_quest }];
        q.players[1].items.clear();
    }

    assert!(world.area.kill_scripted(council[1], 0));
    let q = world.area.quests().unwrap();
    assert!(!q.has_item(0, FLAIL), "on_monster_killed should refresh seller's empty live inventory");
    assert!(q.has_item(1, FLAIL), "on_monster_killed should refresh buyer's live inventory");
    assert_eq!(q.quest(int::TEMPLE).sp.a3q5.flail_drop_player_count, 1);
    assert_eq!(ground_code_count(&world, FLAIL), before + 1, "seller who traded away the flail should receive a drop");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn traded_cube_and_cursor_move_update_council_cube_drops_without_intervening_sync() {
    // 1. Two-player Horadric Cube trade in Act III immediately before a Council kill.
    let (mut world, [seller, buyer]) = act3_pair(1);
    let council = council_guids(&world);
    let cube = quest_item(&world, 9101, b"box ", 0);
    let cube_quest = world.area.st.loot.as_ref().unwrap().data.tables.item(cube.class_id).unwrap().quest_id();
    world.area.st.loot.as_mut().unwrap().inventory(0).items.push(cube);
    {
        let q = world.area.quests_mut().unwrap();
        let temple = q.find(int::TEMPLE).unwrap();
        q.list[temple].sp.a3q5.first_flail_dropped = true;
        q.players[0].items.push(QuestItem { guid: 9101, code: BOX, quest: cube_quest });
    }

    complete_trade(&mut world, seller, buyer, 9101);
    {
        let q = world.area.quests().unwrap();
        assert!(!q.has_item(0, BOX), "seller should no longer hold Cube in quest state after trade");
        assert!(q.has_item(1, BOX), "buyer should hold Cube in quest state after trade");
    }
    let before = ground_code_count(&world, BOX);
    assert!(world.area.kill_scripted(council[0], 0));
    assert_eq!(world.area.quests().unwrap().quest(int::TEMPLE).sp.a3q5.box_drop_player_count, 1);
    assert_eq!(ground_code_count(&world, BOX), before + 1, "only the player who traded away the Cube should get one");

    // 2. Nightmare cursor vs carried Horadric Cube (no bQuestDiffCheck):
    // lifting Cube to cursor makes it ineligible on kill; placing it back makes it eligible again.
    let (mut solo, peer) = act3_solo(1);
    let council = council_guids(&solo);
    let cube = quest_item(&solo, 9102, b"box ", 0);
    solo.area.st.loot.as_mut().unwrap().inventory(0).items.push(cube);
    {
        let q = solo.area.quests_mut().unwrap();
        let temple = q.find(int::TEMPLE).unwrap();
        q.list[temple].sp.a3q5.first_flail_dropped = true;
        q.players[0].items.push(QuestItem { guid: 9102, code: BOX, quest: cube_quest });
    }

    // Lift Cube to cursor without any intervening NPC/object/area change.
    solo.apply(peer, &ItemCommand::PickUpStoredItem { item: ItemGuid(9102) }.encode());
    let before = ground_code_count(&solo, BOX);
    assert!(solo.area.kill_scripted(council[0], 0));
    assert_eq!(solo.area.quests().unwrap().quest(int::TEMPLE).sp.a3q5.box_drop_player_count, 1);
    assert_eq!(ground_code_count(&solo, BOX), before + 1);

    // Place Cube back into inventory without any intervening NPC/object/area change.
    solo.apply(
        peer,
        &ItemCommand::PlaceCursorItem { item: ItemGuid(9102), cell: GridCell { x: 0, y: 0 }, page: StoragePage::Inventory }.encode(),
    );
    {
        let q = solo.area.quests_mut().unwrap();
        let temple = q.find(int::TEMPLE).unwrap();
        q.list[temple].sp.a3q5.box_dropped = false;
    }
    let before = ground_code_count(&solo, BOX);
    assert!(solo.area.kill_scripted(council[1], 0));
    assert_eq!(solo.area.quests().unwrap().quest(int::TEMPLE).sp.a3q5.box_drop_player_count, 0);
    assert_eq!(ground_code_count(&solo, BOX), before);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn lower_difficulty_quest_item_pickup_is_ineligible_and_council_drops_current_difficulty() {
    let (mut world, peer) = act3_solo(1);
    let council = council_guids(&world);

    // Drop a Normal-difficulty Khalim's Flail (bQuestDiffCheck=1, QUESTITEMDIFFICULTY=0) on the
    // ground at the player's position in a Nightmare (difficulty=1) game.
    let (room, pos) = {
        let u = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap();
        (u.room.unwrap(), u.pos)
    };
    let normal_flail_guid = 9201;
    {
        let loot = world.area.st.loot.as_mut().unwrap();
        let mut flail = make_item(&loot.data.tables, normal_flail_guid, b"qf1 ", mode::GROUND, 0xff, 0);
        flail.pos = pos;
        flail.set(QUESTITEMDIFFICULTY, 0);
        loot.put_on_ground(&mut world.area.st.map, GroundItem::new(flail, Some(room)));
    }

    // Pick up the Normal flail via the live ground pickup path (flush_pickup -> dispatch_item_events).
    let pick = ClientMessage::PickupItem(c2s::PickupItem {
        unit_type: 4,
        unit_id: normal_flail_guid,
        to_cursor: 0,
    })
    .encode();
    world.apply(peer, &pick);

    // The item is in the player's live inventory, but dispatch_item_events must not treat it as eligible.
    {
        let loot = world.area.st.loot.as_ref().unwrap();
        let picked = loot
            .inventories
            .iter()
            .find(|inv| inv.client == 0)
            .and_then(|inv| inv.items.iter().find(|i| i.guid == normal_flail_guid))
            .expect("Normal flail should be picked up into inventory");
        assert_eq!(stack::current(picked, QUESTITEMDIFFICULTY), 0);
        assert!(
            !world.area.quests().unwrap().has_item(0, FLAIL),
            "dispatch_item_events must not register a lower-difficulty bQuestDiffCheck quest item"
        );
    }

    // Immediately kill a High Council member: count_item_needs still drops a Nightmare Khalim's Flail.
    let before = ground_code_count(&world, FLAIL);
    assert!(world.area.kill_scripted(council[0], 0));
    assert_eq!(world.area.quests().unwrap().quest(int::TEMPLE).sp.a3q5.flail_drop_player_count, 1);
    assert_eq!(ground_code_count(&world, FLAIL), before + 1);

    let dropped_guid = {
        let loot = world.area.st.loot.as_ref().unwrap();
        let dropped = loot.items.iter().find(|g| g.item.code == FLAIL).expect("Nightmare flail dropped");
        assert_eq!(stack::current(&dropped.item, QUESTITEMDIFFICULTY), 1);
        dropped.item.guid
    };

    // Remove the Normal flail so duplicate pickup check allows picking up the Nightmare flail,
    // move the Nightmare flail to the player, and verify dispatch_item_events marks it eligible.
    {
        let loot = world.area.st.loot.as_mut().unwrap();
        loot.inventory(0).items.retain(|i| i.guid != normal_flail_guid);
        let dropped = loot.items.iter_mut().find(|g| g.item.guid == dropped_guid).unwrap();
        dropped.room = Some(room);
        dropped.item.pos = pos;
    }
    let pick_nm = ClientMessage::PickupItem(c2s::PickupItem {
        unit_type: 4,
        unit_id: dropped_guid,
        to_cursor: 0,
    })
    .encode();
    world.apply(peer, &pick_nm);
    assert!(
        world.area.quests().unwrap().has_item(0, FLAIL),
        "current-difficulty Khalim's Flail must be registered by dispatch_item_events"
    );
}
