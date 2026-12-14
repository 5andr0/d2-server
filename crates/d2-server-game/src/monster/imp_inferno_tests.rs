//! Mounted Imp Inferno rolls its duration once and gives each flame its own lifetime.

use super::*;
use crate::monster::live::combat::skill_sor::STATE_INFERNO;

const IMP: i32 = 492;
const IMP_INFERNO: i32 = 282;

fn pending(area: &Area, unit: UnitId, kind: u8) -> i32 {
    area.timers.pending_frame(TimerFamily::Monster, &unit, kind)
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mounted_imp_inferno_rolls_once_and_restarts_ai_at_expiry() {
    let row = &shared().rules.skills[IMP_INFERNO as usize];
    assert_eq!((row.srvstfunc, row.srvdofunc, row.srvmissile[1]), (59, 126, 398));
    // With a zero low word the first draw equals the high word. Exercise both endpoints.
    for (high, duration, level) in [(21, 100, 1), (20, 120, 7)] {
        let (mut area, ids) = fx(&[IMP], &[]);
        let imp = ids[0];
        area.st.frame = 10;
        area.with_ctx(|c| {
            c.remove_kind(imp, EVENT_AI_THINK);
            c.um(imp).seed = Seed::from_words(0, high);
            c.um(imp).target = Some(PLAYER);
            assert!(!c.mon_start(imp, IMP_INFERNO, level));
            assert!(!c.mon_do(imp, IMP_INFERNO, level));
            assert_eq!(c.u(imp).seed.words(), (0, high));
            c.st.combat.current_skill.insert(imp, IMP_INFERNO);
            assert!(c.mon_start(imp, IMP_INFERNO, level));
            assert!(c.u(imp).state(STATE_INFERNO));
            assert_eq!(c.u(imp).seed.words(), (high, 0));
        });
        let end = 10 + duration;
        assert_eq!(area.st.combat.monskill.param1[&(imp, IMP_INFERNO)], end);
        area.st.frame = (end - 3) as u32;
        area.with_ctx(|c| {
            c.set_event_kind(imp, EVENT_END_ANIM, end as u32 + 1, 0, 0);
            assert!(c.mon_do(imp, IMP_INFERNO, level));
        });
        assert_eq!(pending(&area, imp, EVENT_END_ANIM), 0);
        assert_eq!(pending(&area, imp, EVENT_MODE_CHANGE), end);
        assert_eq!(pending(&area, imp, EVENT_AI_THINK), 0);
        let aim = upos(&area, PLAYER);
        let path = area.st.units[imp as usize].path.dynamic.as_ref().unwrap();
        assert_eq!(path.target, [aim.0 as u16, aim.1 as u16]);
        assert_eq!(path.target_unit.unwrap().id, PLAYER);

        // The expiry tick still launches a flame at the saved point and cancels the repeat.
        area.st.units[imp as usize].target = None;
        area.st.frame = end as u32;
        assert!(area.with_ctx(|c| c.mon_do(imp, IMP_INFERNO, level)));
        assert_eq!(pending(&area, imp, EVENT_MODE_CHANGE), 0);
        assert_eq!(pending(&area, imp, EVENT_END_ANIM), 0);
        assert_eq!(pending(&area, imp, EVENT_AI_THINK), end + 13);
        assert_eq!(area.st.units[imp as usize].seed.words(), (high, 0));
        assert_eq!(area.st.combat.flights.len(), 2);
        for flight in area.st.combat.flights.values() {
            assert_eq!((flight.missile, flight.sp1), (398, aim));
            let frames = 16 + level - 1;
            assert_eq!((flight.total, flight.remaining), (frames, frames));
        }
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn mounted_imp_inferno_keeps_timing_after_a_failed_launch() {
    let (mut area, ids) = fx(&[IMP], &[]);
    let imp = ids[0];
    area.st.combat.current_skill.insert(imp, IMP_INFERNO);
    area.st.frame = 5;
    area.with_ctx(|c| {
        c.remove_kind(imp, EVENT_AI_THINK);
        c.um(imp).target = None;
        let (x, y) = c.u(imp).pos;
        c.um(imp).path.dynamic.as_mut().unwrap().set_sp1((x + 100) as u16, y as u16);
        assert!(c.mon_start(imp, IMP_INFERNO, 1));
        assert!(c.mon_do(imp, IMP_INFERNO, 1));
    });
    assert_eq!(pending(&area, imp, EVENT_MODE_CHANGE), 8);
    area.st.frame = 8;
    area.with_ctx(|c| {
        c.set_state(imp, STATE_INFERNO, false);
        assert!(c.mon_do(imp, IMP_INFERNO, 1));
    });
    assert!(area.st.combat.flights.is_empty());
    assert_eq!(pending(&area, imp, EVENT_MODE_CHANGE), 0);
    assert_eq!(pending(&area, imp, EVENT_AI_THINK), 21);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn monster_inferno_and_diablo_lightning_keep_their_own_timing() {
    for (skill, duration, delay) in [(178, 15, 3), (193, 40, 2)] {
        let (mut area, ids) = fx(&[IMP], &[]);
        let unit = ids[0];
        area.st.combat.current_skill.insert(unit, skill);
        set_monster_target(&mut area, unit, Some(PLAYER));
        area.st.frame = 11;
        let seed = area.st.units[unit as usize].seed.words();
        assert!(area.with_ctx(|c| c.mon_start(unit, skill, 1)));
        assert_eq!(area.st.combat.monskill.param1[&(unit, skill)], 11 + duration);
        assert_eq!(area.st.units[unit as usize].seed.words(), seed);
        assert!(area.with_ctx(|c| c.mon_do(unit, skill, 1)));
        assert_eq!(pending(&area, unit, EVENT_MODE_CHANGE), 11 + delay);
    }
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn megademon_and_diablo_recheck_the_target_between_inferno_shots() {
    for (class, skill) in [(360, 319), (243, 193)] {
        for saved in [[104, 92], [0, 0]] {
            let (mut area, ids) = fx(&[class], &[]);
            let unit = ids[0];
            area.with_ctx(|c| c.remove_kind(unit, EVENT_AI_THINK));
            area.st.units[unit as usize].path.dynamic.as_mut().unwrap().set_sp1(saved[0], saved[1]);
            cast_monster_slot(&mut area, unit, 0, Some(PLAYER));
            assert_eq!(area.st.combat.current_skill[&unit], skill);
            let level = level_of(&area, unit, skill);
            assert!(area.with_ctx(|c| c.mon_do(unit, skill, level)));
            let first = area.st.combat.missile_counter;
            assert_eq!(area.st.combat.flights[&first].sp1, upos(&area, PLAYER));
            let repeat = pending(&area, unit, EVENT_MODE_CHANGE);
            assert!(repeat > area.st.frame as i32);

            area.remove_player(0);
            let seed = area.st.combat.game_seed.words();
            area.st.frame = repeat as u32;
            area.dispatch_timer_families(repeat, &[TimerFamily::Monster]);
            let caster = &area.st.units[unit as usize];
            let path = caster.path.dynamic.as_ref().unwrap();
            assert_eq!(caster.target, None);
            assert!(path.target_unit.is_none());
            assert_eq!(path.target, saved);
            if saved == [0, 0] {
                assert_eq!(area.st.combat.missile_counter, first);
                assert_eq!(area.st.combat.game_seed.words(), seed);
                assert_eq!(pending(&area, unit, EVENT_MODE_CHANGE), 0);
            } else {
                let shot = &area.st.combat.flights[&area.st.combat.missile_counter];
                assert_eq!(shot.sp1, (i32::from(saved[0]), i32::from(saved[1])));
                assert!(pending(&area, unit, EVENT_MODE_CHANGE) > repeat);
            }
        }
    }
}
