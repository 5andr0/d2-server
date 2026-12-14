use super::*;
use crate::world::generated::TOWN_LEVEL;

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn leaving_for_rocky_waste_stops_only_the_players_talking_to_original_jerhyn() {
    use crate::character::live_world::live_quest_view;
    use crate::live_quest_tests::queued_frames;
    use crate::monster::live::quest_hooks::NpcCommand;
    use crate::world::generated::LUT_GHOLEIN;
    use d2_gs::d2gs_messages::ServerMessage;

    const ROCKY_WASTE: i32 = 41;
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act2(&mut data, 0).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 15, true, 0);
    live_quest_view::pull(&mut world.population.quest_view, area.quests().unwrap());
    populate_level(&mut world, &mut area, &mut game, LUT_GHOLEIN);
    live_quest_view::push(&mut world.population.quest_view, area.quests_mut().unwrap());

    game.clients.push(Client { guid: 101, client_no: 2, ..game.clients[0].clone() });
    let second = PlayerSpec {
        client: 1, strength: 30, dexterity: 25, armor_class: 10, tohit: 0, tohit_factor: 5,
        seed: (123, 666), vitality: 25, energy: 15, stats: &[],
    };
    area.add_player(&game, &second, &[]);
    let q = area.quests_mut().unwrap();
    let departing = q.add_player(1, 101, 0, u16::MAX, [0; 48]);
    let index = q.find(int::ARCANE).unwrap();
    let guid = q.list[index].sp.a2q4.jerhyn_monster_guid.expect("original Jerhyn");
    let npc = q.unit(qunit::MONSTER, guid).unwrap();
    assert_eq!(npc.class, 0xc9);
    let marker = q.units.values().find(|t| t.unit_type == qunit::OBJECT && t.class == 0x7a).copied().unwrap();
    let player = area.st.units.iter().find(|u| u.client == Some(0)).unwrap().id;
    move_player(&mut area, &mut game, player, npc.room.unwrap() as usize, [npc.x, npc.y]);
    area.st.loot.as_mut().unwrap().inventory(0);
    let waste = world.rooms.iter().position(|r| r.level == ROCKY_WASTE).unwrap();

    // The departing client's player has landed, but its previous room list still
    // includes Jerhyn. Another client in the same act has already left his rooms.
    let npc_room = npc.room.unwrap();
    let near = world.near(npc_room as usize).iter().copied().find(|&r| r != npc_room as usize).unwrap();
    game.clients[1].room = Some(near as u32);
    game.clients[1].adjacent_rooms = vec![npc_room];
    game.clients[1].unit_room = Some(waste as u32);
    game.clients.push(Client {
        guid: 102, client_no: 3, room: Some(waste as u32), adjacent_rooms: Vec::new(), ..game.clients[1].clone()
    });
    game.clients.push(Client {
        guid: 103, client_no: 4, connection_state: crate::egress::frame::STATE_JOINING, ..game.clients[0].clone()
    });

    for blocker in [false, true] {
        if blocker {
            act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
                qhooks::object_event(q, marker, Some(LUT_GHOLEIN), seeds);
            }).unwrap();
        }
        assert_eq!(area.quests().unwrap().list[index].sp.a2q4.blocker_spawned, blocker);
        assert_eq!(area.npc_interact(&mut game, 0, guid), NpcCommand::Began);
        let inv = area.st.loot.as_mut().unwrap().inventory(0);
        assert_eq!(inv.interact, Some((qunit::MONSTER, guid)));
        if blocker {
            // A newer target with the same numeric ID must survive the old session.
            inv.interact = Some((qunit::OBJECT, guid));
        }
        for client in &mut game.clients {
            client.queue = Default::default();
        }
        object_effects::on_player_entered_area(
            &mut world, &mut area, &mut game, 1, Some(waste), LUT_GHOLEIN, ROCKY_WASTE, true,
        ).unwrap();
        let q = area.quests().unwrap();
        assert_eq!(q.players[departing].level, Some(ROCKY_WASTE));
        assert!(!q.npc_busy(guid, None));
        assert_eq!(q.list[index].sp.a2q4.jerhyn_ai_active, !blocker);
        assert_eq!(area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.guid == guid), !blocker);
        assert_eq!(area.st.loot.as_mut().unwrap().inventory(0).interact, blocker.then_some((qunit::OBJECT, guid)));

        for (client, c) in game.clients.iter().enumerate() {
            let events: Vec<_> = queued_frames(c).iter().filter_map(|frame| match ServerMessage::decode(frame) {
                Ok(ServerMessage::InteractionTarget(m)) => {
                    assert_eq!((m.unit_type, m.unit_id), (qunit::MONSTER, guid));
                    Some("stop")
                }
                Ok(ServerMessage::RemoveUnit(m)) if (m.unit_type, m.unit_id) == (qunit::MONSTER, guid) => Some("remove"),
                _ => None,
            }).collect();
            let mut expected = Vec::new();
            if client == 0 {
                expected.push("stop");
            }
            if blocker && client < 2 {
                expected.push("remove");
            }
            assert_eq!(events, expected);
        }
    }
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn throne_population_supplies_baals_portal_and_transformation_class() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate_act5(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    assert!(area.st.classes.iter().any(|r| r.class.id == 559) || area.st.rules.class.id == 559);
    populate_level(&mut world, &mut area, &mut game, a5q6::THRONE_OF_DESTRUCTION);
    world.push_rooms(&mut area);
    world.push_rooms(&mut area);
    let portal = world.objects.iter().find(|o| o.class == 563 && world.rooms[o.room].level == a5q6::THRONE_OF_DESTRUCTION).unwrap();
    let guid = portal.guid;
    let visible: Vec<_> = area.st.ai.objects.iter().filter(|o| o.guid == guid).collect();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].room, Some(world.global_room(portal.room) as u32));
    assert_eq!(visible[0].pos, (portal.position[0], portal.position[1]));
    assert_eq!(visible[0].size_x, 1);
    assert_eq!(visible[0].footprint, portal.path_footprint());
    world.free_object(area.map_mut(), guid);
    world.push_rooms(&mut area);
    assert!(!area.st.ai.objects.iter().any(|o| o.guid == guid));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn tristram_rescue_records_both_town_guids_before_the_next_think() {
    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, TOWN_LEVEL);
    let (guid, _) = world.population.cain_start.unwrap();
    let q = area.quests_mut().unwrap();
    let marker = q.unit(qunit::OBJECT, guid as u32).unwrap();
    crate::quest::a1q4::init_cain_start(q, marker, None);
    let index = q.find(int::CAIN).unwrap();
    q.list[index].not_intro = true;
    q.request(Request::InitLevel { client: 0, level: a5q6::THRONE_OF_DESTRUCTION });
    area.st.begin_cain_rescue();
    assert!(area.quests().unwrap().list[index].sp.a1q4.pending_cain);
    area.resolve_cain_rescue(&mut world, &mut game);
    let q = area.quests().unwrap();
    let rescue = &q.list[index].sp.a1q4;
    assert!(rescue.cain_saved && !rescue.pending_cain && rescue.cage_made);
    let cain = q.unit(qunit::MONSTER, rescue.cain_guid).unwrap();
    assert_eq!((cain.class, cain.mode), (265, 1));
    let npc = area.st.units.iter().find(|u| u.kind == UNIT_MONSTER && u.guid == cain.guid).unwrap();
    assert!(npc.resurrect);
    assert_eq!((npc.pos, npc.room), ((cain.x, cain.y), cain.room));
    let cage = world.object(rescue.cage_guid).unwrap();
    assert_eq!((cage.class, cage.mode), (0xBD, 1));
    assert_eq!(cage.position, [cain.x, cain.y]);
    assert_eq!(Some(world.global_room(cage.room) as u32), cain.room);
    assert_eq!(q.unit(qunit::OBJECT, cage.guid).unwrap().class, 0xBD);
    assert_eq!(qhooks::cain_portal_coordinates(q), Some((0, 0)));
    assert!(q.requests.iter().any(|r| matches!(r, Request::InitLevel { level: a5q6::THRONE_OF_DESTRUCTION, .. })));
}

#[test]
fn town_cain_search_advances_from_each_adjusted_cell_then_returns_to_the_marker() {
    use crate::path::{CollisionMap, RoomGrid};

    let mut map = CollisionMap::default();
    let room = map.add_room(RoomGrid::new(0, 0, 120, 120, true));
    let marker = [40, 40];
    map.add_vector(Some(room), 38, 40, 1, 1, 0x400);
    let attempts: Vec<_> = act45_live::town_cain_attempts(&map, room, marker).collect();
    assert_eq!(attempts.len(), 22);
    assert_eq!(attempts[0], (room, [39, 41], 5));
    for step in 1..=20 {
        assert_eq!(attempts[step], (room, [39, 41 + 2 * step as i32], 10));
    }
    assert_eq!(attempts[21], (room, marker, 15));

    // The monster bit blocks every five-subtile square through ring three.
    map.add_vector(Some(room), 38, 40, 1, 1, 0x100);
    assert_eq!(act45_live::town_cain_attempts(&map, room, marker).next(), Some((room, [36, 44], 5)));
    map.rooms[room].cells.fill(0x100);
    let attempts: Vec<_> = act45_live::town_cain_attempts(&map, room, marker).collect();
    assert_eq!(attempts[0], (room, marker, 5));
    assert_eq!(attempts[1..21], [(room, marker, 10); 20]);
    assert_eq!(attempts[21], (room, marker, 15));
}

#[test]
fn town_cain_search_checks_the_twentieth_diagonal_step_and_excludes_the_far_edge() {
    use crate::path::{CollisionMap, RoomGrid};

    let mut map = CollisionMap::default();
    let room = map.add_room(RoomGrid::new(20, 0, 100, 120, true));
    let first = |at| act45_live::town_cain_attempts(&map, room, at).next().unwrap();
    // At [20, 60] the first five-wide square fully inside this room is centered at [22, 64].
    assert_eq!(first([0, 40]), (room, [23, 65], 5));
    // On exhaustion the search starts at the old y and the incremented y.
    assert_eq!(first([119, 40]), (room, [39, 62], 5));
}

#[test]
fn town_cain_retry_can_cross_into_the_adjacent_room() {
    use crate::path::{CollisionMap, RoomGrid};

    let mut map = CollisionMap::default();
    let lower = map.add_room(RoomGrid::new(0, 0, 100, 50, true));
    let upper = map.add_room(RoomGrid::new(0, 50, 100, 50, true));
    map.adjacent = vec![vec![lower, upper], vec![upper, lower]];
    let mut attempts = act45_live::town_cain_attempts(&map, lower, [40, 48]);
    assert_eq!(attempts.next(), Some((lower, [39, 49], 5)));
    assert_eq!(attempts.next(), Some((upper, [39, 51], 10)));
    assert_eq!(attempts.last(), Some((lower, [40, 48], 15)));
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn deferred_town_cain_uses_the_live_marker_once_without_a_rescue_cage() {
    use crate::quest::{Spawn, a1q4};

    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, TOWN_LEVEL);
    let (guid, _) = world.population.cain_start.unwrap();
    let q = area.quests_mut().unwrap();
    let index = q.find(int::CAIN).unwrap();
    q.list[index].sp.a1q4.pending_cain = true;
    let mut marker = q.unit(qunit::OBJECT, guid as u32).unwrap();
    marker.x = 0;
    marker.y = 0;
    marker.room = None;
    a1q4::init_cain_start(q, marker, None);
    let request = q.requests.pop().unwrap();
    assert_eq!(request, Request::Spawn(Spawn::TownCain { marker: guid as u32 }));
    assert!(!q.list[index].sp.a1q4.cain_saved);
    for _ in 0..2 {
        assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &request).unwrap());
    }
    let q = area.quests().unwrap();
    let rescue = &q.list[index].sp.a1q4;
    assert!(rescue.cain_saved && !rescue.pending_cain && !rescue.cage_made);
    let cain = q.unit(qunit::MONSTER, rescue.cain_guid).unwrap();
    let mut npcs = area.st.units.iter().filter(|u| u.kind == UNIT_MONSTER && u.class_id == 265);
    let npc = npcs.next().unwrap();
    assert!(npcs.next().is_none());
    assert_eq!((npc.guid, npc.pos, npc.room), (cain.guid, (cain.x, cain.y), cain.room));
    assert!(npc.resurrect);
    assert_eq!(qhooks::cain_portal_coordinates(q), None);
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn blocked_town_cain_stays_pending_until_town_entry_can_place_him() {
    use crate::quest::{Args, a1q4, ev};

    let mut data = installed();
    let (source, stage) = WorldSource::generate(&mut data, COMMITTED_MAP_SEED).unwrap();
    let mut world = World::new(&source, stage, start(), GAME).unwrap();
    let (mut area, mut game) = live_harness(&mut data, &mut world, source.start.room, source.start.subtile, 25, true, 0);
    populate_level(&mut world, &mut area, &mut game, TOWN_LEVEL);
    let (guid, _) = world.population.cain_start.unwrap();
    let q = area.quests_mut().unwrap();
    let marker = q.unit(qunit::OBJECT, guid as u32).unwrap();
    let index = q.find(int::CAIN).unwrap();
    q.list[index].sp.a1q4.pending_cain = true;
    a1q4::init_cain_start(q, marker, None);
    let request = q.requests.pop().unwrap();
    let original = area.map_mut().rooms.clone();
    for grid in &mut area.map_mut().rooms {
        grid.cells.fill(u16::MAX);
    }
    assert!(object_effects::apply_quest_object_request(&mut world, &mut area, &mut game, &request).unwrap());
    let rescue = &area.quests().unwrap().list[index].sp.a1q4;
    assert!(rescue.pending_cain && !rescue.cain_saved && !rescue.cage_made);
    area.st.begin_cain_rescue();
    area.resolve_cain_rescue(&mut world, &mut game);
    let q = area.quests().unwrap();
    let rescue = &q.list[index].sp.a1q4;
    assert!(rescue.pending_cain && !rescue.cain_saved && !rescue.cage_made);
    assert!(!area.st.units.iter().any(|u| u.kind == UNIT_MONSTER && u.class_id == 265));
    assert!(!q.requests.iter().any(|r| matches!(r, Request::Spawn(_))));
    area.map_mut().rooms = original;
    let enter = Args { player: Some(0), old: 38, new: TOWN_LEVEL, ..Default::default() };
    act45_live::run_with_world_seeds(&mut world, &mut area, &mut game, |q, seeds| {
        a1q4::call(q, index, ev::LEVEL_CHANGE, &enter, seeds);
    });
    let q = area.quests().unwrap();
    let rescue = &q.list[index].sp.a1q4;
    assert!(rescue.cain_saved && !rescue.pending_cain && !rescue.cage_made);
    assert_eq!(q.unit(qunit::MONSTER, rescue.cain_guid).unwrap().class, 265);
}
