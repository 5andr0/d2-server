//! Player death depends on mode and the dead flag, independently of life. Check movement
//! interruption, healing, living player counts and which states survive death.

use super::super::{cstat, pmode};
use super::summon_tests::class_area;
use crate::monster::ai::{AiHost, UNIT_PLAYER, UnitId};
use crate::monster::anim::{EVENT_END_ANIM, EVENT_MODE_CHANGE};
use crate::monster::live::combat::summon::uflag;
use crate::monster::live::dead_state::{count_living_players, packet_passes, unit_alive};
use crate::monster::live::{Area, STATE_SHATTER, STATE_UNINTERRUPTABLE};
use crate::monster::states::{Expire, StatList, flag};
use crate::unit_timers::TimerFamily;

/// `class_area`'s player unit (client 0).
const PLAYER: UnitId = 0;
/// The ENDANIM frame the window tests schedule.
const END: u32 = 40;

fn end_anim_pending(area: &Area) -> i32 {
    area.timers.pending_frame(TimerFamily::Player, &PLAYER, EVENT_END_ANIM)
}

/// Attempt Run at `now` with the supplied mode, current skill and optional animation end frame.
fn gate(mode: u32, end: Option<u32>, skill: Option<i32>, now: u32) -> (bool, Area) {
    let (mut area, _) = class_area(1, &[], 20, &[(130, 100)]);
    area.st.frame = 0;
    area.st.units[PLAYER as usize].mode = mode;
    if let Some(end) = end {
        area.with_ctx(|ctx| {
            ctx.set_event_kind(PLAYER, EVENT_MODE_CHANGE, end - 2, 0, 0);
            ctx.set_event_kind(PLAYER, EVENT_END_ANIM, end, 0, 0);
        });
    }
    match skill {
        Some(s) => {
            area.st.combat.current_skill.insert(PLAYER, s);
        }
        None => {
            area.st.combat.current_skill.remove(&PLAYER);
        }
    }
    area.st.frame = now;
    let ok = area.player_move_gate(0, pmode::RUN);
    (ok, area)
}

#[test]
fn move_interrupts_an_attack_until_five_frames_after_endanim() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    let mut fails = Vec::new();
    // The interrupt window includes the fifth frame after animation end.
    for mode in [pmode::ATTACK1, pmode::ATTACK2, pmode::CAST, pmode::THROW, pmode::KICK] {
        for (now, want) in [(0, true), (END - 1, true), (END, true), (END + 5, true), (END + 6, false), (END + 40, false)] {
            let (got, area) = gate(mode, Some(END), None, now);
            if got != want {
                fails.push(format!("mode {mode} ENDANIM {END} frame {now}: {got}, want {want}"));
            }
            // A rejected move preserves the timers. An accepted move clears timers and the current
            // skill.
            let pending = end_anim_pending(&area);
            let want_pending = if want { 0 } else { END as i32 };
            if pending != want_pending {
                fails.push(format!("mode {mode} frame {now}: ENDANIM pending {pending}, want {want_pending}"));
            }
            if area.st.units[PLAYER as usize].mode != mode {
                fails.push(format!("mode {mode} frame {now}: the gate changed the mode"));
            }
        }
    }
    // Without a timer the end frame is zero, so the window is 0..=5.
    for (now, want) in [(5, true), (6, false)] {
        let (got, _) = gate(pmode::ATTACK1, None, None, now);
        if got != want {
            fails.push(format!("no ENDANIM frame {now}: {got}, want {want}"));
        }
    }
    // Death, GetHit, Block and Dead never yield to movement.
    for mode in [pmode::DEATH, pmode::GETHIT, pmode::BLOCK, pmode::DEAD] {
        let (got, _) = gate(mode, Some(END), None, END);
        if got {
            fails.push(format!("mode {mode}: yielded to Run"));
        }
    }
    // An uninterruptible state blocks movement even inside the window.
    {
        let (mut area, _) = class_area(1, &[], 20, &[(130, 100)]);
        area.st.frame = 0;
        area.st.units[PLAYER as usize].mode = pmode::ATTACK1;
        area.with_ctx(|ctx| {
            ctx.set_event_kind(PLAYER, EVENT_END_ANIM, END, 0, 0);
            ctx.set_state(PLAYER, STATE_UNINTERRUPTABLE, true);
        });
        area.st.frame = END;
        if area.player_move_gate(0, pmode::RUN) {
            fails.push("uninterruptable attack: yielded to Run".into());
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn move_interrupt_needs_the_current_skill_interrupt_bit() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    let (area, _) = class_area(1, &[], 20, &[]);
    let rules = area.st.combat.rules.clone().expect("installed combat rules");
    // Installed skills with or without the interrupt flag (byte 3, bit 7) and no sequence input.
    let with_bit = rules.skills.iter().position(|r| (r.flags >> 24) & 0x80 != 0 && r.seqinput <= 0).expect("an interrupt skill") as i32;
    let without = rules.skills.iter().position(|r| (r.flags >> 24) & 0x80 == 0 && r.seqinput <= 0).expect("a skill without interrupt") as i32;
    drop(area);
    // Attack (skill 0) allows Run from Attack1 whether or not the skill is still selected.
    assert!((rules.skills[0].flags >> 24) & 0x80 != 0, "skills.txt Attack carries the interrupt bit");
    // The interrupt flag allows cancellation without concentration.
    assert!(gate(pmode::ATTACK1, Some(END), Some(with_bit), END + 5).0, "skill {with_bit} with the interrupt bit");
    // Attack1 is outside idle and Run is outside the permitted mode list.
    assert!(!gate(pmode::ATTACK1, Some(END), Some(without), END + 5).0, "skill {without} without the interrupt bit");
    // The timing window still closes before cancellation.
    assert!(!gate(pmode::ATTACK1, Some(END), Some(with_bit), END + 6).0, "skill {with_bit} after the window");
}

#[test]
fn packet_gate_follows_the_dispatcher() {
    use pmode::*;
    let mut fails = Vec::new();
    let mut check = |id: u8, mode: u32, unint: bool, want: bool| {
        if packet_passes(id, mode, unint) != want {
            fails.push(format!("id {id:#04x} mode {mode} uninterruptable {unint}: want {want}"));
        }
    };
    for id in [0x14u8, 0x15, 0x3c, 0x43, 0x66] {
        for mode in [NEUTRAL, DEATH, DEAD] {
            check(id, mode, true, true);
        }
    }
    check(0x41, DEAD, false, true);
    check(0x41, DEATH, false, false);
    check(0x41, NEUTRAL, false, false);
    for id in [0x01u8, 0x03, 0x06, 0x13, 0x16, 0x5f, 0x60, 0x61] {
        check(id, NEUTRAL, false, true);
        check(id, ATTACK1, false, true);
        check(id, NEUTRAL, true, false);
        check(id, DEATH, false, false);
        check(id, DEAD, false, false);
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

#[test]
fn player_life_tests_read_the_modes_not_hitpoints() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    let (mut area, _) = class_area(1, &[], 20, &[(130, 100)]);
    assert_eq!(area.st.units[PLAYER as usize].kind, UNIT_PLAYER);
    let hp = crate::monster::live::stat::HITPOINTS;
    let mut fails = Vec::new();
    // Check death for each combination of mode, life and dead flag.
    for (mode, life, isdead, dead) in [
        (pmode::NEUTRAL, 0x100, false, false),
        (pmode::NEUTRAL, 0, false, false),
        (pmode::DEATH, 0x100, false, true),
        (pmode::DEAD, 0x100, false, true),
        (pmode::KICK, 0x100, false, false),
        (pmode::NEUTRAL, 0x100, true, true),
    ] {
        area.st.units[PLAYER as usize].mode = mode;
        area.st.units[PLAYER as usize].set(hp, life);
        area.st.combat.summon.set_flag(PLAYER, uflag::ISDEAD, isdead);
        let ai = area.with_ctx(|ctx| AiHost::is_dead(ctx, PLAYER));
        if ai != dead || unit_alive(&area.st, PLAYER) == dead {
            fails.push(format!("mode {mode} hp {life} ISDEAD {isdead}: AiHost::is_dead {ai}, want {dead}"));
        }
        // The area has one player for the living count.
        let want = i32::from(!dead);
        if count_living_players(&area.st) != want {
            fails.push(format!("mode {mode} hp {life} ISDEAD {isdead}: living players {}, want {want}", count_living_players(&area.st)));
        }
        // Dead units receive no healing.
        area.st.units[PLAYER as usize].set(stat_maxhp(), 0x10000);
        area.st.units[PLAYER as usize].set(hp, 0x100);
        let healed = area.with_ctx(|ctx| ctx.apply_healing(PLAYER, 0x200));
        if (healed == 0) != dead {
            fails.push(format!("mode {mode} ISDEAD {isdead}: healed {healed}, dead {dead}"));
        }
        area.st.units[PLAYER as usize].set(hp, life);
    }
    area.st.combat.summon.set_flag(PLAYER, uflag::ISDEAD, false);
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}

fn stat_maxhp() -> u32 {
    crate::monster::live::stat::MAXHP
}

/// Expire `state` (list kind `expire`) on the player in `mode`; whether the state stayed and the
/// shatter state after.
fn expire(area: &mut Area, mode: u32, state: u32, expire: Expire) -> (bool, bool) {
    area.st.units[PLAYER as usize].mode = mode;
    let mut list = StatList::new(2, 1, UNIT_PLAYER, 0);
    list.state = state;
    list.expire = expire;
    area.with_ctx(|ctx| {
        ctx.set_state(PLAYER, state, true);
        ctx.set_state(PLAYER, STATE_SHATTER, true);
        ctx.run_expire(PLAYER, &list);
    });
    let u = &area.st.units[PLAYER as usize];
    (u.state(state), u.state(STATE_SHATTER))
}

#[test]
#[ignore = "requires installed MPQs via D2_SERVER_TEST_DATA"]
fn player_death_detaches_only_unprotected_lists_at_both_mode_changes() {
    use crate::item::statlist::{lflag, unit_type};

    let (mut area, _) = class_area(1, &[], 20, &[]);
    let rules = &area.st.rules.states;
    let persistent = (1..rules.flags.len() as u32).find(|&s| rules.flag(s, flag::PLR_STAY_DEATH)).unwrap();
    let transient = (1..rules.flags.len() as u32).find(|&s| {
        s != STATE_UNINTERRUPTABLE && s != STATE_SHATTER && !rules.flag(s, flag::PLR_STAY_DEATH)
    }).unwrap();
    const SOURCE: u32 = 0x1234;
    let effect = |state, owner, flags| {
        let mut list = StatList::new(flags, 0, owner, SOURCE);
        list.state = state;
        list.expire = Expire::NoCallback;
        list
    };
    let mut kept = vec![effect(persistent, UNIT_PLAYER, 0), effect(transient, u32::from(unit_type::ITEM), 0)];
    for flags in [1, 0x80, 0x100, lflag::INACTIVE, lflag::EX] {
        kept.push(effect(transient, UNIT_PLAYER, flags));
    }
    let effects = |area: &Area| {
        area.st.units[PLAYER as usize].states.lists.iter().filter(|l| l.owner_guid == SOURCE).cloned().collect::<Vec<_>>()
    };
    let states = &mut area.st.units[PLAYER as usize].states;
    states.lists.extend(kept.iter().cloned());
    states.attach(effect(transient, UNIT_PLAYER, 2));
    area.with_ctx(|ctx| ctx.player_death(PLAYER, None));
    assert_eq!(area.st.units[PLAYER as usize].mode, pmode::DEATH);
    assert_eq!(effects(&area), kept);
    area.st.units[PLAYER as usize].states.attach(effect(transient, UNIT_PLAYER, 0));
    assert!(area.with_ctx(|ctx| ctx.player_combat_end_anim(PLAYER)));
    assert_eq!(area.st.units[PLAYER as usize].mode, pmode::DEAD);
    assert_eq!(effects(&area), kept);
}

#[test]
fn stay_on_death_states_survive_expiry_on_a_dead_player() {
    // Skipped without the installed data.
    if std::env::var_os("D2_SERVER_TEST_DATA").is_none() {
        return;
    }
    let (mut area, _) = class_area(1, &[], 20, &[(130, 100)]);
    let states = &area.st.rules.states;
    // states.txt plrstaydeath (flag 13) set / clear, and not the shatter state itself.
    let stays = (1..states.flags.len() as u32).find(|&s| s != STATE_SHATTER && states.flag(s, flag::PLR_STAY_DEATH)).expect("a plrstaydeath state");
    let goes = (1..states.flags.len() as u32)
        .find(|&s| s != STATE_SHATTER && s != STATE_UNINTERRUPTABLE && !states.flag(s, flag::PLR_STAY_DEATH))
        .expect("a state without plrstaydeath");
    let mut fails = Vec::new();
    let mut want = |what: &str, got: (bool, bool), state_kept: bool, shatter_kept: Option<bool>| {
        if got.0 != state_kept || shatter_kept.is_some_and(|s| s != got.1) {
            fails.push(format!("{what}: (state {}, shatter {}), want state {state_kept}, shatter {shatter_kept:?}", got.0, got.1));
        }
    };
    // The default expiry keeps states marked plrstaydeath in Death and Dead modes.
    want("Default, Dead, stays", expire(&mut area, pmode::DEAD, stays, Expire::Default), true, None);
    want("Default, Death, stays", expire(&mut area, pmode::DEATH, stays, Expire::Default), true, None);
    want("Default, Dead, goes", expire(&mut area, pmode::DEAD, goes, Expire::Default), false, None);
    want("Default, Neutral, stays", expire(&mut area, pmode::NEUTRAL, stays, Expire::Default), false, None);
    // Curse expiry uses the default retention rules.
    want("NecCurse, Dead, stays", expire(&mut area, pmode::DEAD, stays, Expire::NecCurse), true, None);
    want("NecCurse, Neutral, stays", expire(&mut area, pmode::NEUTRAL, stays, Expire::NecCurse), false, None);
    // Cold persists on a dead player. Only live units lose the shatter state.
    want("Cold, Dead, stays", expire(&mut area, pmode::DEAD, stays, Expire::Cold), true, Some(true));
    want("Cold, Dead, goes", expire(&mut area, pmode::DEAD, goes, Expire::Cold), false, Some(true));
    want("Cold, Neutral, goes", expire(&mut area, pmode::NEUTRAL, goes, Expire::Cold), false, Some(false));
    // Missile expiry clears the state even on death.
    want("ClearState, Dead, stays", expire(&mut area, pmode::DEAD, stays, Expire::ClearState), false, None);
    // Stamina refills even if a dead player keeps the shrine state.
    area.st.units[PLAYER as usize].set(cstat::MAXSTAMINA, 0x5000);
    area.st.units[PLAYER as usize].set(cstat::STAMINA, 0x100);
    want("ShrineStamina, Dead, stays", expire(&mut area, pmode::DEAD, stays, Expire::ShrineStamina), true, None);
    let stamina = area.st.units[PLAYER as usize].stat(cstat::STAMINA);
    if stamina != 0x5000 {
        fails.push(format!("ShrineStamina, Dead: stamina {stamina:#x}, want 0x5000"));
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
