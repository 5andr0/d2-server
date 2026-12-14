//! An injured Act II Guard moving from the River of Flame waypoint to City of the Damned
//! retains its identity, fractional raw life and regeneration deadline before ticking once.

use std::collections::BTreeMap;

use d2_gs::d2gs_messages::{ClientMessage, ServerMessage, c2s};
use d2_save::save_header::SavedHireling;

use super::super::super::relocate;
use super::{
    ACT_IV, CITY_OF_THE_DAMNED, ConnectionId, DataRoot, LiveWorld, Peer, PeerIdentity,
    STATE_IN_GAME, messages, player,
};
use crate::{
    monster::{
        ai::UNIT_MONSTER,
        live::{EVENT_AI_THINK, EVENT_STAT_REGEN, Event, combat::merc_load, stat},
    },
    preset_resources::act45::RIVER_OF_FLAME,
    unit_timers::{TimerFamily, UnitTimer},
    world::object_ops::operate,
};

const GUARD_CLASS: i32 = 338;
const BLESSED_AIM: i32 = 108;
const GUARD_LEVEL: i32 = 26;

fn scaled_life(raw_hp: i32, max_hp: i32) -> u8 {
    let hp = raw_hp >> 8;
    let max = max_hp >> 8;
    if max > 0 && hp < max { ((hp << 7) / max) as u8 } else { 0x80 }
}

fn room_level(world: &LiveWorld, global_room: u32) -> i32 {
    let act = &world.act_slot(ACT_IV).world;
    let local = act.local_room(global_room as usize).expect("Act IV room");
    act.rooms[local].level
}

fn waypoint_in_level(world: &LiveWorld, level: i32) -> (usize, [i32; 2], u32) {
    let act = &world.act_slot(ACT_IV).world;
    let wp = act
        .objects
        .iter()
        .find(|o| o.shape.operate == operate::WAYPOINT && act.rooms[o.room].level == level)
        .unwrap_or_else(|| panic!("waypoint in level {level}"));
    (act.global_room(wp.room), wp.position, wp.guid)
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn injured_guard_keeps_raw_life_and_regen_deadline_across_river_to_city_waypoint() {
    let data = std::env::var_os("D2_SERVER_TEST_DATA").expect("installed MPQ directory");
    let (owner_client, mut owner_actor) = player(1, "RiverTraveler");
    owner_actor.act = ACT_IV;
    let owner = Peer { identity: PeerIdentity(1), connection: ConnectionId(1) };

    let (witness_client, mut witness_actor) = player(2, "CityWitness");
    witness_actor.act = ACT_IV;
    let witness = Peer { identity: PeerIdentity(2), connection: ConnectionId(2) };

    let mut world = LiveWorld::create(&DataRoot::legacy(&data), &owner_actor, 22).unwrap();
    let row = {
        let tables = world.area.st.combat.merc.tables.as_ref().expect("hireling tables");
        *(0..256)
            .filter_map(|id| tables.text(true, id, GUARD_LEVEL))
            .find(|r| r.class_id == GUARD_CLASS && r.skills.contains(&BLESSED_AIM))
            .expect("Blessed Aim Guard row")
    };
    let experience = merc_load::base_experience(GUARD_LEVEL, row.exp_per_lvl) as u32;
    owner_actor.hireling = Some(SavedHireling {
        seed: 0x1234,
        name_index: 0,
        hireling_id: row.id as u16,
        experience,
        dead: false,
    });

    world.admit(owner, owner_client, &owner_actor, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[0].connection_state = STATE_IN_GAME;
    world.admit(witness, witness_client, &witness_actor, &[], None, &|_, _, _| Ok(())).unwrap();
    world.game.clients[1].connection_state = STATE_IN_GAME;

    world.frame(1, BTreeMap::new()).unwrap();
    world.flush(owner, false);
    world.flush(witness, false);

    let (guard_guid, guard_level, dead) = world.area.npc_hireling(0).expect("living Guard");
    assert!(!dead && guard_level == GUARD_LEVEL);
    let guard_id = world
        .area
        .st
        .units
        .iter()
        .find(|u| u.kind == UNIT_MONSTER && u.guid == guard_guid)
        .expect("Guard unit")
        .id;
    assert_eq!(world.area.st.units[guard_id as usize].class_id, GUARD_CLASS);

    // Send the owner to River of Flame and stage the second viewer at the City waypoint.
    let town_level = world.act_slot(ACT_IV).world.town_level;
    let (town_room, town_wp_at, town_wp_guid) = waypoint_in_level(&world, town_level);
    for (client_index, peer, dest) in [
        (0, owner, RIVER_OF_FLAME),
        (1, witness, CITY_OF_THE_DAMNED),
    ] {
        world.with_frame_state(|s, a, g| relocate(s, a, g, client_index, town_room, town_wp_at)).unwrap().unwrap();
        world.apply(peer, &ClientMessage::Waypoint(c2s::Waypoint { waypoint_id: town_wp_guid, area: dest as u32 }).encode());
    }

    // One frame changes rooms and activates neighbors; the next populates the landing rooms.
    for frame in 2..=3 {
        world.frame(frame, BTreeMap::new()).unwrap();
        world.flush(owner, false);
        world.flush(witness, false);
    }

    assert_eq!(room_level(&world, world.game.clients[0].room.expect("owner room")), RIVER_OF_FLAME);
    assert_eq!(room_level(&world, world.area.st.units[guard_id as usize].room.expect("Guard room")), RIVER_OF_FLAME);
    assert_eq!(room_level(&world, world.game.clients[1].room.expect("witness room")), CITY_OF_THE_DAMNED);

    // Resolve the populated River of Flame waypoint and position the owner in range before
    // staging injury so the waypoint command itself performs the travel.
    let (river_wp_room, river_wp_at, river_wp_guid) = waypoint_in_level(&world, RIVER_OF_FLAME);
    world.with_frame_state(|s, a, g| relocate(s, a, g, 0, river_wp_room, river_wp_at)).unwrap().unwrap();
    world.flush(owner, false);
    world.flush(witness, false);

    let max_hp = world.area.st.units[guard_id as usize].stat(stat::MAXHP);
    let expected_regen = (max_hp / 2000).max(0);
    assert!(max_hp > 0x100 && expected_regen > 0);
    assert_eq!(world.area.st.units[guard_id as usize].stat(stat::HPREGEN), expected_regen);

    // Stage fractional injured raw HP and arm monster regeneration for the next frame.
    let injured_hp = ((max_hp * 2 / 3) & !0xFF) | 0x55;
    assert!(injured_hp > 0x100 && injured_hp + expected_regen < max_hp);
    assert_ne!(injured_hp & 0xFF, 0, "staged raw HP must include a fractional sub-point part");
    let expected_hp128 = scaled_life(injured_hp, max_hp);
    assert!(expected_hp128 < 0x80);

    let now = world.game.frame as i32;
    let due = now + 1;
    world.area.with_ctx(|ctx| {
        ctx.um(guard_id).set(stat::HITPOINTS, injured_hp);
        ctx.um(guard_id).set(stat::LAST_SENT_HP_PCT, i32::from(expected_hp128));
    });
    world.area.timers.cancel(TimerFamily::Monster, &guard_id, EVENT_STAT_REGEN, 0);
    let regen_timer = UnitTimer {
        family: TimerFamily::Monster,
        unit: guard_id,
        kind: EVENT_STAT_REGEN,
        arg1: 0,
        arg2: 0,
        callback: None,
    };
    world.area.timers.schedule(now, due, regen_timer).unwrap();
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &guard_id, EVENT_STAT_REGEN), due);

    world.apply(
        owner,
        &ClientMessage::Waypoint(c2s::Waypoint {
            waypoint_id: river_wp_guid,
            area: CITY_OF_THE_DAMNED as u32,
        })
        .encode(),
    );

    // Before advancing the frame, the same Guard is already in City with unchanged raw HP,
    // maximum HP, regeneration deadline, and scaled assignment life.
    assert_eq!(world.area.npc_hireling(0), Some((guard_guid, GUARD_LEVEL, false)));
    let city_room = world.game.clients[0].unit_room.expect("owner City destination room");
    assert_eq!(room_level(&world, city_room), CITY_OF_THE_DAMNED);
    let guard = &world.area.st.units[guard_id as usize];
    assert_eq!((guard.guid, guard.class_id), (guard_guid, GUARD_CLASS));
    assert!(!guard.dead());
    assert_eq!(guard.room, Some(city_room));
    assert_eq!(guard.stat(stat::HITPOINTS), injured_hp);
    assert_eq!(guard.stat(stat::MAXHP), max_hp);
    assert_eq!(guard.stat(stat::HPREGEN), expected_regen);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &guard_id, EVENT_STAT_REGEN), due);
    assert_eq!(world.area.timers.pending_frame(TimerFamily::Monster, &guard_id, EVENT_AI_THINK), now + 2);

    let witness_arrival = messages(&mut world, witness);
    let witness_assigns: Vec<_> = witness_arrival
        .iter()
        .filter_map(|m| match m {
            ServerMessage::AssignNpc(npc) if npc.unit_id == guard_guid => Some(npc),
            _ => None,
        })
        .collect();
    assert_eq!(witness_assigns.len(), 1, "City viewer must receive one Guard assignment on arrival");
    assert_eq!(witness_assigns[0].class_id, GUARD_CLASS as u16);
    assert_eq!(witness_assigns[0].life, expected_hp128);

    let owner_depart = messages(&mut world, owner);
    assert!(
        owner_depart.iter().any(|m| matches!(m, ServerMessage::RemoveUnit(u) if u.unit_type == 1 && u.unit_id == guard_guid)),
        "owner removes the Guard when leaving River of Flame"
    );
    assert!(
        !owner_depart.iter().any(|m| matches!(m, ServerMessage::AssignNpc(npc) if npc.unit_id == guard_guid)),
        "owner waits for the City room change before receiving the Guard assignment"
    );

    // Advance one eligible frame and verify exactly one regeneration increment.
    let event_mark = world.area.st.events.len();
    world.frame(due as u32, BTreeMap::new()).unwrap();
    assert!(
        !world.area.st.events[event_mark..].iter().any(|e| matches!(e, Event::Hit { victim, .. } if *victim == guard_id)),
        "Guard should not take combat damage during the single regeneration frame"
    );

    let expected_after_hp = injured_hp + expected_regen;
    let expected_after_hp128 = scaled_life(expected_after_hp, max_hp);
    let guard = &world.area.st.units[guard_id as usize];
    assert_eq!(world.area.npc_hireling(0), Some((guard_guid, GUARD_LEVEL, false)));
    assert_eq!((guard.guid, guard.class_id), (guard_guid, GUARD_CLASS));
    assert_eq!(guard.room, Some(city_room));
    assert_eq!(guard.stat(stat::MAXHP), max_hp);
    assert_eq!(guard.stat(stat::HPREGEN), expected_regen);
    assert_eq!(guard.stat(stat::HITPOINTS), expected_after_hp);
    assert_eq!(
        world.area.timers.pending_frame(TimerFamily::Monster, &guard_id, EVENT_STAT_REGEN),
        due + 1,
        "regeneration timer rearms for the following frame while still injured"
    );

    let owner_city = messages(&mut world, owner);
    let owner_assigns: Vec<_> = owner_city
        .iter()
        .filter_map(|m| match m {
            ServerMessage::AssignNpc(npc) if npc.unit_id == guard_guid => Some(npc),
            _ => None,
        })
        .collect();
    assert_eq!(owner_assigns.len(), 1, "owner receives one Guard assignment on City room entry");
    assert_eq!(owner_assigns[0].class_id, GUARD_CLASS as u16);
    assert_eq!(owner_assigns[0].life, expected_after_hp128);

    let witness_after = messages(&mut world, witness);
    assert!(
        !witness_after.iter().any(|m| matches!(m, ServerMessage::AssignNpc(npc) if npc.unit_id == guard_guid)),
        "City viewer must not receive a duplicate Guard assignment on the next frame"
    );
}
