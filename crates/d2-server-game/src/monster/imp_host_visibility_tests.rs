//! A host walking before timer dispatch can change the audience for the very next action.

use super::*;
use super::super::amazon_summons::take_packets;
use crate::monster::live::ai_view::{AiView, ai_id};
use crate::path::{CollisionMap, FLAG_ACTIVE, FLAG_ROOM_CHANGED};
use d2_gs::d2gs_messages::ServerMessage;

const HOST: UnitId = 3;
const IMP: UnitId = 4;
const BEAST: SpawnSpec = SpawnSpec {
    guid: 20, x: 108, y: 100, room: 1, seed: (20, 666), class: Some(442), creation_level: None,
};

fn encounter(rules: Rules, classes: Vec<Rules>, spawns: &[SpawnSpec]) -> (Area, Game) {
    // The host crosses 1 -> 2. Clients in the outer rooms see just one side each.
    let mut map = CollisionMap::default();
    for x in [89, 99, 109, 119] {
        map.add_room(RoomGrid::new(x, 80, 10, 40, false));
    }
    map.adjacent = vec![vec![0, 1], vec![1, 0, 2], vec![2, 1, 3], vec![3, 2]];
    let mut game = Game::default();
    for room in [0usize, 1, 3] {
        let mut client = archer_client(0xFFFF, 0).client;
        client.connection_state = crate::egress::frame::STATE_IN_GAME;
        client.guid += room as u32;
        client.client_no += room as i32;
        client.room = Some(room as u32);
        client.adjacent_rooms = map.adjacent[room].iter().map(|&r| r as u32).collect();
        client.unit.as_mut().unwrap().position = (94 + 10 * room as u32, 110);
        game.clients.push(client);
    }
    let players = [0, 1, 2].map(|client| PlayerSpec { client, ..archer_spec() });
    let area = Area::with_map(rules, classes, &game, &players, spawns, Default::default(), map);
    (area, game)
}

fn walk(area: &mut Area, game: &mut Game, x: i32, velocity: i32) {
    area.relocate_monsters(game);
    for client in 0..2 {
        area.reveal_room(game, client, 1);
        take_packets(game, client);
    }
    area.clear_update_data();
    area.with_ctx(|ctx| {
        ctx.remove_kind(HOST, EVENT_AI_THINK);
        let change = crate::monster::ai::ModeChange { mode: mode::WALK, target: None, x, y: 100, path_type: None };
        assert_eq!(ctx.lifecycle_transition(HOST, change, true), 1);
        ctx.um(HOST).path.dynamic.as_mut().unwrap().set_velocities(velocity);
    });
}

#[test]
fn last_step_reveals_walk_before_immediate_think() {
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.base_id = 0x1B9;
    rules.ai.ai = 1; // Idle logs the think without starting a new path.
    let (mut area, mut game) = encounter(rules, vec![], &[SpawnSpec { class: None, ..BEAST }]);
    walk(&mut area, &mut game, 109, 0x1000);
    let link = area.st.units[HOST as usize].room_link;
    let prompt = ServerMessage::NpcWantsInteract(s2c::NpcWantsInteract { unit_type: 1, unit_id: 7 }).encode();
    area.st.combat.direct.push((2, prompt.clone()));
    area.st.frame = 1;
    area.move_units(&mut game, &mut Vec::new());
    area.dispatch_timers(1, &[TimerFamily::Monster], Some(&mut game), &mut |_, _, _, _| {});

    let host = &area.st.units[HOST as usize];
    let path = host.path.dynamic.as_ref().unwrap();
    assert_eq!((host.pos, host.room, path.room), ((109, 100), Some(2), Some(2)));
    assert_ne!(host.room_link, link);
    assert_eq!(path.flags & (FLAG_ROOM_CHANGED | FLAG_ACTIVE), 0);
    assert!(area.st.relocated.is_empty());
    assert_eq!(host.revealed, [1, 2]);
    assert_eq!(host.mode, mode::NEUTRAL);
    assert!(area.st.events.iter().any(|e| matches!(e, Event::Think { unit: HOST, frame: 1, .. })));

    let remove = ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 1, unit_id: BEAST.guid }).encode();
    assert_eq!(take_packets(&mut game, 0), [remove]);
    assert!(take_packets(&mut game, 1).is_empty());
    let packets = take_packets(&mut game, 2);
    let [first, assign, states, movement] = packets.as_slice() else { panic!("unexpected reveal {packets:?}") };
    assert_eq!(first, &prompt);
    let ServerMessage::AssignNpc(npc) = ServerMessage::decode(assign).unwrap() else { panic!("missing host") };
    assert_eq!((npc.unit_id, npc.x, npc.y), (BEAST.guid, 109, 100));
    assert_eq!(states[0], 0xAA);
    let (packet, _) = monsters::decode(movement).unwrap().unwrap();
    assert_eq!(packet.unit_id().0, BEAST.guid);
    assert!(matches!(packet, MonsterPacket::Move { .. }));

    let link = host.room_link;
    area.relocate_monsters(&mut game);
    assert_eq!(area.st.units[HOST as usize].room_link, link);
    for client in 0..3 {
        assert!(take_packets(&mut game, client).is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn crossing_host_is_visible_to_the_attachment_cast() {
    let mut rules = monster_rules(0, [1; 3]);
    rules.states = installed_states().clone();
    let imp = SpawnSpec { guid: 21, x: 104, class: Some(492), ..BEAST };
    let (mut area, mut game) = encounter(rules, vec![installed_rules(442), installed_rules(492)], &[BEAST, imp]);
    area.st.combat.rules = Some(shared().rules.clone());
    ms::init_spawned_skills(&mut area.st);
    walk(&mut area, &mut game, 112, 0xc00);
    let mut monster = area.st.units[IMP as usize].ai.clone().unwrap();
    monster.id = ai_id(IMP);
    area.with_ctx(|ctx| {
        ctx.remove_kind(IMP, EVENT_AI_THINK);
        let mut view = AiView { ctx, unit: IMP };
        assert!(crate::monster::ai_act2::cast_slot(&mut view, &mut monster, 0, Some(ai_id(HOST))));
    });
    area.st.frame = 1;
    area.move_units(&mut game, &mut Vec::new());
    area.dispatch_timers(1, &[TimerFamily::Monster], Some(&mut game), &mut |_, _, _, _| {});
    let host = &area.st.units[HOST as usize];
    assert_eq!((host.pos, host.room, host.mode), ((109, 100), Some(2), mode::WALK));
    assert_eq!(host.path.dynamic.as_ref().unwrap().flags & (FLAG_ROOM_CHANGED | FLAG_ACTIVE), FLAG_ACTIVE);
    assert!(area.st.relocated.is_empty());

    // Run the pending skill effect at this point, before another step or a room sweep.
    let level = level_of(&area, IMP, 330);
    area.with_game_ctx(Some(&mut game), |ctx| {
        assert!(ctx.mon_do(IMP, 330, level));
        assert!(ctx.has_imp_rider(HOST));
    });
    assert_eq!(area.st.units[IMP as usize].room, Some(2));
    assert!(area.st.relocated.is_empty());
    let removed = [BEAST.guid, imp.guid].map(|unit_id| ServerMessage::RemoveUnit(s2c::RemoveUnit { unit_type: 1, unit_id }).encode());
    assert_eq!(take_packets(&mut game, 0), removed);
    assert!(take_packets(&mut game, 1).is_empty());
    let packets = take_packets(&mut game, 2);
    let assignments: Vec<_> = packets.iter().filter_map(|p| match ServerMessage::decode(p) {
        Ok(ServerMessage::AssignNpc(m)) => Some(m.unit_id),
        _ => None,
    }).collect();
    assert_eq!(assignments, [BEAST.guid, imp.guid]);
    assert!(matches!(ServerMessage::decode(packets.last().unwrap()),
        Ok(ServerMessage::Cast(CastPacket::OnUnit { unit_id, skill: 330, target_type: 1, target_id, .. }))
            if unit_id == imp.guid && target_id == BEAST.guid));
}
