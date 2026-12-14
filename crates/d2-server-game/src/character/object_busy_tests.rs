//! Player state at object dispatch, after reaching the object and before its first effect.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

use super::super::{itemtail_tests::carried, operate_world_object, relocate};
use super::{LiveWorld, STATE_IN_GAME, admit_pair, area_pos, player, quest_timer_tests::populate, step, two_players, walk_pos};
use crate::{
    item::{generate::{PAGE_NONE, mode}, pickup::PAGE_INVENTORY},
    path::{PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK},
    quest::{int, qs, real, unit},
    world::{
        generated::{COMMITTED_MAP_SEED, KURAST_DOCKTOWN},
        object_ops::{ObjectEvent, operate},
    },
};

/// Enter at the same point as a completed approach, without walking between controls.
fn operate(world: &mut LiveWorld, guid: u32) {
    world.with_frame_state(|s, a, g| operate_world_object(s, a, g, 0, guid)).unwrap().unwrap();
}

fn finish_cinematic() -> Vec<u8> {
    ClientMessage::TurnOffBusyState(c2s::TurnOffBusyState {}).encode()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn meshif_cinematic_blocks_the_sewer_lever_and_neutral_waypoint_until_acknowledged() {
    let mut hero = player(1, b"Sailor", 0);
    hero.act = 1;
    for quest in [real::ABLE_ACT2, real::TOMBS] {
        hero.quest_record[usize::from(quest)] = 1 << qs::COMPLETED;
    }
    let (mut world, [owner, _]) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let meshif = world.spawn_quest_monster(0xd2, room, x + 3, y).unwrap();
    world.apply(owner, &ClientMessage::NpcTrade(c2s::NpcTrade { action: 0, npc_id: meshif, item_id: 0 }).encode());
    assert!((0..200).any(|_| {
        world.wait_for_act_builds();
        step(&mut world);
        world.client_act(0) == 2 && world.game.clients[0].connection_state == STATE_IN_GAME
    }));
    assert!(world.is_cutscene_pending(0));
    assert_eq!(world.interaction_target(0), None);

    // A neutral waypoint changes mode before the handler's menu check.
    populate(&mut world, 2, KURAST_DOCKTOWN);
    let act = &mut world.act_slot_mut(2).world;
    let waypoint = act.objects.iter()
        .find(|o| o.shape.operate == operate::WAYPOINT && act.rooms[o.room].level == KURAST_DOCKTOWN)
        .unwrap().guid;
    act.object_mut(waypoint).unwrap().mode = 0;
    operate(&mut world, waypoint);
    assert_eq!(world.act_slot(2).world.object(waypoint).unwrap().mode, 0);

    populate(&mut world, 2, 92);
    let act = &world.act_slot(2).world;
    let lever = act.objects.iter().find(|o| o.shape.operate == operate::SEWER_LEVER && act.rooms[o.room].level == 92).unwrap();
    let (guid, [x, y]) = (lever.guid, lever.position);
    let sewer = &world.area.quests().unwrap().quest(int::KHALIM).sp.a3q2;
    assert!(sewer.sewer_stairs_initialized && act.object(sewer.sewer_stairs_guid).is_some());
    assert_eq!((lever.mode, sewer.sewer_stairs_update_mode), (0, 0));
    // Stage a clear approach to the generated lever. Both clicks must pass the range check.
    let act = &world.acts[2].as_ref().unwrap().world;
    let (room, at) = world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 2, |map| {
        (-5..=5).flat_map(|dx| (-5..=5).map(move |dy| [x + dx, y + dy])).find_map(|at| {
            let room = map.room_at(at[0], at[1])?;
            (act.rooms[room].level == 92
                && !map.block_player_type(Some(room), at[0], at[1], PATTERN_SMALL_UNIT, PLAYER_MOVE_MASK)
                && act.interact_or_walk(map, guid, room, at) == Ok(true))
                .then_some((act.global_room(room), at))
        }).expect("a clear approach to the sewer lever")
    });
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, room, at)).unwrap().unwrap();
    let click = ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid }).encode();
    world.apply(owner, &click);
    assert!(!world.area.st.pending_interacts.contains_key(&0));
    let act = &world.act_slot(2).world;
    assert_eq!(act.object(guid).unwrap().mode, 0);
    assert!(!act.object_events.iter().any(|e| e.guid == guid));
    assert_eq!(world.area.quests().unwrap().quest(int::KHALIM).sp.a3q2.sewer_stairs_update_mode, 0);
    assert!(world.is_cutscene_pending(0));

    world.apply(owner, &finish_cinematic());
    assert!(!world.is_cutscene_pending(0));
    world.apply(owner, &click);
    let act = &world.act_slot(2).world;
    assert_eq!(act.object(guid).unwrap().mode, 1);
    assert!(act.object_events.contains(&ObjectEvent { guid, kind: 7, at: world.game.frame + 30 }));
    assert_eq!(world.area.quests().unwrap().quest(int::KHALIM).sp.a3q2.sewer_stairs_update_mode, 2);
    operate(&mut world, waypoint);
    assert_eq!(world.act_slot(2).world.object(waypoint).unwrap().mode, 1);
    operate(&mut world, waypoint);
    assert_eq!(world.interaction_target(0), Some((unit::OBJECT, waypoint)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn town_portal_waits_for_the_travelers_cinematic_acknowledgement() {
    let (mut world, [owner, _]) = two_players();
    world.host_init_level(0, 3, 0).unwrap();
    step(&mut world);
    let loot = world.area.st.loot.as_mut().unwrap();
    let scroll = carried(loot, *b"tsc ", mode::CONTAINER, PAGE_INVENTORY, (0, 0));
    let item_id = scroll.guid;
    loot.inventory(0).items.push(scroll);
    let (x, y) = walk_pos(&world, 0);
    world.apply(owner, &ClientMessage::UseItem(c2s::UseItem { item_id, x, y }).encode());
    let (field, town) = world.act_slot(0).world.own_portals(0).unwrap();
    assert!(town.is_some());
    let level = |world: &LiveWorld| world.room_level(world.slots[0].as_ref().unwrap().walker.path.room.unwrap());
    world.slots[0].as_mut().unwrap().cutscene_pending = true;
    operate(&mut world, field);
    assert_eq!(level(&world), Some(3));
    assert_eq!(world.act_slot(0).world.own_portals(0), Some((field, town)));
    world.apply(owner, &finish_cinematic());
    operate(&mut world, field);
    assert_eq!(level(&world), Some(1));
}

fn town_object(world: &mut LiveWorld, class: i32, offset: [i32; 2]) -> u32 {
    let room = world.slots[0].as_ref().unwrap().walker.path.room.unwrap();
    let (x, y) = area_pos(world, 0);
    let act = &mut world.acts[0].as_mut().unwrap().world;
    act.create_object(world.area.map_mut(), class, [x + offset[0], y + offset[1]], room, 0).unwrap()
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn door_clicks_use_elapsed_time_and_check_the_end_of_the_footprint() {
    use crate::path::{COLLIDE_DOOR, COLLIDE_MONSTER};

    let (mut world, [owner, _]) = two_players();
    let (x, y) = area_pos(&world, 0);
    let x = x + 2;
    let room = world.slots[0].as_ref().unwrap().walker.path.room;
    world.area.map_mut().remove_vector(room, x, y, 1, 3, 0x8180);
    let guid = town_object(&mut world, 15, [2, 0]);
    let click = ClientMessage::Interact(c2s::Interact { unit_type: 2, unit_id: guid }).encode();
    let toggle = |world: &mut LiveWorld, tick| {
        world.area.st.ai.history_tick_ms = Some(tick);
        world.apply(owner, &click);
        let door = world.act_slot(0).world.object(guid).unwrap();
        let blocked = world.area.map().cell_at(x, y + 1).unwrap() & COLLIDE_DOOR != 0;
        (door.mode, door.door_tick, blocked)
    };

    assert_eq!(toggle(&mut world, 499), (0, 0, true));
    assert_eq!(toggle(&mut world, 500), (2, 500, false));
    *world.area.map_mut().cell_at_mut(x, y + 1).unwrap() |= COLLIDE_MONSTER;
    assert_eq!(toggle(&mut world, 999), (2, 500, false));
    assert_eq!(toggle(&mut world, 1000), (5, 1000, false));
    // A second blocked attempt leaves the previous deadline intact.
    assert_eq!(toggle(&mut world, 1500), (5, 1000, false));
    *world.area.map_mut().cell_at_mut(x, y + 1).unwrap() &= !COLLIDE_MONSTER;
    assert_eq!(toggle(&mut world, 1500), (0, 1500, true));

    assert_eq!(toggle(&mut world, 2000), (2, 2000, false));
    *world.area.map_mut().cell_at_mut(x, y - 1).unwrap() |= 0x8000;
    assert_eq!(toggle(&mut world, 2500), (4, 2500, false));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn harrogath_gate_finishes_silently_after_its_operator_leaves() {
    use super::super::itemtail_tests::messages;
    use crate::{multi_peer::LiveDeparture, preset_resources::act45::FRIGID_HIGHLANDS, world::generated::HARROGATH};
    use d2_gs::skill_casts::CastPacket;

    let mut host = player(1, b"Host", 0);
    let mut witness = player(2, b"Witness", 0);
    for hero in [&mut host, &mut witness] {
        hero.act = 4;
        hero.quest_record[usize::from(real::ABLE_ACT5)] = 1 << qs::COMPLETED;
    }
    let (mut world, peers @ [operator, survivor]) = admit_pair(host, witness, COMMITTED_MAP_SEED);
    // Start outside the gate's view so both initial assignments are observable after admission.
    for seat in 0..2 {
        world.host_init_level(seat, FRIGID_HIGHLANDS, 0xd).unwrap();
    }
    step(&mut world);
    for peer in peers {
        world.flush(peer, false);
    }
    populate(&mut world, 4, HARROGATH);
    let act = &world.act_slot(4).world;
    let gate = act.objects.iter().find(|o| o.class == 449 && act.rooms[o.room].level == HARROGATH).unwrap();
    let (guid, room, at) = (gate.guid, act.global_room(gate.room), gate.position);
    let approach = |world: &mut LiveWorld, seat| {
        world.with_frame_state(|s, a, g| relocate(s, a, g, seat, room, at)).unwrap().unwrap();
    };
    #[derive(Debug, PartialEq)]
    enum Update {
        Assign(u8),
        State(u32),
        PlayerLeft,
        RemovePlayer,
        RemoveGate,
    }
    use Update::*;
    let updates = |world: &mut LiveWorld, peer| messages(world, peer).into_iter().filter_map(|m| match m {
        ServerMessage::WorldObject(o) if o.unit_id == guid => {
            assert_eq!(o.object, 449);
            Some(Assign(o.object_param))
        }
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode, .. }) if unit_id == guid => Some(State(anim_mode)),
        ServerMessage::PlayerLeft(u) if u.unit_id == 1 => Some(PlayerLeft),
        ServerMessage::RemoveUnit(u) if (u.unit_type, u.unit_id) == (0, 1) => Some(RemovePlayer),
        ServerMessage::RemoveUnit(u) if (u.unit_type, u.unit_id) == (2, guid) => Some(RemoveGate),
        _ => None,
    }).collect::<Vec<_>>();
    for seat in 0..2 {
        approach(&mut world, seat);
    }
    step(&mut world);
    for peer in peers {
        // Moving the two seats out of the Highlands can remove the player from
        // the old room's view. The operator is still on the roster here.
        let mut arrival = updates(&mut world, peer);
        arrival.retain(|update| *update != RemovePlayer);
        assert_eq!(arrival, [Assign(0)]);
    }

    world.area.st.ai.history_tick_ms = Some(500);
    operate(&mut world, guid);
    for elapsed in 1..=26 {
        if elapsed == 4 {
            world.depart(operator, LiveDeparture::Left);
        }
        step(&mut world);
        let expected: &[Update] = match elapsed {
            1 => &[State(1)],
            4 => &[PlayerLeft, RemovePlayer],
            _ => &[],
        };
        if elapsed < 4 {
            assert_eq!(updates(&mut world, operator), expected);
        }
        assert_eq!(updates(&mut world, survivor), expected, "frame +{elapsed}");
        let mode = world.act_slot(4).world.object(guid).unwrap().mode;
        assert_eq!(mode, if elapsed < 26 { 1 } else { 2 }, "frame +{elapsed}");
    }

    world.host_init_level(1, FRIGID_HIGHLANDS, 0xd).unwrap();
    step(&mut world);
    assert_eq!(updates(&mut world, survivor), [RemoveGate]);
    approach(&mut world, 1);
    step(&mut world);
    assert_eq!(updates(&mut world, survivor), [Assign(2)]);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn timed_door_clicks_and_open_completion_use_independent_clocks() {
    use crate::path::COLLIDE_PLAYER;
    use d2_gs::skill_casts::CastPacket;

    let (mut world, peers) = two_players();
    let guid = town_object(&mut world, 449, [2, 0]);
    let interrupted = town_object(&mut world, 508, [5, 0]);
    let (x, y) = area_pos(&world, 0);
    let state = |world: &LiveWorld| {
        let door = world.act_slot(0).world.object(guid).unwrap();
        let blocked = world.area.map().cell_at(x + 2, y).unwrap() & door.shape.collision_type != 0;
        (door.mode, door.door_tick, blocked)
    };
    world.area.st.ai.history_tick_ms = Some(500);
    operate(&mut world, guid);
    operate(&mut world, interrupted);
    assert_eq!(state(&world), (1, 500, false));
    let due = world.game.frame + 26;
    let events = &world.act_slot(0).world.object_events;
    assert!(events.contains(&ObjectEvent { guid, kind: 1, at: due }));
    assert!(events.contains(&ObjectEvent { guid: interrupted, kind: 1, at: world.game.frame + 11 }));

    // Simulate a mode replacement while the shorter animation still has a pending callback.
    world.act_slot_mut(0).world.change_object_mode(interrupted, 0);
    *world.area.map_mut().cell_at_mut(x + 5, y).unwrap() |= 0x400;

    // Time alone cannot interrupt an opening or extend the debounce.
    world.area.st.ai.history_tick_ms = Some(1000);
    operate(&mut world, guid);
    for _ in 0..25 {
        step(&mut world);
        for peer in peers {
            world.flush(peer, false);
        }
    }
    let act = &world.act_slot(0).world;
    assert!(!act.object_events.iter().any(|e| e.guid == interrupted));
    assert_eq!(act.object(interrupted).unwrap().mode, 0);
    assert_ne!(world.area.map().cell_at(x + 5, y).unwrap() & 0x400, 0);
    assert_eq!(state(&world), (1, 500, false));
    step(&mut world);
    assert_eq!(state(&world), (2, 500, false));
    for peer in peers {
        let sent = super::super::itemtail_tests::messages(&mut world, peer);
        assert!(!sent.iter().any(|message| matches!(message,
            ServerMessage::Cast(CastPacket::ObjectState { unit_id, .. }) if *unit_id == guid
        )));
    }
    *world.area.map_mut().cell_at_mut(x + 2, y).unwrap() |= COLLIDE_PLAYER;
    operate(&mut world, guid);
    assert_eq!(state(&world), (0, 1000, true));
    assert_ne!(world.area.map().cell_at(x + 2, y).unwrap() & COLLIDE_PLAYER, 0);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn npc_dialogue_and_player_trade_keep_their_targets_when_clicking_the_bank() {
    let (mut world, [owner, _]) = two_players();
    let (_, (x, y), room, _) = world.area.npc_player(0).unwrap();
    let gheed = world.spawn_quest_monster(0x93, room, x + 3, y).unwrap();
    let bank = town_object(&mut world, 0x10b, [0, 3]);
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: gheed }).encode());
    world.apply(owner, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: gheed }).encode());
    assert_eq!(world.interaction_target(0), Some((unit::MONSTER, gheed)));
    operate(&mut world, bank);
    assert_eq!(world.interaction_target(0), Some((unit::MONSTER, gheed)));
    assert_eq!(world.area.quests().unwrap().npc_session_state(gheed, 0), Some(1));
    world.apply(owner, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id: gheed }).encode());
    assert_eq!(world.interaction_target(0), None);
    world.apply(owner, &ClientMessage::Interact(c2s::Interact { unit_type: 0, unit_id: 2 }).encode());
    assert_eq!(world.interaction_target(0), Some((unit::PLAYER, 2)));
    operate(&mut world, bank);
    assert_eq!(world.interaction_target(0), Some((unit::PLAYER, 2)));
    assert_eq!(world.interaction_target(1), Some((unit::PLAYER, 1)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn only_the_bank_accepts_a_cursor_item_and_it_still_requires_a_free_player() {
    let (mut world, [owner, _]) = two_players();
    let bank = town_object(&mut world, 0x10b, [0, 3]);
    let chest = town_object(&mut world, 5, [3, 0]);
    let loot = world.area.st.loot.as_mut().unwrap();
    let ring = carried(loot, *b"rin ", mode::CURSOR, PAGE_NONE, (0, 0));
    let item_id = ring.guid;
    loot.inventory(0).items.push(ring);
    world.slots[0].as_mut().unwrap().cutscene_pending = true;
    operate(&mut world, bank);
    assert_eq!(world.interaction_target(0), None);
    world.apply(owner, &finish_cinematic());
    let seed = world.act_slot(0).world.population.control.read();
    operate(&mut world, chest);
    assert_eq!(world.act_slot(0).world.object(chest).unwrap().mode, 0);
    assert_eq!(world.act_slot(0).world.population.control.read(), seed);
    world.flush(owner, false);
    operate(&mut world, bank);
    assert_eq!(world.interaction_target(0), Some((unit::OBJECT, bank)));
    let open = ServerMessage::TradeAction(s2c::TradeAction { action: 0x10 }).encode();
    assert!(world.flush(owner, false).concat().starts_with(&open));
    world.apply(owner, &ClientMessage::ItemToBuffer(c2s::ItemToBuffer { item_id, x: 0, y: 3, page: 4 }).encode());
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inventory.hand_item(), None);
    assert_eq!(inventory.items.iter().find(|i| i.guid == item_id).unwrap().page, 4);
    operate(&mut world, chest);
    assert_eq!(world.act_slot(0).world.object(chest).unwrap().mode, 0);
    world.apply(owner, &ClientMessage::PickupBufferItem(c2s::PickupBufferItem { item_id }).encode());
    let inventory = world.area.st.loot.as_mut().unwrap().inventory(0);
    assert_eq!(inventory.items[inventory.hand_item().unwrap()].guid, item_id);
    assert_eq!(world.interaction_target(0), Some((unit::OBJECT, bank)));
}
