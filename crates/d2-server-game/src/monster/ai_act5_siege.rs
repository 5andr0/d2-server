//! Siege beasts, overseers, mounting imps and catapult spotters.

use super::ai::{
    AiHost, AiMonster, AiParam, MonStatsAi, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId, change_mode_and_target,
    command_walk_to_unit, mode, plan_next_ai_move, set_path_overrides, walk_random_offset,
};
use super::ai_act1::pct;
use super::ai_act3::{life_pct, modulo};
use super::ai_act5::{find_unassigned_imp, has_skill_in_slots, update_closest_target};
use super::ai_act5_minions::test_if_monster_can_hit_target;
use super::ai_move::{
    cast_skill, cast_skill_at_random_offset, command_walk_to_distance, command_walk_to_unit_min_step,
    set_combat_state_and_approach, walk_towards_unit_offset,
};
use super::ai_scan::{Scan, distance_between, find_target_and_distance, for_each, room_arg, unit_at};
use super::ai_special::attach_correct_ai_function;
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkSiegeBeast",
    "ThinkOverseer",
    "ThinkSpecialMounting",
    "ThinkImp",
    "ThinkCatapultSpotter",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkSiegeBeast" => siege_beast::<H>,
        "ThinkOverseer" => overseer::<H>,
        "ThinkSpecialMounting" => special_mounting::<H>,
        "ThinkImp" => imp::<H>,
        "ThinkCatapultSpotter" => catapult_spotter::<H>,
        _ => return None,
    })
}

const STATE_BLOODLUST: u32 = 141;
const STATE_ATTACHED: u32 = 143;
/// MonStats rows the imps read (imp 1 to 4).
const IMP_ROWS: [i32; 4] = [0x1EC, 0x1ED, 0x1EE, 0x1EF];
/// The minion base id the overseer heals and buffs.
const OVERSEER_MINION: i32 = 0x1C5;
/// Default skill for catapult spotters.
const CATAPULT_SKILLS: [i32; 5] = [0x11F, 0x120, 0x12F, 0x130, 0x131];
/// Player mode Dead.
const PLAYER_MODE_DEAD: u32 = 17;
/// Player mode Kick (the dead mode of a monster).
const PLAYER_MODE_KICK: u32 = 12;

/// Looks up a monster class if its row exists.
fn monstats_row<H: AiHost>(h: &H, id: i32) -> Option<MonStatsAi> {
    (h.monstats_count() > id).then(|| h.monster_stats(id)).flatten()
}

fn cast_slot<H: AiHost>(h: &mut H, m: &mut AiMonster, i: usize, target: Option<UnitId>) -> bool {
    let (skill, skill_mode) = (i32::from(m.stats.skills[i]), m.stats.sk_mode[i]);
    cast_skill(h, m, skill_mode, skill, target, 0, 0)
}

/// The fifth skill parameter gives the unscaled Stomp range.
fn skill_param4<H: AiHost>(h: &H, skill: i32) -> i32 {
    if skill >= 0 && skill < h.skills_count() { h.skill_param(skill, 4) } else { 0 }
}

/// Check the beast's owner and line of attack before using a skill.
fn siege_beast<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let owner = h.unit_owner(m.id);
    if h.call(B::CheckIfMonsterIsDead, &[m.id as i32]) != 0 {
        return;
    }
    if owner.is_none() && h.alignment(m.id) == 0 {
        let radius = m.stats.aip(0, d);
        let mut w: Scan = [radius.wrapping_mul(radius), 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if let Some(imp) = for_each(h, m, &mut w, Some(find_unassigned_imp::<H>), 1) {
            update_closest_target(h, imp, m.id);
        }
    }
    if p.engaged {
        if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(2, d) {
            cast_slot(h, m, 0, None);
            return;
        }
        if pct(m) < m.stats.aip(1, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(3, d));
        return;
    }
    if m.stats.skills[0] >= 0
        && p.distance < skill_param4(h, i32::from(m.stats.skills[0]))
        && modulo(m, 100) < m.stats.aip(4, d)
    {
        cast_slot(h, m, 0, None);
        return;
    }
    if test_if_monster_can_hit_target(h, m.id, p.target) && pct(m) < m.stats.aip(5, d) {
        let velocity = m.stats.aip(6, d).clamp(0, 0x7F);
        set_path_overrides(h, m, 0, velocity, 0);
    }
    command_walk_to_distance(h, m, p.target.unwrap_or_default(), 0xC, 0);
}

/// Finds the killer if still alive.
fn alive_killer_unit<H: AiHost>(h: &mut H, m: &AiMonster) -> Option<UnitId> {
    let killer = unit_at(h.call(B::GetKillerUnit, &[m.id as i32]))?;
    let kind = h.unit_type(killer);
    let unit_mode = h.unit_mode(killer);
    if kind == UNIT_PLAYER {
        return (unit_mode != mode::DEATH && unit_mode != PLAYER_MODE_DEAD).then_some(killer);
    }
    if kind == UNIT_MONSTER && unit_mode != mode::DEATH && unit_mode != PLAYER_MODE_KICK {
        return (h.call(B::UnitsCheckIfCanAttackTarget, &[m.id as i32, killer as i32]) != 0).then_some(killer);
    }
    None
}

// Scan slots used to select a minion for healing.
const HEAL_RANGE: usize = 0;
const BUFF_RANGE: usize = 1;
const LIFE_THRESHOLD: usize = 2;
const HEAL_TARGET: usize = 3;
const BUFF_TARGET: usize = 4;
const CANDIDATES: usize = 5;

/// Evaluates a minion for the overseer's heal.
pub(super) fn overseer_find_minion<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if other == m.id || h.unit_type(other) != UNIT_MONSTER {
        return None;
    }
    let base = h.call(B::TableMonStatsGetBaseId, &[other as i32]);
    if !(base >= 0 && base < h.monstats_count() && base == OVERSEER_MINION)
        || h.call(B::CheckIfMonsterIsDead, &[other as i32]) != 0
        || h.call(B::UnitsCheckIfCanAttackTarget, &[m.id as i32, other as i32]) != 0
        || h.unit_state(other, STATE_BLOODLUST)
    {
        return None;
    }
    w[CANDIDATES] += 1;
    if w[HEAL_TARGET] == 0
        && distance_between(h, m.id, other) <= w[HEAL_RANGE]
        && h.call(B::GetCurrentLifePercentage, &[other as i32]) < w[LIFE_THRESHOLD]
    {
        w[HEAL_TARGET] = other as i32;
    }
    if w[BUFF_TARGET] == 0 && distance_between(h, m.id, other) <= w[BUFF_RANGE] && !h.check_monster_type(other, 8) {
        w[BUFF_TARGET] = other as i32;
    }
    None
}

/// Check for a living killer and scan for minions needing support.
fn overseer<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    h.call(B::Quest31OnOverseerDeath, &[m.id as i32]);
    let killer = alive_killer_unit(h, m);
    let skill0 = i32::from(m.stats.skills[0]);
    if skill0 >= 0
        && super::ai::is_monster_attacking(h, m)
        && h.frame() as i32 > m.ai.arg0
        && killer.is_some()
        && has_skill_in_slots(h, m, skill0)
    {
        cast_slot(h, m, 0, killer);
        m.ai.arg0 = m.stats.aip(0, d).wrapping_add(h.frame() as i32);
        return;
    }
    if p.engaged && pct(m) < m.stats.aip(5, d) {
        let attack = if pct(m) < m.stats.aip(6, d) { mode::ATTACK2 } else { mode::ATTACK1 };
        change_mode_and_target(h, m, attack, p.target);
        return;
    }
    let mut w: Scan = [0; 10];
    w[HEAL_RANGE] = 0x240;
    w[BUFF_RANGE] = 400;
    w[LIFE_THRESHOLD] = 0x32;
    for_each(h, m, &mut w, Some(overseer_find_minion::<H>), 1);
    let (heal, buff, count) = (unit_at(w[HEAL_TARGET]), unit_at(w[BUFF_TARGET]), w[CANDIDATES]);
    if m.stats.skills[1] >= 0
        && heal.is_some()
        && pct(m) < m.stats.aip(1, d)
        && has_skill_in_slots(h, m, i32::from(m.stats.skills[1]))
    {
        cast_slot(h, m, 1, heal);
        return;
    }
    if m.stats.skills[2] != 0
        && buff.is_some()
        && pct(m) < m.stats.aip(2, d)
        && h.call(B::StatsGetAlignment, &[m.id as i32]) != 2
        && has_skill_in_slots(h, m, i32::from(m.stats.skills[2]))
    {
        cast_slot(h, m, 2, buff);
        return;
    }
    let dist = p.distance;
    if count != 0 {
        let (near, band) = (m.stats.aip(3, d), m.stats.aip(4, d));
        if dist < near.wrapping_sub(band) {
            walk_towards_unit_offset(h, m, p.target, (near as u8).wrapping_sub(dist as u8), false);
            return;
        }
        if dist <= band.wrapping_add(near) {
            if modulo(m, 100) < 0x32 {
                set_combat_state_and_approach(h, m, p.target, 5, false);
            } else {
                plan_next_ai_move(h, m, 10);
            }
            return;
        }
    } else if pct(m) >= 0x3C {
        plan_next_ai_move(h, m, 10);
        return;
    }
    command_walk_to_unit(h, m, p.target, 0);
}

/// Check the mount and use the attached imp's skill slots.
fn special_mounting<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let owner = h.unit_owner(m.id);
    let attached = h.unit_state(m.id, STATE_ATTACHED);
    let Some(owner) = owner.filter(|_| attached) else {
        attach_correct_ai_function(h, m, 0);
        plan_next_ai_move(h, m, 1);
        return;
    };
    // Mounting requires both imp rows.
    let (Some(attacher), Some(attached_row)) = (monstats_row(h, IMP_ROWS[0]), monstats_row(h, IMP_ROWS[1])) else {
        return;
    };
    let fallback = p.distance > 0x18
        || h.is_dead(owner)
        || h.alignment(owner) != 0
        || m.ai.arg1 == 0;
    if fallback {
        cast_skill_at_random_offset(
            h,
            m,
            attacher.aip(1, d),
            i32::from(attacher.skills[0]),
            attacher.sk_mode[0],
        );
        m.ai.arg0 = -1;
        return;
    }
    if p.distance < attached_row.aip(1, d) && modulo(m, 100) < attached_row.aip(2, d) {
        let slot = m.ai.arg1;
        if m.ai.arg2 != 0 {
            let range = attached_row.aip(3, d).wrapping_mul(2);
            modulo(m, range);
            modulo(m, range);
        }
        // An invalid slot cancels the cast.
        let Some(&skill) = usize::try_from(slot).ok().and_then(|s| attacher.skills.get(s)) else { return };
        if skill >= 0 {
            let skill_mode = attacher.sk_mode[slot as usize];
            cast_skill(h, m, skill_mode, i32::from(skill), p.target, 0, 0);
            return;
        }
        plan_next_ai_move(h, m, 0x14);
        return;
    }
    if modulo(m, 100) < 0x32 {
        change_mode_and_target(h, m, mode::SKILL1, p.target);
        return;
    }
    plan_next_ai_move(h, m, 0x14);
}

/// Use owner status and distance to pick an imp skill or approach.
fn imp<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let rows = IMP_ROWS.map(|id| monstats_row(h, id));
    // This decision requires all four imp rows.
    let [Some(ms3), Some(ms2), Some(ms1), Some(ms0)] = rows else { return };
    let skill0 = i32::from(m.stats.skills[0]);
    if m.ai.arg0 != -1 && h.alignment(m.id) == 0 {
        let tower = h.find_unit(UNIT_MONSTER, m.ai.arg0 as u32);
        match tower {
            Some(t) if !h.is_dead(t) && h.unit_owner(t).is_none() && h.alignment(t) == 0 => {
                let range = ms2.aip(0, d);
                if distance_between(h, m.id, t) > range.wrapping_mul(range) {
                    command_walk_to_unit(h, m, Some(t), 0);
                    return;
                }
                if skill0 >= 0 {
                    cast_slot(h, m, 0, Some(t));
                    return;
                }
            }
            _ => m.ai.arg0 = -1,
        }
    }
    let random_cast = |h: &mut H, m: &mut AiMonster| {
        let skill_mode = m.stats.sk_mode[0];
        cast_skill_at_random_offset(h, m, ms3.aip(1, d), skill0, skill_mode);
    };
    if p.engaged {
        if skill0 >= 0 && life_pct(h, m.id as i32) < ms3.aip(0, d) {
            random_cast(h, m);
            return;
        }
        if pct(m) < ms1.aip(1, d) && walk_towards_unit_offset(h, m, p.target, 5, true) != 0 {
            return;
        }
    }
    if skill0 >= 0 && pct(m) < ms3.aip(2, d) {
        random_cast(h, m);
        return;
    }
    if p.distance < ms1.aip(0, d) && pct(m) < ms1.aip(1, d) {
        walk_towards_unit_offset(h, m, p.target, 5, false);
        return;
    }
    if m.stats.skills[3] >= 0
        && let (Some(other), dist, _) = find_target_and_distance(h, m, false)
    {
        if dist < ms1.aip(2, d) {
            if modulo(m, 100) < ms1.aip(3, d) {
                cast_slot(h, m, 3, Some(other));
                return;
            }
        } else if dist < ms0.aip(2, d) && modulo(m, 100) < ms0.aip(3, d) {
            cast_slot(h, m, 3, Some(other));
            return;
        }
    }
    if pct(m) < 0x21 {
        command_walk_to_unit_min_step(h, m, p.target, 4);
        return;
    }
    if pct(m) < 0x14 {
        walk_random_offset(h, m, 8);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Searches for a nearby dead monster.
fn find_dead_monster_nearby<H: AiHost>(h: &mut H, m: &AiMonster) -> i32 {
    let room = room_arg(h, m.id);
    // A unit outside a room cannot search for corpses.
    if room < 0 {
        return 0;
    }
    let [mut x, mut y, x_size, y_size] = h.room_coordinates(room);
    let (flags, valid) = h.upgrade_anim_flags(m.id);
    let (dx, dy) = ((flags as i32).wrapping_neg(), (valid as i32).wrapping_neg());
    let class = m.class_id.wrapping_sub(0x13);
    for _ in 0..3 {
        y = y.wrapping_add(y_size.wrapping_mul(dy));
        x = x.wrapping_add(x_size.wrapping_mul(dx));
        let found = h.call(B::InactiveUnitCheckDeadMonsterAtCoords, &[room, x, y, class]);
        if found != 0 {
            return found;
        }
    }
    0
}

/// Search for a nearby corpse and select a clear point for the catapult.
fn catapult_spotter<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let skip_search = m.ai.arg2 != 0 && pct(m) >= 3;
    if !skip_search && find_dead_monster_nearby(h, m) != 0 {
        change_mode_and_target(h, m, mode::DEATH, p.target);
        return;
    }
    if m.ai.arg2 == 0 {
        m.ai.arg2 = 1;
    }
    let mut delay = m.stats.aip(1, d);
    if delay.wrapping_sub(h.frame() as i32).wrapping_add(m.ai.arg2) <= 0 {
        if let Some(target) = p.target
            && pct(m) < m.stats.aip(0, d)
        {
            let direction = if m.ai.arg1 <= 0 {
                let direction = modulo(m, 5);
                m.ai.arg0 = direction;
                m.ai.arg1 = m.stats.aip(4, d);
                direction
            } else {
                m.ai.arg1 -= 1;
                m.ai.arg0
            };
            let range = m.stats.aip(3, d);
            let (tx, ty) = h.position(target);
            let x = modulo(m, range.wrapping_mul(2)).wrapping_sub(range).wrapping_add(tx);
            let y = modulo(m, range.wrapping_mul(2)).wrapping_sub(range).wrapping_add(ty);
            let room = room_arg(h, m.id);
            if let Some((_, x, y)) = h.free_coordinates_increment(room, x, y, 2, 0x805, 3) {
                // Skip the cast if the direction has no skill.
                let Some(&skill) = usize::try_from(direction).ok().and_then(|i| CATAPULT_SKILLS.get(i)) else { return };
                cast_skill(h, m, 4, skill, None, x, y);
                m.ai.arg2 = h.frame() as i32;
                return;
            }
            plan_next_ai_move(h, m, 0xF);
            return;
        }
        delay = m.stats.aip(1, d);
    }
    plan_next_ai_move(h, m, delay);
}
