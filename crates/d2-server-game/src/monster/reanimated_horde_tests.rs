//! Self-resurrection protects the Horde until its class handler actually runs.

use super::*;
use crate::monster::live::ai_view;
use crate::monster::live::combat::summon::{EVENT_UMOD, uflag};

fn advance(area: &mut Area, through: u32) {
    for frame in area.st.frame + 1..=through {
        area.st.frame = frame;
        area.dispatch_timer_families(frame as i32, &[TimerFamily::Monster]);
    }
}

fn revived() -> (Area, UnitId, u32) {
    let (mut area, ids) = fx(&[436], &[]);
    let horde = ids[0];
    assert_eq!(area.st.class_rules(horde).ai.ai, 114);
    assert_eq!(shared().rules.skills[293].srvstfunc, 61);
    // Guarantee the revival roll, keeping the installed delay and action choices.
    area.st.classes[0].ai.aip[7] = [100; 3];
    area.st.combat.summon.umods.insert(horde, vec![34]);
    area.with_ctx(|c| {
        c.um(horde).set(stat::HITPOINTS, 0);
        c.kill_monster_by(horde, Some(PLAYER), true);
    });
    let revive = area.st.frame + 1 + 10 * area.st.class_rules(horde).ai.aip[0][0] as u32;
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &horde, EVENT_UMOD), revive as i32);
    advance(&mut area, revive);
    let u = &area.st.units[horde as usize];
    assert_eq!(u.mode, mode::SKILL1);
    assert!(u.stat(stat::HITPOINTS) > 0);
    assert_eq!(u.stat(stat::HITPOINTS), u.stat(stat::MAXHP));
    assert_eq!(u.ai.as_ref().unwrap().ai.arg0, 1);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &horde, EVENT_AI_THINK), revive as i32 + 51);
    assert_eq!(flags_of(&mut area, horde) & UNITFLAG_TARGET_BITS, 0);
    (area, horde, revive + 51)
}

fn decisions(area: &Area, horde: UnitId) -> Vec<(u32, &'static str)> {
    area.st.events.iter().filter_map(|e| match *e {
        Event::Think { frame, unit, function } if unit == horde => Some((frame, function)),
        _ => None,
    }).collect()
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn self_revival_restores_live_targeting_on_the_first_class_think() {
    let (mut area, horde, due) = revived();
    for frame in area.st.frame + 1..due {
        advance(&mut area, frame);
        assert_eq!(flags_of(&mut area, horde) & UNITFLAG_TARGET_BITS, 0, "frame {frame}");
        assert!(!ai_view::can_be_attacked(&area.st, horde));
    }
    let before = flags_of(&mut area, horde);
    advance(&mut area, due);
    assert_eq!(decisions(&area, horde), [(due, "ThinkReanimatedHorde")]);
    assert_eq!(flags_of(&mut area, horde), before | UNITFLAG_TARGET_BITS);
    assert!(ai_view::can_be_attacked(&area.st, horde));
    assert!(!area.st.combat.summon.has_flag(horde, uflag::NOXP | uflag::NOTC));
    assert_eq!(area.st.units[horde as usize].ai.as_ref().unwrap().ai.arg0, 1);
}

#[test]
#[ignore = "requires a local Legacy Diablo II install via D2_SERVER_TEST_DATA"]
fn skipped_and_overridden_thinks_keep_self_revival_protection() {
    let (mut area, horde, due) = revived();
    advance(&mut area, due - 1);
    // An earlier decision can leave the acting copy targetable across death.
    area.st.units[horde as usize].ai.as_mut().unwrap().flags |= UNITFLAG_TARGET_BITS;
    area.st.combat.summon.set_flag(horde, uflag::NOTC, true);
    let before = flags_of(&mut area, horde);
    area.with_ctx(|c| c.set_state(horde, STATE_STUNNED, true));
    advance(&mut area, due);
    assert_eq!(area.timers.pending_frame(TimerFamily::Monster, &horde, EVENT_AI_THINK), due as i32 + 3);
    assert_eq!(flags_of(&mut area, horde), before);
    area.with_ctx(|c| c.set_state(horde, STATE_STUNNED, false));
    let room = area.st.units[PLAYER as usize].room.take();
    advance(&mut area, due + 3);
    assert!(decisions(&area, horde).is_empty());
    assert_eq!(flags_of(&mut area, horde), before);

    area.st.units[PLAYER as usize].room = room;
    area.with_ctx(|c| {
        assert!(ai_view::attach_special(c, horde, 1));
        c.execute_ai(horde);
    });
    assert_eq!(decisions(&area, horde), [(due + 3, "ThinkIdle")]);
    assert_eq!(flags_of(&mut area, horde), before);
    area.with_ctx(|c| {
        assert!(ai_view::attach_special(c, horde, 0));
        c.execute_ai(horde);
    });
    assert_eq!(decisions(&area, horde).last(), Some(&(due + 3, "ThinkReanimatedHorde")));
    assert_eq!(flags_of(&mut area, horde), before | UNITFLAG_TARGET_BITS);
}
