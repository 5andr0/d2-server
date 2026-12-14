use super::*;
use crate::{
    live_quest_tests::queued_frames,
    monster::{damage::Damage, live::combat::pmode},
    path::COLLIDE_MONSTER,
    quest::session::take_requests,
};
use d2_gs::d2gs_messages::ServerMessage;

fn rite(area: &Area) -> &a5q5::Data {
    &area.quests().unwrap().quest(int::RITE).sp.a5q5
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn distant_summit_room_waits_for_the_last_active_room_before_retiring() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, _) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    let summit: Vec<_> = (0..world.rooms.len()).filter(|&r| world.rooms[r].level == ARREAT_SUMMIT).collect();
    let (near, far) = summit.iter().find_map(|&near| {
        summit.iter().find(|&&far| !world.near(near).contains(&far)).map(|&far| (near, far))
    }).expect("two nonadjacent Summit rooms");
    world.swap_active(area.map_mut(), None, Some(far)).unwrap();
    world.swap_active(area.map_mut(), Some(far), Some(near)).unwrap();
    assert!(world.activation.rooms[far].status > 1 && !world.portal_hold[far]);
    for sample in 1..=11 {
        world.cleanup_idle_rooms(&mut area, sample * 12).unwrap();
    }
    assert!(world.activation.is_allocated(far));
    world.swap_active(area.map_mut(), Some(near), None).unwrap();
    world.cleanup_idle_rooms(&mut area, 144).unwrap();
    assert!(!world.activation.is_allocated(far));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn each_ancient_links_between_the_previous_and_own_statue_updates() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    area.map_mut().room_acts = vec![4; world.rooms.len()];
    game.clients[0].act = Some(4);
    populate_level(&mut world, &mut area, &mut game, ARREAT_SUMMIT);
    let altar = world.objects.iter().find(|o| o.shape.operate == operate::ANCIENTS_ALTAR).unwrap().clone();
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, altar.room, altar.position);
    operate_and_drain(&mut world, &mut area, &mut game, altar.guid);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, altar.guid, 0x4E22);

    // The opening animations precede the frame in which the statue timers fire.
    super::super::host::flush_object_updates(&mut world, &mut game);
    let first = game.object_updates.len();
    area.st.init_mark = area.st.units.len();
    let statues = rite(&area).statue_guid;
    for statue in statues {
        object_effects::dispatch_event_slot(&mut world, &mut area, &mut game, statue, slot::QUEST_ACTIVATION).unwrap();
    }
    super::super::host::flush_object_updates(&mut world, &mut game);
    assert_eq!(rite(&area).alive, 3);
    for (offset, (statue, ancient)) in statues.into_iter().zip(rite(&area).ancient_guid).enumerate() {
        let id = area.st.units.iter().position(|u| u.kind == UNIT_MONSTER && u.guid == ancient).unwrap();
        assert_eq!(game.object_updates[first + offset].object_guid, Some(statue));
        assert_eq!(area.st.link_marks[&id].1, first + offset);
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn solo_death_removes_each_ancient_once_and_rearms_the_altar() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    area.st.combat.rules = Some((*world.combat).clone());
    area.map_mut().room_acts = vec![4; world.rooms.len()];
    game.clients[0].act = Some(4);
    populate_level(&mut world, &mut area, &mut game, ARREAT_SUMMIT);
    let altar = world.objects.iter().find(|o| o.shape.operate == operate::ANCIENTS_ALTAR).unwrap().clone();
    let player = area.st.units.iter().find(|u| u.kind == UNIT_PLAYER).unwrap().id;
    move_player(&mut area, &mut game, player, altar.room, altar.position);
    operate_and_drain(&mut world, &mut area, &mut game, altar.guid);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, altar.guid, 0x4E22);
    step_object_events(&mut world, &mut area, &mut game, 25);
    assert_eq!(rite(&area).alive, 3);
    let ancients = rite(&area).ancient_guid;
    let before = ancients.map(|guid| {
        let u = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
        assert_ne!(area.map().cell_at(u.pos.0, u.pos.1).unwrap() & COLLIDE_MONSTER, 0);
        (u.pos, u.room.unwrap(), u.stat(stat::HITPOINTS), u.seed.words())
    });

    game.clients[0].queue = Default::default();
    let mut lethal = Damage { phys: 500 << 8, ..Damage::default() };
    area.with_ctx(|ctx| ctx.apply_object_counter_attack(altar.class, player, &mut lethal));
    assert_eq!(area.st.units[player as usize].mode, pmode::DEATH);
    assert!(!QuestWorldSeeds::new(&mut world, &mut area, &mut game).player_alive(0));
    for request in take_requests(area.quests_mut().unwrap()) {
        assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &request).unwrap(), "{request:?}");
    }

    let reset = rite(&area);
    assert!(!reset.fight_started && !reset.ancients_active && !reset.ancients_spawned);
    assert_eq!((reset.alive, reset.spawned_count, reset.resurrections), (0, 0, 0));
    assert_eq!(reset.ancient_spawned, [false; 3]);
    for guid in reset.statue_guid.into_iter().chain([altar.guid]) {
        assert_eq!(world.object(guid).unwrap().mode, 0);
    }
    let dead = crate::monster::ai::mode::DEAD;
    for (guid, ((x, y), _, life, seed)) in ancients.into_iter().zip(before) {
        let target = area.quests().unwrap().unit(qunit::MONSTER, guid).unwrap();
        assert_eq!((target.room, target.mode), (None, dead as u8));
        let u = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
        assert_eq!((u.room, u.mode, u.pos), (None, dead, (x, y)));
        assert_eq!((u.stat(stat::HITPOINTS), u.seed.words()), (life, seed));
        assert_eq!(area.map().cell_at(x, y).unwrap() & COLLIDE_MONSTER, 0);
    }
    // Viewers receive removals on the room update, newest first within each held room.
    let removed = |frame: &[u8]| match ServerMessage::decode(frame) {
        Ok(ServerMessage::RemoveUnit(m)) if m.unit_type == qunit::MONSTER && ancients.contains(&m.unit_id) => Some(m.unit_id),
        _ => None,
    };
    assert!(queued_frames(&game.clients[0]).iter().all(|frame| removed(frame).is_none()));
    let loot = area.st.loot.as_ref().unwrap();
    for room in before.map(|(_, room, _, _)| room).into_iter().chain([source.start.room as u32]) {
        let expected: Vec<_> = ancients.into_iter().zip(before).rev().filter_map(|(guid, (_, r, _, _))| (r == room).then_some(guid)).collect();
        let sent: Vec<_> = loot.remove_packets(&[room]).iter().filter_map(|frame| removed(frame)).collect();
        assert_eq!(sent, expected);
    }

    // Resume at the altar with the player alive again.
    area.st.units[player as usize].mode = pmode::DEAD;
    assert!(!QuestWorldSeeds::new(&mut world, &mut area, &mut game).player_alive(0));
    area.st.units[player as usize].mode = pmode::NEUTRAL;
    area.st.units[player as usize].set(stat::HITPOINTS, 400 << 8);
    assert!(QuestWorldSeeds::new(&mut world, &mut area, &mut game).player_alive(0));
    operate_and_drain(&mut world, &mut area, &mut game, altar.guid);
    act45_live::npc_gossip_with_world(&mut world, &mut area, &mut game, 0, altar.guid, 0x4E22);
    assert!(rite(&area).fight_started && rite(&area).ancients_active);
    assert_eq!(rite(&area).statue_mode, [3; 3]);
    for guid in rite(&area).statue_guid {
        assert_eq!(world.object(guid).unwrap().mode, 3);
    }
}
