//! Pet-list eligibility, path state and collision at the moment of relocation.

use super::tests::{VICTIM, revival_area, travel_area};
use crate::{
    monster::ai::mode,
    path::{COLLIDE_MONSTER, COLLIDE_PLAYER, COLLIDE_UNIT_RELATED, CollisionMap, FLAG_ACTIVE, RoomGrid},
};

#[test]
fn teleport_reassigns_the_hireling_before_the_caster_without_interrupting_its_sequence() {
    use crate::egress::frame::{self, Client, Game};
    use crate::monster::{anim::EVENT_END_ANIM, live::EVENT_AI_THINK};
    use crate::unit_timers::TimerFamily::Monster;
    use d2_gs::d2gs_messages::ServerMessage;

    let (mut area, merc) = travel_area(2);
    let mut game = Game::default();
    for player in &area.st.units[..2] {
        game.clients.push(Client { guid: player.guid, room: player.room, unit: Some(Default::default()), ..Default::default() });
    }
    area.st.init_mark = area.st.units.len();
    area.clear_update_data();
    area.st.teleported.clear();
    let range_pos = area.st.units[VICTIM as usize].pos;
    let aim = (100, 112);
    area.st.map.add_width(Some(0), aim.0, aim.1, 1, 1);
    area.with_game_ctx(Some(&mut game), |ctx| {
        ctx.um(merc).mode = mode::SEQUENCE;
        ctx.set_event_kind(merc, EVENT_AI_THINK, 7, 0, 0);
        ctx.set_event_kind(merc, EVENT_END_ANIM, 5, 0, 0);
        ctx.st.combat.sorc.cursor.insert(0, (0, 0));
        assert!(!ctx.teleport(0, 54, 1));
        assert!(!ctx.st.teleported.contains(&merc));
        ctx.st.combat.sorc.cursor.insert(0, aim);
        assert!(ctx.teleport(0, 54, 1));
    });

    let landing = area.st.units[0].pos;
    assert_ne!(landing, aim);
    assert_eq!(area.st.units[VICTIM as usize].pos, range_pos);
    let hireling = &area.st.units[merc as usize];
    assert_eq!((hireling.pos, hireling.mode), (landing, mode::SEQUENCE));
    let (x, y) = (landing.0 as u16, landing.1 as u16);
    assert_eq!(hireling.path.dynamic.as_ref().unwrap().subtile(), [x, y]);
    assert_eq!(area.timers.pending_frame(Monster, &merc, EVENT_AI_THINK), 0);
    assert_eq!(area.timers.pending_frame(Monster, &merc, EVENT_END_ANIM), 5);

    let expected = [(1, hireling.guid, x, y, 1), (0, area.st.units[0].guid, x, y, 1)];
    area.sync_players_out(&mut game);
    let mark = frame::link_mark(&game);
    area.link_dirty_units(&mut game);
    for viewer in 0..2 {
        area.send_unit_updates(&mut game, viewer, mark, &mut |_, _, _, _| Vec::new());
        let warps: Vec<_> = crate::live_quest_tests::queued_frames(&game.clients[viewer])
            .iter()
            .filter_map(|packet| {
                let ServerMessage::Reassign(msg) = ServerMessage::decode(packet).ok()? else { return None };
                Some((msg.unit_type, msg.unit_id, msg.x, msg.y, msg.reassign))
            })
            .collect();
        assert_eq!(warps, expected, "viewer {viewer}");
    }
}

#[test]
fn crossing_overlapping_acts_stops_the_route_but_keeps_mode_and_path_settings() {
    let (mut area, merc) = travel_area(1);
    area.st.teleported.clear();
    let mut map = CollisionMap::default();
    map.add_room(RoomGrid::new(80, 80, 50, 50, true));
    let dest = area.st.map.append_act(1, map);
    let old = area.st.units[VICTIM as usize].pos;
    let pet = &mut area.st.units[VICTIM as usize];
    pet.mode = mode::WALK;
    let path = pet.path.dynamic.as_mut().unwrap();
    path.change_collision_type(&mut area.st.map, 0x8000);
    path.target = [121, 104];
    path.saved_target = [120, 103];
    path.direction = 13;
    path.velocity = 1234;
    path.move_test_mask = 0x1804;
    path.flags |= FLAG_ACTIVE;
    path.points = 3;
    path.point_index = 1;
    path.velocity_xy = [120, -40];
    assert_ne!(area.st.map.cell(Some(0), old.0, old.1).unwrap() & 0x8000, 0);

    let player_center = COLLIDE_PLAYER | COLLIDE_UNIT_RELATED;
    assert_eq!(area.st.map.cell(Some(0), 100, 100).unwrap() & player_center, player_center);
    area.warp_player_to_act(0, 100, 100, dest as u32);
    for room in [0, dest] {
        assert_eq!(area.st.map.cell(Some(room), 100, 100).unwrap() & player_center, 0);
    }
    assert_eq!(area.st.units[VICTIM as usize].room, Some(0));
    assert_eq!(area.teleport_player_pets(None, 0, (100, 100), dest as u32), 2);
    for id in [VICTIM, merc] {
        let u = &area.st.units[id as usize];
        assert_eq!((u.pos, u.room), ((100, 100), Some(dest as u32)));
        assert_eq!(u.ai.as_ref().unwrap().act, 1);
        let path = u.path.dynamic.as_ref().unwrap();
        assert_eq!((path.room, path.subtile()), (Some(dest), [100, 100]));
        assert_eq!(path.collision_flag, COLLIDE_MONSTER);
        assert!(area.st.teleported.contains(&id));
    }
    let pet = &area.st.units[VICTIM as usize];
    assert_eq!(pet.mode, mode::WALK);
    let path = pet.path.dynamic.as_ref().unwrap();
    assert_eq!((path.target, path.saved_target), ([121, 104], [120, 103]));
    assert_eq!((path.direction, path.velocity, path.move_test_mask), (13, 1234, 0x1804));
    assert_eq!((path.flags & FLAG_ACTIVE, path.points, path.point_index, path.velocity_xy), (0, 0, 0, [0, 0]));
    assert_eq!(area.st.map.cell(Some(0), old.0, old.1).unwrap() & 0x8000, 0);
    let landing = area.st.map.cell(Some(dest), 100, 100).unwrap();
    assert_eq!(landing & (COLLIDE_PLAYER | COLLIDE_MONSTER), COLLIDE_MONSTER);
}

#[test]
fn list_flag_controls_warp_while_death_mode_controls_collision() {
    let (mut area, merc) = travel_area(1);
    area.st.teleported.clear();
    area.st.combat.summon.merc_dying.insert(merc);
    let owner = area.st.units[0].pos;
    let pet = &mut area.st.units[VICTIM as usize];
    pet.mode = mode::DEATH;
    pet.path.dynamic.as_mut().unwrap().change_collision_type(&mut area.st.map, 0);

    assert_eq!(area.teleport_player_pets(None, 0, owner, 0), 1);
    assert!(!area.st.teleported.contains(&merc));
    let pet = &area.st.units[VICTIM as usize];
    assert_eq!(pet.pos, owner);
    assert_eq!(pet.mode, mode::DEATH);
    assert_eq!(pet.path.dynamic.as_ref().unwrap().collision_flag, 0);
    assert!(area.st.teleported.contains(&VICTIM));
}

#[test]
fn same_room_warp_skips_the_listed_dead_merc_until_revival() {
    let (mut area, merc) = revival_area(3);
    area.st.teleported.clear();
    let guid = area.st.units[merc as usize].guid;
    let old = area.st.units[merc as usize].pos;
    let companion = &mut area.st.units[VICTIM as usize];
    companion.mode = mode::SKILL1;
    companion.path.dynamic.as_mut().unwrap().target = [111, 101];
    let owner = area.st.units[0].pos;
    assert_eq!(area.teleport_player_pets(None, 0, owner, 0), 1);
    assert_eq!(area.st.units[VICTIM as usize].pos, owner);
    assert!(area.st.teleported.contains(&VICTIM));
    assert_eq!(area.st.units[merc as usize].pos, old);
    assert!(!area.st.teleported.contains(&merc));

    area.st.teleported.clear();
    assert_eq!(area.resurrect_merc(None, 0, guid), Some(guid));
    assert_eq!(area.st.units[merc as usize].mode, mode::NEUTRAL);
    assert_eq!(area.st.units[merc as usize].pos, owner);
    assert!(area.st.teleported.contains(&merc));
    let companion = &area.st.units[VICTIM as usize];
    assert_eq!(companion.mode, mode::SKILL1);
    assert_eq!(companion.path.dynamic.as_ref().unwrap().target, [111, 101]);
    assert!(area.st.teleported.contains(&VICTIM));
    assert!(area.st.relocated.is_empty());
}
