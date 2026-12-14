use super::*;
use crate::monster::live::ai_view;
use crate::monster::tables::flag;
use crate::path::CollisionMap;

const CONTACT: (i32, i32) = (101, 100);

/// Two neighbors across a room edge, one resident, then two newer units
/// at the same coordinates in an unrelated room and a different act.
fn launch(stationary: bool) -> (Area, u32) {
    let mut client = placed_archer();
    client.room = Some(0);
    let game = Game { clients: vec![client], ..Default::default() };
    let mut map = CollisionMap::default();
    for x in [90, 102, 90, 90] {
        map.add_room(RoomGrid::new(x, 90, 12, 20, false));
    }
    map.room_acts = vec![0, 0, 0, 1];
    map.adjacent = vec![vec![1, 0], vec![0, 1], vec![2], vec![3]];
    let spawns = [(1, 102, 100), (1, 102, 100), (0, 101, 101), (2, 101, 100), (3, 101, 100)]
        .into_iter().enumerate().map(|(i, (room, x, y))| SpawnSpec {
            guid: ZOMBIE_GUID + i as u32, x, y, room, seed: (1, 2), class: None, creation_level: None,
        }).collect::<Vec<_>>();
    let mut rules = crate::monster::live_tests::fixture_rules();
    rules.class.flags2 |= 1 << flag::IS_ATT;
    let mut area = Area::with_map(rules, vec![], &game, &[archer_spec()], &spawns, Default::default(), map);
    area.st.map_rooms = true;
    let row = MissileRow {
        flags: 3, srv_do_func: 1, vel: if stationary { 0 } else { 24 }, range: 10,
        size: 1, collide_type: 3, collide_kill: true, ..Default::default()
    };
    area.st.combat.rules = Some(CombatRules { missiles: vec![row], ..Default::default() });
    let args = skill_sor::missile_args(0, 0, 1, stationary.then_some(CONTACT), (110, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(0, &args)).unwrap();
    (area, guid)
}

fn candidate(area: &mut Area, guid: u32) -> Option<UnitId> {
    let row = area.st.combat.rules.as_ref().unwrap().missiles[0];
    area.with_ctx(|ctx| ctx.missile_candidate(guid, &row, CONTACT))
}

#[test]
fn moving_and_stationary_contacts_follow_the_flights_room_then_link_order() {
    for stationary in [false, true] {
        let (mut area, guid) = launch(stationary);
        assert_eq!(candidate(&mut area, guid), Some(2));
        area.st.units[1].room_link = crate::unit_guids::next_room_link();
        assert_eq!(candidate(&mut area, guid), Some(1));
        area.st.map.adjacent[0].reverse();
        assert_eq!(candidate(&mut area, guid), Some(3));
        // Even a stray cross-act adjacency cannot make the newer occupant local.
        area.st.map.adjacent[0] = vec![3, 1, 0];
        area.st.units[0].sync_player_room(Some(3));
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert_eq!(area.st.combat.events.last(), Some(&MissileEvent::Retire {
            frame: 0, guid, cell: CONTACT, why: Retire::Hit { target: 1, landed: true },
        }));
    }
}

#[test]
fn wide_missile_without_a_marker_checks_the_whole_step_before_contact() {
    for blocked in [false, true] {
        let (mut area, guid) = launch(false);
        let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[0];
        assert!(!row.collision);
        row.size = 2;
        area.st.combat.flights.get_mut(&guid).unwrap().velocity = 2 << 12;

        // The first cell overlaps a monster. Only the side of the second cell touches the barrier.
        if blocked {
            area.st.map.add_width(Some(1), 102, 101, 1, crate::path::COLLIDE_MISSILE_BARRIER);
        }
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let Some(MissileEvent::Retire { cell, why, .. }) = area.st.combat.events.last() else {
            panic!("expected the missile to stop");
        };
        assert_eq!(*cell, CONTACT);
        if blocked {
            assert_eq!(*why, Retire::Wall);
        } else {
            assert!(matches!(why, Retire::Hit { landed: true, .. }));
        }
    }
}

#[test]
fn unmarked_missiles_check_their_full_width_before_hitting_a_unit() {
    for size in [1, 2, 3] {
        let (mut area, guid) = launch(false);
        let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[0];
        assert!(!row.collision);
        row.size = size;
        area.st.map.add_width(Some(0), CONTACT.0, CONTACT.1 - 1, 1, crate::path::COLLIDE_MISSILE_BARRIER);
        assert_eq!(candidate(&mut area, guid), Some(2));
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let (cell, why) = if size == 1 {
            (CONTACT, Retire::Hit { target: 2, landed: true })
        } else {
            ((100, 100), Retire::Wall)
        };
        assert_eq!(area.st.combat.events.last(), Some(&MissileEvent::Retire { frame: 0, guid, cell, why }));
    }
}

#[test]
fn radament_redeems_only_nearby_non_town_corpses_in_room_link_order() {
    for (town, expected) in [(false, vec![2, 1, 3]), (true, vec![3])] {
        let (mut area, guid) = launch(true);
        area.st.map.rooms[1].town = town;
        area.st.rules.class.flags2 |= 1 << 7; // Selectable corpse.
        for unit in &mut area.st.units[1..] {
            unit.mode = mode::DEAD;
        }
        let rules = area.st.combat.rules.as_mut().unwrap();
        rules.missiles[0].srv_do_func = 19;
        let mut skills = vec![SkillRow::default(); 125];
        skills[124].param[0] = 4;
        rules.skills = skills.into();
        // The last update guarantees success, making the entire visit order observable.
        area.st.combat.flights.get_mut(&guid).unwrap().remaining = 1;
        area.with_ctx(|ctx| ctx.missile_step(guid));
        let redeemed: Vec<_> = area.st.combat.pal.log.iter().filter_map(|event| match event {
            skill_pal::PalEvent::Redeem { corpse, .. } => Some(*corpse),
            _ => None,
        }).collect();
        assert_eq!(redeemed, expected);
    }
}

#[test]
fn both_live_flags_are_required_and_unlinked_freed_and_dead_targets_are_skipped() {
    let (mut area, guid) = launch(false);
    for bit in [skill_nec::UNITFLAG_CANBEATTACKED, skill_nec::UNITFLAG_ISVALIDTARGET] {
        ai_view::clear_unit_flags(&mut area.st, 2, bit);
        assert_eq!(candidate(&mut area, guid), Some(1));
        ai_view::set_unit_flag_bits(&mut area.st, 2, bit);
        assert_eq!(candidate(&mut area, guid), Some(2));
    }
    // The separate selection bit is not part of the missile filter.
    ai_view::clear_unit_flags(&mut area.st, 2, 2);
    assert_eq!(candidate(&mut area, guid), Some(2));
    area.st.units[2].room = None;
    area.st.combat.summon.freed.insert(1);
    assert_eq!(candidate(&mut area, guid), Some(3));
    for death in [mode::DEATH, mode::DEAD] {
        area.st.units[3].mode = death;
        ai_view::set_unit_flag_bits(&mut area.st, 3, 0xC);
        assert_eq!(candidate(&mut area, guid), None);
    }
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert_eq!(area.st.combat.flights[&guid].last_contact, Some(0));
}

#[test]
fn rejected_contacts_yield_to_another_overlap_before_hit_dispatch() {
    let (mut area, guid) = launch(true);
    area.st.combat.summon.alignment.insert(2, 1);
    assert_eq!(candidate(&mut area, guid), Some(1));
    area.st.combat.rules.as_mut().unwrap().missiles[0].collide_friend = true;
    assert_eq!(candidate(&mut area, guid), Some(2));
    area.st.combat.flights.get_mut(&guid).unwrap().last_contact = Some(2);
    assert_eq!(candidate(&mut area, guid), Some(1));
    area.st.combat.rules.as_mut().unwrap().missiles[0].flags &= !1;
    assert_eq!(candidate(&mut area, guid), Some(2));
    area.with_ctx(|ctx| ctx.set_state(2, STATE_JUSTHIT, true));
    area.st.combat.rules.as_mut().unwrap().missiles[0].next_hit = true;
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert!(matches!(area.st.combat.events.last(), Some(MissileEvent::Retire {
        why: Retire::Hit { target: 1, landed: true }, ..
    })));
}

#[test]
fn collision_modes_filter_actors_before_the_separate_hit_mode_check() {
    let (mut area, guid) = launch(true);
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[0];
    row.collide_friend = true;
    row.flags &= !1;
    area.st.map.adjacent[0] = vec![0, 1];
    area.st.units[0].room_link = crate::unit_guids::next_room_link();
    for (mode, expected) in [(1, Some(0)), (2, Some(3)), (3, Some(0)), (5, Some(3)), (6, None), (7, None), (8, Some(0))] {
        area.st.combat.rules.as_mut().unwrap().missiles[0].collide_type = mode;
        assert_eq!(candidate(&mut area, guid), expected);
    }

    // Mode 1 can make contact with a neutral monster before reaching the player.
    // The hit resolver remembers the contact and leaves the missile alive.
    let row = &mut area.st.combat.rules.as_mut().unwrap().missiles[0];
    row.collide_type = 1;
    row.flags |= 1;
    area.st.map.adjacent[0].reverse();
    area.st.combat.summon.alignment.insert(2, 2);
    area.with_ctx(|ctx| ctx.missile_step(guid));
    assert_eq!(area.st.combat.flights[&guid].last_contact, Some(2));
    assert_eq!(candidate(&mut area, guid), Some(0));
}

#[test]
fn standalone_flight_keeps_its_logical_room_and_ignores_stale_player_links() {
    let game = Game { clients: vec![placed_archer()], ..Default::default() };
    let monster = SpawnSpec { guid: ZOMBIE_GUID, x: 102, y: 100, room: 1, seed: (1, 2), class: None, creation_level: None };
    let mut area = Area::new(crate::monster::live_tests::fixture_rules(), &game, &[archer_spec()], &[monster]);
    area.st.combat.rules = Some(CombatRules {
        missiles: vec![MissileRow { flags: 1, range: 10, size: 1, collide_type: 3, ..Default::default() }],
        ..Default::default()
    });
    area.with_ctx(|ctx| ctx.assign_minion_owner(1, Some(0), false, false));
    let args = skill_sor::missile_args(0, 0, 1, Some(CONTACT), CONTACT);
    let guid = area.with_ctx(|ctx| ctx.creating_missile(1, &args)).unwrap();
    area.st.units[1].mode = mode::DEAD;
    assert_eq!(candidate(&mut area, guid), None);
    area.st.combat.summon.freed.insert(1);
    area.st.units[1].room = None;
    assert_eq!(candidate(&mut area, guid), Some(0));
    area.st.units[0].sync_player_room(Some(2));
    assert_eq!(candidate(&mut area, guid), None);
    area.st.units[0].sync_player_room(Some(1));
    for death in [pmode::DEATH, pmode::DEAD] {
        area.st.units[0].mode = death;
        assert_eq!(candidate(&mut area, guid), None);
    }
    area.st.units[0].mode = pmode::NEUTRAL;
    area.remove_player(0);
    area.st.units[0].room = Some(1);
    assert_eq!(candidate(&mut area, guid), None);
}

#[test]
fn registered_death_keeps_permissions_but_departure_still_allows_the_victim_event() {
    for departed in [false, true] {
        let (mut area, guid) = launch(false);
        area.st.combat.summon.alignment.insert(2, 1);
        area.st.combat.rules.as_mut().unwrap().missiles[0].to_hit = departed;
        if departed {
            area.remove_player(0);
        } else {
            area.st.units[0].mode = pmode::DEAD;
        }
        let target = if departed { 2 } else { 1 };
        let seed = area.st.units[0].seed.clone();
        area.st.combat.sorc.add_event(target, skill_sor::UnitEvent {
            kind: 0, skill: 0, level: 1, func: 2, queue: 0, owner: 0,
        });
        area.with_ctx(|ctx| ctx.missile_step(guid));
        assert_eq!(area.st.combat.events.last(), Some(&MissileEvent::Retire {
            frame: 0, guid, cell: CONTACT, why: Retire::Hit { target, landed: !departed },
        }));
        assert_eq!(area.st.units[0].seed, seed);
        assert_eq!(area.st.combat.sorc.log, [skill_sor::SorcEvent::UnitEvent {
            frame: 0, kind: 0, unit: target, func: 2, result: 0,
        }]);
    }
}
