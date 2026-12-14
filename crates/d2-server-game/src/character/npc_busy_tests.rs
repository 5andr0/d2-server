//! A town NPC asks about quests before deciding whether to greet the first eligible player.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

use super::super::{WalkRequest, operate_world_object, relocate};
use super::{LiveWorld, Peer, TimerFamily, area_pos, has, pmode, step, two_players};
use crate::{
    monster::live::{EVENT_AI_THINK, quest_hooks::player_trade_busy},
    path::{COLLIDE_UNIT_RELATED, PLAYER_MOVE_MASK},
    quest::{Request, unit},
    world::generated::LUT_GHOLEIN,
};

fn town() -> (LiveWorld, [Peer; 2]) {
    let (mut world, peers) = two_players();
    let (x, y) = area_pos(&world, 0);
    // The scan stops at the first eligible player within 15, before checking busy state.
    // Keep each player outside the other Warriv's range, including the NPC's size.
    let other_x = x + 24;
    let terrain = PLAYER_MOVE_MASK & !COLLIDE_UNIT_RELATED;
    for px in (x..=x + 5).chain(other_x - 2..=other_x + 5) {
        for dy in -2..=2 {
            *world.area.st.map.cell_at_mut(px, y + dy).unwrap() &= !terrain;
        }
    }
    let room = world.area.st.map.room_at(other_x, y).unwrap();
    world.with_frame_state(|s, a, g| relocate(s, a, g, 1, room, [other_x, y])).unwrap().unwrap();
    step(&mut world);
    assert_eq!(area_pos(&world, 1), (other_x, y));
    (world, peers)
}

fn stash(world: &mut LiveWorld) -> u32 {
    let (x, y) = area_pos(world, 0);
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    world.acts[0].as_mut().unwrap().world.create_object(world.area.map_mut(), 0x10b, [x, y + 2], room, 0).unwrap()
}

fn click(world: &mut LiveWorld, peer: Peer, unit_type: u32, unit_id: u32) {
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type, unit_id }).encode());
}

fn open(world: &mut LiveWorld, owner: Peer, bank: u32) {
    click(world, owner, 2, bank);
    assert_eq!(world.interaction_target(0), Some((unit::OBJECT, bank)));
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).interact, None);
    let opened = ServerMessage::TradeAction(s2c::TradeAction { action: 0x10 }).encode();
    assert!(has(&world.flush(owner, false).concat(), &opened));
}

fn warriv(world: &mut LiveWorld, client: usize) -> u32 {
    let (_, (x, y), room, _) = world.area.npc_player(client).unwrap();
    let guid = world.spawn_quest_monster(0x9b, room, x + 3, y).unwrap();
    let npc = world.area.st.units.iter().find(|u| u.class_id == 0x9b && u.guid == guid).unwrap();
    let (id, (x, y)) = (npc.id, npc.pos);
    // First reveal can rearm AI. Start with a visible NPC that has already recorded home.
    world.area.reveal_monster(&mut world.game, client, id as usize);
    world.area.st.ai.new_cmd(id, [10, x, y, 0, 0]);
    assert!(world.area.command_npc_unit(id, 0, 0, 0));
    id
}

fn check_greeting(world: &mut LiveWorld, peer: Peer, npc: u32, busy: bool) {
    let unit_id = world.area.st.units[npc as usize].guid;
    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id }).encode();
    let greeting = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 1, unit_id, sound: 0x12 }).encode();
    let sent = world.flush(peer, false).concat();
    assert!(has(&sent, &prompt));
    assert_eq!(has(&sent, &greeting), !busy);
    assert_eq!(world.area.npc_ai_args(npc), Some(if busy { (-1, 0, 0) } else { (0, 60, 0) }));
    let next = world.area.timers.pending_frame(TimerFamily::Monster, &npc, EVENT_AI_THINK);
    assert_eq!(next, if busy { 0 } else { world.game.frame as i32 + 20 });
}

/// Place both viewers in Warriv's room. The first is a walk away and the second
/// is close enough for a greeting, off the line of the walk.
fn warriv_viewers(world: &mut LiveWorld) -> (u32, (u16, u16)) {
    let guid = (0..100)
        .find_map(|_| {
            step(world);
            world.area.revealed_monster_of_class(0, 0x9b)
        })
        .expect("Warriv by the caravan");
    let npc = world.area.st.units.iter().find(|u| u.class_id == 0x9b && u.guid == guid).unwrap();
    let (id, (x, y), room) = (npc.id, npc.pos, npc.room.unwrap() as usize);
    let size = i32::from(world.area.st.class_rules(id).class.size_x);
    let map = world.area.map();
    let clear = |(dx, dy), distance| {
        let (px, py) = (x + dx * distance, y + dy * distance);
        map.room_at(px, py) == Some(room) && map.block_all_width(Some(room), px, py, 2, PLAYER_MOVE_MASK) == 0
    };
    let directions = [(1, 0), (0, 1), (-1, 0), (0, -1)];
    let far = directions.into_iter().find(|&dir| (2..=size + 5).all(|d| clear(dir, d))).expect("open approach");
    let near = directions.into_iter().chain([(1, 1), (-1, 1), (-1, -1), (1, -1)])
        .find(|&dir| dir != far && clear(dir, size + 1))
        .expect("greeting spot");
    for (client, ((dx, dy), distance)) in [(far, size + 5), (near, size + 1)].into_iter().enumerate() {
        let at = [x + dx * distance, y + dy * distance];
        world.with_frame_state(|s, a, g| relocate(s, a, g, client, room, at)).unwrap().unwrap();
        assert_eq!(area_pos(world, client), (at[0], at[1]));
    }

    // Let the first think record home before measuring a single interaction decision.
    let home = [10, x, y, 0, 0];
    if !world.area.ai_ext().commands(id).contains(&home) {
        assert!(world.area.command_npc_unit(id, 0, 0, 0));
        step(world);
    }
    assert!(world.area.ai_ext().commands(id).contains(&home));
    for client in 0..2 {
        assert_eq!(world.area.revealed_monster_of_class(client, 0x9b), Some(guid));
    }
    (id, ((x + 3 * far.0) as u16, (y + 3 * far.1) as u16))
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn warriv_checks_each_viewers_quest_record_before_approaching_or_greeting() {
    use super::super::itemtail_tests::messages;
    use super::{admit_pair, player};
    use crate::{monster::ai::mode, quest::{qs, real, set}, seed::Seed};

    // When both qualify, client slot order wins even though the second viewer is closer.
    // A busy viewer still gets the prompt and ends the search.
    for (eligible, busy, selected) in [
        ([false, true], None, Some(1)),
        ([true, false], None, Some(0)),
        ([true, true], None, Some(0)),
        ([false, false], None, None),
        ([true, true], Some(0), Some(0)),
        ([false, true], Some(1), Some(1)),
    ] {
        let mut heroes = [player(1, b"Far", 0), player(2, b"Near", 0)];
        for (hero, active) in heroes.iter_mut().zip(eligible) {
            if !active {
                set(&mut hero.quest_record, real::SPOKE_TO_WARRIV, qs::COMPLETED);
            }
        }
        let [first, second] = heroes;
        let (mut world, peers) = admit_pair(first, second, 1);
        let (npc, destination) = warriv_viewers(&mut world);
        if let Some(client) = busy {
            let quests = world.area.quests_mut().unwrap();
            let player = quests.player_by_client(client).unwrap();
            quests.players[player].cutscene_pending = true;
        }
        for peer in peers {
            world.flush(peer, false);
        }
        // A roll of 99 skips the map patrol when neither player needs the introduction.
        world.area.st.units[npc as usize].seed = Seed::from_words(0, 99);
        assert!(world.area.command_npc_unit(npc, 0, 0, 0));
        step(&mut world);

        let unit = &world.area.st.units[npc as usize];
        let unit_id = unit.guid;
        let walk = selected == Some(0) && busy != selected;
        let greet = selected == Some(1) && busy != selected;
        assert_eq!(unit.mode, if walk { mode::WALK } else { mode::NEUTRAL }, "{eligible:?} {busy:?}");
        let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id });
        let sound = ServerMessage::PlaySound(s2c::PlaySound { unit_type: 1, unit_id, sound: 0x12 });
        for (client, peer) in peers.into_iter().enumerate() {
            let sent = messages(&mut world, peer);
            let case = format!("eligible {eligible:?}, busy {busy:?}, viewer {client}");
            assert_eq!(sent.iter().filter(|m| **m == prompt).count(), usize::from(selected == Some(client)), "{case}");
            assert_eq!(sent.iter().filter(|m| **m == sound).count(), usize::from(greet && client == 1), "{case}");
            let moves: Vec<_> = sent.iter()
                .filter_map(|m| match m {
                    ServerMessage::NpcMove(p) if p.unit_id == unit_id => Some((p.x, p.y)),
                    _ => None,
                })
                .collect();
            assert_eq!(moves, walk.then_some(destination).as_slice(), "{case}");
        }
        if !walk {
            let (args, delay) = if greet {
                ((0, 60, 0), 20)
            } else if selected.is_some() {
                ((-1, 0, 0), 0)
            } else {
                ((0, 0, 0), 8)
            };
            assert_eq!(world.area.npc_ai_args(npc), Some(args));
            let next = world.area.timers.pending_frame(TimerFamily::Monster, &npc, EVENT_AI_THINK);
            assert_eq!(next, if delay == 0 { 0 } else { world.game.frame as i32 + delay });
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn ground_pickup_observes_stash_open_and_close_in_the_same_frame() {
    let (mut world, [owner, _]) = town();
    let bank = stash(&mut world);
    let pile = super::gold_pile(&mut world, 0);
    let before = super::gold(&mut world, 0);
    open(&mut world, owner, bank);
    click(&mut world, owner, 4, pile);
    assert!(super::on_ground(&world, pile));
    assert_eq!(super::gold(&mut world, 0), before);
    assert_eq!(world.interaction_target(0), Some((unit::OBJECT, bank)));

    let close = ClientMessage::UiButton(c2s::UiButton { button: 0x12, param_high: 0, param_low: 0 });
    world.apply(owner, &close.encode());
    click(&mut world, owner, 4, pile);
    assert!(!super::on_ground(&world, pile));
    assert_eq!(super::gold(&mut world, 0), before + 50);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn stash_blocks_only_its_owners_greeting_and_close_before_think_restores_it() {
    let (mut world, [owner, other]) = town();
    let bank = stash(&mut world);
    open(&mut world, owner, bank);
    let first = warriv(&mut world, 0);
    let second = warriv(&mut world, 1);
    step(&mut world);
    check_greeting(&mut world, owner, first, true);
    check_greeting(&mut world, other, second, false);

    // The busy decision was consumed. Closing alone must not wake the NPC.
    let close = ClientMessage::UiButton(c2s::UiButton { button: 0x12, param_high: 0, param_low: 0 });
    world.apply(owner, &close.encode());
    assert_eq!(world.interaction_target(0), None);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &first, EVENT_AI_THINK), 0);
    assert!(world.area.command_npc_unit(first, 0, 0, 0));
    step(&mut world);
    check_greeting(&mut world, owner, first, false);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn stash_approach_arrives_before_the_npc_timer() {
    let (mut world, [owner, _]) = town();
    let bank = stash(&mut world);
    let npc = warriv(&mut world, 0);
    // Finish the last step within reach. The normal arrival retry opens the stash.
    let walker = &mut world.slots[0].as_mut().unwrap().walker;
    walker.moving = Some(pmode::WALK);
    walker.path.zero_path_points_size();
    *world.area.player_mode_mut(0).unwrap() = pmode::WALK;
    world.area.st.pending_interacts.insert(0, WalkRequest::interact(0, unit::OBJECT, bank, false));
    assert_eq!(world.interaction_target(0), None);
    step(&mut world);
    assert_eq!(world.interaction_target(0), Some((unit::OBJECT, bank)));
    check_greeting(&mut world, owner, npc, true);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn cancellation_stale_target_travel_and_departure_release_object_interactions() {
    let (mut world, [owner, other]) = town();
    let player = world.area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    let bank = stash(&mut world);
    open(&mut world, owner, bank);
    let npc = warriv(&mut world, 0);
    let guid = world.area.st.units[npc as usize].guid;
    click(&mut world, owner, 1, guid);
    assert_eq!(world.area.st.loot.as_mut().unwrap().inventory(0).interact, None);
    world.apply_quest_requests(vec![Request::CancelInteraction { client: 0 }]).unwrap();
    assert_eq!(world.interaction_target(0), None);
    click(&mut world, owner, 1, guid);
    assert_eq!(world.interaction_target(0), Some((unit::MONSTER, guid)));
    world.apply_quest_requests(vec![Request::CancelInteraction { client: 0 }]).unwrap();

    open(&mut world, owner, bank);
    world.acts[0].as_mut().unwrap().world.free_object(world.area.map_mut(), bank);
    // The busy check reads the interaction flag. The item command resolves the stale target.
    step(&mut world);
    assert!(player_trade_busy(&world.area.st, player));
    world.apply(owner, &ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id: 19 }).encode());
    assert_eq!(world.interaction_target(0), None);
    step(&mut world);
    assert!(!player_trade_busy(&world.area.st, player));

    let bank = stash(&mut world);
    open(&mut world, owner, bank);
    world.warp_to_act(0, LUT_GHOLEIN, 0).unwrap();
    assert_eq!(world.act_slot(0).world.interact_info(0), None);
    step(&mut world);
    assert!(!player_trade_busy(&world.area.st, player));
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 1, bank)).unwrap().unwrap();
    assert_eq!(world.interaction_target(1), Some((unit::OBJECT, bank)));
    world.remove(other);
    assert_eq!(world.act_slot(0).world.interact_info(1), None);
}
