//! One room, one continuing viewer. The first update link fixes each monster's place.

use super::*;
use super::super::amazon_summons::take_packets;
use crate::egress::frame::{self, Game, STATE_IN_GAME};
use d2_gs::d2gs_messages::ServerMessage;
use d2_gs::monsters::{self, MonsterPacket};
use d2_gs::skill_casts::CastPacket;
use d2_gs::unit_states::{StateMessage, decode_state_message};

#[derive(Debug, PartialEq)]
enum Update {
    Warp(u32),
    Death(u32),
    Source(u32),
    Attached(u32),
    Off(u32, u8),
    Object,
}

use Update::*;

fn updates(area: &Area, game: &mut Game) -> Vec<Update> {
    let rules = &area.st.rules.states;
    take_packets(game, 0).into_iter().filter_map(|p| match p[0] {
        0xA7..=0xA9 => {
            let (msg, _) = decode_state_message(&p, |s| crate::monster::states::send_width(rules, s)).unwrap();
            match msg {
                StateMessage::Set { unit_type: 1, unit_id, state: 98, .. } => Some(Source(unit_id)),
                StateMessage::On { unit_type: 1, unit_id, state: 143 } => Some(Attached(unit_id)),
                StateMessage::Off { unit_type: 1, unit_id, state } if matches!(state, 98 | 143) => Some(Off(unit_id, state)),
                _ => None,
            }
        }
        0x15 => match ServerMessage::decode(&p).unwrap() {
            ServerMessage::Reassign(m) if m.unit_type == 1 => Some(Warp(m.unit_id)),
            _ => None,
        },
        0x69 => match monsters::decode(&p).unwrap().unwrap().0 {
            MonsterPacket::Action { id, action: 8, .. } => Some(Death(id.0)),
            _ => None,
        },
        0x0E => match ServerMessage::decode(&p).unwrap() {
            ServerMessage::Cast(CastPacket::ObjectState { unit_id: 9, .. }) => Some(Object),
            _ => None,
        },
        _ => None,
    }).collect()
}

#[derive(Clone, Copy, Debug)]
enum Prior {
    Clean,
    Host,
    RiderThenHost,
    HostBeforeObject,
}

fn check_order(classes: [i32; 2], prior: Prior, fatal: bool) {
    let (mut area, ids) = fx(&classes, &[]);
    let (imp, host) = if classes[0] == 492 { (ids[0], ids[1]) } else { (ids[1], ids[0]) };
    let [rider, beast] = [imp, host].map(|id| area.st.units[id as usize].guid);
    let level = level_of(&area, imp, 330);
    let mut client = archer_client(0xFFFF, 0).client;
    client.connection_state = STATE_IN_GAME;
    client.room = Some(0);
    client.adjacent_rooms = vec![0];
    let mut game = Game { clients: vec![client], ..Default::default() };
    area.game_loop(&mut game).unwrap();
    take_packets(&mut game, 0);
    area.with_ctx(|c| {
        c.remove_kind(imp, EVENT_AI_THINK);
        c.remove_kind(host, EVENT_AI_THINK);
        c.remove_kind(imp, crate::monster::live::EVENT_STAT_REGEN);
    });

    for jumping in [false, true] {
        if matches!(prior, Prior::HostBeforeObject) {
            // The frame records this pending update before the object joins the list.
            area.with_ctx(|c| c.um(host).request_mode_update());
        }
        area.game_loop_with(&mut game, &mut |area, game| {
            if matches!(prior, Prior::HostBeforeObject) {
                let object = CastPacket::ObjectState { unit_type: 2, unit_id: 9, message: 3, targetable: true, anim_mode: 1 };
                frame::link_object(game, 0, vec![object.encode()]);
            }
            area.with_ctx(|c| {
                assert_eq!(c.u(imp).update_link, 0);
                if matches!(prior, Prior::RiderThenHost) {
                    c.um(imp).link_for_update();
                }
                if matches!(prior, Prior::Host | Prior::RiderThenHost) {
                    // Rewriting the current owner links the host without a fresh state delta.
                    c.store_owner(host, jumping.then_some(imp));
                    assert!(!c.u(host).states.has_changes());
                }
                let first = [imp, host].map(|id| (id, c.u(id).update_link));
                assert_eq!(c.u(host).update_link == 0, matches!(prior, Prior::Clean));
                if jumping && fatal {
                    let max = c.u(imp).stat(stat::MAXHP);
                    c.um(imp).set(stat::HITPOINTS, max / 20);
                }
                c.um(imp).target = Some(if jumping { PLAYER } else { host });
                assert!(c.mon_do(imp, 330, level));
                assert_eq!(c.u(imp).dead(), jumping && fatal);
                for (id, stamp) in first {
                    assert_ne!(c.u(id).update_link, 0);
                    if stamp != 0 {
                        assert_eq!(c.u(id).update_link, stamp);
                    }
                }
            });
            Ok(())
        }, &mut |_, _, _| Ok(())).unwrap();

        let mut expected = vec![Warp(rider)];
        let host_update = if jumping {
            if fatal {
                expected.push(Death(rider));
            }
            expected.extend([Off(rider, 98), Off(rider, 143)]);
            Off(beast, 98)
        } else {
            expected.extend([Source(rider), Attached(rider)]);
            Source(beast)
        };
        match prior {
            Prior::Clean | Prior::RiderThenHost => expected.insert(0, host_update),
            Prior::Host => expected.push(host_update),
            Prior::HostBeforeObject => expected.extend([Object, host_update]),
        }
        assert_eq!(updates(&area, &mut game), expected, "{classes:?} {prior:?} jumping={jumping} fatal={fatal}");
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mount_and_jump_prepend_the_host_in_either_slot_order() {
    for classes in [[492, 442], [442, 492]] {
        for fatal in [false, true] {
            check_order(classes, Prior::Clean, fatal);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn prelinked_host_keeps_its_place_across_state_changes_and_rider_death() {
    for classes in [[492, 442], [442, 492]] {
        check_order(classes, Prior::Host, false);
        check_order(classes, Prior::Host, true);
        check_order(classes, Prior::RiderThenHost, true);
        check_order(classes, Prior::HostBeforeObject, true);
    }
}
