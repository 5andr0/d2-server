//! Hireling skill selection and movement, ownerless behavior, summoned allies and special hireling
//! states.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, SkillField, Think, UNIT_PLAYER, UnitId, change_mode_and_target,
    command_walk_to_unit, find_best_target, get_distance, is_monster_attacking, mode, plan_next_ai_move,
    set_path_overrides, walk_random_offset, walk_random_offset_around_unit,
};
use super::ai_act1::pct;
use super::ai_act2::distance_to_coords;
use super::ai_act3::{command_run_to_unit_direct, modulo};
use super::ai_act4::composite_dimensions;
use super::ai_act5_minions::{any_dead_minion, test_if_monster_can_hit_target};
use super::ai_move::{
    cast_skill, command_move_to_coords, command_run_to_unit, command_skill_sequence, command_walk_random_offset,
    command_walk_to_coords, command_walk_to_distance, command_walk_to_unit_path13, restart_ai_think,
    set_combat_state_and_approach, walk_to_coords, walk_to_unit, walk_towards_unit_offset,
};
use super::ai_pet::{
    PLAYER_RUN, PLAYER_TOWN_WALK, PLAYER_WALK, find_best_target_for, find_best_target_for_param, pet_movement,
    pet_priority,
};
use super::ai_scan::{find_target_and_distance, owner_unit, room_arg};
use super::ai_special::attach_correct_ai_function;
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkHireable",
    "ThinkGoodNpcRanged",
    "ThinkSpecialHireNoOwner",
    "ThinkNecroPet",
    "ThinkDruidWolf",
    "ThinkDruidBear",
    "AiFunction0AttachedCasterInit",
    "AiFunction1SummonMaster",
    "HirelingFarWander",
    "HirelingRandomMoveCheck",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkHireable" => hireable::<H>,
        "ThinkGoodNpcRanged" => good_npc_ranged::<H>,
        "ThinkSpecialHireNoOwner" => special_hire_no_owner::<H>,
        "ThinkNecroPet" => necro_pet::<H>,
        "ThinkDruidWolf" => druid_wolf::<H>,
        "ThinkDruidBear" => druid_bear::<H>,
        "AiFunction0AttachedCasterInit" => attached_caster_init::<H>,
        "AiFunction1SummonMaster" => summon_master::<H>,
        "HirelingFarWander" => hireling_far_wander::<H>,
        "HirelingRandomMoveCheck" => hireling_random_move_check::<H>,
        _ => return None,
    })
}

const STATE_INFERNO: u32 = 12;
const STATE_FENRIS_RAGE: u32 = 138;
const SRV_DO_FENRIS_RAGE: i32 = 137;
const SKILL_INFERNO: i32 = 41;
const UNITSTAT_LEVEL: i32 = 12;
/// The rogue scout (casts its first MonStats skill when ownerless or out of rows).
const CLASS_ROGUE: i32 = 0x10F;
/// The desert mercenary (melee fallback, fixed skill chance).
const CLASS_DESERT: i32 = 0x152;
/// The iron wolf (melee fallback).
const CLASS_IRON_WOLF: i32 = 0x167;
/// Spirit wolf class used for wolf behavior.
const CLASS_SPIRIT_WOLF: i32 = 0x1A4;
/// Mirrored directions for flanking the owner.
const MIRRORED_DIRECTION: [u8; 8] = [4, 3, 2, 1, 0, 7, 6, 5];

fn frame<H: AiHost>(h: &H) -> u32 {
    h.frame()
}

fn in_town<H: AiHost>(h: &mut H, unit: UnitId) -> bool {
    let room = room_arg(h, unit);
    h.call(B::RoomIsRoomInTown, &[room]) != 0
}

/// The barbarian-type mercenaries (class 0x152 and 0x230..=0x231).
fn fixed_chance_merc(class: i32) -> bool {
    class == CLASS_DESERT || (0x230..=0x231).contains(&class)
}

/// The run speed percentage the pets pass to the movement layer.
fn pet_speed(m: &AiMonster) -> i32 {
    let (velocity, run) = (i32::from(m.stats.velocity), i32::from(m.stats.run));
    if velocity <= 0 {
        return 100;
    }
    let speed = run.wrapping_mul(100).wrapping_div(velocity).wrapping_sub(100);
    if speed >= 100 { 100 } else { speed }
}

/// Return the best target within `max`. Keep distance and engagement results even when out of
/// range.
fn find_target_in_range<H: AiHost>(h: &mut H, m: &mut AiMonster, max: i32) -> (Option<UnitId>, i32, bool) {
    let mut p = AiParam::default();
    let found = find_best_target(h, m, &mut p);
    (found.filter(|_| p.distance <= max), p.distance, p.engaged)
}

/// Follow the owner by flanking (0), tracing position history (1), shuffling (2), relocating (3),
/// stepping through a crowd (4) or circling (5).
fn follow_owner<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    owner: UnitId,
    action: i32,
    run: bool,
    velocity: i32,
    walk_radius: i32,
) -> i32 {
    let o = owner as i32;
    let owner_mode = h.unit_mode(owner);
    let owner_tx = h.call(B::GetXSP3, &[o]);
    let owner_ty = h.call(B::GetYSP3, &[o]);
    match action {
        0 => {
            let dir = h.call(B::GetDirectionToCoords, &[o, owner_tx, owner_ty]) & 0xFF;
            let mut dir = (h.call(B::MonstersGetGfxOffsetTable2, &[dir]) & 0xFF) as u8;
            let (owner_x, owner_y) = h.position(owner);
            let room = room_arg(h, owner);
            let owner_grid = h.call(B::GetGridIndex, &[room, owner_x, owner_y]);
            for _ in 0..8 {
                // Only the eight compass directions have a flank offset.
                let Some(&step) = MIRRORED_DIRECTION.get(usize::from(dir)) else { return 0 };
                let (ox, oy) = composite_dimensions(step);
                let tx = owner_tx.wrapping_add(ox.wrapping_mul(8));
                let ty = owner_ty.wrapping_add(oy.wrapping_mul(8));
                let room = room_arg(h, owner);
                if h.call(B::GetGridIndex, &[room, tx, ty]) == owner_grid {
                    set_path_overrides(h, m, 0, velocity, 40);
                    // Walk regardless of the run flag.
                    if command_walk_to_coords(h, m, tx, ty) != 0 {
                        return 1;
                    }
                }
                dir = dir.wrapping_add(1) & 7;
            }
            h.remove_timers(m.id, EVENT_AI_THINK);
            command_walk_random_offset(h, m, 4);
            1
        }
        1 => {
            if owner_mode == PLAYER_WALK {
                set_path_overrides(h, m, 0, 0, 100);
                walk_to_coords(h, m, owner_tx, owner_ty);
                return 1;
            }
            let speed = if velocity != 0 { velocity } else { modulo(m, 15).wrapping_add(50) };
            let (mut index, history) = h.player_position_history(owner);
            let mut overridden = false;
            for _ in 0..20 {
                index = if index == 0 { 19 } else { index - 1 };
                // A missing history slot defaults to the origin.
                let (hx, hy) = history.get(usize::from(index)).copied().unwrap_or((0, 0));
                if distance_to_coords(h, m.id, hx, hy) as u32 <= 5 {
                    continue;
                }
                set_path_overrides(h, m, 0, speed, 100);
                if command_walk_to_coords(h, m, hx, hy) != 0 {
                    return 1;
                }
                h.remove_timers(m.id, EVENT_AI_THINK);
                set_path_overrides(h, m, 15, speed, 100);
                if move_or_walk(h, m, run, hx, hy) != 0 {
                    return 1;
                }
                h.remove_timers(m.id, EVENT_AI_THINK);
                if !overridden {
                    overridden = true;
                    // Override the path parameters directly.
                    h.set_path_overrides(m.id, 1, speed, 100);
                    if move_or_walk(h, m, run, hx, hy) != 0 {
                        return 1;
                    }
                    h.remove_timers(m.id, EVENT_AI_THINK);
                }
            }
            let distance = ((get_distance(h, m.id, owner) as u32) >> 2).max(4);
            set_path_overrides(h, m, 0, 15, 0);
            command_walk_random_offset(h, m, distance as u8);
            1
        }
        2 => {
            if modulo(m, 100) < 10 {
                let radius = modulo(m, 3).wrapping_add(3);
                if command_walk_random_offset(h, m, radius as u8) != 0 {
                    return 1;
                }
                h.remove_timers(m.id, EVENT_AI_THINK);
                set_path_overrides(h, m, 0, 0, 40);
                walk_to_coords(h, m, owner_tx, owner_ty);
                return 1;
            }
            plan_next_ai_move(h, m, 15);
            1
        }
        // The relocation is the same as the pet movement layer's.
        3 => pet_movement(h, m, owner, 3, run, velocity, walk_radius),
        4 => {
            // Check adjacent pets belonging to the owner.
            let mut adjacent = 0;
            for pet in h.pets(owner) {
                if pet != m.id && get_distance(h, m.id, pet) <= 1 {
                    adjacent += 1;
                }
            }
            if adjacent >= 1 {
                h.remove_timers(m.id, EVENT_AI_THINK);
                if walk_towards_unit_offset(h, m, Some(owner), walk_radius as u8, true) != 0 {
                    return 1;
                }
                h.remove_timers(m.id, EVENT_AI_THINK);
                command_walk_random_offset(h, m, walk_radius as u8);
                return 1;
            }
            plan_next_ai_move(h, m, 15);
            1
        }
        5 => {
            set_path_overrides(h, m, 7, 0, 0);
            if walk_random_offset_around_unit(h, m, Some(owner), walk_radius as u32) != 0 {
                return 1;
            }
            h.remove_timers(m.id, EVENT_AI_THINK);
            if walk_towards_unit_offset(h, m, Some(owner), walk_radius as u8, true) != 0 {
                return 1;
            }
            set_path_overrides(h, m, 0, 0, 40);
            walk_to_coords(h, m, owner_tx, owner_ty);
            1
        }
        _ => 0,
    }
}

fn move_or_walk<H: AiHost>(h: &mut H, m: &mut AiMonster, run: bool, x: i32, y: i32) -> i32 {
    if run { command_move_to_coords(h, m, x, y) } else { command_walk_to_coords(h, m, x, y) }
}

/// Pick a weighted skill for the hireling's level, falling back by class.
fn hireling_select_and_cast<H: AiHost>(h: &mut H, m: &mut AiMonster, class: i32, kind: i32, target: Option<UnitId>) {
    if class < 0 || class >= h.monstats_count() {
        return;
    }
    let me = m.id as i32;
    let level = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_LEVEL, 0]);
    let expansion = h.expansion();
    let Some(row) = h.hireling_row(expansion, kind, level) else { return };
    let diff = level.wrapping_sub(row.level).max(0);
    let mut cumulative = row.default_chance as u32;
    // Unvisited slots keep zero weight after an early exit.
    let mut chances = [0i32; 6];
    let skills_count = h.skills_count();
    for i in 0..6 {
        let skill = row.skills[i];
        if skill <= 0 || skill >= skills_count {
            break;
        }
        chances[i] = 0;
        let handle = h.call(B::GetSkillByIdAndOwner, &[me, skill, -1]);
        if handle == 0 {
            continue;
        }
        if h.call(B::GetSkillLevel, &[me, handle, 1]) <= 0 {
            continue;
        }
        if h.skill_txt(skill, SkillField::AiType) == 1 {
            let state = i32::from(h.skill_aura(skill).map_or(0, |a| a.0));
            if state >= 0 && state < h.states_count() && h.unit_state(m.id, state as u32) {
                continue;
            }
        }
        if skill == SKILL_INFERNO {
            let handle = h.call(B::GetSkillByIdAndOwner, &[me, SKILL_INFERNO, -1]);
            if let Some(t) = target {
                let level = h.call(B::GetSkillLevel, &[me, handle, 1]);
                if h.call(B::GetCollisionDistance, &[me, t as i32]) > level / 2 + 4 {
                    continue;
                }
            }
        }
        let per_level = row.chance_per_level[i].wrapping_mul(diff) / 4;
        cumulative = cumulative.wrapping_add(per_level as u32).wrapping_add(row.chance[i] as u32);
        chances[i] = cumulative as i32;
    }
    let bound = cumulative.wrapping_add(1);
    let roll = if bound as i32 <= 0 { 0 } else { m.seed.draw_below(bound as i32) as i32 };
    if roll >= row.default_chance {
        let mut k = 0;
        // Stop at the end of the six slots and use the fallback if none match.
        while k < 6 && roll > chances[k] {
            k += 1;
        }
        if k < 6 {
            let skill = row.skills[k];
            if skill > 0 {
                // A missing skill row has no selection flags.
                if h.skill_txt(skill, SkillField::Flags0) & 0x20 != 0 {
                    h.call(B::ServerSelectSkill, &[me, 0, skill, -1]);
                    plan_next_ai_move(h, m, 10);
                    return;
                }
                cast_skill(h, m, row.mode[k], skill, target, 0, 0);
                return;
            }
        }
    }
    let melee = match class {
        CLASS_IRON_WOLF | 0x230 | 0x231 => true,
        c if c > CLASS_IRON_WOLF => false,
        CLASS_ROGUE => {
            let (skill_mode, skill) = (m.stats.sk_mode[0], i32::from(m.stats.skills[0]));
            cast_skill(h, m, skill_mode, skill, target, 0, 0);
            return;
        }
        CLASS_DESERT => true,
        _ => false,
    };
    if melee && target.is_some_and(|t| h.in_melee_range(m.id, t)) {
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Hireling combat decisions.
fn hireling_combat<H: AiHost>(h: &mut H, m: &mut AiMonster, class: i32, owner: UnitId, target: UnitId) {
    let d = h.difficulty();
    let me = m.id as i32;
    let chance = if fixed_chance_merc(class) {
        0x62
    } else {
        let level = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_LEVEL, 0]);
        m.ai.arg0.wrapping_add(0x28).wrapping_add(level.wrapping_mul(2)).min(0x5F)
    };
    let walked = get_distance(h, m.id, target);
    let guid = h.unit_guid(m.id);
    let Some(kind) = h.player_pet_type(owner, guid) else {
        plan_next_ai_move(h, m, 10);
        return;
    };
    let use_skill = pct(m) < chance;
    m.ai.arg0 = if use_skill { 0 } else { m.ai.arg0.wrapping_add(10) };
    if m.stats.aip(0, d) == 0 {
        if walked < 4 && pct(m) < 0x32 {
            if walk_random_offset_around_unit(h, m, Some(owner), 4) != 0 {
                return;
            }
            h.remove_timers(m.id, EVENT_AI_THINK);
            if walk_towards_unit_offset(h, m, Some(target), 4, true) != 0 {
                return;
            }
            hireling_select_and_cast(h, m, class, kind, Some(target));
            return;
        }
        if use_skill {
            hireling_select_and_cast(h, m, class, kind, Some(target));
            return;
        }
    } else {
        if walked >= 3 || !h.in_melee_range(m.id, target) {
            h.set_step_num(m.id, m.stats.melee_rng);
            command_run_to_unit(h, m, Some(target), 1);
            return;
        }
        if use_skill {
            hireling_select_and_cast(h, m, class, kind, Some(target));
            return;
        }
    }
    plan_next_ai_move(h, m, 10);
}

/// Choose owner-follow movement or combat according to the hireling's mode.
fn hireable<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let class = m.class_id;
    let me = m.id as i32;
    let owner = owner_unit(h, m, m.id).filter(|&o| h.unit_type(o) == UNIT_PLAYER);
    let Some(owner) = owner else {
        attach_correct_ai_function(h, m, if class == CLASS_ROGUE { 5 } else { 6 });
        plan_next_ai_move(h, m, 10);
        return;
    };
    if h.unit_state(m.id, STATE_INFERNO) {
        h.call(B::SetState, &[me, STATE_INFERNO as i32, 0]);
    }
    if m.mode == mode::WALK || m.mode == mode::RUN {
        return;
    }
    let configured = m.ai.arg0;
    let (min, max, offset) = if configured <= 0x10 || configured >= 0x14 {
        (0x10u32, 0x18u32, 5u32)
    } else {
        (configured as u32, (configured as u32).wrapping_mul(2), (configured >> 1) as u32)
    };
    let distance = get_distance(h, m.id, owner) as u32;
    let owner_mode = h.unit_mode(owner);
    if distance > 100 {
        follow_owner(h, m, owner, 3, false, 0, 0);
        return;
    }
    if distance > max {
        follow_owner(h, m, owner, 1, true, 0x3C, 0);
        return;
    }
    if distance > min {
        if owner_mode == mode::WALK || owner_mode == mode::BLOCK {
            follow_owner(h, m, owner, 0, false, 0, 0);
            return;
        }
        if owner_mode == mode::GET_HIT {
            follow_owner(h, m, owner, 0, true, 0x3C, 0);
            return;
        }
    }
    if m.mode != mode::NEUTRAL {
        h.remove_timers(m.id, EVENT_AI_THINK);
    } else {
        let (x, y) = h.position(m.id);
        let pattern = h.collision_pattern(m.id);
        let blocked = h.block_player(h.room(m.id), x, y, pattern, 0x40);
        if blocked {
            let limit = if fixed_chance_merc(class) { 6 } else { 0xC };
            if (m.seed.draw_masked(0x80) as i32) < limit {
                walk_random_offset(h, m, 5);
                return;
            }
        }
        if !in_town(h, m.id) {
            let (target, target_distance, _) = find_target_and_distance(h, m, true);
            if let Some(t) = target
                && (target_distance as u32) < 0x19
            {
                hireling_combat(h, m, class, owner, t);
                return;
            }
        }
        if blocked {
            walk_random_offset(h, m, 5);
            return;
        }
        let (ox, oy) = h.position(owner);
        let room = room_arg(h, owner);
        let owner_grid = h.call(B::GetGridIndex, &[room, ox, oy]);
        let room = room_arg(h, m.id);
        let grid = h.call(B::GetGridIndex, &[room, x, y]);
        if grid != owner_grid {
            follow_owner(h, m, owner, 0, true, 0x3C, 0);
            return;
        }
        if get_distance(h, m.id, owner) as u32 <= 1 {
            let radius = offset.wrapping_sub(1) & 0xFF;
            let tx = h.call(B::GetXSP3, &[owner as i32]);
            let ty = h.call(B::GetYSP3, &[owner as i32]);
            set_path_overrides(h, m, 7, 0, 0);
            if walk_random_offset_around_unit(h, m, Some(owner), radius) != 0 {
                return;
            }
            h.remove_timers(m.id, EVENT_AI_THINK);
            if walk_towards_unit_offset(h, m, Some(owner), radius as u8, true) != 0 {
                return;
            }
            set_path_overrides(h, m, 0, 0, 40);
            walk_to_coords(h, m, tx, ty);
            return;
        }
        if modulo(m, 100) < 5 {
            walk_random_offset_around_unit(h, m, Some(owner), min);
            return;
        }
    }
    plan_next_ai_move(h, m, 5);
}

/// Wait for idle before finding a ranged target outside town.
fn good_npc_ranged<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if m.mode != mode::NEUTRAL {
        plan_next_ai_move(h, m, 5);
        return;
    }
    if !in_town(h, m.id) {
        let (target, distance, _) = find_target_and_distance(h, m, true);
        if let Some(t) = target
            && distance < 0x14
        {
            if modulo(m, 100) < 0x1E {
                if m.class_id == CLASS_ROGUE {
                    let (skill_mode, skill) = (m.stats.sk_mode[0], i32::from(m.stats.skills[0]));
                    cast_skill(h, m, skill_mode, skill, Some(t), 0, 0);
                    return;
                }
                change_mode_and_target(h, m, mode::ATTACK1, Some(t));
                return;
            }
            if modulo(m, 100) < 0x1E {
                set_combat_state_and_approach(h, m, Some(t), 4, false);
            } else {
                plan_next_ai_move(h, m, 10);
            }
            return;
        }
    }
    if pct(m) < 0x14 {
        walk_random_offset(h, m, 5);
    } else {
        plan_next_ai_move(h, m, 10);
    }
}

/// Let an ownerless hireling choose a target or wander.
fn special_hire_no_owner<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if m.mode != mode::NEUTRAL {
        plan_next_ai_move(h, m, 5);
        return;
    }
    if !in_town(h, m.id) {
        let mut sp = AiParam::default();
        if let Some(best) = find_best_target(h, m, &mut sp) {
            let roll = modulo(m, 100);
            if sp.engaged {
                if roll < 0x50 {
                    change_mode_and_target(h, m, mode::ATTACK1, Some(best));
                    return;
                }
            } else if roll < 0x1E {
                command_walk_to_unit(h, m, Some(best), 7);
                return;
            }
            plan_next_ai_move(h, m, 10);
            return;
        }
    }
    if pct(m) < 0x14 {
        walk_random_offset(h, m, 5);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Find the pet's owner by the saved player GUID and relocate when found.
fn pet_owner_or_relocate<H: AiHost>(h: &mut H, m: &mut AiMonster, guid: u32) -> Option<UnitId> {
    if let Some(owner) = owner_unit(h, m, m.id) {
        return Some(owner);
    }
    if guid != 0
        && let Some(owner) = h.find_unit(UNIT_PLAYER, guid)
    {
        pet_movement(h, m, owner, 3, false, 0, 0);
        return None;
    }
    plan_next_ai_move(h, m, 10);
    None
}

/// The owner's best target unless it carries unit flag bit 30.
fn owner_best_target<H: AiHost>(h: &mut H, m: &mut AiMonster, owner: UnitId) -> Option<UnitId> {
    find_best_target_for(h, m, owner).filter(|&b| h.unit_flags(b) >> 30 & 1 == 0)
}

/// Fight near the owner or follow the owner.
fn think_combat_and_follow<H: AiHost>(h: &mut H, m: &mut AiMonster) {
    let Some(owner) = pet_owner_or_relocate(h, m, m.ai.arg2 as u32) else { return };
    m.ai.arg2 = h.unit_guid(owner) as i32;
    let distance = get_distance(h, m.id, owner);
    if distance > 0x32 {
        pet_movement(h, m, owner, 3, false, 0, 0);
        return;
    }
    let speed = pet_speed(m);
    if distance > 0x1C {
        pet_movement(h, m, owner, 0, false, speed, 0);
        return;
    }
    let best = owner_best_target(h, m, owner);
    let (found, found_distance, engaged) = find_target_in_range(h, m, 0x18);
    let mut near = found;
    if near.is_none() || found_distance > 6 {
        near = best.filter(|&b| get_distance(h, m.id, b) < 0x24);
    }
    if !test_if_monster_can_hit_target(h, m.id, near) {
        near = None;
    }
    let near_radius = pct(m) >= 0xF;
    let radius = if near_radius { 7 } else { 8 };
    if pet_priority(h, m, near, owner, engaged, !near_radius, radius) != 0 {
        return;
    }
    // A target in town falls through to a random walk unless the second town check changes, which
    // schedules a 20-frame delay.
    if let Some(t) = near
        && !in_town(h, m.id)
    {
        if in_town(h, m.id) {
            plan_next_ai_move(h, m, 0x14);
            return;
        }
        if engaged {
            if modulo(m, 100) < 0x50 {
                change_mode_and_target(h, m, mode::ATTACK1, Some(t));
                return;
            }
            plan_next_ai_move(h, m, 10);
            return;
        }
        set_path_overrides(h, m, 0, 0, 12);
        command_walk_to_unit_path13(h, m, Some(t), 7);
        return;
    }
    command_walk_random_offset(h, m, 4);
}

/// Cast or follow using the owner GUID in argument 2.
fn pet_cast_skill_and_follow<H: AiHost>(h: &mut H, m: &mut AiMonster) {
    let Some(owner) = pet_owner_or_relocate(h, m, m.ai.arg2 as u32) else { return };
    m.ai.arg2 = h.unit_guid(owner) as i32;
    let best = owner_best_target(h, m, owner);
    let (found, found_distance, melee) = find_target_and_distance(h, m, true);
    let mut target = found;
    if target.is_none() || found_distance > 0xF {
        target = best.filter(|&b| !h.collision_blocks(m.id, b, 4) && get_distance(h, m.id, b) < 0x14);
    }
    let near_radius = pct(m) >= 0xF;
    let radius = if near_radius { 7 } else { 8 };
    if pet_priority(h, m, target, owner, melee, !near_radius, radius) != 0 {
        return;
    }
    // A target in town falls through to the random walk.
    if let Some(t) = target
        && !in_town(h, m.id)
    {
        if in_town(h, m.id) {
            plan_next_ai_move(h, m, 0x14);
            return;
        }
        if modulo(m, 100) < 0x50 {
            let (skill_mode, skill) = (m.stats.sk_mode[0], i32::from(m.stats.skills[0]));
            cast_skill(h, m, skill_mode, skill, Some(t), 0, 0);
            return;
        }
        if modulo(m, 100) < 0x4B {
            plan_next_ai_move(h, m, 10);
            return;
        }
        set_combat_state_and_approach(h, m, Some(t), 3, false);
        return;
    }
    command_walk_random_offset(h, m, 4);
}

/// Clear the pending timer and choose casting or melee support for the owner.
fn necro_pet<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    h.remove_timers(m.id, EVENT_AI_THINK);
    if m.ai.arg0 != 0 {
        pet_cast_skill_and_follow(h, m);
    } else {
        think_combat_and_follow(h, m);
    }
}

/// Follow the owner and check whether the bear can reach a target.
fn druid_bear<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let Some(owner) = pet_owner_or_relocate(h, m, m.ai.arg2 as u32) else { return };
    m.ai.arg2 = h.unit_guid(owner) as i32;
    let distance = get_distance(h, m.id, owner);
    let owner_mode = h.unit_mode(owner);
    if distance > 0x32 {
        pet_movement(h, m, owner, 3, false, 0, 0);
        return;
    }
    let speed = pet_speed(m);
    if distance > 0x1C {
        pet_movement(h, m, owner, 0, false, 100, 0);
        return;
    }
    if distance > 0x12 {
        if (owner_mode == PLAYER_WALK || owner_mode == PLAYER_TOWN_WALK)
            && pet_movement(h, m, owner, 0, false, 0, 0) != 0
        {
            return;
        }
        if owner_mode == PLAYER_RUN && pet_movement(h, m, owner, 0, false, 100, 0) != 0 {
            return;
        }
    }
    let best = find_best_target_for(h, m, owner);
    let (found, _, engaged) = find_target_in_range(h, m, 0x1C);
    let mut near = found.filter(|&n| test_if_monster_can_hit_target(h, m.id, Some(n)));
    if near.is_none()
        && let Some(b) = best
        && get_distance(h, m.id, b) < 0x1C
        && test_if_monster_can_hit_target(h, m.id, Some(b))
    {
        near = Some(b);
    }
    if !engaged {
        if let Some(n) = near {
            if modulo(m, 100) < m.stats.aip(1, d) {
                set_path_overrides(h, m, 0, speed, 40);
            }
            walk_to_unit(h, m, Some(n));
            return;
        }
    } else if let Some(n) = near {
        if modulo(m, 100) < m.stats.aip(2, d) {
            command_skill_sequence(h, m, i32::from(m.stats.skills[0]), Some(n), 0, 0);
            return;
        }
        change_mode_and_target(h, m, mode::ATTACK1, Some(n));
        restart_ai_think(h, m, m.stats.aip(0, d));
        return;
    }
    if distance > 0x10 {
        pet_movement(h, m, owner, 0, false, 0, 0);
        return;
    }
    plan_next_ai_move(h, m, 15);
}

/// Select the wolf's follow and combat rules by class.
fn druid_wolf<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if m.class_id == CLASS_SPIRIT_WOLF {
        spirit_wolf(h, m, p);
    } else {
        fenris(h, m, p);
    }
}

/// Casts MonStats skill `slot` at the owner's position (the wolves' recall).
fn cast_at_owner<H: AiHost>(h: &mut H, m: &mut AiMonster, owner: UnitId, slot: usize, delay: u32, restart: i32) {
    let (x, y) = h.position(owner);
    let (skill_mode, skill) = (m.stats.sk_mode[slot], i32::from(m.stats.skills[slot]));
    cast_skill(h, m, skill_mode, skill, None, x, y);
    let at = frame(h).wrapping_add(delay);
    h.set_event(m.id, 0, at);
    restart_ai_think(h, m, restart);
}

/// The wolves' town branch: follow the owner, else idle 0x21 frames.
fn town_follow<H: AiHost>(h: &mut H, m: &mut AiMonster, owner: UnitId) {
    if pet_priority(h, m, None, owner, false, false, 6) == 0 {
        plan_next_ai_move(h, m, 0x21);
    }
}

/// Spirit wolf behavior uses the owner GUID in argument 2.
fn spirit_wolf<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let owner = match owner_unit(h, m, m.id) {
        Some(o) => o,
        None => {
            let guid = m.ai.arg2 as u32;
            let owner = if guid != 0 { h.find_unit(UNIT_PLAYER, guid) } else { None };
            let Some(owner) = owner else {
                plan_next_ai_move(h, m, 10);
                return;
            };
            if m.stats.skills[0] < 0 {
                plan_next_ai_move(h, m, 10);
                return;
            }
            cast_at_owner(h, m, owner, 0, 6, 8);
            return;
        }
    };
    m.ai.arg2 = h.unit_guid(owner) as i32;
    if in_town(h, m.id) {
        town_follow(h, m, owner);
        return;
    }
    let range = m.stats.aip(3, d);
    let (found, _, engaged) = find_target_in_range(h, m, range);
    let best = find_best_target_for(h, m, owner);
    let mut near = None;
    if found.is_some() && test_if_monster_can_hit_target(h, m.id, found) {
        near = found;
    } else if let Some(b) = best
        && get_distance(h, m.id, b) < range
        && !test_if_monster_can_hit_target(h, m.id, Some(b))
    {
        // Use the owner's target when the wolf cannot hit it.
        near = Some(b);
    }
    let speed = pet_speed(m);
    let to_owner = h.call(B::GetCollisionDistance, &[owner as i32, me]);
    if m.stats.skills[0] >= 0 && to_owner > 0x32 {
        cast_at_owner(h, m, owner, 0, 4, 10);
        return;
    }
    if to_owner > m.stats.aip(4, d) && pet_movement(h, m, owner, 0, true, 100, 0) != 0 {
        return;
    }
    if to_owner > m.stats.aip(2, d) {
        let owner_mode = h.unit_mode(owner);
        if (owner_mode == PLAYER_WALK || owner_mode == PLAYER_TOWN_WALK)
            && pet_movement(h, m, owner, 0, false, 0, 0) != 0
        {
            return;
        }
        if owner_mode == PLAYER_RUN && pet_movement(h, m, owner, 0, true, 100, 0) != 0 {
            return;
        }
    }
    if pet_priority(h, m, near, owner, engaged, true, 6) != 0 {
        return;
    }
    if let Some(n) = near {
        if engaged {
            change_mode_and_target(h, m, mode::ATTACK1, Some(n));
            restart_ai_think(h, m, m.stats.aip(0, d));
            return;
        }
        if h.call(B::GetCollisionDistance, &[owner as i32, n as i32]) < range {
            set_path_overrides(h, m, 0, speed, 0);
            command_run_to_unit_direct(h, m, Some(n));
            return;
        }
        if to_owner > 10 {
            command_walk_to_distance(h, m, owner, 8, 6);
            return;
        }
        plan_next_ai_move(h, m, 15);
        return;
    }
    if modulo(m, 100) < m.stats.aip(1, d) {
        walk_random_offset(h, m, 10);
        return;
    }
    plan_next_ai_move(h, m, 15);
}

/// Recall to the owner or search for a reachable target outside town.
fn fenris<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let owner = match owner_unit(h, m, m.id) {
        Some(o) => o,
        None => {
            if m.ai.arg2 != 0
                && let Some(owner) = h.find_unit(UNIT_PLAYER, m.ai.arg2 as u32)
                && m.stats.skills[1] >= 0
            {
                cast_at_owner(h, m, owner, 1, 6, 8);
                return;
            }
            plan_next_ai_move(h, m, 10);
            return;
        }
    };
    m.ai.arg2 = h.unit_guid(owner) as i32;
    if in_town(h, m.id) {
        town_follow(h, m, owner);
        return;
    }
    let range = m.stats.aip(3, d);
    let (found, _, melee) = find_target_in_range(h, m, range);
    let (best, best_param) = find_best_target_for_param(h, m, owner);
    let mut near = found.filter(|&n| test_if_monster_can_hit_target(h, m.id, Some(n)));
    if near.is_none()
        && let Some(b) = best
        && best_param.distance < range
        && test_if_monster_can_hit_target(h, m.id, Some(b))
    {
        near = Some(b);
    }
    let to_owner = h.call(B::GetCollisionDistance, &[owner as i32, me]);
    if let Some(n) = near
        && to_owner > range
        && h.call(B::GetCollisionDistance, &[owner as i32, n as i32]) > range
    {
        near = None;
    }
    let speed = pet_speed(m);
    if m.stats.skills[1] >= 0 && to_owner > 0x32 {
        cast_at_owner(h, m, owner, 1, 2, 10);
        return;
    }
    if to_owner > m.stats.aip(4, d) {
        pet_movement(h, m, owner, 0, true, 100, 0);
        return;
    }
    if to_owner > range {
        let owner_mode = h.unit_mode(owner);
        if owner_mode == PLAYER_RUN {
            pet_movement(h, m, owner, 0, true, 100, 0);
            return;
        }
        if owner_mode == PLAYER_WALK || owner_mode == PLAYER_TOWN_WALK {
            pet_movement(h, m, owner, 0, false, 0, 0);
            return;
        }
    }
    if pet_priority(h, m, near, owner, melee, true, 6) != 0 {
        return;
    }
    let rage = h.state_granted_by(SRV_DO_FENRIS_RAGE, STATE_FENRIS_RAGE) && h.unit_state(m.id, STATE_FENRIS_RAGE);
    let skip_corpse = m.stats.skills[0] < 0
        || rage
        || (modulo(m, 100) >= m.stats.aip(2, d) && near.is_some() && m.ai.arg0 == 0);
    if skip_corpse {
        m.ai.arg0 = 0;
    } else {
        let corpse = h.call(B::EnemySkillFindNearbyCorpse, &[me, owner as i32, 10]);
        if corpse != 0 && h.call(B::GetCollisionDistance, &[corpse, me]) < range / 2 {
            let corpse = corpse as UnitId;
            if h.in_melee_range(m.id, corpse) {
                m.ai.arg0 = 0;
                let (skill_mode, skill) = (m.stats.sk_mode[0], i32::from(m.stats.skills[0]));
                cast_skill(h, m, skill_mode, skill, Some(corpse), 0, 0);
                return;
            }
            if !melee {
                command_run_to_unit_direct(h, m, Some(corpse));
                m.ai.arg0 = 1;
                m.ai.arg1 = h.unit_guid(corpse) as i32;
                return;
            }
            change_mode_and_target(h, m, mode::ATTACK1, near);
            restart_ai_think(h, m, m.stats.aip(0, d));
            return;
        }
    }
    if !melee {
        if let Some(n) = near {
            set_path_overrides(h, m, 0, speed, 0);
            command_run_to_unit_direct(h, m, Some(n));
            return;
        }
        if modulo(m, 100) < m.stats.aip(1, d) {
            walk_random_offset(h, m, 10);
            return;
        }
        plan_next_ai_move(h, m, 15);
        return;
    }
    change_mode_and_target(h, m, mode::ATTACK1, near);
    restart_ai_think(h, m, m.stats.aip(0, d));
}

/// Initialize a caster attached to its owner.
fn attached_caster_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    // Initialization requires an owner.
    let Some(owner) = owner_unit(h, m, m.id) else { return };
    let (ox, oy) = h.position(owner);
    let (x, y) = h.position(m.id);
    m.ai.arg0 = x.wrapping_sub(ox);
    m.ai.arg1 = y.wrapping_sub(oy);
    if owner == m.id {
        m.ai.arg2 = pct(m);
    }
}

/// Summon master decisions.
fn summon_master<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id as i32;
    let cmd = h.ai_cmd(m.id);
    if cmd.is_none_or(|c| c[0] != 8) {
        let dead = any_dead_minion(h, m);
        let attacking = is_monster_attacking(h, m);
        if !attacking && !dead {
            if owner_unit(h, m, m.id) != Some(m.id) {
                let Some(c) = cmd else {
                    plan_next_ai_move(h, m, 15);
                    return;
                };
                let (x, y) = (c[1].wrapping_add(m.ai.arg0), c[2].wrapping_add(m.ai.arg1));
                h.free_ai(m.id);
                walk_to_coords(h, m, x, y);
                return;
            }
            if pct(m) < 0x1E {
                plan_next_ai_move(h, m, 10);
                return;
            }
            let mut phase = m.ai.arg2.wrapping_add(1);
            if phase >= 100 {
                phase = 0;
            }
            let (mut x, mut y) = h.position(m.id);
            let mut offset = modulo(m, 10);
            if m.seed.draw_masked(2) != 0 {
                offset = offset.wrapping_neg();
            }
            if phase < 0x19 {
                x = x.wrapping_add(offset);
                y = y.wrapping_sub(5);
            } else if phase < 0x32 {
                x = x.wrapping_add(5);
                y = y.wrapping_add(offset);
            } else if phase < 0x4B {
                x = x.wrapping_add(offset);
                y = y.wrapping_add(5);
            } else {
                x = x.wrapping_sub(5);
                y = y.wrapping_add(offset);
            }
            if command_walk_to_coords(h, m, x, y) != 0 {
                h.call(B::CreateMinion, &[me, 2, x, y]);
                m.ai.arg2 = phase;
                return;
            }
            m.ai.arg2 = phase.wrapping_add(0x19);
            return;
        }
        h.call(B::CreateMinion, &[me, 8]);
    }
    h.call(B::FreeAiOfMinions, &[me]);
    attach_correct_ai_function(h, m, 0);
    plan_next_ai_move(h, m, 10);
}

/// Wander when far from the owner.
fn hireling_far_wander<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let distance = p.distance;
    if is_monster_attacking(h, m) || distance < 4 {
        attach_correct_ai_function(h, m, 0);
        plan_next_ai_move(h, m, 10);
        return;
    }
    if distance > 10 && m.ai.arg0 == 0 {
        m.ai.arg0 = 1;
        walk_random_offset_around_unit(h, m, p.target, 0xC);
        return;
    }
    if m.seed.draw() & 0xFF < 0x4D {
        walk_random_offset(h, m, 4);
        return;
    }
    if m.seed.draw() & 0xFF < 0x1A {
        m.ai.arg0 = 0;
    }
    plan_next_ai_move(h, m, 10);
}

/// Check for random hireling movement.
fn hireling_random_move_check<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if p.engaged {
        if m.seed.draw() % 100 < 0x5F {
            m.seed.draw();
            change_mode_and_target(h, m, mode::ATTACK2, p.target);
            return;
        }
    } else if m.seed.draw() % 100 < 0x59 {
        command_walk_to_unit(h, m, p.target, 0);
        return;
    }
    plan_next_ai_move(h, m, 10);
}
