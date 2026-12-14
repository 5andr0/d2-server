use super::*;
use crate::monster::ai::mode;
use crate::quest::{Spawn, quest_state};
use crate::world::portal::player_sound;

#[test]
fn opening_rescue_update_precedes_the_first_cages_spawn_result() {
    let mut quests = Quests::new(7, true, 0);
    let player = quests.add_player(0, 1, 0, u16::MAX, [0; 48]);
    quests.players[player].level = Some(HARROGATH);
    quests.players[player].room = Some(1);
    let mut view = QuestObjectView::default().act45;
    act45_live::pull_act45_view(&mut view, &quests);
    // The population pass started the quest, but could only place four men.
    view.a5q2_state = 2;
    view.a5q2_notify_prev1 = true;
    view.a5q2_group_spawned[0] = true;
    view.a5q2_total_prisoners = 4;
    view.a5q2_prisoner_guids[..4].copy_from_slice(&[Some(2), Some(3), Some(4), Some(5)]);
    act45_live::push_act45_view(&mut view, &mut quests);
    assert_eq!(quests.drain(), [(0, quest_state(int::RESCUE, 0, 1, 15))]);
    quests.send_quest_update(player, int::RESCUE);
    assert_eq!(quests.drain(), [(0, quest_state(int::RESCUE, 0, 1, 14))]);
}

pub(super) fn spawn_door(world: &mut World<'_>, area: &mut Area, game: &mut Game, group: usize) -> Target {
    let (x, y) = area.quests().unwrap().quest(int::RESCUE).sp.a5q2.barricade_pos[group];
    let room = world.room_at([x, y]).unwrap();
    act45_live::run_with_world_seeds(world, area, game, |q, seeds| {
        q.spawn(Spawn::MonsterAt { class: 0x1B2, room: Some(room as u32), x, y, mode: 1, radius: 5, flags: 0 }, seeds)
    }).flatten().expect("spawn prison door")
}

pub(super) fn think(area: &mut Area, guid: u32) {
    let man = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap().id;
    assert_eq!(area.st.class_rules(man).ai.ai, 131);
    area.st.units[man as usize].mode = mode::WALK;
    area.with_ctx(|ctx| ctx.end_of_frame_ai_dispatch(man));
}

fn place(area: &mut Area, game: &mut Game, client: usize, room: u32, pos: (i32, i32)) {
    let unit = area.st.units.iter_mut().find(|u| u.client == Some(client) && u.kind == UNIT_PLAYER).unwrap();
    unit.room = Some(room);
    unit.pos = pos;
    let c = &mut game.clients[client];
    c.room = Some(room);
    c.unit_room = Some(room);
    c.unit.as_mut().unwrap().position = (pos.0 as u32, pos.1 as u32);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn dead_doors_wait_for_prisoner_ai_and_credit_only_the_selected_party_in_act_five() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, FRIGID_HIGHLANDS);
    world.push_rooms(&mut area);

    // Client zero joined first and breaks the doors. The rescuer's teammates are in
    // Harrogath and in a room outside this world's Act V room range.
    for client in 1..=3 {
        let guid = 100 + client as u32;
        game.clients.push(Client { guid, client_no: client as i32 + 1, party_id: 7, ..game.clients[0].clone() });
        let spec = PlayerSpec {
            client, strength: 30, dexterity: 25, armor_class: 10, tohit: 0, tohit_factor: 5,
            seed: (guid, 666), vitality: 25, energy: 15, stats: &[],
        };
        area.add_player(&game, &spec, &[]);
        area.quests_mut().unwrap().add_player(client, guid, 0, 7, [0; 48]);
    }
    let fortress = world.global_room(world.rooms.len()) as u32;
    area.quests_mut().unwrap().room_levels.insert(fortress, PANDEMONIUM_FORTRESS);
    place(&mut area, &mut game, 3, fortress, (100, 100));

    let portals = |world: &World<'_>| world.objects.iter().filter(|o| o.class == 0xBD).count();
    let records = |area: &Area| area.quests().unwrap().players.iter().map(|p| p.record).collect::<Vec<_>>();
    for group in 0..3 {
        let door = spawn_door(&mut world, &mut area, &mut game, group);
        let guid = area.quests().unwrap().quest(int::RESCUE).sp.a5q2.prisoner_guids[group * 5].unwrap();
        let man = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == guid).unwrap();
        let (room, near) = (man.room.unwrap(), man.pos);
        // The observer is in the same room but beyond the prisoner's player scan.
        let bounds = &world.rooms[room as usize];
        let far_edge = |axis: usize, coord: i32| {
            let lo = bounds.origin[axis] * 5;
            let hi = lo + bounds.size[axis] * 5 - 1;
            if coord - lo > hi - coord { lo } else { hi }
        };
        let far = (far_edge(0, near.0), far_edge(1, near.1));
        place(&mut area, &mut game, 0, room, far);
        place(&mut area, &mut game, 1, room, near);
        assert!(area.kill_scripted(door.guid, 0));
        area.set_quest_monster_mode(door.guid, mode::DEAD);
        for client in &mut game.clients {
            client.queue = Default::default();
        }
        let before = portals(&world);
        let after_kill = records(&area);
        assert!(area.quests().unwrap().quest(int::RESCUE).sp.a5q2.wussie_guids.contains(&guid));
        assert!(area.st.ai.barricade_checks.is_empty());
        act45_live::tick_barricade_prisoners(&mut world, &mut area, &mut game);
        assert_eq!(records(&area), after_kill);
        assert!(game.clients.iter().all(|c| c.queue.chain().is_empty() && c.event_sound.is_none()));
        assert!(!area.quests().unwrap().quest(int::RESCUE).sp.a5q2.group_complete[group]);
        assert_eq!(portals(&world), before);

        // Two decisions before placement. The second player must not replace the first.
        think(&mut area, guid);
        place(&mut area, &mut game, 0, room, near);
        place(&mut area, &mut game, 1, room, far);
        think(&mut area, guid);
        let choices: Vec<_> = area.st.ai.barricade_checks.iter().map(|&(player, man)| (player, man.guid)).collect();
        assert_eq!(choices, [(game.clients[1].guid, guid), (game.clients[0].guid, guid)]);
        assert_eq!(records(&area), after_kill);
        assert_eq!(portals(&world), before);
        act45_live::tick_barricade_prisoners(&mut world, &mut area, &mut game);
        assert!(area.st.ai.barricade_checks.is_empty());
        let q = area.quests().unwrap();
        assert!(q.quest(int::RESCUE).sp.a5q2.group_complete[group]);
        let portal = a5q2::find_barricade_portal(q, guid).unwrap();
        assert_eq!(portals(&world), before + 1);
        // The portal initializer and the rescue callback each arm the same timer once.
        let deadlines: Vec<_> = world.object_events.iter()
            .filter(|e| e.guid == portal.guid && e.kind == 7)
            .map(|e| e.at)
            .collect();
        assert_eq!(world.object(portal.guid).unwrap().shape.init, 61);
        assert_eq!(deadlines, [world.frame + 25; 2]);
        for player in 0..4 {
            assert_eq!(q.qget(player, real::RESCUE, qs::STEP4), player == 1);
        }
    }

    let q = area.quests().unwrap();
    let rescue = &q.quest(int::RESCUE).sp.a5q2;
    assert_eq!(rescue.freed, rescue.total_prisoners);
    assert_eq!(q.players[2].level, Some(HARROGATH));
    assert_eq!(q.players[3].level, Some(PANDEMONIUM_FORTRESS));
    let tier = match rescue.freed {
        15 => qs::STEP5,
        14 => qs::STEP6,
        12 | 13 => qs::STEP7,
        other => panic!("unexpected number rescued: {other}"),
    };
    for (player, client) in game.clients.iter().enumerate() {
        let eligible = matches!(player, 1 | 2);
        assert_eq!(q.qget(player, real::RESCUE, qs::JUST_COMPLETED), eligible);
        assert_eq!(q.qget(player, real::RESCUE, qs::REWARD_AWAITS), eligible);
        assert_eq!(q.qget(player, real::RESCUE, qs::CANNOT_COMPLETE), !eligible);
        for step in [qs::STEP5, qs::STEP6, qs::STEP7] {
            assert_eq!(q.qget(player, real::RESCUE, step), eligible && step == tier);
        }
        // Act V receives the shared progress update before individual lockouts.
        let mut updates = Vec::new();
        if player != 3 {
            updates.extend(quest_state(int::RESCUE, 0, 3, 0));
        }
        if !eligible {
            updates.extend(quest_state(int::RESCUE, 0, 0xC, 0));
        }
        assert_eq!(client.queue.chain().concat(), updates);
        assert_eq!(client.event_sound, eligible.then(|| (player_sound(client.guid, 0x51), Some(player))));
    }
}
