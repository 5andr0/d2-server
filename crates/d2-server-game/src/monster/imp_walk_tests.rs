//! A mounted Imp samples its host at the rider's place in the recurring timer list.

use super::*;
use super::super::amazon_summons::take_packets;
use crate::egress::frame::STATE_IN_GAME;
use crate::monster::live::combat::skill_druid::DruidEvent;
use d2_gs::d2gs_messages::ServerMessage;

const TELEPORT: i32 = 330;

fn pair() -> (Area, UnitId, UnitId) {
    let (mut area, ids) = fx(&[492, 442], &[]);
    let (imp, beast) = (ids[0], ids[1]);
    area.with_ctx(|ctx| {
        ctx.remove_kind(imp, EVENT_AI_THINK);
        ctx.remove_kind(beast, EVENT_AI_THINK);
    });
    (area, imp, beast)
}

fn cast(area: &mut Area, imp: UnitId, target: UnitId) {
    let level = level_of(area, imp, TELEPORT);
    area.st.units[imp as usize].target = Some(target);
    assert!(area.with_ctx(|ctx| ctx.mon_do(imp, TELEPORT, level)));
}

fn walk(area: &mut Area, beast: UnitId) {
    let (x, y) = upos(area, beast);
    let change = crate::monster::ai::ModeChange { mode: mode::WALK, target: None, x: x + 4, y, path_type: None };
    assert_eq!(area.with_ctx(|ctx| ctx.lifecycle_transition(beast, change, true)), 1);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &beast, EVENT_END_ANIM), 0);
}

fn fixed(area: &Area, unit: UnitId) -> [u32; 2] {
    area.st.units[unit as usize].path.dynamic.as_ref().unwrap().fixed
}

/// A beast takes exactly one step in the recurring callbacks with or without a rider.
fn step(area: &mut Area, imp: UnitId, beast: UnitId, mounted: bool) {
    let frame = area.st.frame + 1;
    area.st.frame = frame;
    let before = fixed(area, beast);
    let start = area.st.combat.druid.log.len();
    area.move_units(&mut Game::default(), &mut Vec::new());
    assert_eq!(fixed(area, beast), before);
    imp_timer_pass(area, frame);
    let after = fixed(area, beast);
    assert_ne!(before, after);
    let path = area.st.units[beast as usize].path.dynamic.as_ref().unwrap();
    assert_eq!(after[0].wrapping_sub(before[0]) as i32, path.velocity_xy[0]);
    let calls = &area.st.combat.druid.log[start..];
    if mounted {
        let level = level_of(area, imp, TELEPORT);
        assert_eq!(calls, &[DruidEvent::Skill { frame, unit: imp, skill: TELEPORT, level, func: 147, ok: true }]);
    } else {
        assert!(calls.is_empty());
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mounting_a_walking_beast_samples_before_each_step() {
    let (mut area, imp, beast) = pair();
    walk(&mut area, beast);
    step(&mut area, imp, beast, false);
    cast(&mut area, imp, beast);
    for _ in 0..2 {
        let before = fixed(&area, beast);
        step(&mut area, imp, beast, true);
        assert_eq!(fixed(&area, imp), before);
    }
}

/// When the rider samples before the step, the destination room can retire
/// with the beast alone. The rider keeps the source state across the gap.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn imp_resolves_a_retired_beast_by_guid_until_remount() {
    use crate::monster::ai::AiHost;
    use crate::monster::live::inactive::SaveRules;

    for restore in [false, true] {
        let (mut area, imp, beast) = pair();
        let host = area.monster_guid(beast);
        split_rooms(&mut area, 110);
        area.st.map.adjacent = vec![vec![0, 1], vec![1, 0]];
        let mut game = Game::default();
        area.relocate_monsters(&mut game);
        walk(&mut area, beast);
        cast(&mut area, imp, beast);
        area.with_ctx(|c| c.um(beast).path.dynamic.as_mut().unwrap().set_velocities(0x400));
        for _ in 0..10 {
            step(&mut area, imp, beast, true);
            area.relocate_monsters(&mut game);
            if area.monster_room(beast) == Some(1) {
                break;
            }
        }
        assert_eq!(area.room_monsters(1), [beast]);
        assert_eq!(area.room_monsters(0), [imp]);
        let before = fixed(&area, imp);
        let rules = SaveRules { save_monsters: true, restore: 1 };
        let record = area.save_or_free_monster(beast, &rules, &mut || panic!("living beast")).unwrap();
        assert_eq!(area.with_ctx(|c| AiHost::unit_owner(c, imp)), None);
        let frame = area.st.frame + 1;
        imp_timer_pass(&mut area, frame);
        assert_eq!(fixed(&area, imp), before);
        assert_eq!(source_unit(&area, imp), Some((1, host as i32)));
        assert!(area.st.units[imp as usize].states.get(143));

        // A different beast requires a new mount. Restoring the original
        // GUID instead resumes the existing follow callback in its new slot.
        let guid = if restore { host } else { host + 1 };
        let (x, y) = record.pos;
        let spawn = SpawnSpec { guid, x, y, seed: (guid, 666), room: 1, class: Some(record.class_id), creation_level: None };
        area.add_spawns(&game, &[spawn], 1);
        let next = area.with_ctx(|c| c.find_monster(guid)).unwrap();
        assert_ne!(next, beast);
        if restore {
            area.restore_monster(&record, &|_| false);
        } else {
            assert_eq!(area.with_ctx(|c| AiHost::unit_owner(c, imp)), None);
            cast(&mut area, imp, next);
            assert!(area.with_ctx(|c| c.has_imp_rider(next)));
        }
        assert_eq!(area.with_ctx(|c| AiHost::unit_owner(c, imp)), Some(next));
        imp_timer_pass(&mut area, frame + 1);
        assert_eq!(fixed(&area, imp), fixed(&area, next));
        assert_eq!(area.monster_room(imp), Some(1));
        assert_eq!(source_unit(&area, imp), Some((1, guid as i32)));
        cast(&mut area, imp, PLAYER);
        assert_eq!(source_unit(&area, imp), None);
        assert_eq!(source_unit(&area, next), None);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn walking_after_mount_samples_after_the_step_until_remount() {
    let (mut area, imp, beast) = pair();
    cast(&mut area, imp, beast);
    walk(&mut area, beast);
    step(&mut area, imp, beast, true);
    assert_eq!(fixed(&area, imp), fixed(&area, beast));

    cast(&mut area, imp, PLAYER);
    let landing = fixed(&area, imp);
    step(&mut area, imp, beast, false);
    assert_eq!(fixed(&area, imp), landing);

    cast(&mut area, imp, beast);
    let before = fixed(&area, beast);
    step(&mut area, imp, beast, true);
    assert_eq!(fixed(&area, imp), before);
}

/// A separate one-shot callback for the same skill sees the completed step.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn delayed_follow_still_runs_after_both_recurring_callbacks() {
    use crate::monster::live::combat::skill_druid::EVENT_ACTIVE_STATE;

    let (mut area, imp, beast) = pair();
    walk(&mut area, beast);
    cast(&mut area, imp, beast);
    let level = level_of(&area, imp, TELEPORT);
    area.with_ctx(|ctx| ctx.set_event_kind(imp, EVENT_ACTIVE_STATE, 1, TELEPORT, level + 1));
    let start = area.st.combat.druid.log.len();
    let before = fixed(&area, beast);
    area.st.frame = 1;
    area.move_units(&mut Game::default(), &mut Vec::new());
    imp_timer_pass(&mut area, 1);
    let call = |level| DruidEvent::Skill { frame: 1, unit: imp, skill: TELEPORT, level, func: 147, ok: true };
    assert_eq!(&area.st.combat.druid.log[start..], &[call(level), call(level + 1)]);
    assert_ne!(before, fixed(&area, beast));
    assert_eq!(fixed(&area, imp), fixed(&area, beast));

    let before = fixed(&area, beast);
    step(&mut area, imp, beast, true);
    assert_eq!(fixed(&area, imp), before);
}

/// Rooms 1 and 2 share a boundary. Clients in the two outer rooms hold only
/// one side, while the client in room 1 holds both.
fn crossing(walk_first: bool) -> (Area, Game, UnitId, UnitId) {
    let (mut area, imp, beast) = pair();
    split_rooms(&mut area, 103);
    for boundary in [110, 115] {
        area.st.map.rooms.rotate_right(1);
        split_rooms(&mut area, boundary);
    }
    area.st.map.adjacent = vec![vec![0, 1], vec![1, 0, 2], vec![2, 1, 3], vec![3, 2]];
    for id in [imp, beast] {
        area.st.units[id as usize].path.dynamic.as_mut().unwrap().room = Some(1);
    }
    let mut game = Game::default();
    area.relocate_monsters(&mut game);
    for (index, (room, pos)) in [(0, (100, 100)), (1, (105, 108)), (3, (118, 108))].into_iter().enumerate() {
        let mut client = archer_client(0xFFFF, 0).client;
        client.connection_state = STATE_IN_GAME;
        client.guid += index as u32;
        client.client_no += index as i32;
        client.unit.as_mut().unwrap().position = pos;
        client.room = Some(room as u32);
        client.adjacent_rooms = area.st.map.adjacent[room].iter().map(|&r| r as u32).collect();
        game.clients.push(client);
        if index != 0 {
            area.add_player(&game, &PlayerSpec { client: index, ..archer_spec() }, &[]);
        }
    }
    area.game_loop(&mut game).unwrap();
    for index in 0..3 {
        take_packets(&mut game, index);
    }
    if walk_first {
        walk(&mut area, beast);
    }
    cast(&mut area, imp, beast);
    if !walk_first {
        walk(&mut area, beast);
    }
    area.with_ctx(|ctx| {
        ctx.remove_kind(imp, EVENT_AI_THINK);
        ctx.remove_kind(beast, EVENT_AI_THINK);
        // A quarter cell per step leaves time on both sides of the boundary.
        ctx.um(beast).path.dynamic.as_mut().unwrap().set_velocities(0x400);
    });
    (area, game, imp, beast)
}

fn visibility(game: &mut Game) -> [Vec<(u8, u32)>; 3] {
    [0, 1, 2].map(|index| {
        take_packets(game, index).iter().filter_map(|packet| match ServerMessage::decode(packet) {
            Ok(ServerMessage::RemoveUnit(m)) if m.unit_type == 1 => Some((0x0A, m.unit_id)),
            Ok(ServerMessage::AssignNpc(m)) => Some((0xAC, m.unit_id)),
            Ok(ServerMessage::Reassign(m)) if m.unit_type == 1 => Some((0x15, m.unit_id)),
            _ => None,
        }).collect()
    })
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn follow_relinks_without_revealing_in_either_recurring_order() {
    for walk_first in [false, true] {
        let (mut area, mut game, imp, beast) = crossing(walk_first);
        let (rider, host) = (area.monster_guid(imp), area.monster_guid(beast));
        let original = area.st.units[imp as usize].room_link;
        let mut crossed = None;
        for step in 1..=10 {
            let before = fixed(&area, beast);
            let old_host = area.monster_room(beast);
            let old_rider = area.monster_room(imp);
            area.relocate_monsters(&mut game);
            area.game_loop_with(&mut game, &mut |_, _| Ok(()), &mut |area, _, _| {
                let unit = &area.st.units[imp as usize];
                if old_rider != unit.room {
                    assert!(area.monster_linked(imp as usize));
                    assert!(unit.update_link > original);
                    assert_ne!(unit.path.dynamic.as_ref().unwrap().flags & crate::path::FLAG_ROOM_CHANGED, 0);
                    assert!(!area.st.relocated.iter().any(|&(id, _)| id == imp));
                }
                Ok(())
            }).unwrap();
            let after = fixed(&area, beast);
            assert_ne!(before, after);
            assert_eq!(fixed(&area, imp), if walk_first { before } else { after });
            let packets = visibility(&mut game);
            if step == 1 {
                assert_eq!(packets, [vec![(0x15, rider)], vec![(0x15, rider)], vec![]]);
            } else if old_host != area.monster_room(beast) {
                assert_eq!(packets, [vec![(0x0A, host)], vec![], vec![(0xAC, host)]]);
                assert_eq!(area.monster_room(imp), Some(if walk_first { 1 } else { 2 }));
            } else {
                assert!(packets.iter().all(Vec::is_empty), "step {step}: {packets:?}");
            }
            let unit = &area.st.units[imp as usize];
            assert_eq!(unit.update_link, 0);
            assert_eq!(unit.revealed, [0, 1]);
            assert!(unit.states.get(143));
            assert_eq!(source_unit(&area, imp), Some((1, host as i32)));
            assert_eq!(source_unit(&area, beast), Some((1, rider as i32)));
            assert_eq!(unit.path.dynamic.as_ref().unwrap().flags & crate::path::FLAG_ROOM_CHANGED, 0);
            if unit.room == Some(2) {
                assert!(unit.room_link > original);
                assert_eq!(*crossed.get_or_insert(unit.room_link), unit.room_link);
                assert_eq!(area.room_monsters(2), [imp, beast]);
                assert!(area.room_monsters(1).is_empty());
            }
        }
        assert!(crossed.is_some());
        assert_eq!(area.st.units[beast as usize].revealed, [1, 2]);

        // The old viewer now enters room 1 and gains room 2. A real reveal
        // includes the rider in room order despite the earlier assignment.
        game.clients[0].room = Some(1);
        game.clients[0].adjacent_rooms.push(2);
        for (_, id) in area.prepare_room_reveal(0, 2, 3) {
            area.reveal_monster(&mut game, 0, id);
        }
        assert_eq!(visibility(&mut game)[0], [(0xAC, rider), (0xAC, host)]);
        assert_eq!(area.st.units[imp as usize].revealed, [0, 1]);

        // The new viewer drops and regains room 2.
        area.clear_room(&mut game, 2, 2, false);
        assert!(visibility(&mut game)[2].contains(&(0x0A, rider)));
        area.reveal_room(&mut game, 2, 2);
        assert_eq!(visibility(&mut game)[2], [(0xAC, rider), (0xAC, host)]);
        assert_eq!(area.st.units[imp as usize].revealed, [0, 1, 2]);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn jump_and_remount_after_follow_reconcile_the_actual_rooms() {
    let (mut area, mut game, imp, beast) = crossing(false);
    let rider = area.monster_guid(imp);
    for _ in 0..10 {
        area.game_loop(&mut game).unwrap();
        visibility(&mut game);
    }
    assert_eq!(area.monster_room(imp), Some(2));
    let target = area.st.units.iter().find(|u| u.client == Some(1)).unwrap().id;
    cast(&mut area, imp, target);
    area.game_loop(&mut game).unwrap();
    assert_eq!(area.monster_room(imp), Some(1));
    assert_eq!(visibility(&mut game), [vec![(0xAC, rider), (0x15, rider)], vec![(0x15, rider)], vec![(0x0A, rider)]]);
    assert_eq!(source_unit(&area, imp), None);
    cast(&mut area, imp, beast);
    area.game_loop(&mut game).unwrap();
    assert_eq!(area.monster_room(imp), Some(2));
    assert_eq!(visibility(&mut game), [vec![(0x0A, rider)], vec![(0x15, rider)], vec![(0xAC, rider), (0x15, rider)]]);
    assert_eq!(area.st.units[imp as usize].revealed, [1, 2]);
}
