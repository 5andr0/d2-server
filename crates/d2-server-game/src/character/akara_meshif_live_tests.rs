//! Run the selected dialogue against live inventory, then disconnect before a frame can drain requests.

use std::sync::Arc;

use super::{
    CharacterAdmission, LiveDeparture, LiveWorld, Loot, PAGE_INVENTORY, Peer, PreparedCharacterTables,
    admit, code, installed, int, load, make_item, mode, new_world, qs, real, save, set,
};
use crate::{
    item::{ground::LootData, pickup::grid_cells},
    quest::{Request, Target, unit},
    world::act45_live::run_with_world_seeds,
};

const NAME: &str = "Traveler";

fn start(tables: &PreparedCharacterTables, act: u8, list: &[u8], pending: Option<u8>) -> (LiveWorld, Peer, CharacterAdmission) {
    let (admission, mut player) = load(tables, NAME, &save(tables, NAME, list), 1);
    player.act = act;
    if act == 2 {
        set(&mut player.quest_record, real::ABLE_ACT3, qs::COMPLETED);
    }
    if let Some(quest) = pending {
        set(&mut player.quest_record, quest, qs::REWARD_AWAITS);
    }
    let mut world = new_world(&player);
    let peer = admit(&mut world, &player);
    (world, peer, admission)
}

fn choose(world: &mut LiveWorld, act: u8, class: i32, message: u16) {
    // Supply the resolved NPC. The world still synchronizes the player's room and quest items.
    let npc = Target { class, guid: 900, unit_type: unit::MONSTER, ..Target::default() };
    let map = &mut world.acts[usize::from(act)].as_mut().unwrap().world;
    run_with_world_seeds(map, &mut world.area, &mut world.game, |q, seeds| {
        q.on_npc_gossip(0, Some(npc), message, seeds);
    }).unwrap();
    let q = world.area.quests().unwrap();
    assert!(!q.requests.iter().any(|r| matches!(r, Request::RemoveItem { .. } | Request::RewardItem { .. })));
}

fn rejoin(world: &mut LiveWorld, peer: Peer, mut admission: CharacterAdmission, tables: &PreparedCharacterTables) -> usize {
    let frame = world.game.frame;
    world.depart(peer, LiveDeparture::Left);
    admission.set_live_save(world.save_state(peer));
    let bytes = admission.network_save().unwrap().unwrap();
    let (_, returning) = load(tables, NAME, &bytes, 2);
    let peer = admit(world, &returning);
    assert_eq!(world.game.frame, frame);
    world.index(peer).unwrap()
}

fn full_grid(data: &Arc<LootData>, input: &[u8; 4]) -> Vec<u8> {
    let mut loot = Loot::new(data.clone(), 1);
    let inv = loot.inventory(0);
    let mut item = make_item(&data.tables, 500, input, mode::CONTAINER, PAGE_INVENTORY, 0);
    item.pos = (4, 1);
    inv.items.push(item);
    for (cell, occupied) in grid_cells(&data.tables, inv, 10, 4).into_iter().enumerate() {
        if !occupied {
            let mut filler = make_item(&data.tables, 501 + cell as u32, b"hp1 ", mode::CONTAINER, PAGE_INVENTORY, 0);
            filler.pos = ((cell % 10) as i32, (cell / 10) as i32);
            inv.items.push(filler);
        }
    }
    loot.carried_item_list(0)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn akara_and_meshif_reuse_the_input_cells_and_save_the_replacement_before_a_frame() {
    let (data, tables) = installed();
    for (act, npc, message, input, output) in [
        (0, 0x94, 0x70, b"bks ", b"bkd "),
        (2, 0x108, 0x211, b"j34 ", b"g34 "),
    ] {
        let (mut world, peer, admission) = start(&tables, act, &full_grid(&data, input), None);
        let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
        assert!(grid_cells(&data.tables, inv, 10, 4).into_iter().all(|cell| cell));
        let original = inv.items.iter().find(|i| i.code == code(input)).unwrap().guid;
        choose(&mut world, act, npc, message);
        let loot = world.area.st.loot.as_mut().unwrap();
        assert!(!loot.items.iter().any(|g| g.item.code == code(output)));
        let inv = loot.inventory(0);
        assert!(!inv.items.iter().any(|i| i.guid == original || i.code == code(input)));
        let item = inv.items.iter().find(|i| i.code == code(output)).expect("replacement in the freed cells");
        assert_eq!((item.page, item.pos), (PAGE_INVENTORY, (4, 1)));
        let guid = item.guid;
        let q = world.area.quests().unwrap();
        if act == 0 {
            let quest = q.quest(int::CAIN);
            assert_eq!((quest.state, quest.prev, quest.sp.a1q4.scroll_guid), (5, 3, guid));
            assert!(quest.sp.a1q4.scroll_guid_set && quest.sp.a1q4.scroll_deciphered);
        } else {
            let quest = q.quest(int::GOLDEN_BIRD);
            assert_eq!(quest.state, 3);
            assert!(quest.sp.a3q4.jade_given_to_meshif);
        }

        let client = rejoin(&mut world, peer, admission, &tables);
        let inv = world.area.st.loot.as_mut().unwrap().inventory(client);
        assert!(!inv.items.iter().any(|i| i.code == code(input)));
        assert_eq!(inv.items.iter().filter(|i| i.code == code(output)).count(), 1);
        let q = world.area.quests().unwrap();
        assert!(q.has_item(q.player_by_client(client).unwrap(), code(output)));
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn missing_exchange_outputs_consume_the_live_inputs_without_advancing() {
    let (mut data, tables) = installed();
    // In this game's copy only, make lookup of the two reward codes fail without shifting class IDs.
    let t = &mut Arc::get_mut(&mut data).unwrap().tables;
    let filler = t.class_from_code(code(b"hp1 ")).unwrap() as usize;
    for output in [b"bkd ", b"g34 "] {
        let index = t.class_from_code(code(output)).unwrap() as usize;
        t.items[index] = t.items[filler].clone();
    }
    for (act, npc, message, input, internal) in [
        (0, 0x94, 0x70, b"bks ", int::CAIN),
        (2, 0x108, 0x211, b"j34 ", int::GOLDEN_BIRD),
    ] {
        let mut loot = Loot::new(data.clone(), 1);
        loot.inventory(0).items.push(make_item(&data.tables, 500, input, mode::CONTAINER, PAGE_INVENTORY, 0));
        let (mut world, _, _) = start(&tables, act, &loot.carried_item_list(0), None);
        world.area.st.loot.as_mut().unwrap().data = data.clone();
        let before = world.area.quests().unwrap().quest(internal);
        let state = (before.state, before.prev);
        let scrolls = before.sp.a1q4.reward_retry_count;
        let birds = before.sp.a3q4.bird_item_count;
        choose(&mut world, act, npc, message);
        assert!(world.area.st.loot.as_mut().unwrap().inventory(0).items.is_empty());
        let quest = world.area.quests().unwrap().quest(internal);
        assert_eq!((quest.state, quest.prev), state);
        if act == 0 {
            assert_eq!(quest.sp.a1q4.reward_retry_count, scrolls - 1);
            assert!(!quest.sp.a1q4.scroll_deciphered);
        } else {
            assert_eq!(quest.sp.a3q4.bird_item_count, birds - 1);
            assert!(!quest.sp.a3q4.jade_given_to_meshif);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn akara_ring_and_alkor_potion_survive_same_frame_departure_and_rejoin() {
    let (_, tables) = installed();
    for (act, npc, message, quest, reward) in [
        (0, 0x94, 0x76, real::CAIN, code(b"rin ")),
        (2, 0xFE, 0x21A, real::GOLDEN_BIRD, code(b"xyz ")),
    ] {
        let (mut world, peer, admission) = start(&tables, act, b"JM\0\0", Some(quest));
        choose(&mut world, act, npc, message);
        let inv = world.area.st.loot.as_mut().unwrap().inventory(0);
        assert_eq!(inv.items.iter().filter(|i| i.code == reward).count(), 1);
        let client = rejoin(&mut world, peer, admission, &tables);
        let inv = world.area.st.loot.as_mut().unwrap().inventory(client);
        assert_eq!(inv.items.iter().filter(|i| i.code == reward).count(), 1);
        let q = world.area.quests().unwrap();
        let player = q.player_by_client(client).unwrap();
        assert!(q.qget(player, quest, qs::COMPLETED));
        assert!(!q.qget(player, quest, qs::REWARD_AWAITS));
        if quest == real::GOLDEN_BIRD {
            assert!(q.qget(player, quest, qs::STEP5));
        }
    }
}
