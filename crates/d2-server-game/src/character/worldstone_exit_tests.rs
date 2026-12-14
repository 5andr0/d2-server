//! Tyrael's dialogue creates one exit for the chamber. Each player needs their own credit.

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s, s2c};

use super::super::{itemtail_tests::messages, operate_world_object, prepare, relocate};
use super::{LiveWorld, Peer, admit_pair, player};
use crate::{
    preset_resources::act45::HARROGATH,
    quest::{Quests, Request, Seeds, Spawn, Target, a5q6, int, qs, real, session::take_requests, unit},
    seed::Seed,
    world::{generated::COMMITTED_MAP_SEED, portal::player_sound},
};

#[test]
fn failed_exit_placement_spends_the_attempt_without_queuing_a_spawn() {
    struct Blocked(Vec<Spawn>);

    impl Seeds for Blocked {
        fn player_seed(&mut self, _: usize) -> Option<&mut Seed> {
            None
        }

        fn spawn(&mut self, spawn: &Spawn) -> Option<Target> {
            self.0.push(spawn.clone());
            None
        }
    }

    let mut q = Quests::new(1, true, 0);
    for client in 0..2 {
        let p = q.add_player(client, client as u32 + 1, 0, u16::MAX, [0; 48]);
        q.players[p].level = Some(a5q6::WORLDSTONE_CHAMBER);
        q.players[p].room = Some(3);
        q.players[p].x = 100 + client as i32;
        q.players[p].y = 120;
    }
    let tyrael = Target { unit_type: unit::MONSTER, class: a5q6::TYRAEL, guid: 9, room: Some(3), ..Target::default() };
    let mut blocked = Blocked(Vec::new());
    for p in [1, 0] {
        assert!(q.begin_npc_interaction(p, tyrael, 0, &mut blocked));
        q.end_npc_interaction(p, tyrael, &mut blocked);
    }
    assert_eq!(blocked.0, [Spawn::Found {
        size: 5, mask: 0x400, distance: 0x12,
        inner: Box::new(Spawn::Object { class: 565, room: Some(3), x: 105, y: 120, mode: 1 }),
    }]);
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
    let data = &q.list[q.find(int::EVE).unwrap()].sp.a5q6;
    assert!(data.created_tentacle);
    assert_eq!(data.last_portal_mode, 1);
}

fn chamber() -> (LiveWorld, [Peer; 2], u32) {
    let mut hero = player(1, b"Hero", 0);
    let mut witness = player(2, b"Witness", 0);
    hero.act = 4;
    witness.act = 4;
    let (mut world, peers) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    let act = &mut world.acts[4].as_mut().unwrap().world;
    let room = (0..act.rooms.len())
        .filter(|&r| act.rooms[r].level == a5q6::WORLDSTONE_CHAMBER)
        .max_by_key(|&r| act.rooms[r].size[0].min(act.rooms[r].size[1]))
        .unwrap();
    let entry = act.rooms[room];
    let [x, y] = [0, 1].map(|i| entry.origin[i] * 5 + entry.size[i] * 5 / 2);
    let global = act.global_room(room);
    world.area.map_mut().with_act_slice(act.room_base, act.rooms.len(), 4, |map| act.init_room_ex(map, room)).unwrap();
    world.with_frame_state(prepare).unwrap().unwrap();
    // Keep scenery out of the placement search and the two approaches to Tyrael.
    world.area.map_mut().rooms[global].cells.fill(0);
    for (client, point) in [[x, y], [x, y + 3]].into_iter().enumerate() {
        world.with_frame_state(|state, area, game| relocate(state, area, game, client, global, point)).unwrap().unwrap();
        world.game.clients[client].room = Some(global as u32);
    }
    world.area.sync_players_in(&world.game);
    let q = world.area.quests_mut().unwrap();
    q.qset(0, real::EVE, qs::COMPLETED);
    q.qset(0, real::EVE, qs::JUST_COMPLETED);
    let tyrael = world.spawn_quest_monster(a5q6::TYRAEL, Some(global as u32), x - 3, y).unwrap();
    (world, peers, tyrael)
}

fn cancel_tyrael(world: &mut LiveWorld, peer: Peer, client: usize, guid: u32) {
    world.apply(peer, &ClientMessage::Interact(c2s::Interact { unit_type: 1, unit_id: guid }).encode());
    world.apply(peer, &ClientMessage::NpcInit(c2s::NpcInit { unit_type: 1, unit_id: guid }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(guid, client), Some(1));
    world.apply(peer, &ClientMessage::NpcCancel(c2s::NpcCancel { unit_type: 1, unit_id: guid }).encode());
    assert_eq!(world.area.quests().unwrap().npc_session_state(guid, client), None);
    assert_eq!(world.interaction_target(client), None);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blocked_chamber_stays_closed_after_another_tyrael_conversation() {
    let (mut world, [hero, witness], tyrael) = chamber();
    let room = world.game.clients[0].room.unwrap() as usize;
    for grid in &mut world.area.map_mut().rooms {
        grid.cells.fill(0x400);
    }
    cancel_tyrael(&mut world, hero, 0, tyrael);
    world.area.map_mut().rooms[room].cells.fill(0);
    cancel_tyrael(&mut world, witness, 1, tyrael);
    let q = world.area.quests().unwrap();
    let data = &q.list[q.find(int::EVE).unwrap()].sp.a5q6;
    assert!(data.created_tentacle);
    assert_eq!(data.last_portal_mode, 1);
    assert!(world.act_slot(4).world.objects.iter().all(|o| o.class != 565));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn tyrael_opens_one_exit_and_only_the_credited_player_gets_the_cinematic_once() {
    let (mut world, [hero, witness], tyrael) = chamber();
    let q = world.area.quests_mut().unwrap();
    let index = q.find(int::EVE).unwrap();
    // Quest state changed since the last population pass must survive the dynamic initializer.
    q.list[index].sp.a5q6.quest_flags = 123;
    assert_eq!(q.list[index].sp.a5q6.last_portal_mode, 1);
    cancel_tyrael(&mut world, hero, 0, tyrael);
    let q = world.area.quests().unwrap();
    let data = &q.list[index].sp.a5q6;
    assert!(data.created_tentacle);
    assert_eq!((data.last_portal_mode, data.quest_flags), (2, 123));
    cancel_tyrael(&mut world, witness, 1, tyrael);
    let mut exits = world.act_slot(4).world.objects.iter().filter(|o| o.class == 565);
    let exit = exits.next().expect("Tyrael's exit");
    assert_eq!((exit.shape.init, exit.shape.operate, exit.mode), (77, 72, 1));
    assert!(exits.next().is_none());
    let guid = exit.guid;
    let operate = |world: &mut LiveWorld, client| {
        world.with_frame_state(|state, area, game| operate_world_object(state, area, game, client, guid)).unwrap().unwrap();
    };
    world.flush(hero, false);
    world.flush(witness, false);
    operate(&mut world, 1);
    let refused = &world.game.clients[1];
    assert_eq!(refused.event_sound, Some((player_sound(refused.guid, 0x13), Some(1))));
    assert!(!world.is_cutscene_pending(1));
    assert!(!world.area.quests().unwrap().qget(1, real::EVE, qs::STEP10));
    assert!(!world.area.quests().unwrap().requests.iter().any(|r| matches!(r, Request::InitLevel { .. } | Request::SaveFile)));

    // The witness sees the Chamber, not the town rooms from admission.
    world.game.clients[1].adjacent_rooms.clear();
    let frame = world.game.frame;
    operate(&mut world, 0);
    assert_eq!(world.game.frame, frame);
    let level = |client: usize| world.room_level(world.slots[client].as_ref().unwrap().walker.path.room.unwrap());
    assert_eq!(level(0), Some(HARROGATH));
    assert_eq!(level(1), Some(a5q6::WORLDSTONE_CHAMBER));
    let sent = messages(&mut world, hero);
    assert!(matches!(sent.as_slice(), [ServerMessage::RoomAdd(room), ServerMessage::Cinematic(movie)]
        if i32::from(room.area) == HARROGATH && movie.cinematic == 7));
    let removed = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 0, unit_id: 1 }).encode();
    assert_eq!(world.flush(witness, false).concat(), removed);
    assert!(world.is_cutscene_pending(0));
    assert!(world.area.quests().unwrap().qget(0, real::EVE, qs::STEP10));
    let requests = take_requests(world.area.quests_mut().unwrap());
    assert!(!requests.iter().any(|r| matches!(r, Request::InitLevel { .. } | Request::SaveFile)));

    // The cinematic still blocks another use after the operator has moved.
    operate(&mut world, 0);
    assert!(world.flush(hero, false).concat().is_empty());
    assert!(take_requests(world.area.quests_mut().unwrap()).is_empty());
}
