//! Act III monster and quest decisions.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, ModeChange, NO_OWNER, Think, UnitId, change_mode_and_target,
    command_walk_to_unit, init_mode_change, is_monster_attacking, mode, plan_next_ai_move, set_path_overrides,
    start_monster_move, walk_random_offset, walk_random_offset_around_unit,
};
use super::ai_act1::{UNITFLAG_NOTC, can_spawn_monster_at, pct};
use super::ai_act2::{cast_slot, clear_collision_and_reset_path, distance_to_coords, shrink_collision_size};
use super::ai_move::{
    cast_skill, command_run_away_from_unit, command_skill_at_position, command_skill_in_place, command_skill_sequence,
    command_walk_to_distance, command_walk_to_unit_min_step, command_walk_to_unit_path13, restart_ai_think,
    set_combat_state_and_approach, validate_skill_at_position, walk_to_coords, walk_towards_unit_offset,
};
use super::ai_scan::{
    FAR, Scan, can_attack, distance_between, find_target_and_distance, flags_of, for_each, owner_unit, room_arg, unit_at,
};
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &["ThinkMosquito", "ThinkArach", "ThinkThornHulk",
    "ThinkVampire", "ThinkBatDemon", "ThinkFetish",
    "ThinkWillOWisp",
    "ThinkZakarumZealot",
    "ThinkZakarumPriest",
    "ThinkMephisto",
    "ThinkFrogDemon",
    "ThinkFetishShaman",
    "ThinkMosquitoNest",
    "ThinkHighPriest",
    "ThinkDarkWanderer",
    "ThinkFetishBlowgun",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkMosquito" => mosquito::<H>,
        "ThinkArach" => arach::<H>,
        "ThinkThornHulk" => thorn_hulk::<H>,
        "ThinkVampire" => vampire::<H>,
        "ThinkBatDemon" => bat_demon::<H>,
        "ThinkFetish" => fetish::<H>,
        "ThinkWillOWisp" => will_o_wisp::<H>,
        "ThinkZakarumZealot" => zakarum_zealot::<H>,
        "ThinkZakarumPriest" => zakarum_priest::<H>,
        "ThinkMephisto" => mephisto::<H>,
        "ThinkFrogDemon" => frog_demon::<H>,
        "ThinkFetishShaman" => fetish_shaman::<H>,
        "ThinkMosquitoNest" => mosquito_nest::<H>,
        "ThinkHighPriest" => high_priest::<H>,
        "ThinkDarkWanderer" => dark_wanderer::<H>,
        "ThinkFetishBlowgun" => fetish_blowgun::<H>,
        _ => return None,
    })
}

const STATE_SPIDERLAY: i32 = 22;
const SRV_DO_SPIDER_LAY: i32 = 23;
const UNITSTAT_HPREGEN: i32 = 74;
/// Animation end event.
const TIMER_ENDANIM: i32 = 1;

/// Draws a seed value modulo `n`.
pub(super) fn modulo(m: &mut AiMonster, n: i32) -> i32 {
    m.seed.draw_below(n) as i32
}

pub(super) fn life_pct<H: AiHost>(h: &mut H, unit: i32) -> i32 {
    h.call(B::GetCurrentLifePercentage, &[unit])
}

/// Choose a skill or strike in melee and adjust the approach outside it.
fn mosquito<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) || m.ai.arg1 == 0 {
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(3, d) {
                cast_slot(h, m, 0, target);
                return;
            }
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if pct(m) > 0x14 {
            plan_next_ai_move(h, m, 0xF);
            return;
        }
        m.ai.arg0 = 2;
        m.ai.arg1 = 0;
    }
    match m.ai.arg0 {
        0 => {
            set_path_overrides(h, m, 0xD, 100, 0);
            command_walk_to_unit(h, m, target, 0);
        }
        1 => {
            set_path_overrides(h, m, 0, 0x32, 0);
            walk_random_offset(h, m, 4);
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            if m.ai.arg1 > m.stats.aip(4, d) {
                m.ai.arg0 = 0;
                m.ai.arg1 = 0;
            }
        }
        2 => {
            set_path_overrides(h, m, 2, 100, 0);
            walk_towards_unit_offset(h, m, target, 10, true);
            m.ai.arg0 = 1;
            m.ai.arg1 = 0;
        }
        _ => {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            plan_next_ai_move(h, m, 10);
        }
    }
}

/// Use remaining life and attack state to choose a strike or movement.
fn arach<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let life = life_pct(h, me);
    if m.ai.arg0 == 1 {
        m.ai.arg1 = 0;
        if life > 0x4B {
            m.ai.arg0 = 0;
            if pct(m) < m.stats.aip(2, d) {
                m.ai.arg0 = 2;
                command_walk_to_unit_path13(h, m, target, 0);
                return;
            }
            set_combat_state_and_approach(h, m, target, 6, false);
            return;
        }
        if p.engaged && m.stats.aip(0, d) > 0x19 && modulo(m, 100) < m.stats.aip(0, d) - 0x19 {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if p.distance >= m.stats.aip(3, d) && !is_monster_attacking(h, m) {
            m.ai.arg0 = 0;
            set_combat_state_and_approach(h, m, target, 0xC, false);
            return;
        }
        walk_towards_unit_offset(h, m, target, 4, false);
        return;
    }
    if p.engaged {
        m.ai.arg0 = 2;
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if life < m.stats.aip(4, d) {
            m.ai.arg0 = 1;
            let laying = h.state_granted_by(SRV_DO_SPIDER_LAY, STATE_SPIDERLAY as u32) && h.call(B::UnitGetUnitState, &[me, STATE_SPIDERLAY]) != 0;
            if m.stats.skills[0] >= 0 && !laying {
                cast_slot(h, m, 0, None);
                return;
            }
            walk_towards_unit_offset(h, m, target, 8, false);
            return;
        }
        if modulo(m, 100) < m.stats.aip(1, d) {
            set_combat_state_and_approach(h, m, target, 4, false);
            return;
        }
        plan_next_ai_move(h, m, 0xF);
        return;
    }
    if is_monster_attacking(h, m) || m.ai.arg1 == 1 {
        m.ai.arg1 = 1;
        command_walk_to_unit_path13(h, m, target, 0);
        return;
    }
    m.ai.arg2 = m.ai.arg2.wrapping_add(1);
    if m.ai.arg2 > 0x14 {
        m.ai.arg2 = 0;
    }
    m.ai.arg1 = 0;
    if m.ai.arg2 == 1 && modulo(m, 100) < m.stats.aip(2, d) {
        m.ai.arg1 = 1;
        command_walk_to_unit_path13(h, m, target, 0);
        return;
    }
    if modulo(m, 100) < 0x14 {
        walk_random_offset(h, m, 6);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// The Thorn Hulk volley: skill 0 in attack-2 mode, then wait for the animation end.
fn thorn_volley<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>) {
    let d = h.difficulty();
    let skill = i32::from(m.stats.skills[0]);
    super::ai_move::cast_skill(h, m, 5, skill, target, 0, 0);
    let end = h.call(B::EventGetTimerFrame, &[m.id as i32, TIMER_ENDANIM]);
    let frame = h.frame() as i32;
    if end > frame {
        restart_ai_think(h, m, m.stats.aip(4, d).wrapping_sub(frame).wrapping_add(end));
    }
}

/// Choose a volley or melee attack once the target is in range.
fn thorn_hulk<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if !p.engaged || target.is_none() {
        m.ai.arg0 = 0;
        command_walk_to_unit_path13(h, m, target, 7);
        return;
    }
    if m.ai.arg0 > 0 {
        thorn_volley(h, m, target);
        m.ai.arg0 -= 1;
        if m.ai.arg0 <= 0 {
            m.ai.arg1 = 3;
        }
        return;
    }
    if pct(m) < m.stats.aip(0, d) {
        if m.ai.arg1 <= 0 && modulo(m, 100) < m.stats.aip(3, d) {
            thorn_volley(h, m, target);
            m.ai.arg0 = m.stats.aip(5, d);
            return;
        }
        m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
        let attack = if modulo(m, 100) < m.stats.aip(1, d) { mode::ATTACK2 } else { mode::ATTACK1 };
        change_mode_and_target(h, m, attack, target);
        return;
    }
    if modulo(m, 100) < m.stats.aip(2, d) {
        set_combat_state_and_approach(h, m, target, 4, false);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// The vampire drain: skill 0 or skill 3 at `at`, half each.
fn vampire_drain<H: AiHost>(h: &mut H, m: &mut AiMonster, at: Option<UnitId>) {
    let slot = if modulo(m, 100) < 50 { 0 } else { 3 };
    cast_slot(h, m, slot, at);
}

/// Vampire skills 1 and 2 on the shared cooldown; true when one was cast.
fn vampire_bolt<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, flags: i32) -> bool {
    let d = h.difficulty();
    for (bit, slot) in [(2, 1), (4, 2)] {
        if flags & bit != 0 && m.ai.arg2 <= 0 && modulo(m, 100) < m.stats.aip(3, d) {
            cast_slot(h, m, slot, target);
            m.ai.arg2 = 11;
            return true;
        }
    }
    false
}

/// Use life and distance to choose a drain, another spell or an approach.
fn vampire<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let dist = p.distance;
    let flags = m.stats.aip(4, d);
    let drain = flags & 1 != 0;
    if m.ai.arg2 > 0 {
        m.ai.arg2 -= 1;
    }
    let (near, near_dist, _) = find_target_and_distance(h, m, false);
    if is_monster_attacking(h, m) {
        if m.ai.arg0 == 0 {
            m.ai.arg0 = 1;
        }
        if dist < 30 && dist > m.ai.arg1 {
            m.ai.arg1 = dist;
        }
        if p.engaged {
            if pct(m) <= 30 && drain {
                vampire_drain(h, m, target);
            } else {
                change_mode_and_target(h, m, mode::ATTACK1, target);
            }
            return;
        }
    }
    let life = life_pct(h, m.id as i32);
    if m.ai.arg0 == 2 {
        if life >= 75 {
            m.ai.arg0 = 1;
            command_walk_to_unit(h, m, target, 7);
            return;
        }
        if dist < 14 || dist <= m.ai.arg1 {
            let velocity = i32::from(m.stats.velocity);
            let bonus = if velocity > 0 { 100 * i32::from(m.stats.run) / velocity - 100 } else { 0 };
            set_path_overrides(h, m, 0, bonus.clamp(0, 120), 0);
            if walk_towards_unit_offset(h, m, target, 8, true) != 0 {
                return;
            }
        }
        if dist < m.stats.aip(2, d) && modulo(m, 100) < m.stats.aip(1, d) {
            if vampire_bolt(h, m, target, flags) {
                return;
            }
            if drain && near.is_some() && near_dist <= 20 {
                vampire_drain(h, m, near);
            } else {
                set_combat_state_and_approach(h, m, target, 4, false);
            }
            return;
        }
        plan_next_ai_move(h, m, 15);
        return;
    }
    if life < 33 {
        m.ai.arg0 = 2;
        if walk_towards_unit_offset(h, m, target, 8, false) != 0 {
            return;
        }
    }
    if p.engaged {
        m.ai.arg0 = 1;
        if pct(m) < m.stats.aip(0, d) {
            if !drain || near.is_none() || modulo(m, 100) > 30 {
                change_mode_and_target(h, m, mode::ATTACK1, target);
                return;
            }
            if near_dist <= 20 {
                vampire_drain(h, m, near);
                return;
            }
        }
        if modulo(m, 100) < 33 {
            set_combat_state_and_approach(h, m, target, 4, false);
        } else {
            plan_next_ai_move(h, m, 10);
        }
        return;
    }
    if dist < m.stats.aip(2, d) {
        m.ai.arg0 = 1;
        if modulo(m, 100) < m.stats.aip(1, d) {
            if vampire_bolt(h, m, target, flags) {
                return;
            }
            if drain && near.is_some() && near_dist <= 20 {
                if modulo(m, 100) < 75 {
                    vampire_drain(h, m, near);
                } else {
                    set_combat_state_and_approach(h, m, target, 4, false);
                }
            } else {
                command_walk_to_unit(h, m, target, 7);
            }
            return;
        }
        if dist > 20 {
            command_walk_to_unit(h, m, target, 7);
            return;
        }
        if dist < 9 && modulo(m, 100) < 50 {
            walk_towards_unit_offset(h, m, target, 8, false);
            return;
        }
        if modulo(m, 100) < 50 {
            set_combat_state_and_approach(h, m, target, 4, false);
        } else {
            plan_next_ai_move(h, m, 10);
        }
        return;
    }
    if m.ai.arg0 == 1 {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    plan_next_ai_move(h, m, 15);
}

/// Update the bat's skill state and movement using health and attack checks.
fn bat_demon<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let dist = p.distance;
    let life = life_pct(h, me);
    match m.ai.arg0 {
        0 | 4 => {
            change_mode_and_target(h, m, mode::SKILL3, None);
            restart_ai_think(h, m, 8);
            m.ai.arg0 = 1;
            m.ai.arg1 = 0;
            let regen = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_HPREGEN, 0]);
            if regen != 0 {
                m.ai.arg2 = m.stats.aip(4, d).wrapping_mul(regen) / 8;
                h.call(B::StatListSetUnitStat, &[me, UNITSTAT_HPREGEN, regen.wrapping_add(m.ai.arg2), 0]);
                return;
            }
            m.ai.arg2 = 0;
        }
        1 => {
            if m.ai.arg1 > 1
                && (p.engaged || dist < 7 || is_monster_attacking(h, m) || (dist < 0xE && life > 0x32))
            {
                if m.ai.arg2 != 0 {
                    let regen = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_HPREGEN, 0]);
                    h.call(B::StatListSetUnitStat, &[me, UNITSTAT_HPREGEN, regen.wrapping_sub(m.ai.arg2), 0]);
                }
                change_mode_and_target(h, m, mode::SKILL2, None);
                restart_ai_think(h, m, 6);
                m.ai.arg0 = 3;
                return;
            }
            change_mode_and_target(h, m, mode::SKILL4, None);
            restart_ai_think(h, m, if m.ai.arg1 == 0 { 10 } else { 0xF });
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
        }
        2 => {
            if life < m.stats.aip(0, d) && walk_towards_unit_offset(h, m, target, 0xF, false) != 0 {
                m.ai.arg0 = 4;
                return;
            }
            if modulo(m, 100) < 0x21 {
                command_walk_to_unit(h, m, target, 0);
                m.ai.arg0 = 3;
                return;
            }
            if modulo(m, 100) < 0xF {
                walk_random_offset(h, m, 6);
                return;
            }
            plan_next_ai_move(h, m, 10);
        }
        3 => {
            if life < m.stats.aip(0, d) && walk_towards_unit_offset(h, m, target, 0xF, false) != 0 {
                m.ai.arg0 = 4;
                return;
            }
            if !p.engaged {
                command_walk_to_unit(h, m, target, 0);
                return;
            }
            if m.ai.arg1 > 0 {
                change_mode_and_target(h, m, mode::ATTACK2, target);
                m.ai.arg1 = 0;
                return;
            }
            if is_monster_attacking(h, m)
                && modulo(m, 100) < m.stats.aip(1, d)
                && walk_towards_unit_offset(h, m, target, 0xC, false) != 0
            {
                m.ai.arg0 = 2;
                return;
            }
            if modulo(m, 100) < m.stats.aip(2, d) {
                let attack = if modulo(m, 100) < m.stats.aip(3, d) { mode::ATTACK2 } else { mode::ATTACK1 };
                change_mode_and_target(h, m, attack, target);
                return;
            }
            plan_next_ai_move(h, m, 10);
        }
        _ => {
            if dist < 0xF {
                command_walk_to_unit(h, m, target, 0);
                m.ai.arg0 = 3;
                return;
            }
            m.ai.arg0 = 4;
            plan_next_ai_move(h, m, 0xF);
        }
    }
}

/// Follow a valid command before choosing an attack or movement.
fn fetish<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if let Some(cmd) = h.ai_cmd(m.id) {
        if (cmd[0] == 1 || cmd[0] == 0xE)
            && let Some(unit) = h.find_unit(cmd[2] as u32, cmd[1] as u32)
        {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            set_path_overrides(h, m, 0xD, 0x32, 0);
            command_walk_to_unit(h, m, Some(unit), 0);
            h.free_ai(m.id);
            return;
        }
        h.free_ai(m.id);
    }
    let target_life = life_pct(h, super::ai_move::arg(target));
    match m.ai.arg0 {
        0 => {
            if p.engaged {
                m.ai.arg1 = 0;
                m.ai.arg0 = 1;
                if pct(m) < m.stats.aip(0, d) {
                    change_mode_and_target(h, m, mode::ATTACK1, target);
                    return;
                }
                let delay = m.stats.aip(1, d);
                plan_next_ai_move(h, m, delay);
                return;
            }
        }
        1 => {
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            if m.ai.arg1 > m.stats.aip(2, d) && target_life > m.stats.aip(3, d) {
                m.ai.arg0 = 2;
                m.ai.arg1 = 0;
                set_path_overrides(h, m, 2, 0x32, 0);
                walk_towards_unit_offset(h, m, target, 0xE, true);
                return;
            }
            if p.engaged {
                if modulo(m, 100) < m.stats.aip(0, d) {
                    change_mode_and_target(h, m, mode::ATTACK1, target);
                    return;
                }
                let delay = m.stats.aip(1, d);
                plan_next_ai_move(h, m, delay);
                return;
            }
        }
        2 => {
            if p.distance > 0xC {
                m.ai.arg1 = m.ai.arg1.wrapping_add(1);
                if m.ai.arg1 > 1 {
                    m.ai.arg0 = 0;
                    m.ai.arg1 = 0;
                }
                if pct(m) < 0x14 {
                    set_combat_state_and_approach(h, m, target, 4, false);
                    return;
                }
                plan_next_ai_move(h, m, 10);
                return;
            }
            set_path_overrides(h, m, 2, 0x32, 0);
            if walk_towards_unit_offset(h, m, target, 0xE, true) != 0 {
                return;
            }
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            plan_next_ai_move(h, m, 10);
            return;
        }
        _ => {
            plan_next_ai_move(h, m, 10);
            return;
        }
    }
    set_path_overrides(h, m, 0xD, 0x32, 0);
    command_walk_to_unit(h, m, target, 7);
}

const UNIT_PLAYER: u32 = super::ai::UNIT_PLAYER;
const UNIT_MONSTER: u32 = super::ai::UNIT_MONSTER;
const COLLIDE_MISSILE: i32 = 64;
const PLAYER_COLLISION_WW: i32 = 3073;
const ACT_III: i32 = 2;
const QUEST_BLACKENED_TEMPLE: i32 = 21;
const QUESTSTATE_COMPLETED: i32 = 0;
const STATE_INFERNO: i32 = 12;
const UNITSTAT_HITPOINTS: i32 = 6;
const MODE_DEAD: u32 = 12;
/// Base class accepted by the Will-o'-Wisp group search.
const WISP_BASE_ID: i32 = 0x76;

/// The run-speed path override shared by the Zealot and the Vampire.
pub(super) fn run_bonus(m: &AiMonster) -> i32 {
    let velocity = i32::from(m.stats.velocity);
    if velocity <= 0 {
        return 0;
    }
    (i32::from(m.stats.run) * 100 / velocity - 100).clamp(0, 0x78)
}

/// Returns the class if it indexes MonStats, otherwise -1.
pub(super) fn validate_class_id<H: AiHost>(h: &H, class: i32) -> i32 {
    if class < 0 || class >= h.monstats_count() { -1 } else { class }
}

pub(super) fn base_class<H: AiHost>(h: &mut H, unit: UnitId) -> i32 {
    let base = h.call(B::TableMonStatsGetBaseId, &[unit as i32]);
    validate_class_id(h, base)
}

/// Summoner or pack leader GUID and type from the monster's AI.
pub(super) fn owner_data<H: AiHost>(h: &mut H, unit: UnitId) -> (u32, u32) {
    // Behavior without an AI record is unresolved.
    h.monster_ai(unit).map_or((NO_OWNER, UNIT_MONSTER), |ai| (ai.owner_ex_guid, ai.owner_ex_type))
}

/// True when the line between the units is clear.
pub(super) fn collision_with_wall<H: AiHost>(h: &H, unit: UnitId, other: Option<UnitId>) -> bool {
    !h.collision_blocks(unit, other.unwrap_or(0), 4)
}

/// Orders a direct run toward a unit.
pub(super) fn command_run_to_unit_direct<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>) {
    start_monster_move(h, m, target, mode::RUN, 0, 0, 1, 0);
}

fn run_away<H: AiHost>(h: &mut H, m: &mut AiMonster, from: Option<UnitId>, distance: u8) -> i32 {
    // No move is issued for a missing unit. This case is unresolved.
    from.map_or(0, |t| command_run_away_from_unit(h, m, t, distance, true))
}

/// Check the zealot's owner and quest state before selecting movement.
fn zakarum_zealot<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let bonus = run_bonus(m);
    let life = life_pct(h, me);
    if let Some(raw) = target {
        let mut unit = Some(raw);
        if h.unit_type(raw) == UNIT_MONSTER {
            let (guid, kind) = owner_data(h, raw);
            if kind == 0 {
                unit = h.find_unit(UNIT_PLAYER, guid);
            }
        }
        if let Some(player) = unit
            && h.unit_type(player) == UNIT_PLAYER
        {
            let room = room_arg(h, m.id);
            let level = h.call(B::RoomGetLevelIdFromRoom, &[room]);
            if h.call(B::GetActNoFromLevelNumber, &[level]) == ACT_III
                && h.call(B::GetQuestState, &[player as i32, QUEST_BLACKENED_TEMPLE, QUESTSTATE_COMPLETED]) != 0
            {
                set_path_overrides(h, m, 0, bonus, 0);
                if run_away(h, m, target, 8) != 0 {
                    return;
                }
                walk_random_offset(h, m, 6);
                return;
            }
        }
    }
    if is_monster_attacking(h, m) {
        if m.ai.arg1 == 0 && life < m.stats.aip(2, d) {
            m.ai.arg0 = 0;
            set_path_overrides(h, m, 0, bonus, 0);
            if run_away(h, m, target, 8) != 0 {
                return;
            }
            m.ai.arg1 = 5;
        }
        let (x, y) = h.position(m.id);
        let room = room_arg(h, m.id);
        if h.call(B::CheckCollisionBlockPlayerMissile, &[room, x, y, COLLIDE_MISSILE]) != 0 {
            if p.engaged {
                set_combat_state_and_approach(h, m, target, 4, false);
            } else {
                command_walk_to_unit(h, m, target, 7);
            }
            return;
        }
    }
    if m.ai.arg1 != 0 {
        m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
    }
    if p.engaged {
        if m.ai.arg0 != 0 && pct(m) >= m.stats.aip(0, d) {
            m.ai.arg0 = 0;
            if modulo(m, 100) < 0x50 {
                plan_next_ai_move(h, m, 10);
            } else {
                set_combat_state_and_approach(h, m, target, 4, false);
            }
            return;
        }
        m.ai.arg0 = 1;
        let attack = if pct(m) < m.stats.aip(1, d) { mode::ATTACK2 } else { mode::ATTACK1 };
        change_mode_and_target(h, m, attack, target);
        return;
    }
    m.ai.arg0 = 0;
    if pct(m) < m.stats.aip(3, d) {
        set_path_overrides(h, m, 0, bonus, 0);
        command_run_to_unit_direct(h, m, target);
        return;
    }
    command_walk_to_unit(h, m, target, 7);
}

/// Wounded ally scan slots hold the ally, count, life threshold and squared radius.
fn wounded_ally<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let me = m.id as i32;
    let o = other as i32;
    if other == m.id
        || h.unit_type(other) != UNIT_MONSTER
        || h.call(B::IsAllyOf, &[me, o]) == 0
        || h.call(B::StatsGetAlignment, &[o]) == 2
        || h.call(B::CheckIfMonsterIsDead, &[o]) != 0
    {
        return None;
    }
    let base = base_class(h, other);
    if base == 0xEB || base == 0xEE {
        let dist = distance_between(h, m.id, other);
        if dist <= w[3] {
            let life = life_pct(h, o);
            if life <= 0x3C {
                if w[2] <= 0 {
                    w[2] = FAR;
                }
                w[1] = w[1].wrapping_add(1);
                if life < w[2] {
                    w[0] = o;
                }
            }
        }
    }
    None
}

/// Scan for wounded allies while managing the priest's attack cooldowns.
fn zakarum_priest<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let life = life_pct(h, me);
    if p.engaged || is_monster_attacking(h, m) {
        if m.stats.skills[2] >= 0 && life < 0x21 && h.frame() > m.ai.arg0 as u32 {
            let frame = h.frame() as i32;
            m.ai.arg0 = frame.wrapping_add(m.stats.aip(4, d).wrapping_mul(4));
            let (sx, sy) = h.position(m.id);
            // Missing targets use position zero. This case is unresolved.
            let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
            let shift = if p.engaged { 2 } else { 0 };
            let tx = tx.wrapping_add(tx.wrapping_sub(sx).wrapping_shl(shift));
            let ty = ty.wrapping_add(ty.wrapping_sub(sy).wrapping_shl(shift));
            let skill = i32::from(m.stats.skills[2]);
            if validate_skill_at_position(h, m, skill, None, tx, ty) {
                let skill_mode = m.stats.sk_mode[2];
                cast_skill(h, m, skill_mode, skill, None, tx, ty);
                return;
            }
        }
        if p.engaged && pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
    }
    let mut w: Scan = [0; 10];
    w[2] = FAR;
    let radius = m.stats.aip(5, d);
    w[3] = radius.wrapping_mul(radius);
    for_each(h, m, &mut w, Some(wounded_ally::<H>), 1);
    if m.stats.skills[0] >= 0 && w[0] != 0 && pct(m) < 0x19 {
        cast_slot(h, m, 0, unit_at(w[0]));
        return;
    }
    let frame = h.frame();
    if collision_with_wall(h, m.id, target) {
        if pct(m) < m.stats.aip(3, d) {
            if m.stats.skills[3] >= 0 && frame > m.ai.arg1 as u32 && modulo(m, 100) < m.stats.aip(1, d) {
                cast_slot(h, m, 3, target);
                m.ai.arg1 = m.stats.aip(4, d).wrapping_add(frame as i32);
                return;
            }
            if m.stats.skills[1] >= 0 && frame > m.ai.arg2 as u32 && modulo(m, 100) < m.stats.aip(2, d) {
                cast_slot(h, m, 1, target);
                m.ai.arg2 = (frame as i32).wrapping_add(0x14);
                return;
            }
        }
    } else if pct(m) < m.stats.aip(0, d)
        && m.stats.skills[3] >= 0
        && frame > m.ai.arg1 as u32
        && modulo(m, 100) < m.stats.aip(1, d)
    {
        cast_slot(h, m, 3, target);
        m.ai.arg1 = m.stats.aip(4, d).wrapping_add(frame as i32);
        return;
    }
    if pct(m) < 0x1E {
        set_combat_state_and_approach(h, m, target, 4, false);
        return;
    }
    plan_next_ai_move(h, m, 0x14);
}

/// Mephisto tracks the nearest unit and distance, close count, weakest unit and life, nearest
/// player candidate and distance, and total count.
fn mephisto_target_info<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let o = other as i32;
    if other == m.id
        || h.call(B::CheckForModeZeroDeath, &[o]) != 0
        || flags_of(h, m, other) & 4 == 0
        || !can_attack(h, m.id, other)
    {
        return None;
    }
    let dist = distance_between(h, m.id, other);
    if dist > 0x400 {
        return None;
    }
    w[7] = w[7].wrapping_add(1);
    if dist <= 0xE1 {
        w[2] = w[2].wrapping_add(1);
    }
    if dist < w[1] {
        w[0] = o;
        w[1] = dist;
    }
    let hp = h.call(B::StatsGetCurrentStat, &[o, UNITSTAT_HITPOINTS, 0]) >> 8;
    if hp < w[4] {
        w[3] = o;
        w[4] = hp;
    }
    // Test the scanning unit here. Mephisto is never a player.
    if dist < w[6] && h.unit_type(m.id) == UNIT_PLAYER {
        w[5] = o;
        w[6] = dist;
    }
    None
}

/// Chooses an alternate target for Mephisto.
fn mephisto_alternate_target<H: AiHost>(h: &mut H, m: &mut AiMonster, fallback: Option<UnitId>) -> Option<UnitId> {
    let d = h.difficulty();
    let mut w: Scan = [0; 10];
    w[1] = FAR;
    w[4] = FAR;
    w[6] = FAR;
    for_each(h, m, &mut w, Some(mephisto_target_info::<H>), 1);
    if w[3] != 0 && pct(m) < m.stats.aip(1, d) {
        return unit_at(w[3]);
    }
    if w[5] != 0 && pct(m) < m.stats.aip(2, d) {
        // This roll also selects the weakest unit.
        return unit_at(w[3]);
    }
    fallback
}

/// Mephisto state 2: the skill rotation. Returns the next state.
fn mephisto_cast<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam, mut state: i32, injury: i32) -> i32 {
    let d = h.difficulty();
    let dist = p.distance;
    m.ai.arg0 = m.ai.arg0.wrapping_sub(1);
    if m.ai.arg0 == 0 {
        state = 0;
    }
    if m.ai.arg1 == 0 {
        m.ai.arg1 = 2;
        if set_combat_state_and_approach(h, m, p.target, 3, true) == 0 {
            walk_random_offset(h, m, 12);
        }
        return state;
    }
    m.ai.arg1 = m.ai.arg1.wrapping_add(1);
    let target = mephisto_alternate_target(h, m, p.target);
    let count = m.stats.skills.iter().take_while(|s| **s >= 0).count() as i32;
    if count > 0 {
        let chance = 100 / count;
        let roll = pct(m);
        let blocked = d > 0 && target.is_some_and(|t| h.collision_blocks(m.id, t, 4));
        let slot = if d > 0 && (blocked || dist > 30) {
            5
        } else if dist < 15 && roll < chance && d > 0 {
            4
        } else if roll < 2 * chance {
            3
        } else if roll < 3 * chance {
            1
        } else {
            0
        };
        cast_slot(h, m, slot, target);
    } else {
        walk_random_offset(h, m, 6);
    }
    if pct(m) < 50 - injury {
        m.ai.arg1 = 0;
    }
    state
}

/// Choose Mephisto's next action from health, distance and rotation state.
pub(super) fn mephisto<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    let target = p.target;
    let life = life_pct(h, m.id as i32);
    let injury = ((100 - life) / 5).max(0);
    let mut state = m.ai.arg2;
    let mut idle = false;
    if p.engaged {
        if pct(m) > m.stats.aip(0, d) {
            state = 3;
        } else {
            state = 2;
            m.ai.arg0 = (m.seed.draw() % 3 + 3) as i32;
        }
    } else if dist > 20 {
        state = 4;
    } else if state == 0 {
        if life <= 20 && dist < 5 && pct(m) < 40 {
            state = 1;
        } else if pct(m) < injury + 50 {
            state = 2;
            m.ai.arg0 = (m.seed.draw() % 3 + 3) as i32;
        } else {
            idle = true;
        }
    }
    match if idle { -1 } else { state } {
        0 => {
            state = 4;
            plan_next_ai_move(h, m, 5);
        }
        1 => {
            state = 0;
            set_path_overrides(h, m, 0, 50, 0);
            if walk_towards_unit_offset(h, m, target, 8, true) == 0 {
                if p.engaged {
                    cast_slot(h, m, 2, target);
                } else {
                    state = mephisto_cast(h, m, p, state, injury);
                }
            }
        }
        2 => state = mephisto_cast(h, m, p, state, injury),
        3 => {
            state = 0;
            if modulo(m, 100) < injury + 80 {
                if modulo(m, 100) < 80 - injury {
                    change_mode_and_target(h, m, mode::ATTACK1, target);
                } else {
                    cast_slot(h, m, 2, target);
                }
            } else {
                set_path_overrides(h, m, 0, 50, 0);
                if set_combat_state_and_approach(h, m, target, 3, true) == 0 {
                    walk_random_offset(h, m, 12);
                }
            }
        }
        4 => {
            state = 0;
            set_path_overrides(h, m, 0, 50, 0);
            if walk_random_offset_around_unit(h, m, target, 6) == 0 {
                h.remove_timers(m.id, EVENT_AI_THINK);
                let walked = target.map_or(0, |t| command_walk_to_distance(h, m, t, 12, 6));
                if walked == 0 {
                    walk_random_offset(h, m, 12);
                }
            }
        }
        _ => {
            state = 0;
            if pct(m) < 65 {
                if pct(m) < 65 || dist > 5 {
                    set_combat_state_and_approach(h, m, target, 4, false);
                } else {
                    set_path_overrides(h, m, 0, 0, 4);
                    command_walk_to_unit(h, m, target, 7);
                }
            } else {
                plan_next_ai_move(h, m, 10);
            }
        }
    }
    m.ai.arg2 = state;
}

/// Change collision and targeting as the frog demon leaves or returns to the ground.
fn frog_demon<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    let target = p.target;
    if m.ai.arg2 == 0 {
        if m.stats.skills[0] >= 0 && dist > 0xC {
            cast_slot(h, m, 0, target);
            restart_ai_think(h, m, 8);
            m.ai.arg2 = 1;
            clear_collision_and_reset_path(h, m);
            return;
        }
        if m.stats.skills[1] < 0 || !shrink_collision_size(h, m) {
            let (x, y) = h.position(m.id);
            let room = room_arg(h, m.id);
            if h.call(B::CheckCollisionBlockPlayerMissile, &[room, x, y, PLAYER_COLLISION_WW]) == 0 {
                m.ai.arg2 = 2;
            }
            plan_next_ai_move(h, m, 0xC);
            return;
        }
    } else if m.ai.arg2 != 1 {
        if target.is_none() {
            restart_ai_think(h, m, 0x20);
            return;
        }
        if p.engaged {
            if modulo(m, 100) >= m.stats.aip(1, d) {
                if modulo(m, 100) < m.stats.aip(0, d) {
                    change_mode_and_target(h, m, mode::ATTACK1, target);
                    return;
                }
                if modulo(m, 100) < m.stats.aip(2, d) {
                    set_combat_state_and_approach(h, m, target, 3, false);
                    return;
                }
                restart_ai_think(h, m, m.stats.aip(6, d));
                return;
            }
        } else {
            if dist >= m.stats.aip(5, d) {
                if modulo(m, 100) < m.stats.aip(3, d) {
                    set_combat_state_and_approach(h, m, target, 3, false);
                } else {
                    command_walk_to_unit_min_step(h, m, target, 4);
                }
                return;
            }
            if modulo(m, 100) >= m.stats.aip(4, d) {
                if modulo(m, 100) < m.stats.aip(3, d) {
                    set_combat_state_and_approach(h, m, target, 4, false);
                    return;
                }
                restart_ai_think(h, m, m.stats.aip(6, d));
                return;
            }
        }
        change_mode_and_target(h, m, mode::ATTACK2, target);
        return;
    } else {
        let has_skill = m.stats.skills[1] >= 0;
        let stay = !has_skill
            || ((dist >= m.stats.aip(7, d) || !shrink_collision_size(h, m))
                && (!has_skill || dist >= 0x14 || m.ai.arg1 <= 0x40 || !shrink_collision_size(h, m)));
        if stay {
            clear_collision_and_reset_path(h, m);
            restart_ai_think(h, m, 0x18);
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            m.ai.arg2 = 1;
            return;
        }
    }
    let (skill, skill_mode) = (i32::from(m.stats.skills[1]), m.stats.sk_mode[1]);
    cast_skill(h, m, skill_mode, skill, Some(m.id), 0, 0);
    m.ai.arg2 = 2;
}

/// Check spawn timing and placement when a target is close enough.
fn mosquito_nest<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.distance <= m.stats.aip(1, d) {
        if m.ai.arg1 > m.stats.aip(0, d) {
            m.flags |= UNITFLAG_NOTC;
            command_skill_at_position(h, m, 0, 0, 0);
            return;
        }
        let frame = h.frame();
        if m.stats.skills[0] >= 0 && frame > m.ai.arg0 as u32 {
            let class = if h.monstats_count() <= 0x14E { -1 } else { 0x14E };
            let room = room_arg(h, m.id);
            let (x, y) = h.position(m.id);
            if can_spawn_monster_at(h, class, room, x, y, false) {
                m.ai.arg1 = m.ai.arg1.wrapping_add(1);
                m.ai.arg0 = m.stats.aip(2, d).wrapping_add(frame as i32);
                cast_slot(h, m, 0, p.target);
                return;
            }
        }
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Healing scan slots hold the target, lowest life and maximum distance.
fn allied_monster_to_heal<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let o = other as i32;
    if h.unit_type(other) == UNIT_MONSTER
        && h.call(B::CheckIfMonsterIsDead, &[o]) == 0
        && h.call(B::IsAllyOf, &[m.id as i32, o]) != 0
        && h.call(B::StatsGetAlignment, &[o]) == 0
        && distance_between(h, m.id, other) <= w[2]
    {
        let life = life_pct(h, o);
        if life <= 0x4B && life < w[1] {
            w[1] = life;
            w[0] = o;
        }
    }
    None
}

/// The High Priest's cast offsets (four diagonal directions).
const HIGH_PRIEST_OFFSETS: [i32; 8] = [-5, -5, 5, -5, 5, 5, -5, 5];

/// Choose healing or a ranged spell using ally health and missile range.
fn high_priest<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    let target = p.target;
    if m.ai.arg0 == 0 {
        if p.engaged {
            if pct(m) < m.stats.aip(0, d) {
                m.ai.arg0 = 1;
                change_mode_and_target(h, m, mode::ATTACK1, target);
                return;
            }
            walk_towards_unit_offset(h, m, target, 6, true);
            return;
        }
        let frame = h.frame();
        if m.stats.skills[1] >= 0 && frame > m.ai.arg1 as u32 && modulo(m, 100) < m.stats.aip(1, d) {
            let mut w: Scan = [0; 10];
            w[1] = 0x4B;
            w[2] = 0x9C4;
            for_each(h, m, &mut w, Some(allied_monster_to_heal::<H>), 1);
            if let Some(heal) = unit_at(w[0]) {
                m.ai.arg1 = m.stats.aip(2, d).wrapping_add(frame as i32);
                cast_slot(h, m, 1, Some(heal));
                return;
            }
        }
        if m.stats.skills[0] >= 0
            && frame > m.ai.arg1 as u32
            && dist < m.stats.aip(7, d)
            && modulo(m, 100) < m.stats.aip(3, d)
        {
            // Choose one of four offsets.
            let dir = (m.seed.draw() & 3) as usize;
            // Missing targets use position zero. This case is unresolved.
            let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
            let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
            let x = tx.wrapping_add(HIGH_PRIEST_OFFSETS[dir * 2]);
            let y = ty.wrapping_add(HIGH_PRIEST_OFFSETS[dir * 2 + 1]);
            cast_skill(h, m, skill_mode, skill, target, x, y);
            m.ai.arg1 = (frame as i32).wrapping_add(100);
            return;
        }
        // First skill missile.
        let missile = i32::from(m.stats.missiles[2]);
        if m.stats.aip(4, d) > 0
            && missile > 0
            && let Some(range) = h.missile_range(missile)
            && dist < range - 2
            && modulo(m, 100) < m.stats.aip(4, d)
        {
            change_mode_and_target(h, m, mode::SKILL1, target);
            return;
        }
        if pct(m) < 0x50 {
            if dist > m.stats.aip(7, d) {
                command_walk_to_unit_min_step(h, m, target, 6);
            } else {
                set_combat_state_and_approach(h, m, target, 3, false);
            }
            return;
        }
    }
    m.ai.arg0 = 1;
    if p.engaged {
        if pct(m) < m.stats.aip(6, d) {
            change_mode_and_target(h, m, mode::SKILL1, target);
            return;
        }
        if pct(m) < m.stats.aip(5, d) {
            walk_towards_unit_offset(h, m, target, 6, true);
            m.ai.arg0 = 0;
            return;
        }
        if modulo(m, 100) < 0x5A {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, 10);
        return;
    }
    if dist < 6 && pct(m) < m.stats.aip(6, d) {
        change_mode_and_target(h, m, mode::SKILL1, target);
        return;
    }
    if pct(m) < m.stats.aip(5, d) {
        m.ai.arg0 = 0;
        plan_next_ai_move(h, m, 10);
        return;
    }
    if pct(m) < 0x46 {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    walk_random_offset(h, m, 12);
}

/// Fetish scan slots hold the corpse and distance, squared radius, living unit and distance, living
/// count and search mode.
fn find_fetish<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let o = other as i32;
    if other == m.id || h.unit_type(other) != UNIT_MONSTER || flags_of(h, m, other) & 2 == 0 {
        return None;
    }
    if h.call(B::StatesHasUdeadFlagState, &[o]) != 0 {
        return None;
    }
    if w[6] == 0 && owner_unit(h, m, other) != Some(m.id) {
        return None;
    }
    let base = base_class(h, other);
    if !(base == 0x8D || (base == 0x18C && w[6] != 1)) {
        return None;
    }
    if h.call(B::StatsGetAlignment, &[o]) != 0 {
        return None;
    }
    if w[6] < 3 && h.call(B::CheckMonsterType, &[o, 0xC]) != 0 {
        return None;
    }
    let dist = distance_between(h, m.id, other);
    if dist > w[2] {
        return None;
    }
    if h.unit_mode(other) != MODE_DEAD {
        w[5] = w[5].wrapping_add(1);
        if dist < w[4] {
            w[3] = o;
            w[4] = dist;
        }
    } else if dist < w[1] {
        w[0] = o;
        w[1] = dist;
    }
    None
}

/// Scan nearby Fetishes and validate the cast position before using a skill.
fn fetish_shaman<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let skill0 = i32::from(m.stats.skills[0]);
    let mut level = 1;
    if skill0 >= 0 {
        let skill = h.call(B::GetSkillByIdAndOwner, &[me, skill0, -1]);
        if skill != 0 {
            let l = h.call(B::GetSkillLevel, &[me, skill, 1]);
            if l > 0 {
                level = l;
            }
        }
    }
    if skill0 >= 0 && p.distance < level && h.call(B::UnitGetUnitState, &[me, STATE_INFERNO]) == 0 {
        let guid = target.map_or(-1, |t| h.unit_guid(t) as i32);
        let kind = target.map_or(6, |t| h.unit_type(t) as i32);
        h.call(B::CreateMinion, &[me, 1, guid, kind]);
        cast_slot(h, m, 0, target);
        return;
    }
    if h.call(B::UnitGetUnitState, &[me, STATE_INFERNO]) != 0 {
        h.call(B::SetState, &[me, STATE_INFERNO, 0]);
    }
    let mut w: Scan = [0; 10];
    w[1] = FAR;
    let radius = m.stats.aip(4, d);
    w[2] = radius.wrapping_mul(radius);
    w[4] = FAR;
    w[6] = m.stats.aip(1, d);
    for_each(h, m, &mut w, Some(find_fetish::<H>), 1);
    let corpse = unit_at(w[0]);
    let skill2 = i32::from(m.stats.skills[2]);
    if let Some(unit) = corpse
        && pct(m) < m.stats.aip(0, d)
        && validate_skill_at_position(h, m, skill2, corpse, 0, 0)
    {
        h.call(B::CreateMinion, &[me, 0xE, h.unit_guid(unit) as i32, UNIT_MONSTER as i32]);
        if w[1] > m.stats.aip(2, d) {
            walk_random_offset_around_unit(h, m, corpse, 10);
            return;
        }
        command_skill_sequence(h, m, skill2, corpse, 0, 0);
        return;
    }
    if pct(m) < m.stats.aip(3, d) {
        set_combat_state_and_approach(h, m, target, 4, false);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Resolve a commanded target before choosing a shot or repositioning.
fn fetish_blowgun<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    let target = p.target;
    if let Some(cmd) = h.ai_cmd(m.id) {
        if cmd[0] == 1
            && let Some(unit) = h.find_unit(cmd[2] as u32, cmd[1] as u32)
        {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            change_mode_and_target(h, m, mode::ATTACK1, Some(unit));
            h.free_ai(m.id);
            return;
        }
        if cmd[0] == 0xE
            && let Some(unit) = h.find_unit(cmd[2] as u32, cmd[1] as u32)
        {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            set_path_overrides(h, m, 0xD, 0x32, 0);
            command_walk_to_unit(h, m, Some(unit), 0);
            h.free_ai(m.id);
            return;
        }
        h.free_ai(m.id);
    }
    let roll = if p.engaged {
        true
    } else {
        if dist > m.stats.aip(0, d) {
            set_path_overrides(h, m, 0, 0x32, 0);
            walk_random_offset_around_unit(h, m, target, 6);
            return;
        }
        dist < 6
    };
    if roll && pct(m) < m.stats.aip(1, d) {
        m.ai.arg0 = 2;
    }
    let (found, _, _) = find_target_and_distance(h, m, false);
    match m.ai.arg0 {
        0 => {
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            if m.ai.arg1 > (m.seed.draw() % 3 + 3) as i32 {
                m.ai.arg0 = 1;
                m.ai.arg1 = 0;
            }
            if found.is_some() {
                change_mode_and_target(h, m, mode::ATTACK1, found);
                return;
            }
            set_combat_state_and_approach(h, m, target, 4, false);
        }
        1 => {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            set_path_overrides(h, m, 0, 0x32, 0);
            if set_combat_state_and_approach(h, m, target, 6, true) == 0 {
                plan_next_ai_move(h, m, 10);
            }
        }
        2 => {
            if dist > 0xC {
                if modulo(m, 100) >= 0x14 || set_combat_state_and_approach(h, m, target, 4, true) == 0 {
                    m.ai.arg0 = 0;
                    m.ai.arg1 = 0;
                    plan_next_ai_move(h, m, 10);
                }
            } else {
                set_path_overrides(h, m, 2, 0x32, 0);
                if walk_towards_unit_offset(h, m, target, 0xE, true) == 0 {
                    change_mode_and_target(h, m, mode::ATTACK1, found);
                    m.ai.arg0 = 0;
                    m.ai.arg1 = 0;
                }
            }
        }
        _ => plan_next_ai_move(h, m, 10),
    }
}

/// Walk to the quest position and start the portal timer.
fn dark_wanderer<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let Some((x, y)) = h.dark_wanderer_spawn(m.id) else {
        plan_next_ai_move(h, m, 10);
        return;
    };
    if m.ai.arg0 == 0 {
        m.ai.arg0 = 1;
        m.ai.arg1 = 0;
        m.ai.arg2 = 0;
    }
    if p.target.is_none() {
        plan_next_ai_move(h, m, 10);
        return;
    }
    if p.distance >= 0x14 {
        plan_next_ai_move(h, m, 0x28);
        return;
    }
    match m.ai.arg0 {
        1 => {
            walk_to_coords(h, m, x, y);
            m.ai.arg0 = 2;
        }
        2 => {
            if (distance_to_coords(h, m.id, x, y) as u32) < 2 || m.ai.arg1 >= 3 {
                m.flags |= UNITFLAG_NOTC;
                command_skill_at_position(h, m, 0, 0, 0);
                h.call(B::Quest24StartDarkWandererPortalTimer, &[m.id as i32]);
                return;
            }
            m.ai.arg1 += 1;
            set_path_overrides(h, m, 1, 0, 0);
            walk_to_coords(h, m, x, y);
        }
        _ => plan_next_ai_move(h, m, 0x28),
    }
}

/// Tests whether a member of the wisp group is alive.
fn is_specific_monster_alive<H: AiHost>(h: &mut H, unit: UnitId) -> bool {
    if h.unit_type(unit) != UNIT_MONSTER || h.call(B::CheckIfMonsterIsDead, &[unit as i32]) != 0 {
        return false;
    }
    let base = h.call(B::TableMonStatsGetBaseId, &[unit as i32]);
    base >= 0 && base < h.monstats_count() && base == WISP_BASE_ID
}

/// Schedules another decision for any monster, using the local record for the current one.
fn plan_next_ai_move_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, unit: UnitId, frames: i32) {
    if unit == m.id {
        plan_next_ai_move(h, m, frames);
        return;
    }
    let frames = if frames == 0 { 1 } else { frames };
    if h.unit_mode(unit) != mode::NEUTRAL {
        let change = ModeChange { target: Some(unit), ..init_mode_change(mode::NEUTRAL) };
        h.transition_unit(unit, change, true);
    }
    h.remove_timers(unit, EVENT_AI_THINK);
    let frame = h.frame().wrapping_add(frames as u32);
    h.set_event(unit, EVENT_AI_THINK, frame);
}

/// Will-o'-Wisp formation slots around the target, per formation (arg0 - 6) and wisp (arg2 - 1).
const WISP_FORMATION_POS: [[[i32; 2]; 4]; 7] = [
    [[-10, -3], [1, -5], [6, 0], [4, 10]],
    [[-9, -2], [-6, -11], [-2, -5], [6, 1]],
    [[0, 13], [-12, 0], [7, 5], [-3, -11]],
    [[-15, -3], [-6, -3], [-4, -5], [-6, -13]],
    [[-12, -2], [-6, 2], [-5, 5], [1, 11]],
    [[-13, -6], [-8, -11], [-7, 0], [1, 8]],
    [[-5, -8], [-8, 1], [1, -6], [6, 9]],
];
const WISP_FORMATION_STRIKE: [[[i32; 2]; 4]; 7] = [
    [[1, -5], [6, 0], [4, 10], [-10, -3]],
    [[1, 8], [-9, -2], [-5, 4], [1, 8]],
    [[-12, 0], [7, 5], [-3, -11], [11, -2]],
    [[7, 9], [-15, -3], [-6, -13], [9, 7]],
    [[-5, -7], [-5, -7], [9, 0], [-12, -2]],
    [[-8, -11], [-2, -6], [-2, -6], [-13, -6]],
    [[-8, 1], [1, -6], [6, 9], [0, 0]],
];
/// The five-wisp circle (arg0 == 5).
const WISP_CIRCLE_POS: [[i32; 2]; 5] = [[-5, -5], [3, -5], [6, 3], [3, 6], [-5, 3]];
const WISP_CIRCLE_STRIKE: [[i32; 2]; 5] = [[6, 3], [3, 6], [-5, 3], [-5, -5], [3, -5]];

/// Out-of-range formation slots use no offset. This case is unresolved.
fn wisp_slot(table: &[[i32; 2]], i: i32) -> [i32; 2] {
    usize::try_from(i).ok().and_then(|i| table.get(i)).copied().unwrap_or([0, 0])
}

fn wisp_formation(table: &[[[i32; 2]; 4]; 7], f: i32, s: i32) -> [i32; 2] {
    usize::try_from(f).ok().and_then(|f| table.get(f)).map_or([0, 0], |row| wisp_slot(row, s))
}

/// One wisp's formation step: reach `pos`, then strike at `strike` on the 67-frame
/// beat. Returns true when the three strikes are done.
fn wisp_formation_step<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: Option<UnitId>,
    pos: [i32; 2],
    strike: [i32; 2],
    skip_beat: u32,
) -> bool {
    let frame = h.frame();
    // Missing targets use position zero. This case is unresolved.
    let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
    let (x, y) = (tx.wrapping_add(pos[0]), ty.wrapping_add(pos[1]));
    if distance_to_coords(h, m.id, x, y) as u32 > 3 {
        if modulo(m, 100) < 34 {
            walk_random_offset(h, m, 4);
            return false;
        }
        command_skill_in_place(h, m, x, y, 2);
        return false;
    }
    if frame % 67 != 0 {
        plan_next_ai_move(h, m, (67 - frame % 67) as i32);
        return false;
    }
    if m.ai.arg1 < 3 {
        if strike == [0, 0] {
            m.ai.arg1 += 1;
            plan_next_ai_move(h, m, (skip_beat - frame % skip_beat) as i32);
            return false;
        }
        command_skill_at_position(h, m, 7, tx.wrapping_add(strike[0]), ty.wrapping_add(strike[1]));
        m.ai.arg1 += 1;
        return false;
    }
    true
}

/// Gather living wisps and synchronize their formations and strikes.
fn will_o_wisp<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let frame = h.frame();
    if let Some(t) = target
        && frame > m.ai.arg2 as u32
        && distance_between(h, m.id, t) < 1024
        && m.ai.arg0 < 4
        && modulo(m, 1000) <= i32::from(d) + 2
    {
        m.ai.arg0 = 4;
    }
    let beat = (337 - frame % 337) as i32;
    if m.ai.arg0 == 4 {
        let room = room_arg(h, m.id);
        let (x, y) = h.position(m.id);
        let found: Vec<UnitId> =
            h.find_cull_range(room, x, y, 32).into_iter().filter(|&u| is_specific_monster_alive(h, u)).collect();
        if found.len() == 4 || found.len() == 5 {
            let formation = if found.len() == 4 { 6 } else { 5 };
            for (i, &unit) in found.iter().enumerate() {
                h.set_ai_argument(m, unit, 1, formation);
                h.set_ai_argument(m, unit, 2, 0);
                h.set_ai_argument(m, unit, 3, i as i32 + 1);
                plan_next_ai_move_unit(h, m, unit, beat);
            }
            plan_next_ai_move(h, m, beat);
            return;
        }
        m.ai.arg0 = 2;
        plan_next_ai_move(h, m, 8);
        return;
    }
    if m.ai.arg0 >= 6 {
        if m.ai.arg2 > 4 {
            m.ai.arg0 = 2;
            plan_next_ai_move(h, m, 8);
            return;
        }
        let (f, s) = (m.ai.arg0 - 6, m.ai.arg2 - 1);
        let pos = wisp_formation(&WISP_FORMATION_POS, f, s);
        let strike = wisp_formation(&WISP_FORMATION_STRIKE, f, s);
        if !wisp_formation_step(h, m, target, pos, strike, 67) {
            return;
        }
        m.ai.arg0 += 1;
        m.ai.arg1 = 0;
        if m.ai.arg0 - 6 > 6 {
            m.ai.arg0 = 2;
            m.ai.arg2 = (frame as i32).wrapping_add(1800);
        }
        plan_next_ai_move(h, m, beat);
        if let Some(t) = target
            && h.unit_type(t) == UNIT_PLAYER
            && h.call(B::CheckForModeZeroDeath, &[t as i32]) == 0
        {
            let expire = (frame as i32).wrapping_add(1_728_000);
            h.grant_wisp_magic_find(t, 50 * (i32::from(d) + 1), expire);
        }
        return;
    }
    if m.ai.arg0 == 5 {
        if m.ai.arg2 > 5 {
            m.ai.arg0 = 2;
            plan_next_ai_move(h, m, 8);
            return;
        }
        let pos = wisp_slot(&WISP_CIRCLE_POS, m.ai.arg2 - 1);
        let strike = wisp_slot(&WISP_CIRCLE_STRIKE, m.ai.arg2 - 1);
        if !wisp_formation_step(h, m, target, pos, strike, 337) {
            return;
        }
        m.ai.arg0 = 2;
        m.ai.arg2 = (frame as i32).wrapping_add(1800);
        plan_next_ai_move(h, m, beat);
        return;
    }
    if m.ai.arg0 == 1 {
        if m.ai.arg1 <= 0 {
            if p.engaged {
                change_mode_and_target(h, m, mode::SKILL1, None);
                m.ai.arg0 = 3;
                return;
            }
            if modulo(m, 100) < m.stats.aip(0, d) {
                change_mode_and_target(h, m, mode::SKILL1, None);
                m.ai.arg0 = 2;
                return;
            }
        }
        m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
        m.ai.arg0 = 1;
        if modulo(m, 100) < m.stats.aip(2, d) {
            command_walk_to_unit(h, m, target, 0);
            return;
        }
        walk_random_offset(h, m, 6);
        return;
    }
    if !p.engaged && (m.ai.arg0 == 2 || modulo(m, 100) < m.stats.aip(0, d)) {
        change_mode_and_target(h, m, mode::CAST, target);
        m.ai.arg0 = 0;
        return;
    }
    if p.engaged && (m.ai.arg0 == 3 || modulo(m, 100) < m.stats.aip(1, d)) {
        change_mode_and_target(h, m, mode::ATTACK1, target);
        m.ai.arg0 = 0;
        return;
    }
    if modulo(m, 100) < m.stats.aip(2, d) {
        m.ai.arg0 = 1;
        command_walk_to_unit(h, m, target, 0);
        m.ai.arg1 = 3;
        return;
    }
    m.ai.arg0 = 1;
    walk_random_offset(h, m, 4);
    m.ai.arg1 = 3;
}
