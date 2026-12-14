//! Tyrael's door, dialogue and the trip home from the generated lair.

use super::{ClientMessage, admit_pair, c2s, player, quest_timer_tests::populate};
use super::super::{operate_world_object, relocate, room_change};
use crate::{
    quest::{int, qs, real, unit},
    world::{generated::{COMMITTED_MAP_SEED, LUT_GHOLEIN}, portal::TOWN_PORTAL},
};

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn duriel_opens_tyraels_door_for_both_viewers_in_the_kill_update() {
    use super::super::itemtail_tests::messages;
    use super::step;
    use d2_gs::{d2gs_messages::ServerMessage, skill_casts::CastPacket};

    let mut hero = player(1, b"Traveler", 0);
    let mut witness = player(2, b"Witness", 0);
    for entrant in [&mut hero, &mut witness] {
        entrant.act = 1;
        entrant.quest_record[usize::from(real::ABLE_ACT2)] = 1 << qs::COMPLETED;
    }
    let (mut world, peers) = admit_pair(hero, witness, COMMITTED_MAP_SEED);
    populate(&mut world, 1, 73);
    let q = world.area.quests().unwrap();
    let duriel = q.units.values().find(|u| u.unit_type == unit::MONSTER && u.class == 0xd3).unwrap().guid;
    let door = q.quest(int::TOMBS).sp.a2q6.tyrael_guid.unwrap();
    let act = &world.act_slot(1).world;
    let object = act.object(door).unwrap();
    let (room, at) = (act.global_room(object.room), object.position);
    let delay = (object.shape.frame_cnt[1] >> 8).max(1);
    for client in 0..2 {
        world.with_frame_state(|s, a, g| relocate(s, a, g, client, room, at)).unwrap().unwrap();
    }
    // Drain both room reveals before the kill so an assignment cannot mask a late update.
    step(&mut world);
    step(&mut world);
    for peer in peers {
        world.flush(peer, false);
    }

    assert!(world.area.kill_scripted_with_game(duriel, 0, Some(&mut world.game)));
    step(&mut world);
    let opening = |message: &ServerMessage| matches!(message,
        ServerMessage::Cast(CastPacket::ObjectState { unit_id, anim_mode: 1, .. }) if *unit_id == door);
    for peer in peers {
        let sent = messages(&mut world, peer);
        let event = sent.iter().position(|m| matches!(m, ServerMessage::UniqueEvent(e) if e.event == 8)).unwrap();
        assert!(sent.iter().position(opening).expect("door opening in the kill update") > event);
    }
    let act = &world.act_slot(1).world;
    assert!(act.object_events.iter().any(|e| e.guid == door && e.kind == 1 && e.at == world.game.frame + delay));
    step(&mut world);
    for peer in peers {
        assert!(!messages(&mut world, peer).iter().any(opening));
    }
}

#[test]
#[ignore = "requires installed Legacy Diablo II data via D2_SERVER_TEST_DATA"]
fn tyrael_links_one_return_to_lut_gholein_after_duriel_dies() {
    const LAIR: i32 = 73;
    let mut hero = player(1, b"Traveler", 0);
    hero.act = 1;
    hero.quest_record[usize::from(real::ABLE_ACT2)] = 1 << qs::COMPLETED;
    let (mut world, [peer, _]) = admit_pair(hero, player(2, b"Witness", 0), COMMITTED_MAP_SEED);
    populate(&mut world, 1, LAIR);
    let q = world.area.quests().unwrap();
    let monster = |class| *q.units.values().find(|u| {
        u.unit_type == unit::MONSTER && u.class == class && q.room_level(u.room) == Some(LAIR)
    }).unwrap_or_else(|| panic!("missing class {class} in Duriel's Lair"));
    let duriel = monster(0xd3);
    let tyrael = monster(0xfb);
    assert!(q.attached[&duriel.unit()].contains(&int::TOMBS));
    let room = tyrael.room.unwrap() as usize;
    world.with_frame_state(|s, a, g| {
        relocate(s, a, g, 0, room, [tyrael.x, tyrael.y])?;
        room_change(s, a, g, 0)
    }).unwrap().unwrap();
    world.area.sync_players_in(&world.game);
    assert!(world.area.kill_scripted(duriel.guid, 0));
    assert_eq!(world.area.quests().unwrap().quest(int::TOMBS).sp.a2q6.duriel_state, 2);

    let message = ClientMessage::QuestMessage(c2s::QuestMessage { npc_id: tyrael.guid, message: 0x12e }).encode();
    world.apply(peer, &message);
    world.apply(peer, &message);
    let q = world.area.quests().unwrap();
    let tombs = q.quest(int::TOMBS);
    assert_eq!(tombs.state, 4);
    assert!(tombs.sp.a2q6.tyrael_portal_spawn_lock && tombs.sp.a2q6.tyrael_portal_flag);
    assert!(!tombs.sp.a2q6.portal_spawn_in_progress);
    assert!(q.qget(0, real::TOMBS, qs::STEP3));
    assert!(!q.qget(1, real::TOMBS, qs::STEP3));
    let act = &world.act_slot(1).world;
    let mut fields = act.objects.iter().filter(|o| o.class == TOWN_PORTAL && act.rooms[o.room].level == LAIR);
    let field = fields.next().expect("Tyrael's portal");
    assert!(fields.next().is_none());
    let town = act.object(field.pair.unwrap()).unwrap();
    assert_eq!((town.class, town.pair, town.mode, town.portal_flags), (TOWN_PORTAL, Some(field.guid), 2, 3));
    assert_eq!((i32::from(field.shrine), act.rooms[town.room].level, i32::from(town.shrine)), (LUT_GHOLEIN, LUT_GHOLEIN, LAIR));
    assert!(act.portal_hold[field.room] && act.portal_hold[town.room]);
    assert_eq!((field.timer_owner, town.timer_owner), (None, None));

    let guid = field.guid;
    world.with_frame_state(|s, a, g| {
        operate_world_object(s, a, g, 0, guid)?;
        room_change(s, a, g, 0)
    }).unwrap().unwrap();
    let landed = world.game.clients[0].room.unwrap() as usize;
    assert_eq!(world.room_level(landed), Some(LUT_GHOLEIN));
}
