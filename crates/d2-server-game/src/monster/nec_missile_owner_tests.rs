//! Owner and target lifetime after successful missile creation.

use super::summon_tests::class_area;
use super::*;

fn tick(area: &mut Area, frame: u32) {
    area.st.frame = frame;
    area.dispatch_timer_families(frame as i32, &[TimerFamily::Missile]);
}

/// Every outstanding controller must disappear at its current cell, without
/// steering, hitting, or consuming a summon seed before it goes.
fn expect_retirement(area: &mut Area, frame: u32) {
    let flights = &area.st.combat.flights;
    let pending: Vec<_> = flights.iter().map(|(&guid, f)| (guid, cell(f.fixed))).collect();
    assert!(!pending.is_empty());
    let seed = area.st.combat.game_seed.read();
    let summons = area.st.combat.summon.log.len();
    let guided = area.st.combat.ama_log.len();
    area.st.combat.events.clear();
    tick(area, frame);
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(area.st.combat.events.len(), pending.len());
    for (guid, cell) in pending {
        assert!(area.st.combat.events.contains(&MissileEvent::Retire { frame, guid, cell, why: Retire::Expired }));
    }
    assert_eq!(area.st.combat.game_seed.read(), seed);
    assert_eq!(area.st.combat.summon.log.len(), summons);
    assert_eq!(area.st.combat.ama_log.len(), guided);
    area.timers.dispatch_families(frame as i32 + 1, &[TimerFamily::Missile], |_, _| panic!("retired missile timer")).unwrap();
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guided_arrow_and_bone_spirit_stop_before_steering_or_expiry() {
    for (class, skill) in [(0, 22), (2, 93)] {
        for detached in [false, true] {
            let (mut area, zombies) = class_area(class, &[(skill, 1)], 2000, &[(120, 100)]);
            area.st.combat.sorc.cursor.insert(0, (120, 100));
            for target in [Some(zombies[0]), None] {
                area.st.units[0].target = target;
                area.with_ctx(|ctx| ctx.spawn_missile_function_at(0, skill, 1));
            }
            assert_eq!(area.st.combat.flights.len(), 2);
            for f in area.st.combat.flights.values_mut() {
                let row = &shared().rules.missiles[f.missile];
                assert_eq!((row.srv_do_func, row.srv_hit_func), (7, 10));
                // A targeted shot is due to turn. A point shot would run its hit callback.
                f.remaining = if f.target.is_some() { row.param[0] } else { 1 };
            }
            if detached {
                area.remove_player(0);
            } else {
                area.st.units[0].mode = pmode::DEAD;
            }
            expect_retirement(&mut area, 1);
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_bone_spirit_checks_registration_even_between_turns() {
    let (mut area, zombies) = class_area(2, &[], 2000, &[(120, 100)]);
    let owner = zombies[0];
    let id = shared().rules.skills[211].srvmissile[1];
    let args = skill_sor::missile_args(id, 211, 1, None, (100, 100));
    let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
    let remaining = area.st.combat.flights[&guid].remaining;
    area.st.units[owner as usize].room = None;
    tick(&mut area, 1);
    assert_eq!(area.st.combat.flights[&guid].remaining, remaining - 1);
    // Unregister the monster without changing its mode.
    area.st.combat.summon.freed.insert(owner);
    expect_retirement(&mut area, 2);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn guided_hit_rechecks_removed_monsters_and_pets_before_the_next_turn() {
    let (mut area, zombies) = class_area(2, &[(75, 1), (93, 1)], 2000, &[(120, 100), (112, 100)]);
    area.st.combat.sorc.cursor.insert(0, (97, 100));
    area.with_ctx(|ctx| ctx.nec_do(0, 75, 1));
    let pet = area.st.combat.summon.log.iter().find_map(|e| match e {
        summon::SummonEvent::Spawn { unit, .. } => Some(*unit),
        _ => None,
    }).unwrap();
    for (owner, target, other) in [(0, zombies[0], zombies[1]), (zombies[1], pet, 0)] {
        let aim = area.st.units[target as usize].pos;
        let id = shared().rules.skills[93].srvmissile[1];
        let args = skill_sor::missile_args(id, 93, 1, None, aim);
        let guid = area.with_ctx(|ctx| ctx.creating_missile(owner, &args)).unwrap();
        let f = area.st.combat.flights.get_mut(&guid).unwrap();
        f.target = Some(target);
        f.target_xy.0 = 5;
        // A second-leg missile still passes other units after losing its target.
        area.with_ctx(|ctx| {
            assert_eq!(ctx.missile_hit_function(guid, Some(target)), Some(3));
            if target == pet {
                ctx.free_monster_with_room_delete(target);
            } else {
                ctx.free_unit(target);
            }
            assert_eq!(ctx.missile_hit_function(guid, Some(other)), Some(4));
        });
        let f = &area.st.combat.flights[&guid];
        assert_eq!((f.target, f.target_xy.0, f.sp1), (None, 5, aim));
    }
}

fn wall() -> Area {
    let (mut area, _) = class_area(2, &[(78, 1)], 20, &[(130, 100)]);
    area.st.units[0].target = None;
    area.st.combat.sorc.cursor.insert(0, (100, 108));
    area.with_ctx(|ctx| ctx.nec_do(0, 78, 1));
    assert_eq!(area.st.combat.flights.len(), 2);
    area
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn bone_wall_checks_departure_before_the_first_move_and_before_growth() {
    for moved in [false, true] {
        let mut area = wall();
        if moved {
            tick(&mut area, 1);
        }
        assert!(area.st.combat.flights.values().all(|f| f.moved == moved && f.target_xy.1 > 0));
        area.remove_player(0);
        // A stale room must not let a detached caster place another segment.
        area.st.units[0].room = Some(1);
        expect_retirement(&mut area, if moved { 2 } else { 1 });
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn registered_dead_caster_grows_the_wall_then_spent_makers_retire_next_tick() {
    let mut area = wall();
    area.st.units[0].mode = pmode::DEAD;
    let units = area.st.units.len();
    tick(&mut area, 1);
    assert_eq!(area.st.units.len(), units);
    for f in area.st.combat.flights.values_mut() {
        assert!(f.moved);
        f.target_xy.1 = 1;
    }
    tick(&mut area, 2);
    assert_eq!(area.st.units.len(), units + 2);
    assert_eq!(area.st.combat.flights.len(), 2);
    assert!(area.st.combat.flights.values().all(|f| f.target_xy.1 == 0 && f.remaining == f.total - 2));
    expect_retirement(&mut area, 3);
}
