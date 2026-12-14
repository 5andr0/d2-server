//! Owner packets and cleanup at the Classic ending and the two expansion portals.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

use super::{LiveWorld, two_players_at, walk_pos};
use crate::{
    item::{generate::mode, item_save_replenish_tests::make_item, pickup::PAGE_INVENTORY},
    quest::{ObjectOperate, Quests, Request, TimerFn, UnitRef, a4q2, a5q6, int, qs, real, session::take_requests, unit},
    world::act45_live::process_quest_timers,
};

fn stop(unit_type: u8, unit_id: u32) -> Vec<u8> {
    ServerMessage::InteractionTarget(s2c::InteractionTarget { unit_type, unit_id, pad_06: 0 }).encode()
}

fn special() -> Vec<u8> {
    ServerMessage::QuestSpecial(s2c::QuestSpecial { quest: 0x17, payload: vec![0; 12] }).encode()
}

fn ending(world: &mut LiveWorld, timer_act: usize) {
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::TERRORS_END).unwrap();
    let sp = &mut q.list[index].sp;
    sp.diablo_killed = true;
    sp.death_notified = true;
    sp.need_leave = true;
    sp.kill_tick = 1_000;
    q.add_timer(int::TERRORS_END, TimerFn::QuitAfterDiablo, 1);
    let act = &mut world.acts[timer_act].as_mut().unwrap().world;
    for _ in 0..2 {
        process_quest_timers(act, &mut world.area, &mut world.game, 91_001);
    }
    let requests = take_requests(world.area.quests_mut().unwrap());
    world.apply_quest_requests(requests).unwrap();
    world.sync_cutscene_flags();
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_ending_stops_only_the_current_npc_before_each_owners_notice() {
    let (mut world, [owner, idle]) = two_players_at(false, 0);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let guid = world.spawn_quest_monster(0x93, room, x + 3, y).unwrap();
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode());
    world.apply(owner, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: guid }).encode());
    let q = world.area.quests_mut().unwrap();
    q.npc_move_state_1_to_2(guid, 0);
    assert_eq!(q.npc_session_state(guid, 0), Some(2));
    q.players[0].interacting = Some(UnitRef { unit_type: unit::MONSTER, guid });
    q.sessions.extend([(guid + 1, 0), (guid, 1)]);
    world.flush(owner, false);
    world.flush(idle, false);

    ending(&mut world, 0);
    assert_eq!(world.flush(owner, false).concat(), [stop(unit::MONSTER, guid), special()].concat());
    assert_eq!(world.flush(idle, false).concat(), [stop(6, 0), special()].concat());
    let q = world.area.quests().unwrap();
    assert_eq!(q.players[0].interacting, None);
    assert_eq!(q.npc_session_state(guid, 0), None);
    assert!(!q.moved_sessions.contains(&(guid, 0)) && !q.trade_sessions.contains(&(guid, 0)));
    assert!(q.npc_busy(guid + 1, Some(0)) && q.npc_busy(guid, Some(1)));
    assert_eq!(world.interaction_target(0), None);
    for client in 0..2 {
        assert!(world.is_cutscene_pending(client));
        assert!(world.area.st.loot.as_mut().unwrap().inventory(client).cutscene_pending);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_ending_reassigns_the_owner_when_the_sanctuary_room_is_hidden() {
    use super::super::{itemtail_tests::messages, relocate};
    use super::{admit_pair, player, quest_timer_tests::populate, step};
    use crate::{
        preset_resources::act45::{CHAOS_SANCTUARY, PANDEMONIUM_FORTRESS},
        world::generated::COMMITTED_MAP_SEED,
    };
    use ServerMessage::{InteractionTarget, QuestItemState, Reassign, RoomAdd, RoomRemove};

    let mut hero = player(1, b"Hero", 0);
    hero.act = 3;
    hero.expansion = false;
    let mut witness = player(2, b"Witness", 0);
    witness.expansion = false;
    let (mut world, [owner, _]) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    populate(&mut world, 3, CHAOS_SANCTUARY);
    let act = &world.act_slot(3).world;
    let seal = act.objects.iter().find(|o| o.class == 0x189).unwrap();
    let (room, at) = (act.global_room(seal.room), seal.position);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    step(&mut world);
    world.flush(owner, false);
    let act = &world.act_slot(3).world;
    let subscribed = world.game.clients[0].room.unwrap() as usize;
    let old = act.rooms[act.local_room(subscribed).unwrap()];
    assert_eq!(old.level, CHAOS_SANCTUARY);
    world.area.quests_mut().unwrap().qset(0, real::TERRORS_END, qs::JUST_COMPLETED);

    ending(&mut world, 3);
    let direct = messages(&mut world, owner);
    assert!(matches!(
        direct.as_slice(),
        [InteractionTarget(_), RoomAdd(room), QuestItemState(q)]
            if i32::from(room.area) == PANDEMONIUM_FORTRESS && (q.quest, q.flags, q.state, q.value) == (0x17, 1, 0, 0)
    ), "{direct:?}");

    let (x, y) = walk_pos(&world, 0);
    let hide = RoomRemove(s2c::RoomRemove { x: old.origin[0] as u16, y: old.origin[1] as u16, area: old.level as u8 });
    let landing = Reassign(s2c::Reassign { unit_type: unit::PLAYER, unit_id: 1, x: x as u16, y: y as u16, reassign: 1 });
    step(&mut world);
    let update = messages(&mut world, owner);
    let hidden = update.iter().position(|m| *m == hide).unwrap();
    assert_eq!(update.get(hidden + 1), Some(&landing));
    assert_eq!(update.iter().filter(|m| matches!(m, Reassign(r) if r.unit_type == unit::PLAYER && r.unit_id == 1)).count(), 1);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_ending_closes_objects_in_the_players_act_before_returning_to_the_fortress() {
    let (mut world, _) = two_players_at(false, 0);
    world.ensure_act(3).unwrap();
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let (x, y) = walk_pos(&world, 0);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let obelisk = act.create_object(&mut world.area.st.map, 80, [x as i32 + 2, y as i32], room, 3).unwrap();
    let orifice = act.create_object(&mut world.area.st.map, 152, [x as i32, y as i32 + 2], room, 1).unwrap();
    act.interact.resize(2, None);
    act.interact[0] = Some(obelisk);
    world.area.st.loot.as_mut().unwrap().inventory(1).interact = Some((unit::OBJECT, orifice));
    world.area.quests_mut().unwrap().qset(1, real::TERRORS_END, qs::JUST_COMPLETED);

    ending(&mut world, 3);
    let close = ServerMessage::UnitActionResult(s2c::UnitActionResult { unit_id: obelisk as i32, action: 1, success: 0 }).encode();
    let first = world.game.clients[0].queue.chain().concat();
    assert!(first.starts_with(&[close, stop(unit::OBJECT, obelisk), special()].concat()));
    let second = world.game.clients[1].queue.chain().concat();
    assert!(second.starts_with(&stop(unit::OBJECT, orifice)));
    let notice = ServerMessage::QuestItemState(s2c::QuestItemState { quest: 0x17, flags: 1, state: 0, value: 0 }).encode();
    let load = ServerMessage::LoadAct(s2c::LoadAct {
        act: 3, game_seed: world.rng.map_seed(), town_area: 103, object_seed: world.rng.object_seed(),
    }).encode();
    let load_at = second.windows(load.len()).position(|packet| packet == load).unwrap();
    assert!(second[load_at + load.len()..].windows(notice.len()).any(|packet| packet == notice));
    assert_eq!(world.client_act(1), 3);
    let act = &world.act_slot(0).world;
    assert_eq!(act.interact_info(0), None);
    for guid in [obelisk, orifice] {
        assert_eq!(act.object(guid).unwrap().mode, 0);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_ending_closes_the_cube_but_leaves_other_items_alone() {
    let (mut world, [owner, other]) = two_players_at(false, 0);
    let loot = world.area.st.loot.as_mut().unwrap();
    for (client, code) in [(0, b"box "), (1, b"hp1 ")] {
        let item = make_item(&loot.data.tables, 500 + client as u32, code, mode::CONTAINER, PAGE_INVENTORY, 0);
        let inv = loot.inventory(client);
        inv.interact = Some((unit::ITEM, item.guid));
        inv.items.push(item);
    }
    let (_, cube) = world.interaction_target(0).unwrap();
    let potion = world.interaction_target(1);
    ending(&mut world, 0);
    assert!(world.flush(owner, false).concat().ends_with(&[stop(unit::ITEM, cube), special()].concat()));
    assert_eq!(world.flush(other, false).concat(), special());
    assert_eq!(world.interaction_target(0), None);
    assert_eq!(world.interaction_target(1), potion);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn classic_ending_distinguishes_live_trade_from_a_missing_target() {
    let (mut world, [owner, partner]) = two_players_at(false, 0);
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: 2 }).encode());
    assert_eq!(world.interaction_target(0), Some((unit::PLAYER, 2)));
    world.flush(owner, false);
    world.flush(partner, false);
    ending(&mut world, 0);
    assert_eq!(world.flush(owner, false).concat(), special());
    assert_eq!(world.flush(partner, false).concat(), special());
    assert_eq!(world.interaction_target(0), Some((unit::PLAYER, 2)));
    assert_eq!(world.interaction_target(1), Some((unit::PLAYER, 1)));

    world.area.st.loot.as_mut().unwrap().inventory(1).interact = Some((unit::MONSTER, u32::MAX));
    world.apply_quest_requests(vec![Request::CancelInteraction { client: 1 }]).unwrap();
    assert_eq!(world.flush(partner, false).concat(), stop(6, 0));
    assert_eq!(world.interaction_target(1), Some((unit::MONSTER, u32::MAX)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn a_busy_player_cannot_start_the_worldstone_cinematic_by_reusing_the_portal() {
    let (mut world, [owner, _]) = two_players_at(true, 0);
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let (x, y) = walk_pos(&world, 0);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    let portal = act.create_object(&mut world.area.st.map, 565, [x as i32 + 2, y as i32], room, 2).unwrap();
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::EVE).unwrap();
    q.list[index].sp.a5q6.last_portal_mode = 2;
    q.qset(0, real::EVE, qs::JUST_COMPLETED);
    let cinematic = ServerMessage::Cinematic(s2c::Cinematic { cinematic: 7 }).encode();
    for pending in [false, true] {
        assert_eq!(world.is_cutscene_pending(0), pending);
        world.with_frame_state(|state, area, game| super::super::operate_world_object(state, area, game, 0, portal)).unwrap().unwrap();
        let packets = world.flush(owner, false).concat();
        if pending {
            assert!(packets.is_empty());
        } else {
            assert_eq!(packets, cinematic);
            assert!(world.is_cutscene_pending(0));
        }
    }
}

#[test]
fn expansion_ending_portals_clear_silently_only_when_free() {
    for cinematic in [5, 7] {
        for busy in [false, true] {
            let mut q = Quests::new(1, true, 0);
            let player = q.add_player(0, 1, 0, u16::MAX, [0; 48]);
            q.players[player].trade_busy = busy;
            let op = ObjectOperate { player, ..Default::default() };
            if cinematic == 5 {
                q.players[player].level = Some(103);
                q.players[player].room = Some(1);
                q.qset(player, real::TERRORS_END, qs::JUST_COMPLETED);
                a4q2::pandemonium_fortress_gate(&mut q, &op);
            } else {
                let index = q.find(int::EVE).unwrap();
                q.list[index].sp.a5q6.last_portal_mode = 2;
                q.qset(player, real::EVE, qs::JUST_COMPLETED);
                a5q6::tyrael_portal_to_end(&mut q, &op);
            }
            assert_eq!(q.players[player].cutscene_pending, !busy);
            assert_eq!(q.requests.contains(&Request::ClearInteraction { client: 0 }), !busy);
            assert!(!q.requests.contains(&Request::CancelInteraction { client: 0 }));
            let packets = q.drain();
            let expected = ServerMessage::Cinematic(s2c::Cinematic { cinematic }).encode();
            assert_eq!(packets.iter().any(|(_, p)| *p == expected), !busy);
            assert!(packets.iter().all(|(_, p)| !matches!(ServerMessage::decode(p), Ok(ServerMessage::InteractionTarget(_)))));
        }
    }
}
