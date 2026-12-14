//! Act II monster, spawner and trap decisions.

use super::ai::{
    AiHost, AiMonster, AiParam, Think, UnitId, change_mode_and_target, command_walk_to_unit, is_monster_attacking,
    mode, plan_next_ai_move, set_path_overrides, walk_random_offset, walk_random_offset_around_unit, UNIT_MONSTER,
};
use super::ai_act1::pct;
use super::ai_move::{command_walk_to_distance, move_to_distance, restart_ai_think, command_skill_sequence, command_walk_to_unit_min_step, command_walk_to_unit_path13, schedule_ai_think, validate_skill_at_position, set_combat_state_and_approach, walk_towards_unit_offset};
use super::ai_scan::{distance_between, flags_of, owner_unit, room_arg, FAR, Scan, find_nearest_evil_monster, find_target_and_distance, for_each, unit_at};
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &["ThinkSandRaider", "ThinkBaboon", "ThinkSandMaggot",
    "ThinkClawViper", "ThinkClawViperEx", "ThinkSandLeaper", "ThinkPantherWoman",
    "ThinkSwarm", "ThinkScarab", "ThinkMummy", "ThinkGreaterMummy",
    "ThinkVulture", "ThinkMaggotLarva", "ThinkMaggotEgg", "ThinkDuriel",
    "ThinkSarcophagus", "ThinkElementalBeast", "ThinkFlyingScimitar", "ThinkSummoner",
    "ThinkSandMaggotQueen", "ThinkDesertTurret", "ThinkArcaneTower", "ThinkPantherJavelin"];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkSandRaider" => sand_raider::<H>,
        "ThinkBaboon" => baboon::<H>,
        "ThinkSandMaggot" => sand_maggot::<H>,
        "ThinkClawViper" => claw_viper::<H>,
        "ThinkClawViperEx" => claw_viper_ex::<H>,
        "ThinkSandLeaper" => sand_leaper::<H>,
        "ThinkPantherWoman" => panther_woman::<H>,
        "ThinkSwarm" => swarm::<H>,
        "ThinkScarab" => scarab::<H>,
        "ThinkMummy" => mummy::<H>,
        "ThinkGreaterMummy" => greater_mummy::<H>,
        "ThinkVulture" => vulture::<H>,
        "ThinkMaggotLarva" => maggot_larva::<H>,
        "ThinkMaggotEgg" => maggot_egg::<H>,
        "ThinkDuriel" => duriel::<H>,
        "ThinkSarcophagus" => sarcophagus::<H>,
        "ThinkElementalBeast" => elemental_beast::<H>,
        "ThinkFlyingScimitar" => flying_scimitar::<H>,
        "ThinkSummoner" => summoner::<H>,
        "ThinkSandMaggotQueen" => sand_maggot_queen::<H>,
        "ThinkDesertTurret" => desert_turret::<H>,
        "ThinkArcaneTower" => arcane_tower::<H>,
        "ThinkPantherJavelin" => panther_javelin::<H>,
        _ => return None,
    })
}

const STATE_BLUE: i32 = 90;
const STATE_RED: i32 = 91;
const UNITSTAT_HPREGEN: i32 = 74;

/// Cast MonStats skill slot `i` at `target`.
pub(super) fn cast_slot<H: AiHost>(h: &mut H, m: &mut AiMonster, i: usize, target: Option<UnitId>) -> bool {
    let (skill, skill_mode) = (i32::from(m.stats.skills[i]), m.stats.sk_mode[i]);
    super::ai_move::cast_skill(h, m, skill_mode, skill, target, 0, 0)
}

/// Attack 1 when `roll < threshold`, else attack 2.
fn attack_if<H: AiHost>(h: &mut H, m: &mut AiMonster, roll: i32, threshold: i32, target: Option<UnitId>) {
    let attack = if roll < threshold { mode::ATTACK1 } else { mode::ATTACK2 };
    change_mode_and_target(h, m, attack, target);
}

/// Draws a percentage roll from the unit seed.
fn modulo100(m: &mut AiMonster) -> i32 {
    m.seed.draw_below(100) as i32
}

/// Check health and nearby allies before advancing or using a skill.
fn sand_raider<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    if m.ai.arg0 == 0 {
        h.call(B::SetState, &[me, STATE_BLUE, 0]);
        h.call(B::SetState, &[me, STATE_RED, 0]);
        m.ai.arg1 = 0;
    }
    m.ai.arg0 = m.ai.arg0.wrapping_add(1);
    let charge = m.stats.aip(4, d);
    let blue = m.stats.aip(5, d) == 1;
    if m.ai.arg0 == charge {
        h.call(B::SetOverlay, &[me, if blue { 0x96 } else { 0x2E }, 0]);
        let delay = i32::from(m.stats.aidel[usize::from(d)]) + 1;
        plan_next_ai_move(h, m, delay);
        return;
    }
    if m.ai.arg0 > charge {
        h.call(B::SetState, &[me, if blue { STATE_BLUE } else { STATE_RED }, 1]);
        m.ai.arg1 = 1;
    }
    if m.ai.arg2 < 7 && h.call(B::GetCurrentLifePercentage, &[me]) < m.stats.aip(0, d) {
        let mut w: Scan = [0; 10];
        w[1] = FAR;
        for_each(h, m, &mut w, Some(find_nearest_evil_monster::<H>), 1);
        if let Some(ally) = unit_at(w[0]) {
            command_walk_to_unit(h, m, Some(ally), 0);
            return;
        }
        m.ai.arg2 = m.ai.arg2.wrapping_add(1);
    }
    if p.distance > 4 && m.ai.arg1 == 0 && pct(m) < m.stats.aip(1, d) {
        set_combat_state_and_approach(h, m, target, 0, false);
        return;
    }
    if p.engaged {
        if m.ai.arg1 == 1 && m.stats.skills[0] >= 0 {
            cast_slot(h, m, 0, target);
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            return;
        }
        if pct(m) < m.stats.aip(2, d) {
            let roll = modulo100(m);
            let attack = if roll < m.stats.aip(6, d) { mode::ATTACK2 } else { mode::ATTACK1 };
            change_mode_and_target(h, m, attack, target);
            return;
        }
    } else if m.ai.arg1 != 0 || pct(m) < m.stats.aip(3, d) {
        command_walk_to_unit(h, m, target, 0);
        return;
    }
    let rest = (0x18 - charge).max(6);
    if m.ai.arg0 > charge + rest {
        m.ai.arg0 = 0;
        m.ai.arg1 = 0;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Adjust movement and attack choices using the baboon's remaining life.
fn baboon<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let life = h.call(B::GetCurrentLifePercentage, &[me]);
    let velocity = i32::from(m.stats.velocity);
    let mut bonus = if velocity > 0 { i32::from(m.stats.run) * 100 / velocity } else { 0 };
    bonus = if bonus < 100 { 0 } else { (bonus - 100).min(0x78) };
    if m.ai.arg0 != 0 {
        let ticks = m.ai.arg0.wrapping_sub(1);
        m.ai.arg1 = 0;
        m.ai.arg0 = ticks;
        if ticks == 0 || life > 0x4B {
            let regen = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_HPREGEN, 0]);
            h.call(B::StatListSetUnitStat, &[me, UNITSTAT_HPREGEN, regen.wrapping_sub(m.ai.arg2), 0]);
        }
        if !p.engaged {
            if life > 0x4B {
                m.ai.arg0 = 0;
                set_path_overrides(h, m, 0xD, bonus, 0);
                command_walk_to_unit_path13(h, m, target, 7);
                return;
            }
        } else if pct(m) < 0x21 {
            let roll = pct(m);
            attack_if(h, m, roll, m.stats.aip(3, d), target);
            return;
        }
        if p.distance >= 0x18 && !is_monster_attacking(h, m) {
            if modulo100(m) < 0x21 {
                set_combat_state_and_approach(h, m, target, 4, false);
            }
            plan_next_ai_move(h, m, 0x14);
            return;
        }
        set_path_overrides(h, m, 2, bonus, 0);
        if walk_towards_unit_offset(h, m, target, 0xF, true) == 0 {
            if p.engaged {
                let roll = modulo100(m);
                attack_if(h, m, roll, m.stats.aip(3, d), target);
                return;
            }
            walk_random_offset(h, m, 5);
        }
        return;
    }
    if !p.engaged {
        command_walk_to_unit_path13(h, m, target, 7);
        return;
    }
    if is_monster_attacking(h, m) {
        if life < m.stats.aip(0, d) && modulo100(m) < 0x32 {
            m.ai.arg0 = m.seed.draw_below(5) as i32 + 2;
            let regen = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_HPREGEN, 0]);
            if regen != 0 {
                let extra = m.stats.aip(4, d).wrapping_mul(regen) / 8;
                m.ai.arg2 = extra;
                h.call(B::StatListSetUnitStat, &[me, UNITSTAT_HPREGEN, extra.wrapping_add(regen), 0]);
            } else {
                m.ai.arg2 = 0;
            }
            set_path_overrides(h, m, 2, bonus, 0);
            walk_towards_unit_offset(h, m, target, 0xF, false);
            return;
        }
        if m.ai.arg1 != 0 && modulo100(m) < 0x14 {
            set_combat_state_and_approach(h, m, target, 3, false);
            m.ai.arg1 = 0;
            return;
        }
    }
    if m.ai.arg1 != 0 && pct(m) >= m.stats.aip(2, d) {
        if modulo100(m) < m.stats.aip(1, d) {
            set_combat_state_and_approach(h, m, target, 3, false);
            m.ai.arg1 = 0;
        }
        plan_next_ai_move(h, m, 0xF);
        return;
    }
    m.ai.arg1 = 1;
    let roll = pct(m);
    attack_if(h, m, roll, m.stats.aip(3, d), target);
}

/// Check the closest threat and skill cooldown before choosing an attack.
fn sand_maggot<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let attacker = p.target;
    let (near, near_dist, _) = find_target_and_distance(h, m, false);
    let frame = h.frame() as i32;
    let cooled = |m: &AiMonster| frame as u32 > m.ai.arg1 as u32;
    if m.ai.arg0 < 3
        && attacker.is_none()
        && (near.is_none() || near_dist > 10)
        && cooled(m)
        && m.stats.skills[1] >= 0
    {
        cast_slot(h, m, 1, None);
        schedule_ai_think(h, m, 0x1E);
        m.ai.arg1 = m.stats.aip(4, d).wrapping_add(frame);
        m.ai.arg0 = 3;
        return;
    }
    if (attacker.is_some() || (near.is_some() && near_dist < 0x10)) && m.ai.arg0 == 3 && cooled(m) && m.stats.skills[0] >= 0 {
        cast_slot(h, m, 0, attacker);
        schedule_ai_think(h, m, 0x19);
        m.ai.arg1 = m.stats.aip(4, d).wrapping_add(frame);
        m.ai.arg0 = 1;
        return;
    }
    if m.ai.arg0 == 3 {
        schedule_ai_think(h, m, 0x14);
        return;
    }
    if h.call(B::GetCurrentLifePercentage, &[m.id as i32]) < 0x19
        && m.stats.skills[1] >= 0
        && near_dist < 7
        && cooled(m)
        && modulo100(m) < 0x14
    {
        cast_slot(h, m, 1, attacker);
        schedule_ai_think(h, m, 0x1E);
        m.ai.arg1 = m.stats.aip(4, d).wrapping_add(frame);
        m.ai.arg0 = 3;
        return;
    }
    if p.engaged && pct(m) < m.stats.aip(3, d) {
        change_mode_and_target(h, m, mode::ATTACK1, attacker);
        return;
    }
    if near.is_some() && near_dist < 0xF && modulo100(m) < m.stats.aip(1, d) {
        change_mode_and_target(h, m, mode::ATTACK2, near);
        return;
    }
    if pct(m) < 0x14 {
        set_combat_state_and_approach(h, m, attacker, 6, false);
        return;
    }
    if m.ai.arg2 < m.stats.aip(2, d) && modulo100(m) < m.stats.aip(0, d) {
        if m.ai.arg0 != 2 || m.stats.skills[2] < 0 {
            set_combat_state_and_approach(h, m, attacker, 6, false);
            m.ai.arg0 = 2;
            return;
        }
        m.ai.arg2 = m.ai.arg2.wrapping_add(1);
        m.ai.arg0 = 1;
        cast_slot(h, m, 2, attacker);
        schedule_ai_think(h, m, 0x14);
        return;
    }
    schedule_ai_think(h, m, 0xC);
}

/// Claw Viper color from `aip[5]`. Zero disables the effect, 2 selects red and other values select
/// blue.
fn viper_color<H: AiHost>(h: &mut H, m: &AiMonster, on: i32) {
    let d = h.difficulty();
    let state = match m.stats.aip(5, d) {
        0 => return,
        2 => STATE_RED,
        _ => STATE_BLUE,
    };
    h.call(B::SetState, &[m.id as i32, state, on]);
}

/// Activate the Claw Viper's color effect after validating the skill cast.
fn viper_skill<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) -> bool {
    let d = h.difficulty();
    if m.stats.skills[0] >= 0 && p.distance < m.stats.aip(1, d) && pct(m) < m.stats.aip(0, d) {
        let (tx, ty) = p.target.map_or((0, 0), |t| h.position(t));
        let skill = i32::from(m.stats.skills[0]);
        if validate_skill_at_position(h, m, skill, p.target, tx, ty) {
            cast_slot(h, m, 0, p.target);
            viper_color(h, m, 1);
            m.ai.arg0 = 1;
            return true;
        }
    }
    false
}

/// On a coin flip, walk toward the target or wait for `aip[4]` frames.
fn viper_wander<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if pct(m) < 0x32 {
        command_walk_to_unit(h, m, p.target, 7);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(4, d));
}

/// Clear the previous color effect, then attack, cast or wander.
fn claw_viper<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg0 != 0 {
        viper_color(h, m, 0);
    }
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            let roll = pct(m);
            attack_if(h, m, roll, m.stats.aip(3, d), p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(4, d));
        return;
    }
    if viper_skill(h, m, p) {
        return;
    }
    viper_wander(h, m, p);
}

/// Track a timed attack in addition to the viper's color and skill checks.
fn claw_viper_ex<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg0 != 0 {
        viper_color(h, m, 0);
    }
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK2, p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(4, d));
        return;
    }
    if p.distance < m.stats.aip(6, d) && pct(m) < m.stats.aip(3, d) {
        let frame = h.frame();
        if (m.ai.arg1 as u32) < frame {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            m.ai.arg1 = m.stats.aip(7, d).wrapping_add(frame as i32);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(4, d));
        return;
    }
    if viper_skill(h, m, p) {
        return;
    }
    viper_wander(h, m, p);
}

/// Validate the leap position before casting or walking into range.
fn sand_leaper<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if m.stats.skills[0] >= 0 && p.distance < 5 && pct(m) < m.stats.aip(0, d) {
        let skill = i32::from(m.stats.skills[0]);
        if validate_skill_at_position(h, m, skill, target, 0, 0) {
            cast_slot(h, m, 0, target);
            return;
        }
    }
    if p.engaged {
        if pct(m) < m.stats.aip(1, d) {
            change_mode_and_target(h, m, mode::ATTACK2, target);
            return;
        }
        plan_next_ai_move(h, m, 10);
        return;
    }
    if p.distance > 10 {
        set_path_overrides(h, m, 0, 0x4B, 0);
        walk_random_offset_around_unit(h, m, target, 5);
        return;
    }
    if pct(m) < m.stats.aip(2, d) {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    if pct(m) < m.stats.aip(3, d) {
        set_combat_state_and_approach(h, m, target, 4, false);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Closest ally of the same type. Slots hold the unit and distance.
pub(super) fn find_closest_ally_of_same_type<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    other: UnitId,
    w: &mut Scan,
) -> Option<UnitId> {
    if h.unit_type(other) == UNIT_MONSTER && other != m.id {
        let mine = h.call(B::TableMonStatsGetBaseId, &[m.id as i32]);
        let theirs = h.call(B::TableMonStatsGetBaseId, &[other as i32]);
        if mine == theirs && h.call(B::CheckIfMonsterIsDead, &[other as i32]) == 0 {
            let dist = distance_between(h, m.id, other);
            if dist < w[1] {
                w[0] = other as i32;
                w[1] = dist;
            }
        }
    }
    None
}

/// Attack in melee or seek a nearby ally during the approach.
fn panther_woman<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if p.engaged {
        if pct(m) < m.stats.aip(1, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(3, d));
        return;
    }
    if pct(m) < m.stats.aip(0, d) {
        set_path_overrides(h, m, 0, 0x4B, 0);
        command_walk_to_unit_path13(h, m, target, 7);
        return;
    }
    let mut w: Scan = [0; 10];
    w[1] = FAR;
    for_each(h, m, &mut w, Some(find_closest_ally_of_same_type::<H>), 1);
    let leash = m.stats.aip(2, d);
    if let Some(ally) = unit_at(w[0])
        && w[1] > leash.wrapping_mul(leash)
    {
        set_path_overrides(h, m, 0, 0x4B, 0);
        command_walk_to_unit(h, m, Some(ally), 7);
        return;
    }
    if pct(m) < 0x19 {
        set_combat_state_and_approach(h, m, target, 3, false);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}

/// Roll for a melee strike when engaged or walk toward the target.
fn swarm<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
    } else if pct(m) < m.stats.aip(0, d) {
        command_walk_to_unit(h, m, p.target, 7);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(1, d));
}

/// Coordinate the scarab's attacks with its owner through AI commands.
fn scarab<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let mut cmd = h.ai_cmd(m.id).map(|c| c[0]);
    if cmd.is_none() && p.distance < 0x14 && owner_unit(h, m, m.id) == Some(m.id) && pct(m) < m.stats.aip(4, d) {
        h.call(B::CreateMinion, &[m.id as i32, 1]);
        h.call(B::CreateAiCmdAndFill, &[m.id as i32, 1]);
        cmd = Some(1);
    }
    if cmd == Some(1) {
        if p.engaged && m.stats.skills[0] >= 0 {
            h.free_ai(m.id);
            cast_slot(h, m, 0, target);
            return;
        }
        set_path_overrides(h, m, 2, 100, 0);
        if command_walk_to_unit(h, m, target, 0) == 0 {
            h.free_ai(m.id);
        }
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(3, d) {
                cast_slot(h, m, 0, target);
                return;
            }
            let roll = pct(m);
            attack_if(h, m, roll, m.stats.aip(1, d), target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(2, d));
        return;
    }
    if m.ai.arg0 == 0 {
        set_combat_state_and_approach(h, m, target, 0, false);
        m.ai.arg0 = 1;
        return;
    }
    set_path_overrides(h, m, 2, 0, 4);
    command_walk_to_unit(h, m, target, 7);
    if pct(m) <= 10 {
        return;
    }
    m.ai.arg0 = 0;
}

/// Check attack state before approaching, wandering or striking.
fn mummy<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if is_monster_attacking(h, m) && !p.engaged {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    if p.distance > m.stats.aip(0, d) {
        if pct(m) < m.stats.aip(1, d) {
            walk_random_offset(h, m, 3);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(4, d));
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            let roll = pct(m);
            attack_if(h, m, roll, m.stats.aip(3, d), target);
            return;
        }
        // Schedule the next decision even when issuing a walk.
        plan_next_ai_move(h, m, m.stats.aip(4, d));
    }
    command_walk_to_unit(h, m, target, 7);
}

const UNITSTAT_HITPOINTS: i32 = 6;

/// Resurrection scan slots are corpse, wounded ally, match count, in-range count, maximum radius,
/// undead filter and type 8 permission.
pub(super) fn find_monster_to_resurrect<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    other: UnitId,
    w: &mut Scan,
) -> Option<UnitId> {
    if h.unit_type(other) != UNIT_MONSTER || other == m.id {
        return None;
    }
    let (me, o) = (m.id as i32, other as i32);
    if h.call(B::IsAllyOf, &[me, o]) == 0 {
        return None;
    }
    if h.call(B::StatsGetAlignment, &[o]) == 2 || flags_of(h, m, other) & 2 == 0 {
        return None;
    }
    if h.call(B::StatesHasUdeadFlagState, &[o]) != 0 {
        return None;
    }
    if w[5] != 0 {
        if h.call(B::MonsterIsMonsterUndead, &[o]) == 0 {
            return None;
        }
    } else {
        let class = h.unit_class(other);
        if h.monster_stats(class).map_or(0, |s| s.flags[1]) & 8 == 0 {
            return None;
        }
    }
    if w[6] == 0 && h.check_monster_type(other, 8) {
        return None;
    }
    if distance_between(h, m.id, other) > w[4] {
        return None;
    }
    w[3] = w[3].wrapping_add(1);
    let unit_mode = h.unit_mode(other);
    if unit_mode == mode::DEAD && h.call(B::StatesHasHideFlagState, &[o]) == 0 {
        w[2] = w[2].wrapping_add(1);
        w[0] = o;
        return None;
    }
    let life = h.call(B::StatsGetCurrentStat, &[o, UNITSTAT_HITPOINTS, 0]);
    let max = h.call(B::StatListGetMaxLifeFromUnit, &[o]);
    if max != life && unit_mode != mode::DEATH {
        w[2] = w[2].wrapping_add(1);
        w[1] = o;
    }
    None
}

/// Choose between melee, resurrection and support for wounded allies.
fn greater_mummy<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if p.engaged && pct(m) < m.stats.aip(0, d) {
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    if p.distance < 5 && pct(m) < m.stats.aip(0, d) {
        change_mode_and_target(h, m, mode::ATTACK2, target);
        return;
    }
    let mut w: Scan = [0; 10];
    let radius = m.stats.aip(4, d);
    w[4] = radius.wrapping_mul(radius);
    let special = super::ai_act1::spawn_class(h, 0xE5);
    if m.class_id == special {
        h.call(B::Quest09AICallbackGreaterMummy, &[m.id as i32]);
        let radius = radius + 10;
        w[4] = radius.wrapping_mul(radius);
        w[5] = 1;
        if d == 0 {
            w[6] = 1;
        }
    }
    for_each(h, m, &mut w, Some(find_monster_to_resurrect::<H>), 1);
    let (revive, damaged) = (unit_at(w[0]), unit_at(w[1]));
    if m.stats.skills[1] >= 0
        && let Some(ally) = damaged
        && pct(m) < m.stats.aip(2, d)
    {
        h.call(B::SetTargetUnitForDynamicUnit, &[m.id as i32, ally as i32]);
        cast_slot(h, m, 1, Some(ally));
        return;
    }
    if let Some(corpse) = revive
        && pct(m) < m.stats.aip(1, d)
    {
        let skill = i32::from(m.stats.skills[0]);
        if validate_skill_at_position(h, m, skill, Some(corpse), 0, 0) {
            h.call(B::SetTargetUnitForDynamicUnit, &[m.id as i32, corpse as i32]);
            command_skill_sequence(h, m, skill, Some(corpse), 0, 0);
            return;
        }
    }
    if m.stats.skills[2] >= 0 && pct(m) < m.stats.aip(3, d) {
        let (found, _, _) = find_target_and_distance(h, m, false);
        if found.is_some() {
            cast_slot(h, m, 2, found);
            return;
        }
    }
    if w[3] <= 0 {
        set_path_overrides(h, m, 0, 0x32, 0);
        command_walk_to_unit_min_step(h, m, target, 3);
        return;
    }
    if pct(m) < 0x32 {
        set_combat_state_and_approach(h, m, target, 3, false);
        return;
    }
    plan_next_ai_move(h, m, 6);
}

const UNITFLAG_TARGETABLE: u32 = 2;
const UNITFLAG_CANBEATTACKED: u32 = 4;
const UNITFLAG_ISVALIDTARGET: u32 = 8;
const LANDED_FLAGS: u32 = UNITFLAG_ISVALIDTARGET | UNITFLAG_CANBEATTACKED | UNITFLAG_TARGETABLE;

/// Take off and disable targeting and collision.
pub(super) fn clear_collision_and_reset_path<H: AiHost>(h: &mut H, m: &mut AiMonster) {
    m.flags &= !LANDED_FLAGS;
    let me = m.id as i32;
    for flag in [0x1000, 0x100] {
        let (x, y) = h.position(m.id);
        let room = room_arg(h, m.id);
        h.call(B::RemoveCollision, &[room, x, y, flag]);
    }
    h.call(B::PathSetUnitCollisionPattern, &[me, 5]);
    h.call(B::PathSetMoveTestCollisionMask, &[me, 0]);
    restart_ai_think(h, m, 0xC);
}

/// Land and restore targeting and small-unit collision.
pub(super) fn shrink_collision_size<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    m.flags |= LANDED_FLAGS;
    if h.collision_pattern(m.id) == 1 {
        return false;
    }
    let me = m.id as i32;
    let (x, y) = h.position(m.id);
    let room = room_arg(h, m.id);
    if h.call(B::ServerUnitRelocateUnit, &[me, room, x, y, 0, 0]) == 0 {
        return false;
    }
    let (x, y) = h.position(m.id);
    let room = room_arg(h, m.id);
    // Small unit collision pattern (1).
    h.call(B::AddCollisionType, &[room, x, y, 1, 0x100]);
    h.call(B::PathSetUnitCollisionPattern, &[me, 1]);
    h.call(B::PathSetMoveTestCollisionMask, &[me, 0x3C01]);
    restart_ai_think(h, m, 0xC);
    true
}

/// Low-life target slots hold the unit, distance and life percentage.
pub(super) fn find_low_hp_target<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let kind = h.unit_type(other);
    if (kind == UNIT_MONSTER || kind == super::ai::UNIT_PLAYER)
        && other != m.id
        && h.call(B::CheckIfMonsterIsDead, &[other as i32]) == 0
    {
        let dist = distance_between(h, m.id, other);
        if dist <= w[1] {
            let life = h.call(B::StatsGetCurrentStat, &[other as i32, UNITSTAT_HITPOINTS, 0]);
            let max = h.call(B::StatListGetMaxLifeFromUnit, &[other as i32]);
            if life <= (max / 100).wrapping_mul(w[2]) {
                w[0] = other as i32;
                w[1] = dist;
            }
        }
    }
    None
}

/// Distance from a unit to a point.
pub(super) fn distance_to_coords<H: AiHost>(h: &H, unit: UnitId, x: i32, y: i32) -> i32 {
    let (ux, uy) = h.position(unit);
    let dx = ux.wrapping_sub(x).wrapping_abs();
    let dy = uy.wrapping_sub(y).wrapping_abs();
    if dx > dy { (dy + dx * 2) / 2 } else { (dx + dy * 2) / 2 }
}

/// Orders movement to a point.
pub(super) fn command_move_to_position<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32, anim_mode: u32) -> i32 {
    h.set_step_num(m.id, 1);
    let change = super::ai::ModeChange { x, y, ..super::ai::init_mode_change(anim_mode) };
    h.transition(m, change, true)
}

/// Land and step aside (the Vulture's touch-down).
fn vulture_land<H: AiHost>(h: &mut H, m: &mut AiMonster, around: UnitId) -> bool {
    if shrink_collision_size(h, m) {
        move_to_distance(h, m, around, 9, 2, 3);
        restart_ai_think(h, m, 12);
        m.ai.arg0 = -1;
        return true;
    }
    false
}

/// Manage flight, landing and target approach across successive decisions.
fn vulture<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let mut turns = m.ai.arg0;
    if target.is_none() {
        if turns < 1 {
            restart_ai_think(h, m, 12);
            return;
        }
        if vulture_land(h, m, m.id) {
            return;
        }
    }
    // A missing target counts as distance zero.
    let far = target.map_or(0, |t| distance_between(h, m.id, t)) > 144;
    if let Some(t) = target
        && h.room(t) != h.room(m.id)
        && far
    {
        if turns >= 1 {
            if vulture_land(h, m, m.id) {
                return;
            }
        } else {
            command_walk_to_distance(h, m, t, 9, 0);
            return;
        }
    }
    if turns == 0 && owner_unit(h, m, m.id).is_none() && target.is_some() && far && modulo100(m) < 60 {
        clear_collision_and_reset_path(h, m);
        m.ai.arg0 = m.seed.draw_masked(8) as i32 + 24;
        move_to_distance(h, m, target.unwrap_or(0), 8, 8, 8);
        restart_ai_think(h, m, 12);
        return;
    }
    let mut w: Scan = [0; 10];
    w[1] = 121;
    w[2] = m.stats.aip(2, d);
    for_each(h, m, &mut w, Some(find_low_hp_target::<H>), 1);
    let mut try_landing = false;
    if turns > 1 {
        if w[0] != 0 || (p.distance < 6 && modulo100(m) < 15) {
            m.ai.arg0 = 1;
            turns = 1;
            try_landing = true;
        } else {
            clear_collision_and_reset_path(h, m);
            let (px, py) = h.position(m.id);
            if m.ai.arg1 != 0 && m.ai.arg2 != 0 && distance_to_coords(h, m.id, m.ai.arg1, m.ai.arg2) > 1 {
                let size = h.unit_size_x(m.id);
                let (lx, ly) = (m.ai.arg1, m.ai.arg2);
                let near_target = target.and_then(|t| {
                    let room = room_arg(h, t);
                    h.free_coordinates(room, lx, ly, size, 0xFFFF, 1)
                });
                let found = near_target.or_else(|| {
                    let room = room_arg(h, m.id);
                    h.free_coordinates(room, lx, ly, size, 0xFFFF, 1)
                });
                if let Some((_, x, y)) = found {
                    m.ai.arg1 = x;
                    m.ai.arg2 = y;
                }
                m.ai.arg0 = m.ai.arg0.wrapping_sub(1);
                set_path_overrides(h, m, 7, 0, 0);
                let (x, y) = (m.ai.arg1, m.ai.arg2);
                command_move_to_position(h, m, x, y, 8);
                restart_ai_think(h, m, 12);
                return;
            }
            let radius = turns + 8;
            let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
            let mut mx = tx - radius + m.seed.draw_below(2 * radius) as i32;
            let mut my = ty - radius + m.seed.draw_below(2 * radius) as i32;
            let min_dist = (radius << 1).clamp(12, 36);
            while distance_to_coords(h, m.id, mx, my) < min_dist {
                if mx < px {
                    mx -= 1;
                } else if mx > px {
                    mx += 1;
                }
                if my < py {
                    my -= 1;
                } else if my > py {
                    my += 1;
                }
                if mx == px && my == py {
                    mx += 1;
                    my += 1;
                }
            }
            m.ai.arg1 = mx;
            m.ai.arg2 = my;
            set_path_overrides(h, m, 1, 0, 0);
            command_move_to_position(h, m, mx, my, 8);
            restart_ai_think(h, m, 12);
            m.ai.arg0 = m.ai.arg0.wrapping_sub(1);
            return;
        }
    } else if turns >= 1 {
        try_landing = true;
    }
    if try_landing {
        if vulture_land(h, m, target.unwrap_or(0)) {
            return;
        }
        m.ai.arg0 = 8;
        restart_ai_think(h, m, 12);
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
        } else {
            restart_ai_think(h, m, m.stats.aip(1, d));
        }
        return;
    }
    if turns != -1 && modulo100(m) >= m.stats.aip(4, d) {
        restart_ai_think(h, m, m.stats.aip(1, d));
        return;
    }
    if modulo100(m) < m.stats.aip(3, d) {
        set_combat_state_and_approach(h, m, target, 6, false);
    } else {
        command_walk_to_distance(h, m, target.unwrap_or(0), 9, 0);
    }
    m.ai.arg0 = 0;
    restart_ai_think(h, m, 12);
}

/// Use the larva's attack state to decide when to strike or close in.
fn maggot_larva<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if m.ai.arg0 == 0 && pct(m) < m.stats.aip(0, d) {
            m.ai.arg0 = 1;
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
        m.ai.arg0 = 0;
        let delay = m.stats.aip(1, d);
        plan_next_ai_move(h, m, delay);
        return;
    }
    m.ai.arg0 = 0;
    if pct(m) < m.stats.aip(2, d) {
        command_walk_to_unit(h, m, p.target, 1);
        return;
    }
    let delay = m.stats.aip(3, d);
    plan_next_ai_move(h, m, delay);
}

/// Cast the hatch skill once and kill the egg on the next decision.
fn maggot_egg<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.stats.skills[0] >= 0 && m.ai.arg0 != 1 && pct(m) < m.stats.aip(1, d) {
        cast_slot(h, m, 0, p.target);
        restart_ai_think(h, m, m.stats.aip(0, d));
        m.ai.arg0 = 1;
        return;
    }
    if m.ai.arg0 == 1 {
        let me = m.id as i32;
        let killer = h.call(B::GetTargetEx, &[me]);
        h.server_kill_monster(m, unit_at(killer));
    }
    let delay = m.stats.aip(0, d);
    plan_next_ai_move(h, m, delay);
}

/// Select Duriel's skill before attacking or closing to melee range.
fn duriel<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    if m.stats.skills[3] >= 0 && h.call(B::GetRightSkill, &[me]) == 0 {
        let skill = i32::from(m.stats.skills[3]);
        h.call(B::SetSkill, &[me, skill, m.stats.aip(0, d), 1]);
        h.call(B::ServerSelectSkill, &[me, 0, skill, -1]);
    }
    if p.engaged {
        for (slot, k) in [(2, 1), (1, 2)] {
            if m.stats.skills[slot] >= 0 && pct(m) < m.stats.aip(k, d) {
                cast_slot(h, m, slot, target);
                return;
            }
        }
        let attack = if pct(m) < m.stats.aip(3, d) { mode::ATTACK2 } else { mode::ATTACK1 };
        change_mode_and_target(h, m, attack, target);
        return;
    }
    if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(4, d) {
        cast_slot(h, m, 0, target);
        return;
    }
    set_path_overrides(h, m, 0xD, 0, 0);
    command_walk_to_unit(h, m, target, 7);
}

/// Check range, spawn timer and placement before releasing a monster.
fn sarcophagus<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.distance > 0x19 {
        plan_next_ai_move(h, m, 0x19);
        return;
    }
    if m.ai.arg1 > m.stats.aip(2, d) {
        m.flags |= super::ai_act1::UNITFLAG_NOTC;
        super::ai_move::command_skill_at_position(h, m, mode::DEATH, 0, 0);
        return;
    }
    let since = (h.frame() as i32).wrapping_sub(m.ai.arg0).wrapping_abs();
    if m.stats.skills[0] >= 0 && since >= m.stats.aip(0, d) {
        let class = super::ai_act1::spawn_class(h, 0xE4);
        if super::ai_act1::can_spawn_here(h, m, class) {
            m.ai.arg0 = h.frame() as i32;
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            cast_slot(h, m, 0, p.target);
            return;
        }
    }
    let roll = m.seed.draw();
    let delay = roll.wrapping_add(2u32.wrapping_sub(roll / 10).wrapping_mul(10));
    plan_next_ai_move(h, m, delay as i32);
}

/// Track the beast's timed skill and death across decisions.
fn elemental_beast<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if m.ai.arg0 == 2 {
        h.server_kill_monster(m, target);
        return;
    }
    if m.ai.arg0 == 0 && (p.distance < m.stats.aip(1, d) || is_monster_attacking(h, m)) {
        change_mode_and_target(h, m, mode::SKILL1, target);
        m.ai.arg0 = 1;
        return;
    }
    if m.ai.arg0 == 1 {
        if !p.engaged {
            if modulo100(m) < m.stats.aip(0, d) {
                command_walk_to_unit(h, m, target, 0);
                return;
            }
            walk_random_offset(h, m, 8);
            return;
        }
        change_mode_and_target(h, m, mode::SKILL1, target);
        let frame = h.frame().wrapping_add(1);
        h.set_event(m.id, 0, frame);
        m.ai.arg0 = 2;
        return;
    }
    let delay = m.stats.aip(2, d);
    plan_next_ai_move(h, m, delay);
}

/// Strike in melee or move to the chosen distance.
fn flying_scimitar<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if p.engaged {
        if pct(m) < m.stats.aip(1, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if pct(m) < m.stats.aip(3, d) {
            set_combat_state_and_approach(h, m, target, 2, false);
            return;
        }
    } else {
        if pct(m) < m.stats.aip(0, d) {
            if let Some(t) = target {
                command_walk_to_distance(h, m, t, 8, 1);
            }
            return;
        }
        if pct(m) < m.stats.aip(0, d) {
            command_walk_to_unit(h, m, target, 7);
            return;
        }
    }
    let delay = m.stats.aip(2, d);
    plan_next_ai_move(h, m, delay);
}

const UNITSTAT_FIRERESIST: i32 = 39;
const UNITSTAT_COLDRESIST: i32 = 43;

/// Choose a spell or reposition using target distance and cooldowns.
fn summoner<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let t = super::ai_move::arg(target);
    let dist = p.distance;
    if m.ai.arg0 == 0 {
        h.call(B::Quest13AICallbackSummoner, &[]);
        m.ai.arg0 = 1;
    }
    if dist < 5 && pct(m) < m.stats.aip(5, d) {
        walk_towards_unit_offset(h, m, target, 6, false);
    }
    let cold = h.call(B::StatsGetCurrentStat, &[t, UNITSTAT_COLDRESIST, 0]);
    let fire = h.call(B::StatsGetCurrentStat, &[t, UNITSTAT_FIRERESIST, 0]);
    let mut prefer_cold = fire >= cold;
    let (x, y) = target.map_or((0, 0), |u| h.position(u));
    if pct(m) < m.stats.aip(0, d) {
        if m.stats.skills[4] >= 0 && pct(m) < m.stats.aip(1, d) {
            let (skill, skill_mode) = (i32::from(m.stats.skills[4]), m.stats.sk_mode[4]);
            super::ai_move::cast_skill(h, m, skill_mode, skill, target, x, y);
            return;
        }
        let (found, _, _) = find_target_and_distance(h, m, false);
        if pct(m) > m.stats.aip(2, d) {
            prefer_cold = !prefer_cold;
        }
        let cast = |h: &mut H, m: &mut AiMonster, slot: usize, at: Option<UnitId>| {
            let (skill, skill_mode) = (i32::from(m.stats.skills[slot]), m.stats.sk_mode[slot]);
            super::ai_move::cast_skill(h, m, skill_mode, skill, at, x, y);
        };
        let frost = |h: &mut H, m: &mut AiMonster| -> bool {
            let frame = h.frame() as i32;
            if m.stats.skills[1] >= 0 && frame > m.ai.arg1 && dist < m.stats.aip(6, d) {
                m.ai.arg1 = m.stats.aip(3, d).wrapping_add(frame);
                cast(h, m, 1, target);
                return true;
            }
            false
        };
        if prefer_cold {
            if frost(h, m) {
                return;
            }
            if m.stats.skills[0] >= 0 && found.is_some() && dist < m.stats.aip(7, d) {
                cast(h, m, 0, found);
                return;
            }
        }
        let frame = h.frame() as i32;
        if m.stats.skills[3] >= 0 && frame > m.ai.arg2 {
            m.ai.arg2 = m.stats.aip(4, d).wrapping_add(frame);
            cast(h, m, 3, target);
            return;
        }
        if m.stats.skills[2] >= 0 && found.is_some() && dist < m.stats.aip(7, d) {
            cast(h, m, 2, found);
            return;
        }
        if !prefer_cold && frost(h, m) {
            return;
        }
        if m.stats.skills[4] >= 0 {
            cast(h, m, 4, target);
            return;
        }
    }
    walk_random_offset(h, m, 4);
}

/// Suppress experience rewards.
const UNITFLAG_NOXP: u32 = 0x0400_0000;

/// Resolve spawn parameters and room placement for the queen's brood.
fn sand_maggot_queen<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg2 != 0 {
        let delay = m.stats.aip(1, d).wrapping_mul(0x19);
        plan_next_ai_move(h, m, delay);
        m.ai.arg2 = 0;
        return;
    }
    if m.ai.arg1 == 0 && m.ai.arg0 < m.stats.aip(0, d) {
        let (x, y) = h.position(m.id);
        command_move_to_position(h, m, x, y, mode::SKILL1);
        restart_ai_think(h, m, m.stats.aip(1, d));
        m.ai.arg1 = 1;
        return;
    }
    if m.ai.arg1 == 0 {
        return;
    }
    // The class callback answers the queen's own spawner class.
    let (class, x, y, spawn_mode) = h.spawn_parameters(m.id, Some(m.ai.generic_spawner));
    let room = room_arg(h, m.id);
    let better = h.call(B::RoomFindBetterNearbyRoom, &[room, x, y]);
    if better >= 0 {
        let spawned = h.call(B::SpawnMonsterAtRoomPos, &[better, x, y, class, spawn_mode as i32, 2, 0x42]);
        if let Some(u) = unit_at(spawned) {
            let flags = h.unit_flags(u) | UNITFLAG_NOXP;
            h.set_unit_flags(u, flags);
            m.ai.arg0 = m.ai.arg0.wrapping_add(1);
        }
    }
    restart_ai_think(h, m, m.stats.aip(1, d));
    m.ai.arg1 = 0;
    m.ai.arg2 = 1;
}

/// Aim offsets for desert turrets.
const TURRET_AIM: [i32; 16] = [1, 1, 0, 1, -1, 1, -1, 0, -1, -1, 0, -1, 1, -1, 1, 0];
/// Next turret aim indexed by facing octant and previous aim.
const TURRET_SWEEP: [i32; 64] = [
    0, 0, 1, 2, 5, 6, 7, 0, 1, 1, 1, 2, 3, 6, 7, 0, 1, 2, 2, 2, 3, 4, 7, 0, 1, 2, 3, 3, 3, 4, 5, 6, //
    1, 2, 3, 4, 4, 4, 5, 6, 7, 2, 3, 4, 5, 5, 5, 6, 7, 0, 3, 4, 5, 6, 6, 6, 7, 0, 1, 4, 5, 6, 7, 7,
];

/// Sweep the turret's aim across the facing octant between shots.
fn desert_turret<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let frame = h.frame() as i32;
    if m.stats.skills[0] >= 0 && m.ai.arg0 == 0 {
        cast_slot(h, m, 0, None);
        m.ai.arg2 = 0;
        m.ai.arg0 = frame;
        return;
    }
    if (frame as u32) < m.ai.arg0 as u32 {
        plan_next_ai_move(h, m, 10);
        return;
    }
    let target = p.target;
    if p.distance > m.stats.aip(3, d) {
        if m.ai.arg1 > 0 {
            m.ai.arg1 -= 1;
        }
        plan_next_ai_move(h, m, 0xF);
        return;
    }
    let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
    let (mx, my) = h.position(m.id);
    let dir = h.call(B::GetDirectionToCoords, &[me, tx, ty]);
    // A negative aim stays negative after the remainder. Invalid indices fall back to direction 0.
    let previous = m.ai.arg2 % 8;
    let octant = h.call(B::MonstersGetGfxOffsetTable2, &[dir & 0xFF]) & 0xFF;
    let index = previous + (octant % 8) * 8;
    let aim = usize::try_from(index).ok().and_then(|i| TURRET_SWEEP.get(i)).copied().unwrap_or(0);
    m.ai.arg2 = aim;
    let reach = m.stats.aip(4, d);
    let ax = TURRET_AIM[(aim * 2) as usize].wrapping_mul(reach).wrapping_add(mx);
    let ay = TURRET_AIM[(aim * 2 + 1) as usize].wrapping_mul(reach).wrapping_add(my);
    h.call(B::SetTargetUnitForDynamicUnit, &[me, super::ai_move::arg(target)]);
    let skill = i32::from(m.stats.skills[0]);
    if skill >= 0
        && validate_skill_at_position(h, m, skill, target, ax, ay)
        && validate_skill_at_position(h, m, skill, target, tx, ty)
    {
        let skill_mode = m.stats.sk_mode[0];
        super::ai_move::cast_skill(h, m, skill_mode, skill, None, ax, ay);
        h.call(B::SetSP1, &[me, i32::from(ax as i16), i32::from(ay as i16)]);
        m.ai.arg1 = m.ai.arg1.wrapping_add(1);
        let frame = h.frame() as i32;
        if m.ai.arg1 > m.stats.aip(1, d) {
            m.ai.arg0 = m.stats.aip(2, d).wrapping_add(frame);
            m.ai.arg1 = 0;
            return;
        }
        m.ai.arg0 = m.stats.aip(0, d).wrapping_add(frame);
        return;
    }
    if m.ai.arg1 > 0 {
        m.ai.arg1 -= 1;
    }
    plan_next_ai_move(h, m, 10);
}

/// Use a frame timer to pace tower attacks.
fn arcane_tower<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg1 == 0 {
        m.ai.arg1 = m.stats.aip(0, d);
    }
    let frame = h.frame() as i32;
    if (frame as u32) < m.ai.arg2 as u32 {
        plan_next_ai_move(h, m, 10);
        return;
    }
    if m.stats.skills[0] >= 0 && m.ai.arg0 == 0 {
        cast_slot(h, m, 0, p.target);
        m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
        let frame = h.frame() as i32;
        if m.ai.arg1 <= 0 {
            m.ai.arg0 = 1;
            m.ai.arg1 = m.stats.aip(3, d);
            m.ai.arg2 = m.stats.aip(2, d).wrapping_add(frame);
            return;
        }
        m.ai.arg2 = m.stats.aip(1, d).wrapping_add(frame);
        return;
    }
    change_mode_and_target(h, m, mode::ATTACK1, p.target);
    m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
    let frame = h.frame() as i32;
    if m.ai.arg1 <= 0 {
        m.ai.arg0 = 0;
        m.ai.arg1 = m.stats.aip(0, d);
        m.ai.arg2 = m.stats.aip(4, d).wrapping_add(frame);
        return;
    }
    m.ai.arg2 = m.stats.aip(5, d).wrapping_add(frame);
}

/// Check the closest threat and nearby allies before throwing or moving.
fn panther_javelin<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let primary = p.target;
    let (closest, dist, _) = find_target_and_distance(h, m, false);
    if dist < 8 && pct(m) < m.stats.aip(3, d) {
        walk_towards_unit_offset(h, m, primary, 0x10, true);
        return;
    }
    if dist > m.stats.aip(5, d) - 6 && pct(m) < m.stats.aip(0, d) {
        walk_random_offset_around_unit(h, m, primary, 4);
        return;
    }
    if closest.is_none() || dist >= m.stats.aip(5, d) {
        let mut w: Scan = [0; 10];
        w[1] = FAR;
        for_each(h, m, &mut w, Some(find_closest_ally_of_same_type::<H>), 1);
        if let Some(ally) = unit_at(w[0])
            && w[1] > m.stats.aip(2, d)
        {
            command_walk_to_unit(h, m, Some(ally), 7);
            return;
        }
        let delay = m.stats.aip(4, d);
        plan_next_ai_move(h, m, delay);
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        change_mode_and_target(h, m, mode::ATTACK1, closest);
        return;
    }
    let delay = m.stats.aip(4, d);
    plan_next_ai_move(h, m, delay);
}
