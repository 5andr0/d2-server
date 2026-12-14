//! Act V vendors, minion resets, taunts, frozen horrors, reanimated hordes, succubi and terror
//! behavior.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId, change_mode_and_target,
    command_walk_to_unit, get_distance, get_target_with_wander, is_monster_attacking, mode, plan_next_ai_move,
    set_path_overrides, walk_random_offset,
};
use super::ai_act1::pct;
use super::ai_act3::{life_pct, modulo};
use super::ai_move::{
    cast_skill, command_run_away_from_unit, command_skill_at_position, command_walk_to_distance,
    command_walk_to_unit_path13, restart_ai_think, set_combat_state_and_approach, walk_to_unit,
    walk_towards_unit_offset,
};
use super::ai_scan::{find_target_and_distance, owner_unit, room_arg, unit_at};
use super::ai_special::attach_correct_ai_function;
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkVendor",
    "ThinkMinionReset",
    "ThinkSpecialTaunt",
    "ThinkFrozenHorror",
    "ThinkReanimatedHorde",
    "ThinkSuccubus",
    "ThinkSuccubusWitch",
    "ThinkMinion",
    "ThinkSpecialTerror",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkVendor" => vendor::<H>,
        "ThinkMinionReset" => minion_reset::<H>,
        "ThinkSpecialTaunt" => special_taunt::<H>,
        "ThinkFrozenHorror" => frozen_horror::<H>,
        "ThinkReanimatedHorde" => reanimated_horde::<H>,
        "ThinkSuccubus" => succubus::<H>,
        "ThinkSuccubusWitch" => succubus_witch::<H>,
        "ThinkMinion" => minion::<H>,
        "ThinkSpecialTerror" => special_terror::<H>,
        _ => return None,
    })
}

const STATE_INFERNO: u32 = 12;
const STATE_TERROR: u32 = 56;
const UNITFLAG_TARGETABLE: u32 = 2;
const UNITFLAG_CANBEATTACKED: u32 = 4;
const UNITFLAG_ISVALIDTARGET: u32 = 8;
/// MonStats interaction flag at 0x0C.
const MONSTATS_INTERACT: usize = 9;

fn uid(u: Option<UnitId>) -> i32 {
    u.map_or(0, |u| u as i32)
}

fn cast_slot<H: AiHost>(h: &mut H, m: &mut AiMonster, i: usize, target: Option<UnitId>) -> bool {
    let (skill, skill_mode) = (i32::from(m.stats.skills[i]), m.stats.sk_mode[i]);
    cast_skill(h, m, skill_mode, skill, target, 0, 0)
}

/// Try the vendor's first skill on a 20 percent roll.
fn vendor<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if pct(m) < 0x14 {
        command_skill_at_position(h, m, mode::SKILL1, 0, 0);
        return;
    }
    plan_next_ai_move(h, m, 0x1E);
}

/// Checks whether a minion still in the owner's list is marked dead.
pub(super) fn any_dead_minion<H: AiHost>(h: &mut H, m: &AiMonster) -> bool {
    let Some(owner) = owner_unit(h, m, m.id) else { return false };
    if h.unit_type(owner) != UNIT_MONSTER {
        return false;
    }
    let mut dead = false;
    for guid in h.minion_guids(owner) {
        if let Some(minion) = h.find_unit(UNIT_MONSTER, guid)
            && h.call(B::CheckIfMonsterIsDead, &[minion as i32]) != 0
        {
            dead = true;
        }
    }
    dead
}

/// Reset minion commands and restore the active handler when appropriate.
fn minion_reset<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let me = m.id as i32;
    if h.ai_cmd(m.id).is_some_and(|c| c[0] == 8) {
        h.call(B::FreeAiOfMinions, &[me]);
        attach_correct_ai_function(h, m, 0);
    } else {
        let dead = any_dead_minion(h, m);
        if is_monster_attacking(h, m) || dead || p.distance < 0x14 {
            h.call(B::CreateMinion, &[me, 8]);
            h.call(B::FreeAiOfMinions, &[me]);
            attach_correct_ai_function(h, m, 0);
        }
    }
    plan_next_ai_move(h, m, 10);
}

/// Pursue the taunter outside town and strike within melee reach.
fn special_taunt<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id as i32;
    if let Some(taunter) = unit_at(h.call(B::GetTargetEx, &[me])) {
        let room = room_arg(h, taunter);
        if h.call(B::RoomIsRoomInTown, &[room]) == 0 {
            if m.ai.arg0 == 0 {
                m.ai.arg0 = 1;
                command_walk_to_unit_path13(h, m, Some(taunter), 7);
                return;
            }
            if h.in_melee_range(m.id, taunter) {
                change_mode_and_target(h, m, mode::ATTACK1, Some(taunter));
                return;
            }
            let mut wander = AiParam::default();
            let target = get_target_with_wander(h, m, &mut wander);
            if target.is_some() && wander.engaged {
                m.ai.arg0 = 0;
                change_mode_and_target(h, m, mode::ATTACK1, target);
                return;
            }
            m.ai.arg0 = 1;
            h.call(B::SetTargetUnitForDynamicUnit, &[me, taunter as i32]);
            command_walk_to_unit_path13(h, m, Some(taunter), 7);
            return;
        }
    }
    attach_correct_ai_function(h, m, 0);
    restart_ai_think(h, m, 1);
}

/// Check the frozen horror's skill level and state before attacking.
fn frozen_horror<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let me = m.id as i32;
    let d = h.difficulty();
    let skill = i32::from(m.stats.skills[0]);
    let mut level = 0;
    if skill >= 0 {
        let handle = h.call(B::SkillsGetSkillByEnum, &[me, skill]);
        if handle != 0 {
            level = h.call(B::GetSkillLevel, &[me, handle, 1]);
        }
    }
    if skill >= 0 && p.distance < level.max(0) && pct(m) < m.stats.aip(2, d) && !h.unit_state(m.id, STATE_INFERNO) {
        cast_slot(h, m, 0, p.target);
        return;
    }
    if h.unit_state(m.id, STATE_INFERNO) {
        h.call(B::SetState, &[me, STATE_INFERNO as i32, 0]);
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
    } else if pct(m) < m.stats.aip(1, d) {
        walk_to_unit(h, m, p.target);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}

/// A clear line to the target or either flanking tile allows a hit.
pub(super) fn test_if_monster_can_hit_target<H: AiHost>(h: &mut H, unit: UnitId, target: Option<UnitId>) -> bool {
    let Some(target) = target else { return false };
    let blocked = |h: &mut H, (x, y): (i32, i32)| h.call(B::TestCollisionByCoordinates, &[unit as i32, x, y, 0x805]) != 0;
    hit_test_points(h, unit, target).into_iter().any(|point| !blocked(h, point))
}

/// Test the target first, then the two tiles perpendicular to the line of approach.
pub(super) fn hit_test_points<H: AiHost>(h: &H, unit: UnitId, target: UnitId) -> [(i32, i32); 3] {
    const OFFSET_BY_DISTANCE: [i32; 25] = [2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4];
    let distance = get_distance(h, unit, target);
    let mut offset = if distance >= 0x19 { 3 } else { OFFSET_BY_DISTANCE[distance as usize] };
    let (tx, ty) = h.position(target);
    let (ux, uy) = h.position(unit);
    let along_x = ux.wrapping_sub(tx);
    let along_y = uy.wrapping_sub(ty);
    let off_y = match along_x {
        v if v < 0 => offset.wrapping_neg(),
        v if v > 0 => offset,
        _ => 0,
    };
    let off_x = if along_y < 0 {
        offset = offset.wrapping_neg();
        offset
    } else if along_y < 1 {
        along_y
    } else {
        offset
    };
    [(tx, ty), (tx.wrapping_sub(off_x), ty.wrapping_add(off_y)), (tx.wrapping_add(off_x), ty.wrapping_sub(off_y))]
}

/// Restore targeting and check line of attack before advancing or casting.
fn reanimated_horde<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    // Self-resurrection clears the live bits even if the acting copy still has them.
    // Restore both at handler entry, before an attack or skill can change mode.
    const TARGET_FLAGS: u32 = UNITFLAG_ISVALIDTARGET | UNITFLAG_CANBEATTACKED | UNITFLAG_TARGETABLE;
    m.flags |= TARGET_FLAGS;
    let flags = h.unit_flags(m.id);
    if flags & TARGET_FLAGS != TARGET_FLAGS {
        h.set_unit_flags(m.id, flags | TARGET_FLAGS);
    }
    let d = h.difficulty();
    let target = p.target;
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    if m.stats.skills[1] >= 0
        && test_if_monster_can_hit_target(h, m.id, target)
        && p.distance < m.stats.aip(2, d)
        && p.distance > 5
        && modulo(m, 100) < m.stats.aip(3, d)
    {
        cast_slot(h, m, 1, target);
        return;
    }
    if pct(m) < m.stats.aip(4, d) {
        command_walk_to_unit(h, m, target, 0);
        return;
    }
    if pct(m) < m.stats.aip(5, d) {
        command_walk_to_distance(h, m, target.unwrap_or_default(), 4, 0);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(6, d));
}

/// The succubus skill choice on a target that is not seduced: 0 on a healthy
/// target, 1 when hurt, 2 on a target with more life than mana (or not a
/// player), 3 on a player. Returns true when a cast was issued.
fn succubus_skills<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>) -> bool {
    let d = h.difficulty();
    let t = uid(target);
    if m.stats.skills[0] > 0 && life_pct(h, t) >= m.stats.aip(6, d) {
        cast_slot(h, m, 0, target);
        return true;
    }
    if m.stats.skills[1] > 0 && life_pct(h, m.id as i32) <= m.stats.aip(7, d) {
        cast_slot(h, m, 1, target);
        return true;
    }
    if m.stats.skills[2] > 0 {
        let life = h.call(B::StatListGetMaxLifeFromUnit, &[t]);
        let mana = h.call(B::StatListGetMaxManaFromUnit, &[t]);
        if life > mana || target.is_none_or(|t| h.unit_type(t) != UNIT_PLAYER) {
            cast_slot(h, m, 2, target);
            return true;
        }
    }
    if m.stats.skills[3] > 0 && target.is_some_and(|t| h.unit_type(t) == UNIT_PLAYER) {
        cast_slot(h, m, 3, target);
        return true;
    }
    false
}

/// Check seduction before choosing the succubus's skill.
fn succubus<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let seduced = h.call(B::GetStatsByFlags, &[uid(target), 0x20]) != 0;
    if !seduced && p.distance < m.stats.aip(3, d) && pct(m) < m.stats.aip(2, d) && succubus_skills(h, m, target) {
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(4, d));
        return;
    }
    if m.stats.skills[4] > 0 && m.stats.aip(7, d) > 0 {
        let (ranged, _, _) = find_target_and_distance(h, m, false);
        if ranged.is_some() && modulo(m, 100) < m.stats.aip(7, d) {
            cast_slot(h, m, 4, ranged);
            return;
        }
    }
    if pct(m) < m.stats.aip(1, d) {
        command_walk_to_unit(h, m, target, 0);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(5, d));
}

/// Use target distance and seduction to select a skill or reposition.
fn succubus_witch<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let mut distance = p.distance;
    if let Some(t) = target
        && h.call(B::GetStatsByFlags, &[t as i32, 0x20]) == 0
        && distance < m.stats.aip(3, d)
        && pct(m) < m.stats.aip(2, d)
        && succubus_skills(h, m, target)
    {
        return;
    }
    let reach = m.stats.aip(3, d) as u8;
    if p.engaged {
        if pct(m) >= m.stats.aip(2, d) || walk_towards_unit_offset(h, m, target, reach, true) == 0 {
            if pct(m) < m.stats.aip(0, d) {
                change_mode_and_target(h, m, mode::ATTACK1, target);
                return;
            }
            plan_next_ai_move(h, m, m.stats.aip(5, d));
        }
        return;
    }
    if m.stats.skills[4] >= 0 && m.stats.aip(7, d) > 0 && pct(m) < m.stats.aip(4, d) {
        let (ranged, dist, _) = find_target_and_distance(h, m, false);
        distance = dist;
        if ranged.is_some() && modulo(m, 100) < m.stats.aip(7, d) {
            cast_slot(h, m, 4, ranged);
            return;
        }
    }
    if distance < m.stats.aip(3, d) && pct(m) < m.stats.aip(2, d) && walk_towards_unit_offset(h, m, target, reach, true) != 0
    {
        return;
    }
    if m.stats.skills[4] < 0 {
        let (ranged, _, _) = find_target_and_distance(h, m, false);
        if ranged.is_some() && pct(m) < m.stats.aip(4, d) {
            change_mode_and_target(h, m, mode::SKILL2, ranged);
            return;
        }
    }
    if pct(m) < m.stats.aip(1, d) {
        command_walk_to_unit(h, m, target, 0);
        return;
    }
    if pct(m) >= 0x32 || set_combat_state_and_approach(h, m, target, 6, true) == 0 {
        plan_next_ai_move(h, m, m.stats.aip(5, d));
    }
}

/// Chase the unit in attack command 1 until it expires, then discard the command.
fn minion<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let mut engaged = p.engaged;
    let mut target = p.target;
    let mut commanded = false;
    if let Some(cmd) = h.ai_cmd(m.id) {
        let ordered = if cmd[0] == 1 && cmd[3] > h.frame() as i32 {
            h.find_unit(cmd[1] as u32, cmd[2] as u32).filter(|&u| !h.is_dead(u))
        } else {
            None
        };
        match ordered {
            Some(unit) => {
                commanded = true;
                if target != Some(unit) {
                    target = Some(unit);
                    h.call(B::GetCollisionDistance, &[m.id as i32, unit as i32]);
                    engaged = h.in_melee_range(m.id, unit);
                }
            }
            None => h.free_ai(m.id),
        }
    }
    if engaged {
        if !commanded && pct(m) >= m.stats.aip(0, d) {
            plan_next_ai_move(h, m, m.stats.aip(1, d));
            return;
        }
        let attack = if pct(m) < m.stats.aip(1, d) { mode::ATTACK2 } else { mode::ATTACK1 };
        change_mode_and_target(h, m, attack, target);
        return;
    }
    if !commanded && pct(m) >= m.stats.aip(2, d) {
        plan_next_ai_move(h, m, m.stats.aip(3, d));
        return;
    }
    command_walk_to_unit(h, m, target, 0);
}

/// Restore normal decisions when terror ends and otherwise move away.
fn special_terror<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let me = m.id as i32;
    if !h.unit_state(m.id, STATE_TERROR) {
        attach_correct_ai_function(h, m, 0);
        restart_ai_think(h, m, 1);
        return;
    }
    let flee_range = if m.ai.arg0 == 0 { 0x1E } else { m.ai.arg0 };
    if p.distance > flee_range {
        plan_next_ai_move(h, m, 10);
        return;
    }
    let velocity = i32::from(m.stats.velocity);
    let mut run_bonus = if velocity > 0 { i32::from(m.stats.run) * 100 / velocity } else { 0 };
    run_bonus = if run_bonus < 100 { 0 } else { (run_bonus - 100).min(0x78) };
    let target = p.target;
    let flee = target.unwrap_or_default();
    let runs = m.stats.mdt_flag(0xF);
    if m.ai.arg2 == 0 {
        m.ai.arg2 = 1;
        h.call(B::AiClearSwitchAiTargetParams, &[me]);
        h.remove_timers(m.id, EVENT_AI_THINK);
        set_path_overrides(h, m, 2, run_bonus, 0);
        if runs {
            command_run_away_from_unit(h, m, flee, 0x1E, false);
        } else {
            walk_towards_unit_offset(h, m, target, 0x1E, false);
        }
        return;
    }
    if p.engaged && !m.stats.flag(MONSTATS_INTERACT) && m.stats.mdt_flag(4) {
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    set_path_overrides(h, m, 2, run_bonus, 0);
    let moved = if runs {
        command_run_away_from_unit(h, m, flee, 0x1E, true)
    } else {
        walk_towards_unit_offset(h, m, target, 0x1E, true)
    };
    if moved == 0 {
        walk_random_offset(h, m, 6);
    }
}
