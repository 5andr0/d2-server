//! A room crossing reveals the casting Imp before the skill changes its host.

use super::*;
use super::super::amazon_summons::take_packets;
use crate::egress::frame::{Game, STATE_IN_GAME};
use crate::monster::live::ai_view::{AiView, ai_id};
use d2_gs::d2gs_messages::ServerMessage;
use d2_gs::monsters::{self, MonsterPacket};
use d2_gs::skill_casts::{CastPacket, parse_cast};
use d2_gs::unit_states::{StateMessage, decode_state_message};

const AIM: (i32, i32) = (103, 100);

fn encounter(mounted: bool) -> (Area, Game, UnitId, UnitId) {
    let (mut area, ids) = fx(&[492, 442], &[]);
    let (imp, beast) = (ids[0], ids[1]);
    if mounted {
        let level = level_of(&area, imp, 330);
        area.st.units[imp as usize].target = Some(beast);
        assert!(area.with_ctx(|c| c.mon_do(imp, 330, level)));
    }
    // The Imp starts at x=104 on foot or x=108 on the beast.
    split_rooms(&mut area, 106);
    for &id in &ids {
        let unit = &mut area.st.units[id as usize];
        unit.path.dynamic.as_mut().unwrap().room = area.st.map.room_at(unit.pos.0, unit.pos.1);
    }
    area.relocate_monsters(&mut Game::default());
    let mut game = Game::default();
    for (index, rooms) in [vec![0], vec![0, 1], vec![1]].into_iter().enumerate() {
        let mut client = archer_client(0xFFFF, 0).client;
        client.connection_state = STATE_IN_GAME;
        client.room = Some(rooms[0]);
        client.adjacent_rooms = rooms;
        client.guid += index as u32;
        client.client_no += index as i32;
        if index != 0 {
            client.unit.as_mut().unwrap().position = (96 + 8 * index as u32, 106);
        }
        game.clients.push(client);
        if index != 0 {
            area.add_player(&game, &PlayerSpec { client: index, ..archer_spec() }, &[]);
        }
    }
    area.game_loop(&mut game).unwrap();
    for index in 0..3 {
        take_packets(&mut game, index);
    }
    area.with_ctx(|c| {
        c.remove_kind(imp, EVENT_AI_THINK);
        c.remove_kind(beast, EVENT_AI_THINK);
        c.remove_kind(imp, crate::monster::live::EVENT_STAT_REGEN);
    });
    (area, game, imp, beast)
}

/// Keep the rider's assignment, visibility, cast, death and state messages in send order.
fn rider_packets(area: &Area, game: &mut Game, index: usize, guid: u32) -> Vec<Vec<u8>> {
    let rules = &area.st.rules.states;
    take_packets(game, index).into_iter().filter(|p| match p[0] {
        0xA7..=0xAA => {
            let (msg, _) = decode_state_message(p, |s| crate::monster::states::send_width(rules, s)).unwrap();
            msg.unit() == (1, guid) && matches!(msg,
                StateMessage::All { .. } | StateMessage::On { state: 143, .. }
                | StateMessage::Set { state: 98, .. } | StateMessage::Off { state: 98 | 143, .. }
            )
        }
        0x69 => matches!(monsters::decode(p), Ok(Some((MonsterPacket::Action { id, action: 8, .. }, _))) if id.0 == guid),
        _ => match ServerMessage::decode(p) {
            Ok(ServerMessage::RemoveUnit(m)) => m.unit_type == 1 && m.unit_id == guid,
            Ok(ServerMessage::AssignNpc(m)) => m.unit_id == guid,
            Ok(ServerMessage::Reassign(m)) => m.unit_type == 1 && m.unit_id == guid,
            Ok(ServerMessage::Cast(CastPacket::OnUnit { unit_type: 1, unit_id, .. } | CastPacket::AtPoint { unit_type: 1, unit_id, .. })) => unit_id == guid,
            _ => false,
        },
    }).collect()
}

fn check_crossing(area: &mut Area, game: &mut Game, imp: UnitId, beast: UnitId, jumping: bool, fatal: bool) {
    let rider = &area.st.units[imp as usize];
    let guid = rider.guid;
    let host = area.st.units[beast as usize].guid;
    let life = rider.hp128();
    let (old, new) = if jumping { (2, 0) } else { (0, 2) };
    let mut casts = [0; 3];
    for _ in 0..100 {
        area.game_loop(game).unwrap();
        let packets = [0, 1, 2].map(|i| rider_packets(area, game, i, guid));
        for i in 0..3 {
            casts[i] += packets[i].iter().filter(|p| matches!(p[0], 0x4C | 0x4D)).count();
        }
        let rider = &area.st.units[imp as usize];
        if rider.states.get(143) == jumping {
            continue;
        }
        assert_eq!(casts, [1, 1, 1], "each existing viewer gets the original cast and the newcomer gets the reveal cast");
        assert_eq!(rider.dead(), fatal);
        assert_eq!(rider.room, Some(if jumping { 0 } else { 1 }));
        assert_eq!(rider.path.dynamic.as_ref().unwrap().flags & crate::path::FLAG_ROOM_CHANGED, 0);
        let codes = |index: usize| packets[index].iter().map(|p| p[0]).collect::<Vec<_>>();
        assert_eq!(codes(old), [0x0A]);
        if fatal {
            assert_eq!(codes(1), [0x15, 0x69, 0xA9, 0xA9]);
        } else if jumping {
            assert_eq!(codes(1), [0x15, 0xA9, 0xA9]);
        } else {
            assert_eq!(codes(1), [0x15, 0xA8, 0xA7]);
        }
        let ServerMessage::Reassign(warp) = ServerMessage::decode(&packets[1][0]).unwrap() else { panic!("missing warp") };
        assert_eq!((i32::from(warp.x), i32::from(warp.y)), rider.pos);
        let seen = &packets[new];
        assert_eq!(&codes(new)[..3], &[0xAC, 0xAA, if jumping { 0x4D } else { 0x4C }]);
        assert_eq!(&seen[3..], packets[1].as_slice(), "ordinary updates follow initialization");
        let ServerMessage::AssignNpc(assign) = ServerMessage::decode(&seen[0]).unwrap() else { panic!("missing rider") };
        assert_eq!((i32::from(assign.x), i32::from(assign.y)), rider.pos);
        assert_eq!(assign.life, life);
        let (MonsterPacket::Assign(a), _) = monsters::decode(&seen[0]).unwrap().unwrap() else { panic!("missing assignment") };
        assert_eq!(a.decode_bits(None).mode, 8);
        let rules = &area.st.rules.states;
        let (StateMessage::All { states, .. }, _) = decode_state_message(&seen[1], |s| crate::monster::states::send_width(rules, s)).unwrap()
            else { panic!("missing state list") };
        for state in [98, 143] {
            assert_eq!(states.iter().any(|(id, _)| *id == state), jumping);
        }
        let cast = parse_cast(&seen[2]).unwrap().0;
        if jumping {
            assert_ne!(rider.pos, AIM);
            assert!(matches!(cast, CastPacket::AtPoint { skill: 330, x, y, .. } if (i32::from(x), i32::from(y)) == AIM));
        } else {
            assert_eq!(rider.pos, upos(area, beast));
            assert!(matches!(cast, CastPacket::OnUnit { skill: 330, target_type: 1, target_id, .. } if target_id == host));
        }
        return;
    }
    panic!("the Imp did not cross rooms");
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mount_reveals_the_cast_before_attachment() {
    let (mut area, mut game, imp, beast) = encounter(false);
    let mut monster = area.st.units[imp as usize].ai.clone().unwrap();
    monster.id = ai_id(imp);
    area.with_ctx(|ctx| {
        let mut view = AiView { ctx, unit: imp };
        assert!(crate::monster::ai_act2::cast_slot(&mut view, &mut monster, 0, Some(ai_id(beast))));
    });
    check_crossing(&mut area, &mut game, imp, beast, false, false);
}

/// Both Imps are free and equally close. The one that just jumped back
/// into the room gets the assignment, even when it spawned first.
#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn siege_beast_recruits_the_returning_imp_in_either_slot_order() {
    for returning_first in [true, false] {
        let (mut area, ids) = fx(&[492, 442, 492, 442], &[]);
        super::super::summon_tests::install_monstats(&mut area);
        let (imp, resident) = if returning_first { (ids[0], ids[2]) } else { (ids[2], ids[0]) };
        let (beast, former) = (ids[1], ids[3]);
        let host = area.monster_guid(beast);
        let rider = area.monster_guid(imp);
        split_rooms(&mut area, 114);
        area.st.units[former as usize].path.dynamic.as_mut().unwrap().room = Some(1);
        area.relocate_monsters(&mut Game::default());
        area.with_ctx(|c| c.relocate_monster(resident, 108, 97));
        let mut client = archer_client(0xFFFF, 0).client;
        let archer = client.unit.as_mut().unwrap();
        archer.max_life = 0x7FFF << 8;
        archer.hitpoints = archer.max_life;
        client.connection_state = STATE_IN_GAME;
        client.room = Some(0);
        client.adjacent_rooms = vec![0, 1];
        let mut game = Game { clients: vec![client], ..Default::default() };
        area.game_loop(&mut game).unwrap();
        let level = level_of(&area, imp, 330);
        area.with_game_ctx(Some(&mut game), |c| {
            for &id in &ids {
                c.remove_kind(id, EVENT_AI_THINK);
            }
            c.um(imp).target = Some(former);
            assert!(c.mon_do(imp, 330, level));
            assert_eq!(c.u(imp).room, Some(1));
            assert!(c.server_unit_cast_skill(imp, 8, 330, (108, 103)));
        });
        for _ in 0..100 {
            area.game_loop(&mut game).unwrap();
            if area.st.units[imp as usize].mode == mode::NEUTRAL {
                break;
            }
        }
        assert_eq!(area.st.units[imp as usize].mode, mode::NEUTRAL);
        assert_eq!(upos(&area, imp), (108, 103));
        assert_eq!(area.room_monsters(0)[0], imp);
        assert_eq!(source_unit(&area, former), None);
        assert_eq!(source_unit(&area, imp), None);
        take_packets(&mut game, 0);
        area.with_ctx(|c| {
            c.remove_kind(imp, EVENT_AI_THINK);
            for id in [imp, resident] {
                assert_eq!(c.u(id).ai.as_ref().unwrap().ai.arg0, -1);
            }
            c.execute_ai(beast);
            assert_eq!(c.u(imp).ai.as_ref().unwrap().ai.arg0, host as i32);
            assert_eq!(c.u(resident).ai.as_ref().unwrap().ai.arg0, -1);
            c.execute_ai(imp);
        });
        let mut casts = 0;
        for _ in 0..100 {
            area.game_loop(&mut game).unwrap();
            casts += take_packets(&mut game, 0).iter().filter(|p| matches!(ServerMessage::decode(p),
                Ok(ServerMessage::Cast(CastPacket::OnUnit { unit_id, skill: 330, target_type: 1, target_id, .. }))
                    if unit_id == rider && target_id == host)).count();
            if area.st.units[imp as usize].states.get(143) {
                break;
            }
        }
        assert_eq!(casts, 1);
        assert!(area.st.units[imp as usize].states.get(143));
        assert_eq!(source_unit(&area, imp), Some((1, host as i32)));
        assert_eq!(source_unit(&area, beast), Some((1, rider as i32)));
        assert_eq!(source_unit(&area, resident), None);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn jump_reveals_the_mounted_cast_before_detachment_or_death() {
    for fatal in [false, true] {
        let (mut area, mut game, imp, beast) = encounter(true);
        area.with_ctx(|c| {
            if fatal {
                let max = c.u(imp).stat(stat::MAXHP);
                c.um(imp).set(stat::HITPOINTS, max / 20);
            }
            assert!(c.server_unit_cast_skill(imp, 8, 330, AIM));
        });
        // Block the aim point after the cast starts. The warp uses the free cell, the cast keeps SP1.
        *area.st.map.cell_at_mut(AIM.0, AIM.1).unwrap() |= 1;
        check_crossing(&mut area, &mut game, imp, beast, true, fatal);
    }
}
