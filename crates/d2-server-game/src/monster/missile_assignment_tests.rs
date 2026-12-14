use super::*;
use crate::path::CollisionMap;
use d2_gs::d2gs_messages::ServerMessage;

fn launch(owner: UnitId) -> (Area, u32) {
    let mut client = archer_client(0xFFFF, 0).client;
    client.room = Some(0);
    client.guid = 0x8765_4321;
    let game = Game { clients: vec![client], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 114, y: 112, seed: (1, 2), room: 0, class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[monster]);
    let mut rules = CombatRules::default();
    rules.missiles.resize(0x124, MissileRow::default());
    rules.missiles[0x123] = MissileRow { flags: 0x20, range: 321, vel: 16, ..Default::default() };
    area.st.combat.rules = Some(rules);
    let args = skill_sor::missile_args(0x123, 0, 7, None, (120, 110));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    (area, guid)
}

#[test]
fn assignment_uses_current_flight_and_unsigned_sp1_only_while_moving() {
    let (area, guid) = launch(0);
    // The in-progress step has not yet written its position back to the area.
    let mut flight = area.st.combat.flights[&guid].clone();
    flight.fixed = center((104, 102));
    flight.sp1 = (-2, 0x1234);
    flight.target_xy = (21, 22);
    flight.remaining = 298;
    flight.level = 0x107;
    flight.stats.insert(cstat::PIERCE_IDX, 0x103);
    let expected = s2c::Missile {
        zero_01: 0, missile: 0x123, x: 104, y: 102, first_x: 65534, first_y: 0x1234,
        current_frame: 298, unit_type: 0, unit_id: 0x8765_4321_u32 as i32, level: 7, pierce: 3,
    };
    let bytes = ServerMessage::Missile(missile_assignment(&area.st, &flight).unwrap()).encode();
    assert_eq!((bytes[0], bytes.len()), (0x73, 32));
    let ServerMessage::Missile(packet) = ServerMessage::decode(&bytes).unwrap() else { panic!("missile") };
    assert_eq!(packet, expected);

    flight.velocity = 0;
    flight.remaining = 0x8000;
    assert_eq!(missile_assignment(&area.st, &flight), Some(s2c::Missile {
        first_x: 0, first_y: 0, current_frame: i16::MAX, ..expected
    }));
    flight.missile += 1;
    assert!(missile_assignment(&area.st, &flight).is_none());
}

#[test]
fn room_assignment_requires_client_send_and_the_original_registered_owner() {
    let (mut area, guid) = launch(0);
    let packets = |area: &Area| room_missiles(&area.st, 0).map(|(_, packet)| packet).collect::<Vec<_>>();
    let seed = area.st.combat.game_seed.read();
    let flight_seed = area.st.combat.flights[&guid].seed.clone();
    assert_eq!(packets(&area).len(), 1);
    assert_eq!(room_missiles(&area.st, 1).count(), 0);
    area.st.combat.rules.as_mut().unwrap().missiles[0x123].flags = 0xDF;
    assert!(packets(&area).is_empty());
    area.st.combat.rules.as_mut().unwrap().missiles[0x123].flags |= 0x20;
    area.st.units[0].room = None;
    assert_eq!(packets(&area).len(), 1);
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.flights[&guid].seed, flight_seed);
    area.remove_player(0);
    assert!(packets(&area).is_empty());

    let (mut area, _) = launch(1);
    area.st.units[1].mode = mode::DEAD;
    let packet = packets(&area).pop().unwrap();
    assert_eq!((packet.unit_type, packet.unit_id, packet.pierce), (1, ZOMBIE_GUID as i32, 0));
    area.st.combat.summon.freed.insert(1);
    assert!(packets(&area).is_empty());
    area.st.combat.summon.freed.remove(&1);
    area.free_server_unit(1);
    assert!(packets(&area).is_empty());
}

/// The owner has moved ahead of the flight. Other clients hold only the launch
/// room, both rooms, only the destination by adjacency, or neither.
fn crossing(range: i32) -> (Area, Game, u32) {
    crossing_with_target(range, 120)
}

fn crossing_with_target(range: i32, x: i32) -> (Area, Game, u32) {
    let mut owner = archer_client(0xFFFF, 0).client;
    owner.room = Some(1);
    owner.unit.as_mut().unwrap().position = (110, 110);
    let mut game = Game { clients: vec![owner], ..Default::default() };
    for (room, adjacent_rooms) in [(Some(0), vec![]), (Some(1), vec![0]), (None, vec![1]), (None, vec![])] {
        game.clients.push(Client { room, adjacent_rooms, ..Client::default() });
    }
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(90, 90, 16, 40, false));
    map.add_room(RoomGrid::new(106, 90, 24, 40, false));
    map.adjacent = vec![vec![0, 1], vec![1, 0]];
    let rules = crate::monster::live_tests::fixture_rules();
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &[], Default::default(), map);
    let mut rules = CombatRules::default();
    rules.missiles.push(MissileRow { flags: 0x20, srv_do_func: 1, vel: 16, range, size: 1, ..Default::default() });
    area.st.combat.rules = Some(rules);
    let args = skill_sor::missile_args(0, 0, 7, Some((104, 100)), (x, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    area.st.combat.events.clear();
    (area, game, guid)
}

fn step(area: &mut Area, game: &mut Game) {
    game.frame += 1;
    area.st.frame = game.frame;
    area.dispatch_timers(game.frame as i32, &[TimerFamily::Missile], Some(game), &mut |_, _, _, _| {});
}

fn take(game: &mut Game, index: usize) -> Vec<u8> {
    std::mem::take(&mut game.clients[index].queue).chain().concat()
}

#[test]
fn flight_transfer_assigns_only_new_viewers_including_the_owner_before_countdown() {
    let (mut area, mut game, guid) = crossing(50);
    let launch_link = area.st.combat.flights[&guid].room_link;
    step(&mut area, &mut game);
    assert_eq!(area.st.combat.flights[&guid].room_link, launch_link);
    assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));

    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: 7 }).encode();
    area.st.combat.direct.push((3, prompt.clone()));
    let prior_link = crate::unit_guids::next_room_link();
    step(&mut area, &mut game);
    let flight = &area.st.combat.flights[&guid];
    let link = flight.room_link;
    assert!(link > prior_link);
    assert_eq!((flight.room, flight.remaining), (Some(1), 48));
    let packet = ServerMessage::Missile(s2c::Missile {
        zero_01: 0, missile: 0, x: 106, y: 100, first_x: 120, first_y: 100,
        current_frame: 49, unit_type: 0, unit_id: ARCHER_GUID as i32, level: 7, pierce: 0,
    }).encode();
    assert_eq!(take(&mut game, 0), packet);
    assert_eq!(take(&mut game, 3), [prompt, packet].concat());
    assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));

    area.free_room_missiles(0, 2);
    step(&mut area, &mut game);
    assert_eq!(area.st.combat.flights[&guid].room_link, link);
    assert_eq!(area.st.combat.events, [MissileEvent::Room { frame: 2, guid, room: 1 }]);
    area.free_room_missiles(1, 3);
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));
}

#[test]
fn flight_transfer_on_expiry_sends_frame_one_before_retirement() {
    let (mut area, mut game, guid) = crossing(2);
    step(&mut area, &mut game);
    step(&mut area, &mut game);
    assert_eq!(area.st.combat.events, [
        MissileEvent::Room { frame: 2, guid, room: 1 },
        MissileEvent::Retire { frame: 2, guid, cell: (106, 100), why: Retire::Expired },
    ]);
    let bytes = take(&mut game, 3);
    let ServerMessage::Missile(packet) = ServerMessage::decode(&bytes).unwrap() else { panic!("missile") };
    assert_eq!((packet.x, packet.y, packet.current_frame), (106, 100, 1));
    assert_eq!(take(&mut game, 0), bytes);
    assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));
}

#[test]
fn flight_transfer_relinks_silently_without_client_send_or_registered_owner() {
    for detached in [false, true] {
        let (mut area, mut game, guid) = crossing(50);
        step(&mut area, &mut game);
        if detached {
            area.remove_player(0);
        } else {
            area.st.combat.rules.as_mut().unwrap().missiles[0].flags = 0;
        }
        let old = area.st.combat.flights[&guid].room_link;
        step(&mut area, &mut game);
        let flight = &area.st.combat.flights[&guid];
        assert_eq!(flight.room, Some(1));
        assert!(flight.room_link > old);
        assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));
    }
}

#[test]
fn flying_past_an_in_room_aim_keeps_the_original_room_until_retirement() {
    let (mut area, mut game, guid) = crossing_with_target(50, 105);
    let link = area.st.combat.flights[&guid].room_link;
    for _ in 0..3 {
        step(&mut area, &mut game);
    }
    let flight = &area.st.combat.flights[&guid];
    assert_eq!(cell(flight.fixed), (106, 100));
    assert_eq!((flight.room, flight.room_link, flight.remaining), (Some(0), link, 47));
    assert!(area.st.combat.events.is_empty());
    assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));
    area.free_room_missiles(1, 3);
    assert!(area.st.combat.flights.contains_key(&guid));
    area.free_room_missiles(0, 3);
    assert!(!area.st.combat.flights.contains_key(&guid));
}

#[test]
fn unarmed_flight_still_rejects_an_unreachable_endpoint() {
    let (mut area, mut game, guid) = crossing_with_target(50, 105);
    area.st.map_rooms = true;
    area.st.map.adjacent[0].clear();
    step(&mut area, &mut game);
    step(&mut area, &mut game);
    assert!(!area.st.combat.flights.contains_key(&guid));
    assert!(matches!(area.st.combat.events.as_slice(), [
        MissileEvent::Retire { frame: 2, cell: (105, 100), why: Retire::RoomBoundary, .. }
    ]));
    assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));
}

#[test]
fn flight_transfer_requires_a_reachable_endpoint() {
    for wall in [false, true] {
        let (mut area, mut game, guid) = crossing(50);
        if wall {
            area.st.combat.rules.as_mut().unwrap().missiles[0].collide_type = 1;
            *area.st.map.cell_at_mut(106, 100).unwrap() |= 4;
        } else {
            area.st.map.adjacent[0] = vec![0];
        }
        step(&mut area, &mut game);
        step(&mut area, &mut game);
        assert!(!area.st.combat.flights.contains_key(&guid));
        assert!(matches!(area.st.combat.events.as_slice(), [MissileEvent::Retire { frame: 2, .. }]));
        assert!(game.clients.iter().all(|c| c.queue.chain().is_empty()));
    }
}
