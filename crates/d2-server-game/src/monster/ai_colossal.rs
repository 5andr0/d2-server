//! Native Summit decisions. The spirits use the same attacks but have no encounter state.

use super::{
    AiHost, AiMonster, AiParam, B, Think, UnitId, ancient_melee, ancient_whirl, cast_skill, change_mode_and_target,
    command_skill_sequence, command_walk_to_unit_min_step, mode, modulo, pct, plan_next_ai_move, restart_ai_think,
    same_level, walk_to_unit, walk_towards_unit_offset,
};
use crate::monster::ai::{AiListEntry, ColossalStatus, TargetKind, is_monster_attacking, walk_random_offset_around_unit};
use crate::monster::ai_act1::can_spawn_here;
use crate::monster::ai_act3::life_pct;
use crate::monster::ai_act4::{calculate_risk, select_target_with};

const fn entry(main: &'static str) -> AiListEntry {
    AiListEntry { kind: TargetKind::Advanced, init: "", main, secondary: "" }
}

pub(crate) const ENTRIES: [AiListEntry; 6] = [
    entry("ThinkColossalWhirlwind"),
    entry("ThinkColossalThrow"),
    entry("ThinkColossalLeap"),
    entry("ThinkColBarbWhirl"),
    entry("ThinkColBarbThrow"),
    entry("ThinkColBarbFrenzy"),
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match ENTRIES.iter().position(|row| row.main == name)? {
        0 => boss::<H, 0>,
        1 => boss::<H, 1>,
        2 => boss::<H, 2>,
        3 => spirit::<H, 0>,
        4 => spirit::<H, 1>,
        _ => spirit::<H, 2>,
    })
}

const ESCALATION: i32 = 210;
const DEFEATED: i32 = 211;
const EVIL_HUT: i32 = 528;

// These rows use fixed columns at every game difficulty.
const HELL: u8 = 2;
const NIGHTMARE: u8 = 1;

fn score<H: AiHost>(h: &mut H, unit: UnitId, candidate: UnitId, home: Option<(i32, i32)>) -> i32 {
    // A blocked line and negative resistances can take an eligible target below one.
    // The shared scorer reserves zero for monsters with insufficient threat.
    match calculate_risk(h, unit, candidate, home) {
        0 => 0,
        risk => risk.max(1),
    }
}

fn target<H: AiHost>(h: &mut H, m: &mut AiMonster, preferred: Option<UnitId>) -> Option<UnitId> {
    let pick = preferred.or_else(|| select_target_with(h, m, None, same_level::<H>, score::<H>).0);
    if pick.is_none() {
        plan_next_ai_move(h, m, 25);
    }
    pick
}

fn cast<H: AiHost>(h: &mut H, m: &mut AiMonster, slot: usize, target: Option<UnitId>) -> bool {
    let skill = i32::from(m.stats.skills[slot]);
    skill > 0 && skill < h.skills_count() && cast_skill(h, m, m.stats.sk_mode[slot], skill, target, 0, 0)
}

fn buff<H: AiHost>(h: &mut H, m: &mut AiMonster, slot: usize, target: UnitId) -> bool {
    let Some((state, _, _)) = h.skill_aura(i32::from(m.stats.skills[slot])) else { return false };
    (state <= 0 || !h.unit_state(m.id, state as u32)) && cast(h, m, slot, Some(target))
}

fn pierce<H: AiHost>(h: &mut H, m: &AiMonster) {
    let skill = i32::from(m.stats.skills[5]);
    if skill > 0 && let Some((state, _, _)) = h.skill_aura(skill)
        && (state <= 0 || !h.unit_state(m.id, state as u32))
    {
        h.call(B::ServerSelectSkill, &[m.id as i32, 0, skill, -1]);
    }
}

fn heal<H: AiHost>(h: &mut H, m: &mut AiMonster, index: usize, status: ColossalStatus) -> bool {
    if status.heal < status.defeated && cast(h, m, 4, None) {
        h.colossal_healed(index);
        return true;
    }
    false
}

fn escalate<H: AiHost>(h: &mut H, m: &AiMonster, defeated: u8) -> i32 {
    let me = m.id as i32;
    let life = life_pct(h, me);
    let step = if life > m.stats.aip(6, 0) { 0 } else if life > m.stats.aip(6, NIGHTMARE) { 1 } else { 2 };
    let previous = h.call(B::StatsGetCurrentStat, &[me, ESCALATION, 0]);
    let level = previous.max(step).max(i32::from(defeated));
    h.call(B::StatListSetUnitStat, &[me, ESCALATION, level, 0]);
    h.call(B::StatListSetUnitStat, &[me, DEFEATED, i32::from(defeated), 0]);
    level
}

/// Arm on the first visit and clear when due, even if the exit is blocked or the cast fails.
fn due(m: &mut AiMonster, now: u32, timer: i32, lower: usize) -> bool {
    let until = if timer == 1 { m.ai.arg0 } else { m.ai.arg1 };
    if until == 0 {
        let low = m.stats.aip(lower, HELL);
        let width = m.stats.aip(lower + 1, HELL) - low;
        let delay = low + modulo(m, width);
        m.ai.set_argument(timer, now.wrapping_add(delay as u32) as i32);
        return false;
    }
    if (now.wrapping_sub(until as u32) as i32) < 0 {
        return false;
    }
    m.ai.set_argument(timer, 0);
    true
}

fn nest<H: AiHost>(h: &mut H, m: &mut AiMonster, index: usize, count: u8) -> bool {
    let previous = h.colossal_pending(index, count);
    if cast(h, m, 1, None) {
        return true;
    }
    h.colossal_pending(index, previous);
    false
}

fn burst<H: AiHost>(h: &mut H, m: &mut AiMonster, index: usize, remaining: u8) -> bool {
    let count = m.stats.aip(5, NIGHTMARE).clamp(0, i32::from(remaining)) as u8;
    if count == 0 {
        h.colossal_end_burst();
        plan_next_ai_move(h, m, 25);
    } else if nest(h, m, index, count) {
        h.colossal_end_burst();
    } else {
        return false;
    }
    true
}

fn boss<H: AiHost, const INDEX: usize>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let status = h.colossal_status(INDEX);
    let level = escalate(h, m, status.defeated);
    let cap = m.stats.aip(5, HELL).clamp(0, 255) as u8;
    let remaining = cap.saturating_sub(status.summoned);
    if status.survivor && burst(h, m, INDEX, remaining) {
        return;
    }
    let Some(t) = target(h, m, if INDEX == 0 { p.target } else { None }) else { return };
    // Only Talic heals before selecting his aura and enchanting.
    if INDEX == 0 && heal(h, m, INDEX, status) {
        return;
    }
    pierce(h, m);
    if buff(h, m, if INDEX == 0 { 3 } else { 2 }, t) {
        return;
    }
    if level >= 2 && m.stats.skills[3] > 0 {
        match INDEX {
            1 if buff(h, m, 3, t) => return,
            2 if due(m, h.frame(), 2, 3) && cast(h, m, 3, Some(t)) => return,
            _ => {}
        }
    }
    if INDEX != 0 && heal(h, m, INDEX, status) {
        return;
    }
    let can_spawn = remaining > 0 && m.stats.skills[1] > 0;
    if can_spawn && due(m, h.frame(), 1, 6) && can_spawn_here(h, m, EVIL_HUT) && nest(h, m, INDEX, 1) {
        return;
    }
    let summon = level > 0 && can_spawn;
    match INDEX {
        0 => whirl(h, m, t, level > 0, summon),
        1 => throw(h, m, t, p.target, Some(level), summon),
        _ => leap(h, m, t, summon),
    }
}

fn spirit<H: AiHost, const INDEX: usize>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let Some(t) = target(h, m, if INDEX == 0 { p.target } else { None }) else { return };
    match INDEX {
        0 => whirl(h, m, t, false, false),
        1 => throw(h, m, t, None, None, false),
        _ => frenzy(h, m, t),
    }
}

fn walk_or_swing<H: AiHost>(h: &mut H, m: &mut AiMonster, t: UnitId, melee: bool, chance: i32) {
    if !melee {
        walk_to_unit(h, m, Some(t));
        restart_ai_think(h, m, 10);
    } else if pct(m) < chance {
        ancient_melee(h, m, t);
    } else {
        plan_next_ai_move(h, m, 25);
    }
}

fn volcano<H: AiHost>(h: &mut H, m: &mut AiMonster, skill: i32) {
    let me = m.id as i32;
    let handle = h.call(B::SkillsGetSkillByEnum, &[me, skill]);
    let rank = h.call(B::GetSkillLevel, &[me, handle, 1]);
    let calc = |h: &mut H, slot| {
        let formula = h.skill_calc(skill, slot);
        h.call(B::D2GetSkillCalc, &[me, formula, skill, rank])
    };
    let chance = calc(h, 4);
    if pct(m) < chance {
        let effect = calc(h, 6);
        let level = calc(h, 3);
        h.colossal_cast(m, effect, level);
    }
}

fn whirl<H: AiHost>(h: &mut H, m: &mut AiMonster, t: UnitId, escalated: bool, summon: bool) {
    let melee = h.in_melee_range(m.id, t);
    let distance = h.call(B::GetCollisionDistance, &[m.id as i32, t as i32]);
    let skill = i32::from(m.stats.skills[0]);
    if skill > 0 && distance < m.stats.aip(0, HELL) && pct(m) < m.stats.aip(1, HELL) {
        if summon {
            h.colossal_spirit(m);
        }
        if escalated {
            volcano(h, m, skill);
        }
        ancient_whirl(h, m, t, skill, m.stats.aip(3, HELL));
    } else {
        walk_or_swing(h, m, t, melee, m.stats.aip(2, HELL));
    }
}

fn shout<H: AiHost>(h: &mut H, m: &mut AiMonster, t: UnitId) -> bool {
    let skill = i32::from(m.stats.skills[0]);
    if skill <= 0 {
        return false;
    }
    let Some((state, target_state, _)) = h.skill_aura(skill) else { return false };
    (state <= 0 || !h.unit_state(m.id, state as u32))
        && (target_state <= 0 || !h.unit_state(t, target_state as u32))
        && pct(m) < m.stats.aip(2, HELL)
        && cast(h, m, 0, None)
}

fn throw<H: AiHost>(h: &mut H, m: &mut AiMonster, t: UnitId, tick: Option<UnitId>, level: Option<i32>, summon: bool) {
    let distance = h.call(B::GetCollisionDistance, &[m.id as i32, t as i32]);
    let escape = if level.is_some() { 3 } else { 2 };
    let steps = m.stats.aip(escape + 1, HELL) as u8;
    if h.in_melee_range(m.id, t) && pct(m) < m.stats.aip(escape, HELL)
        && walk_towards_unit_offset(h, m, Some(t), steps, true) != 0
    {
        restart_ai_think(h, m, 25);
        return;
    }
    if level.is_some() {
        if shout(h, m, t) {
            return;
        }
        if let Some(attacker) = tick && is_monster_attacking(h, m) && pct(m) < m.stats.aip(1, HELL)
            && walk_towards_unit_offset(h, m, Some(attacker), steps, true) != 0
        {
            restart_ai_think(h, m, 25);
            return;
        }
    }
    let range = m.stats.aip(0, HELL);
    if distance < range && pct(m) < m.stats.aip(1, HELL) {
        if summon {
            h.colossal_spirit(m);
        }
        if level.is_some() && !h.can_hit_target(m.id, t) {
            if walk_random_offset_around_unit(h, m, Some(t), u32::from(steps)) != 0 {
                return;
            }
        } else {
            let attack = if level == Some(0) { mode::ATTACK2 } else { mode::ATTACK1 };
            if change_mode_and_target(h, m, attack, Some(t)) != 0 {
                return;
            }
        }
    }
    if distance >= range && command_walk_to_unit_min_step(h, m, Some(t), (distance - range) as u8) != 0 {
        return;
    }
    plan_next_ai_move(h, m, 10);
}

fn leap<H: AiHost>(h: &mut H, m: &mut AiMonster, t: UnitId, summon: bool) {
    let melee = h.in_melee_range(m.id, t);
    let distance = h.call(B::GetCollisionDistance, &[m.id as i32, t as i32]);
    let skill = i32::from(m.stats.skills[0]);
    if skill > 0 && distance < m.stats.aip(0, HELL) && pct(m) < m.stats.aip(1, HELL) {
        if summon {
            h.colossal_spirit(m);
        }
        command_skill_sequence(h, m, skill, Some(t), 0, 0);
        return;
    }
    if melee && m.stats.skills[7] > 0 && pct(m) < m.stats.aip(1, NIGHTMARE) && cast(h, m, 7, Some(t)) {
        return;
    }
    walk_or_swing(h, m, t, melee, m.stats.aip(2, HELL));
}

fn frenzy<H: AiHost>(h: &mut H, m: &mut AiMonster, t: UnitId) {
    let melee = h.in_melee_range(m.id, t);
    if melee {
        if m.stats.skills[0] > 0 && pct(m) < m.stats.aip(1, HELL) && cast(h, m, 0, Some(t)) {
            return;
        }
        if m.ai.arg0 < m.stats.aip(3, HELL) && m.stats.skills[1] > 0
            && pct(m) < m.stats.aip(2, HELL) && cast(h, m, 1, Some(t))
        {
            m.ai.arg0 += 1;
            return;
        }
    }
    walk_or_swing(h, m, t, melee, m.stats.aip(4, HELL));
}
