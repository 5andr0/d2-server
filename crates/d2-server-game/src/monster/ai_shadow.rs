//! Shadow Warrior and Shadow Master initialization, skill selection and targeting.

use super::ai::{AiHost, AiMonster, AiParam, EVENT_AI_THINK, SkillField, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId, plan_next_ai_move};
use super::ai_act1::pct;
use super::ai_act3::{command_run_to_unit_direct, modulo};
use super::ai_move::{arg, cast_skill, command_run_away_from_unit, command_run_to_unit};
use super::ai_pet::pet_priority;
use super::ai_scan::{FAR, Scan, distance_between, flags_of, for_each, owner_unit, room_arg, unit_at};
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "InitializeShadowWarrior",
    "ThinkShadowWarrior",
    "InitializeShadowMaster",
    "ThinkShadowMaster",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "InitializeShadowWarrior" => shadow_warrior_init::<H>,
        "ThinkShadowWarrior" => shadow_warrior::<H>,
        "InitializeShadowMaster" => shadow_master_init::<H>,
        "ThinkShadowMaster" => shadow_master::<H>,
        _ => return None,
    })
}

const SKILL_ATTACK: i32 = 0;
const UNITFLAG_CANBEATTACKED: u32 = 4;
/// Baal's servants counted in the shadow scan, including sentries and the creeper.
const SERVANT_CLASSES: [i32; 6] = [410, 411, 412, 413, 415, 416];
const UNITSTAT_DAMAGERESIST: i32 = 36;
const UNITSTAT_MAGICRESIST: i32 = 37;
const UNITSTAT_FIRERESIST: i32 = 39;
const UNITSTAT_LIGHTRESIST: i32 = 41;
const UNITSTAT_COLDRESIST: i32 = 43;
const UNITSTAT_POISONRESIST: i32 = 45;

fn in_table<H: AiHost>(h: &H, skill: i32) -> bool {
    skill >= 0 && skill < h.skills_count()
}

fn aura_state<H: AiHost>(h: &H, skill: i32) -> i32 {
    i32::from(h.skill_aura(skill).map_or(0, |a| a.0))
}

fn aura_target_state<H: AiHost>(h: &H, skill: i32) -> i32 {
    i32::from(h.skill_aura(skill).map_or(0, |a| a.1))
}

fn has_state<H: AiHost>(h: &H, unit: UnitId, state: i32) -> bool {
    h.unit_state(unit, state as u32)
}

/// Reject skills that summon the target's class or a pet type the owner already has.
pub(super) fn can_summon_pet_type<H: AiHost>(h: &mut H, owner: Option<UnitId>, target: Option<UnitId>, skill: i32) -> bool {
    if !in_table(h, skill) {
        return false;
    }
    let summon = h.skill_txt(skill, SkillField::Summon);
    if summon == 0 {
        return true;
    }
    let existing = target.map_or(-1, |t| h.unit_class(t));
    if summon == i32::from(existing as u16) {
        return false;
    }
    let pet_type = h.skill_txt(skill, SkillField::PetType);
    if let Some(o) = owner
        && pet_type >= 0
        && pet_type < h.pet_types_count()
    {
        let guid = target.map_or(-1, |t| h.unit_guid(t) as i32);
        return h.call(B::GetOwnersPetType, &[o as i32, guid]) != pet_type;
    }
    true
}

/// Check the conditions for using a shadow skill.
fn validate_skill_conditions<H: AiHost>(h: &mut H, unit: UnitId, target: UnitId, skill: i32, p: &AiParam) -> bool {
    if !in_table(h, skill) || !can_summon_pet_type(h, Some(unit), Some(target), skill) {
        return false;
    }
    let ai_type = h.skill_txt(skill, SkillField::AiType);
    let buff = ai_type == 4 || ai_type == 13;
    if p.engaged != buff {
        return false;
    }
    let state = aura_state(h, skill);
    if ai_type == 1 && state > 0 && has_state(h, target, state) {
        return false;
    }
    if p.target.is_none() && matches!(ai_type, 2 | 4 | 5 | 11 | 12 | 13) {
        return false;
    }
    let target_state = aura_target_state(h, skill);
    let aura_free = ai_type != 2
        || ((state <= 0 || !has_state(h, target, state))
            && (target_state <= 0 || p.target.is_none_or(|t| !has_state(h, t, target_state))));
    if !aura_free {
        return false;
    }
    if h.skill_txt(skill, SkillField::Flags0) & 4 == 0 || state <= 0 || !has_state(h, target, state) {
        return true;
    }
    let list = h.call(B::GetStatsByState, &[target as i32, state]);
    list == 0 || h.call(B::StatListGetBaseStatValue, &[list, h.skill_txt(skill, SkillField::AuraStat0), 0]) < 3
}

/// Mana-weighted cast roll for one of the owner's skills.
fn should_cast_skill<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    owner: UnitId,
    handle: i32,
    skill: i32,
    p: &AiParam,
) -> bool {
    if handle == 0 {
        return false;
    }
    if h.call(B::SkillsGetCharClassFromSkillId, &[skill]) != h.unit_class(owner) {
        return false;
    }
    if !validate_skill_conditions(h, owner, m.id, skill, p) {
        return false;
    }
    let level = h.call(B::GetSkillLevel, &[m.id as i32, handle, 1]);
    if skill == 0 {
        return true;
    }
    let cost = h.call(B::SkillsCalculateManaCostShifted, &[skill, level]);
    if modulo(m, 100) > 100 - cost.wrapping_mul(0xA0) / 100 {
        return false;
    }
    if m.ai.arg0 > h.frame() as i32 {
        return false;
    }
    let low = i32::from(m.stats.aip[7][1]);
    let low = if low > 1 { low.min(0x80) } else { 1 };
    let high = i32::from(m.stats.aip[7][2]);
    let high = if high > 1 { if high > 0xFF { 0x100 } else { high } } else { 1 };
    if m.ai.arg1 < low || m.ai.arg1 > high.wrapping_mul(0x20) {
        m.ai.arg1 = low;
    }
    let roll = modulo(m, m.ai.arg1);
    let chance = modulo(m, 100);
    if roll > chance {
        return false;
    }
    let budget = 0x140i32.wrapping_sub(m.ai.arg2).wrapping_mul(cost) / m.ai.arg2.wrapping_add(100);
    m.ai.arg1 = m.ai.arg1.wrapping_add(budget);
    true
}

/// Level at which the shadow learns an owner's skill.
fn skill_aura_range<H: AiHost>(h: &mut H, m: &AiMonster, owner: UnitId, handle: i32) -> i32 {
    let level = h.call(B::GetSkillLevel, &[owner as i32, handle, 1]);
    (m.ai.arg2 / 3 + level / 2).max(1)
}

/// Effective skill level for the shadow.
fn effective_skill_level<H: AiHost>(h: &mut H, owner: UnitId, base: i32, skill: i32) -> i32 {
    let handle = h.call(B::GetSkillByIdAndOwner, &[owner as i32, skill, -1]);
    let level = if handle != 0 { h.call(B::GetSkillLevel, &[owner as i32, handle, 0]) } else { 1 };
    (level / 2 + base / 2).clamp(1, 0x18)
}

/// Set the next cast frame to the current frame plus one third of the delay and 18 frames.
fn schedule_after_cast<H: AiHost>(h: &mut H, m: &mut AiMonster, handle: i32, skill: i32) {
    // The delay calculation needs a valid skill row.
    let delay = h.skill_txt(skill, SkillField::Delay);
    let level = h.call(B::GetSkillLevel, &[m.id as i32, handle, 1]).max(1);
    let calc = h.call(B::D2GetSkillCalc, &[m.id as i32, delay, skill, level]);
    m.ai.arg0 = (calc / 3).wrapping_add(0x12).wrapping_add(h.frame() as i32);
}

/// Read the Shadow Warrior's level from its owner's skill.
fn shadow_warrior_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg2 = 1;
    let Some(owner) = owner_unit(h, m, m.id) else { return };
    let handle = h.call(B::SkillsGetSkillByEnum, &[owner as i32, i32::from(m.stats.aip[7][0])]);
    if handle == 0 {
        return;
    }
    m.ai.arg2 = h.call(B::GetSkillLevel, &[owner as i32, handle, 1]);
}

/// Mirror the owner's left and right skills.
fn shadow_warrior<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let mut target = p.target;
    let engaged = p.engaged;
    h.remove_timers(m.id, EVENT_AI_THINK);
    let Some(owner) = owner_unit(h, m, m.id) else {
        plan_next_ai_move(h, m, 100);
        return;
    };
    let limit = i32::from(m.stats.aip[7][2]);
    let limit = if limit > 1 { limit.min(0x100) } else { 1 };
    m.ai.arg1 = m.ai.arg1.wrapping_add(-1 - m.stats.aip(3, d));
    if m.ai.arg1 < 0 || m.ai.arg1 > limit.wrapping_mul(0x40) {
        m.ai.arg1 = 0;
    }
    let to_owner = h.call(B::GetCollisionDistance, &[me, owner as i32]);
    if p.distance > m.stats.aip(0, d) || to_owner > m.stats.aip(1, d) {
        target = None;
    }
    if pet_priority(h, m, target, owner, engaged, false, 6) != 0 {
        return;
    }
    if let Some(t) = target
        && shadow_warrior_attack(h, m, owner, t, p)
    {
        return;
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Try the Shadow Warrior's skills. Failure falls through to the idle plan.
fn shadow_warrior_attack<H: AiHost>(h: &mut H, m: &mut AiMonster, owner: UnitId, target: UnitId, p: &AiParam) -> bool {
    let d = h.difficulty();
    let me = m.id as i32;
    let engaged = p.engaged;
    let right = h.call(B::GetRightSkill, &[owner as i32]);
    let left = h.call(B::GetLeftSkill, &[owner as i32]);
    if right == 0 || left == 0 {
        return false;
    }
    let right_id = h.call(B::GetSkillId, &[right]);
    let left_id = h.call(B::GetSkillId, &[left]);
    let right_level = skill_aura_range(h, m, owner, right);
    let left_level = skill_aura_range(h, m, owner, left);
    h.call(B::AddSkill, &[me, right_id, right_level, 0, 0xB59]);
    h.call(B::AddSkill, &[me, left_id, left_level, 0, 0xB5A]);
    let right = h.call(B::GetSkillByIdAndOwner, &[me, right_id, -1]);
    let left = h.call(B::GetSkillByIdAndOwner, &[me, left_id, -1]);
    if right == 0 || left == 0 {
        return false;
    }
    let mut skill = if modulo(m, 2) != 0 { left } else { right };
    let mut skill_id = h.call(B::GetSkillId, &[skill]);
    let turns = m.ai.arg2.max(1);
    let chance = m.stats.aip(2, d).wrapping_sub(turns.wrapping_mul(2));
    let chance = if chance > 5 { chance.min(100) } else { 5 };
    if engaged && modulo(m, 100) < chance {
        skill = h.call(B::GetSkillByIdAndOwner, &[me, SKILL_ATTACK, -1]);
        skill_id = SKILL_ATTACK;
    }
    if !should_cast_skill(h, m, owner, skill, skill_id, p) {
        skill = if skill != left { left } else { right };
        let other_id = h.call(B::GetSkillId, &[skill]);
        if !should_cast_skill(h, m, owner, skill, other_id, p) {
            skill = h.call(B::GetSkillByIdAndOwner, &[me, SKILL_ATTACK, -1]);
            if skill == 0 {
                h.call(B::AddSkill, &[me, SKILL_ATTACK, 1, 0, 0xB81]);
                skill = h.call(B::GetSkillByIdAndOwner, &[me, SKILL_ATTACK, -1]);
            }
        }
    }
    if skill == 0 {
        return false;
    }
    let cast_id = h.call(B::GetSkillId, &[skill]);
    if h.call(B::SkillsGetSkillWeaponClass, &[me, skill]) == 1 && !engaged {
        command_run_to_unit_direct(h, m, Some(target));
        return true;
    }
    let skill_mode = h.call(B::SkillGetMode, &[skill]) as u8;
    cast_skill(h, m, skill_mode, cast_id, Some(target), 0, 0);
    schedule_after_cast(h, m, skill, cast_id);
    true
}

/// The shadow's owner when it is a player.
fn player_owner<H: AiHost>(h: &mut H, m: &AiMonster) -> Option<UnitId> {
    owner_unit(h, m, m.id).filter(|&o| h.unit_type(o) == UNIT_PLAYER)
}

/// Save the owner's Shadow Master level in argument 2 and select Attack on the left.
fn shadow_master_setup<H: AiHost>(h: &mut H, m: &mut AiMonster, owner: UnitId) {
    let me = m.id as i32;
    let handle = h.call(B::SkillsGetSkillByEnum, &[owner as i32, i32::from(m.stats.aip[7][0])]);
    if handle != 0 {
        m.ai.arg2 = h.call(B::GetSkillLevel, &[owner as i32, handle, 1]);
    }
    if h.call(B::GetSkillByIdAndOwner, &[me, SKILL_ATTACK, -1]) == 0 {
        h.call(B::AddSkill, &[me, SKILL_ATTACK, 1, 0, 0xBEE]);
    }
    h.call(B::SelectSkillLeft, &[me, SKILL_ATTACK, -1]);
    h.call(B::SelectSkillRight, &[me, 0, -1]);
}

/// Copy the owner's class skills to the Shadow Master.
fn shadow_master_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id as i32;
    m.ai.arg0 = 0;
    m.ai.arg1 = 0;
    m.ai.arg2 = 1;
    let Some(owner) = player_owner(h, m) else { return };
    shadow_master_setup(h, m, owner);
    let base = m.ai.arg2;
    let o = owner as i32;
    let class = h.call(B::GetClassId, &[o]);
    let mut count = h.call(B::AmountOfSkillsByClassId, &[class]);
    let mut index = 0;
    while index < count {
        let class = h.call(B::GetClassId, &[o]);
        let skill = h.call(B::SkillsGetClassSkillByIndex, &[class, index]);
        if can_summon_pet_type(h, Some(owner), Some(m.id), skill) {
            h.call(B::GetSkillByIdAndOwner, &[me, skill, -1]);
            let level = effective_skill_level(h, owner, base, skill);
            h.call(B::AddSkill, &[me, skill, level, 0, 0xBFD]);
        }
        index += 1;
        let class = h.call(B::GetClassId, &[o]);
        count = h.call(B::AmountOfSkillsByClassId, &[class]);
    }
}

/// Check whether a corpse can be resurrected.
fn is_valid_resurrection_target<H: AiHost>(h: &mut H, unit: UnitId, other: Option<UnitId>) -> bool {
    let Some(o) = other else { return false };
    if o == unit || h.unit_type(o) != UNIT_MONSTER || h.is_dead(o) {
        return false;
    }
    let Some(stats) = h.monster_stats(h.unit_class(o)) else { return false };
    if stats.flags[1] & 1 != 0 || stats.flags[1] & 0x80 == 0 {
        return false;
    }
    h.unit_is_marked_boss(o)
        || h.call(B::MonstersCheckMonStatFlag0xcBit7, &[o as i32]) != 0
        || h.check_monster_type(o, 0xE)
}

/// Check for an active state in the same group.
fn has_conflicting_state<H: AiHost>(h: &H, unit: UnitId, state: i32) -> bool {
    let count = h.states_count();
    if state < 0 || state >= count {
        return false;
    }
    let group = h.state_group(state);
    if group == 0 {
        return false;
    }
    let mut found = false;
    for other in 0..count {
        if other != state && h.state_group(other) == group && has_state(h, unit, other) {
            found = true;
        }
    }
    found
}

/// Cast one of the shadow's skills on a target.
fn cast_skill_on_target<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    owner: Option<UnitId>,
    skill: i32,
    in_melee: bool,
    target: Option<UnitId>,
    x: i32,
    y: i32,
) -> bool {
    if let Some(t) = target
        && (Some(t) == owner || t == m.id)
    {
        return false;
    }
    let me = m.id as i32;
    let handle = h.call(B::GetSkillByIdAndOwner, &[me, skill, -1]);
    if handle == 0 {
        return false;
    }
    if let Some(t) = target {
        if flags_of(h, m, t) & UNITFLAG_CANBEATTACKED == 0 {
            return false;
        }
        let room = room_arg(h, m.id);
        if h.call(B::RoomIsRoomInTown, &[room]) != 0 {
            return false;
        }
    }
    if h.call(B::SkillsGetSkillWeaponClass, &[me, handle]) == 1 && !in_melee {
        return command_run_to_unit(h, m, target, 4) != 0;
    }
    let skill_mode = h.call(B::SkillGetMode, &[handle]) as u8;
    cast_skill(h, m, skill_mode, skill, target, x, y)
}

// Shadow Master target scan slots.
const S_OWNER: usize = 0;
const S_NEAREST: usize = 1;
const S_NEAREST_DIST: usize = 2;
const S_CLOSE: usize = 3;
const S_OWNER_NEAREST: usize = 4;
const S_OWNER_NEAREST_DIST: usize = 5;
const S_OWNER_CLOSE: usize = 6;
const S_IN_RANGE: usize = 7;
const S_MINIONS: usize = 8;
const S_RESURRECT: usize = 9;

/// Evaluate a candidate for the Shadow Master.
fn shadow_scan<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let me = m.id as i32;
    let o = other as i32;
    if other == m.id || h.call(B::CheckForModeZeroDeath, &[o]) != 0 {
        return None;
    }
    if h.unit_type(other) == UNIT_MONSTER && h.call(B::IsAllyOf, &[me, o]) != 0 {
        let base = h.call(B::TableMonStatsGetBaseId, &[o]);
        let base = if base < 0 || base >= h.monstats_count() { -1 } else { base };
        if SERVANT_CLASSES.contains(&base) {
            w[S_MINIONS] = w[S_MINIONS].wrapping_add(1);
            return None;
        }
    }
    if flags_of(h, m, other) & UNITFLAG_CANBEATTACKED == 0 || h.call(B::UnitsCheckIfCanAttackTarget, &[me, o]) == 0 {
        return None;
    }
    if let Some(owner) = unit_at(w[S_OWNER]) {
        let d = distance_between(h, owner, other);
        if d <= 0x64 {
            w[S_OWNER_CLOSE] = w[S_OWNER_CLOSE].wrapping_add(1);
        }
        if d < w[S_OWNER_NEAREST_DIST] {
            w[S_OWNER_NEAREST] = o;
            w[S_OWNER_NEAREST_DIST] = d;
        }
    }
    let d = distance_between(h, m.id, other);
    if d > 0x400 {
        return None;
    }
    w[S_IN_RANGE] = w[S_IN_RANGE].wrapping_add(1);
    if d <= 0x64 {
        w[S_CLOSE] = w[S_CLOSE].wrapping_add(1);
    }
    if d < w[S_NEAREST_DIST] {
        w[S_NEAREST] = o;
        w[S_NEAREST_DIST] = d;
    }
    if is_valid_resurrection_target(h, m.id, Some(other)) {
        w[S_RESURRECT] = o;
    }
    None
}

/// Skills in the shadow's list order.
fn skill_list<H: AiHost>(h: &mut H, m: &AiMonster) -> Vec<i32> {
    let mut out = Vec::new();
    let mut skill = h.call(B::GetFirstSkill, &[m.id as i32]);
    while skill != 0 {
        out.push(skill);
        skill = h.call(B::GetNext, &[skill]);
    }
    out
}

/// Without a target, try a missing aura (AI type 1) or left-hand skill (type 6). Return true if a
/// command was issued.
fn shadow_master_buffs<H: AiHost>(h: &mut H, m: &mut AiMonster, in_combat: bool) -> bool {
    let me = m.id as i32;
    for skill in skill_list(h, m) {
        let id = h.call(B::GetSkillId, &[skill]);
        if !in_table(h, id) {
            continue;
        }
        match h.skill_txt(id, SkillField::AiType) {
            1 => {
                let state = aura_state(h, id);
                if state <= 0 || has_state(h, m.id, state) {
                    continue;
                }
                if has_conflicting_state(h, m.id, state) && modulo(m, 100) >= 4 {
                    continue;
                }
                if pct(m) >= 60 {
                    continue;
                }
                let handle = h.call(B::GetSkillByIdAndOwner, &[me, id, -1]);
                if handle == 0 {
                    continue;
                }
                let commanded = if h.call(B::SkillsGetSkillWeaponClass, &[me, handle]) == 1 && !in_combat {
                    command_run_to_unit(h, m, None, 4) != 0
                } else {
                    let skill_mode = h.call(B::SkillGetMode, &[handle]) as u8;
                    cast_skill(h, m, skill_mode, id, None, 0, 0)
                };
                if commanded {
                    return true;
                }
            }
            6 => {
                if h.call(B::GetLeftSkill, &[me]) == 0 && pct(m) < 20 {
                    h.call(B::SelectSkillLeft, &[me, id, -1]);
                }
            }
            _ => {}
        }
    }
    false
}

/// One skill and target considered by the Shadow Master.
struct Candidate {
    skill: i32,
    score: i32,
    target: Option<UnitId>,
}

/// Follow the owner, maintain buffs and score candidate skills against available targets.
fn shadow_master<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let mut target = p.target;
    let in_combat = p.engaged;
    if !h.has_skill_list(m.id) {
        plan_next_ai_move(h, m, 100);
        return;
    }
    let owner = owner_unit(h, m, m.id);
    h.remove_timers(m.id, EVENT_AI_THINK);
    if let Some(o) = owner {
        let leash = i32::from(m.stats.aip[1][2]);
        if distance_between(h, m.id, o) > leash.wrapping_mul(leash) && pet_priority(h, m, None, o, in_combat, false, 6) != 0 {
            return;
        }
    }
    if m.ai.arg0 > 0 {
        if let Some(current) = unit_at(h.call(B::GetTargetEx, &[me])) {
            target = Some(current);
        }
        if target.is_none() {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
        } else {
            m.ai.arg0 -= 1;
            let skill = m.ai.arg1;
            if cast_skill_on_target(h, m, owner, skill, in_combat, target, 0, 0) {
                return;
            }
        }
    }
    if p.distance > i32::from(m.stats.aip[1][1]) {
        target = None;
    }
    if target.is_none() && shadow_master_buffs(h, m, in_combat) {
        return;
    }
    let mut owner_target = None;
    if let Some(o) = owner {
        if let Some(t) = unit_at(h.call(B::GetTargetEx, &[o as i32])) {
            if h.call(B::CheckForModeZeroDeath, &[t as i32]) == 0
                && h.call(B::UnitsCheckIfCanAttackTarget, &[me, t as i32]) != 0
            {
                target = Some(t);
                owner_target = Some(t);
            }
        }
        if distance_between(h, m.id, o) <= 144 && pet_priority(h, m, target, o, in_combat, false, 6) != 0 {
            return;
        }
    }
    let Some(mut target) = target else {
        plan_next_ai_move(h, m, 25);
        return;
    };
    let turns = m.ai.arg2.max(1);
    let chance = m.stats.aip(2, d).wrapping_sub(turns.wrapping_mul(2)).clamp(5, 100);
    if in_combat
        && modulo(m, 100) < chance
        && cast_skill_on_target(h, m, owner, SKILL_ATTACK, in_combat, Some(target), 0, 0)
    {
        return;
    }
    let mut w: Scan = [0; 10];
    w[S_OWNER] = arg(owner);
    w[S_NEAREST_DIST] = FAR;
    w[S_OWNER_NEAREST_DIST] = FAR;
    for_each(h, m, &mut w, Some(shadow_scan::<H>), 1);
    let owner_nearest = unit_at(w[S_OWNER_NEAREST]);
    if !in_combat {
        if let Some(t) = owner_target {
            target = t;
        } else if let Some(t) = owner_nearest {
            target = t;
        } else if let Some(r) = unit_at(w[S_RESURRECT])
            && distance_between(h, m.id, r) < 1024
        {
            target = r;
        }
        if !is_valid_resurrection_target(h, m.id, Some(target))
            && let Some(to) = owner_unit(h, m, target)
            && h.call(B::CheckForModeZeroDeath, &[to as i32]) == 0
            && distance_between(h, m.id, to) < 1024
        {
            target = to;
        }
    }
    let life = h.call(B::GetCurrentLifePercentage, &[me]);
    let to_target = distance_between(h, m.id, target);
    let progressive = m.stats.aip[0][2] > 0 && h.call(B::StatesHasPgsvFlagState, &[me]) != 0;
    let line_of_sight = !h.collision_blocks(m.id, target, 4);
    let (minions, in_range, close) = (w[S_MINIONS], w[S_IN_RANGE], w[S_CLOSE]);
    let (nearest_dist, owner_close) = (w[S_NEAREST_DIST], w[S_OWNER_CLOSE]);
    if close > 3 && modulo(m, 32) < 2 * close {
        if let Some(o) = owner
            && distance_between(h, m.id, o) > 36
        {
            command_run_to_unit_direct(h, m, Some(o));
            return;
        }
        if command_run_away_from_unit(h, m, target, 8, true) != 0 {
            return;
        }
    }
    let mut aura_bonus = 0i32;
    let mut candidates = vec![Candidate { skill: SKILL_ATTACK, score: 0, target: Some(target) }];
    let range = i32::from(m.stats.aip[1][0]);
    let aip0 = [i32::from(m.stats.aip[0][0]), i32::from(m.stats.aip[0][1]), i32::from(m.stats.aip[0][2])];
    for skill in skill_list(h, m) {
        let id = h.call(B::GetSkillId, &[skill]);
        let level = h.call(B::GetSkillLevel, &[me, skill, 1]);
        if !in_table(h, id) {
            continue;
        }
        let mut skill_target = Some(target);
        let mut score = 0i32;
        let mut base = h
            .skill_txt(id, SkillField::AiBonus)
            .wrapping_add(h.skill_txt(id, SkillField::ReqLevel) / 4)
            .wrapping_add(level);
        let resist_stat = match h.skill_txt(id, SkillField::EType) {
            0 => Some(UNITSTAT_DAMAGERESIST),
            1 => Some(UNITSTAT_FIRERESIST),
            2 => Some(UNITSTAT_LIGHTRESIST),
            4 | 12 => Some(UNITSTAT_COLDRESIST),
            5 => Some(UNITSTAT_POISONRESIST),
            3 => Some(UNITSTAT_MAGICRESIST),
            _ => None,
        };
        let resist = resist_stat.map_or(0, |s| h.call(B::StatsGetCurrentStat, &[target as i32, s, 0]));
        base = base.wrapping_add(resist / -10);
        let state = aura_state(h, id);
        match h.skill_txt(id, SkillField::AiType) {
            1 => {
                if state <= 0 || has_state(h, m.id, state) {
                    if nearest_dist <= 25 {
                        base -= 6;
                    }
                    base += if has_conflicting_state(h, m.id, state) { -10 } else { 10 };
                    score = base.wrapping_add(modulo(m, range));
                    skill_target = Some(m.id);
                }
            }
            2 => {
                let target_state = aura_target_state(h, id);
                if (state <= 0 || !has_state(h, m.id, state)) && (target_state <= 0 || !has_state(h, target, target_state)) {
                    if nearest_dist <= 25 {
                        base -= 10;
                    }
                    score = base.wrapping_add(modulo(m, range));
                }
            }
            3 => {
                if minions > 5 {
                    base = base.wrapping_add(minions.wrapping_mul(-2));
                }
                if nearest_dist <= 25 {
                    base -= 7;
                }
                if in_range < 3 {
                    base -= 10;
                }
                score = base.wrapping_add(modulo(m, range)).wrapping_add(3 * (in_range - 3));
            }
            4 => 'case: {
                if to_target > aip0[0].wrapping_mul(aip0[0]) {
                    base -= 10;
                }
                base = base.wrapping_add(aip0[1]);
                if in_combat || to_target <= 25 {
                    base += 10;
                }
                if h.skill_txt(id, SkillField::Flags0) & 4 != 0 {
                    if let Some(value) = aura_stat_value(h, m.id, id, state) {
                        aura_bonus = aura_bonus.wrapping_add(value);
                        if value >= 3 {
                            break 'case;
                        }
                    }
                    base = base.wrapping_add(aip0[2]);
                } else if aip0[2] > 0 && !progressive {
                    base -= 10;
                } else {
                    base = base.wrapping_add(aura_bonus.wrapping_mul(4)).wrapping_add(3);
                }
                score = base.wrapping_add(modulo(m, range));
            }
            5 | 11 => 'case: {
                if !line_of_sight || missile_out_of_range(h, id, to_target) {
                    break 'case;
                }
                if nearest_dist <= 25 {
                    base -= 5;
                }
                if to_target <= 25 {
                    base -= 5;
                }
                if progressive {
                    base -= 5;
                }
                score = base.wrapping_add(modulo(m, range));
                if h.skill_txt(id, SkillField::AiType) == 11 {
                    score = score.wrapping_add(3 * in_range);
                }
            }
            6 => {
                let threshold = if h.call(B::GetLeftSkill, &[me]) == 0 { 20 } else { 6 };
                if modulo(m, 100) < threshold {
                    h.call(B::SelectSkillLeft, &[me, id, -1]);
                }
            }
            7 => {
                score = base.wrapping_add(modulo(m, range));
                if life > 66 {
                    score = 0;
                } else {
                    skill_target = None;
                    if owner.is_none() {
                        modulo(m, 40);
                        modulo(m, 40);
                    }
                    score += 10;
                    if life < 45 {
                        score += 10;
                    }
                }
            }
            8 => {
                score = base.wrapping_add(modulo(m, range));
                if life > 66 {
                    score = 0;
                } else {
                    skill_target = Some(m.id);
                    score = score.wrapping_mul(2);
                    if life < 45 {
                        score = score.wrapping_mul(2);
                    }
                }
            }
            12 => 'case: {
                if h.unit_type(target) == UNIT_MONSTER
                    && h.monster_drain(target, d).is_none_or(|drain| drain < 25)
                {
                    break 'case;
                }
                if to_target > aip0[0].wrapping_mul(aip0[0]) {
                    base -= 10;
                }
                base = base.wrapping_add(aip0[1]);
                if in_combat || to_target <= 25 {
                    base += 10;
                }
                if h.skill_txt(id, SkillField::Flags0) & 4 != 0
                    && let Some(value) = aura_stat_value(h, m.id, id, state)
                {
                    aura_bonus = aura_bonus.wrapping_add(value);
                    if value >= 3 {
                        break 'case;
                    }
                }
                score = base.wrapping_add(modulo(m, range));
                if life < 75 {
                    score += 8;
                }
                if life < 50 {
                    score += 12;
                }
            }
            13 => 'case: {
                base = base.wrapping_add(aip0[1]);
                if aip0[2] > 0 && !progressive {
                    base -= 5;
                } else {
                    base = base.wrapping_add(aura_bonus);
                }
                if (life < 50 || close > 3)
                    && let Some(n) = owner_nearest
                    && owner_close < 4
                    && distance_between(h, m.id, n) > 25
                {
                    base += 20;
                    skill_target = Some(n);
                } else {
                    if to_target < 25 {
                        break 'case;
                    }
                    if to_target > 324 {
                        base += 10;
                    }
                }
                score = base.wrapping_add(modulo(m, range));
            }
            _ => {}
        }
        // Keep candidates that improve on the last score.
        if score > candidates.last().map_or(0, |c| c.score) {
            candidates.push(Candidate { skill: id, score, target: skill_target });
        }
    }
    while let Some(c) = candidates.pop() {
        if m.seed.draw() & 3 == 0 {
            continue;
        }
        let in_melee = h.call(B::IsInMeleeRange, &[me, arg(c.target), 0]) != 0;
        if cast_skill_on_target(h, m, owner, c.skill, in_melee, c.target, 0, 0) {
            if in_table(h, c.skill) && h.skill_row(c.skill).is_some_and(|(_, func)| func == 0x13) {
                m.ai.arg1 = c.skill;
                m.ai.arg0 = 25;
            }
            return;
        }
    }
    let in_melee = h.call(B::IsInMeleeRange, &[me, target as i32, 0]) != 0;
    if cast_skill_on_target(h, m, owner, SKILL_ATTACK, in_melee, Some(target), 0, 0) {
        return;
    }
    plan_next_ai_move(h, m, 15);
}

/// Read the aura stat from the active state's base stats.
fn aura_stat_value<H: AiHost>(h: &mut H, unit: UnitId, skill: i32, state: i32) -> Option<i32> {
    if state <= 0 || !has_state(h, unit, state) {
        return None;
    }
    let list = h.call(B::GetStatsByState, &[unit as i32, state]);
    if list == 0 {
        return None;
    }
    Some(h.call(B::StatListGetBaseStatValue, &[list, h.skill_txt(skill, SkillField::AuraStat0), 0]))
}

/// The missile-range check of aitypes 5 and 11: a skill without a first server
/// missile whose second one cannot reach the target.
fn missile_out_of_range<H: AiHost>(h: &H, skill: i32, to_target: i32) -> bool {
    if h.skill_txt(skill, SkillField::SrvMissile0) >= 0 {
        return false;
    }
    let missile = i32::from(h.skill_srv_missile(skill, 1));
    if missile < 0 {
        return false;
    }
    h.missile_range(missile).is_some_and(|range| {
        let r = range.wrapping_sub(1);
        to_target >= r.wrapping_mul(r)
    })
}
