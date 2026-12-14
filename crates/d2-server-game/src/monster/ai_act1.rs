//! Act I monster and trap decisions. Zombie, Fallen and Quill Rat behavior lives in `ai.rs`.

use super::ai::{
    AiHost, AiMonster, AiParam, Think, UnitId, change_mode_and_target, command_walk_to_unit,
    is_monster_attacking, mode, plan_next_ai_move, set_path_overrides, walk_random_offset,
};
use super::ai_move::{
    cast_skill, command_run_away_from_unit, command_skill_at_position, command_run_to_unit_min_step, command_skill_sequence, command_walk_to_distance,
    command_walk_to_unit_min_step, command_walk_to_unit_path13, set_combat_state_and_approach,
    validate_skill_at_position, walk_towards_unit_offset,
};
use super::ai_scan::{Scan, find_fallen_for_revival, find_target_and_distance, for_each, room_arg, unit_at};
use super::boundary::B;
use super::ai::EVENT_AI_THINK;
use super::ai_move::command_move_to_coords;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkSkeleton",
    "ThinkBrute",
    "ThinkBighead",
    "ThinkBloodHawk",
    "ThinkWraith",
    "ThinkCorruptRogue",
    "ThinkGoatman",
    "ThinkFallenShaman",
    "ThinkCorruptArcher",
    "ThinkCorruptLancer",
    "ThinkSkeletonBow",
    "ThinkSkeletonMage",
    "InitializeSpawnTimerInit",
    "ThinkFoulCrowNest",
    "ThinkSmith",
    "ThinkGriswold",
    "ThinkNone",
    "ThinkIdle",
    "AndarielAi_DecideSkillCast",
    "ThinkTrapMissile",
    "ThinkTrapRightArrow",
    "ThinkTrapLeftArrow",
    "ThinkTrapPoison",
    "ThinkTrapNova",
    "ThinkTrapMelee",
    "ThinkSpirit",
    "InitializeBloodRaven",
    "ThinkBloodRaven",
    "ThinkTrappedSoul",
    "ThinkTownRogue",
    "ThinkSpecialTownRogue",
    "Think7TIllusion",
    "ThinkGargoyleTrap",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkSkeleton" => skeleton::<H>,
        "ThinkBrute" => brute::<H>,
        "ThinkBighead" => bighead::<H>,
        "ThinkBloodHawk" => blood_hawk::<H>,
        "ThinkWraith" => wraith::<H>,
        "ThinkCorruptRogue" => corrupt_rogue::<H>,
        "ThinkGoatman" => goatman::<H>,
        "ThinkFallenShaman" => fallen_shaman::<H>,
        "ThinkCorruptArcher" => corrupt_archer::<H>,
        "ThinkCorruptLancer" => corrupt_lancer::<H>,
        "ThinkSkeletonBow" => skeleton_bow::<H>,
        "ThinkSkeletonMage" => skeleton_mage::<H>,
        "InitializeSpawnTimerInit" => spawn_timer_init::<H>,
        "ThinkFoulCrowNest" => foul_crow_nest::<H>,
        "ThinkSmith" => smith::<H>,
        "ThinkGriswold" => griswold::<H>,
        "ThinkNone" => none::<H>,
        "ThinkIdle" => idle::<H>,
        "AndarielAi_DecideSkillCast" => andariel::<H>,
        "ThinkTrapMissile" => trap_missile::<H>,
        "ThinkTrapRightArrow" => trap_right_arrow::<H>,
        "ThinkTrapLeftArrow" => trap_left_arrow::<H>,
        "ThinkTrapPoison" => trap_poison::<H>,
        "ThinkTrapNova" => trap_nova::<H>,
        "ThinkTrapMelee" => trap_melee::<H>,
        "ThinkSpirit" => spirit::<H>,
        "InitializeBloodRaven" => blood_raven_init::<H>,
        "ThinkBloodRaven" => blood_raven::<H>,
        "ThinkTrappedSoul" => trapped_soul::<H>,
        "ThinkTownRogue" => town_rogue::<H>,
        "ThinkSpecialTownRogue" => town_rogue::<H>,
        "Think7TIllusion" => illusion_7t::<H>,
        "ThinkGargoyleTrap" => gargoyle_trap::<H>,
        _ => return None,
    })
}

/// Advance the seed and take the low word modulo 100.
pub(super) fn pct(m: &mut AiMonster) -> i32 {
    (m.seed.draw() % 100) as i32
}

/// The engaged melee choice shared by many think functions: attack 1 below
/// aip[3], attack 2 otherwise (one roll).
fn attack_by_aip3<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>) {
    let d = h.difficulty();
    let attack = if pct(m) < m.stats.aip(3, d) { mode::ATTACK1 } else { mode::ATTACK2 };
    change_mode_and_target(h, m, attack, target);
}

/// Roll for a melee attack when engaged or approach the target.
fn skeleton<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            attack_by_aip3(h, m, p.target);
            return;
        }
    } else if pct(m) < m.stats.aip(0, d) {
        command_walk_to_unit(h, m, p.target, 7);
        return;
    }
    let delay = m.stats.aip(1, d);
    plan_next_ai_move(h, m, delay);
}

/// Choose a melee attack or adjust the approach using remaining life.
fn brute<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            attack_by_aip3(h, m, p.target);
        } else if pct(m) < m.stats.aip(2, d) {
            set_combat_state_and_approach(h, m, p.target, 4, false);
        } else {
            plan_next_ai_move(h, m, 0xF);
        }
        return;
    }
    let life = h.call(B::GetCurrentLifePercentage, &[m.id as i32]).clamp(0x28, 100);
    set_path_overrides(h, m, 0, 100 - life, 0);
    command_walk_to_unit_path13(h, m, p.target, 7);
}

/// Check attack state, health and target range before striking or closing in.
fn bighead<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if !p.engaged && is_monster_attacking(h, m) {
        change_mode_and_target(h, m, mode::ATTACK2, target);
        return;
    }
    let life = h.call(B::GetCurrentLifePercentage, &[m.id as i32]);
    let found = |h: &mut H, m: &mut AiMonster| find_target_and_distance(h, m, true).0.is_some();
    if life >= m.stats.aip(0, d) {
        if p.engaged {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if p.distance < 0xF && found(h, m) && (m.seed.draw_below(100) as i32) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK2, target);
            return;
        }
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    if p.distance < 3 {
        set_path_overrides(h, m, 0, 0x32, 0);
        if walk_towards_unit_offset(h, m, target, 5, true) == 0 {
            change_mode_and_target(h, m, mode::ATTACK2, target);
        }
        return;
    }
    if p.distance > 0xF {
        command_walk_to_unit_min_step(h, m, target, 6);
        return;
    }
    if found(h, m) && (m.seed.draw_below(100) as i32) < m.stats.aip(3, d) {
        change_mode_and_target(h, m, mode::ATTACK2, target);
        return;
    }
    if (m.seed.draw_below(100) as i32) >= m.stats.aip(1, d) {
        plan_next_ai_move(h, m, 10);
    } else {
        set_combat_state_and_approach(h, m, target, 3, false);
    }
}

/// Alternate attack runs with repositioning around the target.
fn blood_hawk<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let target = p.target;
    if m.ai.arg0 == 1 && p.engaged {
        m.ai.arg0 = 0;
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    m.ai.arg0 = 0;
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
    } else {
        if pct(m) < m.stats.aip(0, d) {
            let velocity = m.stats.aip(4, d);
            set_path_overrides(h, m, 0, velocity, p.distance as u8);
            m.ai.arg0 = 1;
            command_walk_to_unit(h, m, target, 0);
            return;
        }
        if p.distance > 3 {
            if pct(m) < m.stats.aip(1, d) {
                set_path_overrides(h, m, 0, -0x32, 0);
                walk_random_offset(h, m, 4);
            } else {
                set_path_overrides(h, m, 0, 0, 0);
                walk_random_offset(h, m, 3);
            }
            return;
        }
    }
    let velocity = m.stats.aip(3, d);
    set_path_overrides(h, m, 0, velocity, 0);
    if walk_towards_unit_offset(h, m, target, 4, true) == 0 {
        change_mode_and_target(h, m, mode::ATTACK1, target);
    }
}

/// The Wraith and Goatman shape: engaged attack roll on aip[2]; otherwise an
/// approach roll on aip[0]; idle aip[1] frames on a miss.
fn engage_or_approach<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    p: &AiParam,
    approach: fn(&mut H, &mut AiMonster, Option<UnitId>),
) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
    } else if pct(m) < m.stats.aip(0, d) {
        approach(h, m, p.target);
        return;
    }
    let delay = m.stats.aip(1, d);
    plan_next_ai_move(h, m, delay);
}

/// Use the shared attack roll and approach to a chosen distance.
fn wraith<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    engage_or_approach(h, m, p, |h, m, t| {
        // Target selection supplies a target for this decision.
        if let Some(t) = t {
            command_walk_to_distance(h, m, t, 0xC, 0);
        }
    });
}

/// Use the shared attack roll and walk directly to the target.
fn goatman<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    engage_or_approach(h, m, p, |h, m, t| {
        command_walk_to_unit(h, m, t, 7);
    });
}

/// Difficulty stored in the level data.
pub(super) fn level_difficulty<H: AiHost>(h: &mut H, m: &AiMonster) -> i32 {
    let room = room_arg(h, m.id);
    h.call(B::MonsterInitLevelDifficultyScaling, &[room, m.id as i32])
}

/// Use level difficulty when choosing whether to rush the target.
fn corrupt_rogue<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let level_difficulty = level_difficulty(h, m);
    let d = h.difficulty();
    let rush = |h: &mut H, m: &mut AiMonster| {
        let velocity = m.stats.aip(3, h.difficulty());
        set_path_overrides(h, m, 0xD, velocity, 0);
        command_run_to_unit_min_step(h, m, p.target, 3);
    };
    if p.distance > level_difficulty.wrapping_mul(-3).wrapping_add(0x14) {
        rush(h, m);
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
    } else if pct(m) < m.stats.aip(0, d) {
        if pct(m) < m.stats.aip(4, d) {
            rush(h, m);
        } else {
            command_walk_to_unit(h, m, p.target, 7);
        }
        return;
    }
    let delay = m.stats.aip(1, d);
    plan_next_ai_move(h, m, delay);
}

/// Check for a Fallen to revive before choosing a ranged attack.
fn fallen_shaman<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if p.engaged && pct(m) < m.stats.aip(2, d) {
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    let mut w: Scan = [0; 10];
    let radius = m.stats.aip(3, d);
    w[3] = radius.wrapping_mul(radius);
    if !h.check_monster_type(m.id, 8) || h.check_monster_type(m.id, 4) {
        for_each(h, m, &mut w, None, 9);
    } else {
        for_each(h, m, &mut w, Some(find_fallen_for_revival::<H>), 1);
    }
    if pct(m) < m.stats.aip(0, d) {
        h.call(B::CreateMinion, &[m.id as i32, 1]);
    }
    let revive = unit_at(w[0]);
    if revive.is_some() && w[1] != 0 && pct(m) < m.stats.aip(0, d) {
        let skill = i32::from(m.stats.skills[0]);
        if validate_skill_at_position(h, m, skill, revive, 0, 0) {
            command_skill_sequence(h, m, skill, revive, 0, 0);
            return;
        }
    }
    let skill1 = i32::from(m.stats.skills[1]);
    let skill1_mode = m.stats.sk_mode[1];
    if target.is_some() && p.distance < m.stats.aip(4, d) && pct(m) < m.stats.aip(1, d) {
        cast_skill(h, m, skill1_mode, skill1, target, 0, 0);
        return;
    }
    let (alternate, distance, _) = find_target_and_distance(h, m, false);
    if alternate.is_some() && distance < m.stats.aip(4, d) && pct(m) < m.stats.aip(1, d) {
        cast_skill(h, m, skill1_mode, skill1, alternate, 0, 0);
        return;
    }
    if pct(m) < m.stats.aip(2, d) {
        set_combat_state_and_approach(h, m, target, 3, false);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// The engaged ranged-skill choice: skill k (k = 1, 2) on an aip roll, then
/// skill 0, then a plain attack.
fn cast_or_attack<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, odds: [(usize, usize); 2]) {
    let d = h.difficulty();
    for (slot, k) in odds {
        if m.stats.skills[slot] >= 0 && (m.seed.draw_below(100) as i32) < m.stats.aip(k, d) {
            let (skill, skill_mode) = (i32::from(m.stats.skills[slot]), m.stats.sk_mode[slot]);
            cast_skill(h, m, skill_mode, skill, target, 0, 0);
            return;
        }
    }
    if m.stats.skills[0] >= 0 {
        let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
        cast_skill(h, m, skill_mode, skill, target, 0, 0);
        return;
    }
    change_mode_and_target(h, m, mode::ATTACK1, target);
}

/// Check the nearest attacker and retreat when too close to shoot.
fn corrupt_archer<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let (attacker, distance, _) = find_target_and_distance(h, m, false);
    let Some(attacker) = attacker else {
        if pct(m) < 0x32 {
            set_combat_state_and_approach(h, m, p.target, 3, false);
        } else {
            let delay = m.stats.aip(2, d);
            plan_next_ai_move(h, m, delay);
        }
        return;
    };
    if !p.engaged && is_monster_attacking(h, m) {
        change_mode_and_target(h, m, mode::ATTACK1, Some(attacker));
        return;
    }
    if distance < 6 && pct(m) < m.stats.aip(3, d) {
        set_path_overrides(h, m, 0, 100, 0);
        if command_run_away_from_unit(h, m, attacker, 0xC, true) != 0 {
            return;
        }
    }
    let approach = m.stats.aip[7][usize::from(d)];
    if approach > 0 && distance > i32::from(approach) && (m.seed.draw_below(100) as i32) < m.stats.aip(0, d) {
        set_path_overrides(h, m, 0, 10, 0);
        command_walk_to_unit_min_step(h, m, Some(attacker), approach as u8);
        return;
    }
    let run = m.stats.aip(4, d);
    if distance > run {
        set_path_overrides(h, m, 0, 100, 0);
        command_run_to_unit_min_step(h, m, Some(attacker), run as u8);
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        cast_or_attack(h, m, Some(attacker), [(1, 5), (2, 6)]);
        return;
    }
    let delay = m.stats.aip(2, d);
    plan_next_ai_move(h, m, delay);
}

/// Set the approach step count according to melee distance.
fn corrupt_lancer<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let attacker = p.target;
    let melee = m.stats.melee_rng;
    if p.distance > m.stats.aip(4, d) {
        h.set_step_num(m.id, melee);
        set_path_overrides(h, m, 0xD, 100, 0);
        command_run_to_unit_min_step(h, m, attacker, melee);
        m.ai.arg0 = 1;
        return;
    }
    if p.engaged {
        if m.ai.arg0 == 0 && pct(m) >= m.stats.aip(1, d) {
            let delay = m.stats.aip(2, d);
            plan_next_ai_move(h, m, delay);
            return;
        }
        m.ai.arg0 = 0;
        if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(5, d) {
            let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
            cast_skill(h, m, skill_mode, skill, attacker, 0, 0);
            return;
        }
        for (slot, k) in [(1, 6), (2, 7)] {
            if m.stats.skills[slot] >= 0 && (m.seed.draw_below(100) as i32) < m.stats.aip(k, d) {
                let (skill, skill_mode) = (i32::from(m.stats.skills[slot]), m.stats.sk_mode[slot]);
                cast_skill(h, m, skill_mode, skill, attacker, 0, 0);
                return;
            }
        }
        change_mode_and_target(h, m, mode::ATTACK1, attacker);
        return;
    }
    if pct(m) < m.stats.aip(0, d) {
        h.set_step_num(m.id, melee);
        if pct(m) < m.stats.aip(3, d) {
            set_path_overrides(h, m, 0xD, 100, 0);
            command_run_to_unit_min_step(h, m, attacker, melee);
        } else {
            command_walk_to_unit_min_step(h, m, attacker, 3);
        }
        return;
    }
    let delay = m.stats.aip(2, d);
    plan_next_ai_move(h, m, delay);
}

/// Recheck range before firing or walking into position.
fn skeleton_bow<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if is_monster_attacking(h, m)
        && let (Some(t), _, _) = find_target_and_distance(h, m, false)
    {
        change_mode_and_target(h, m, mode::ATTACK1, Some(t));
        return;
    }
    let (nearest, distance, _) = find_target_and_distance(h, m, false);
    let Some(nearest) = nearest.filter(|_| distance < 0x14) else {
        if pct(m) < m.stats.aip(2, d) {
            if let Some(t) = p.target {
                let (step, keep) = (m.stats.aip(3, d), m.stats.aip(4, d));
                command_walk_to_distance(h, m, t, step, keep);
            }
            return;
        }
        plan_next_ai_move(h, m, 0x14);
        return;
    };
    if pct(m) < m.stats.aip(0, d) {
        change_mode_and_target(h, m, mode::ATTACK1, Some(nearest));
        return;
    }
    if pct(m) < 0x14 {
        set_combat_state_and_approach(h, m, p.target, 3, false);
        return;
    }
    let delay = m.stats.aip(1, d);
    plan_next_ai_move(h, m, delay);
}

/// Check nearby threats before casting or moving toward the fallback target.
fn skeleton_mage<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let fallback = p.target;
    let (found, distance, _) = find_target_and_distance(h, m, false);
    let far = m.stats.aip(1, d);
    if let Some(found) = found {
        if distance > far && pct(m) < m.stats.aip(2, d) {
            set_path_overrides(h, m, 0, 10, 0);
            command_walk_to_unit_min_step(h, m, Some(found), far as u8);
            return;
        }
        if distance <= m.stats.aip(3, d) && pct(m) < m.stats.aip(4, d) {
            set_path_overrides(h, m, 0, 0x19, 0);
            if walk_towards_unit_offset(h, m, Some(found), 5, true) == 0 {
                change_mode_and_target(h, m, mode::ATTACK1, fallback);
            }
            return;
        }
        if distance < m.stats.aip(5, d) && pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, Some(found));
            return;
        }
    }
    if distance > far && pct(m) < m.stats.aip(2, d) {
        set_path_overrides(h, m, 0, 10, 0);
        command_walk_to_unit_min_step(h, m, fallback, far as u8);
        return;
    }
    if pct(m) < m.stats.aip(6, d) {
        set_combat_state_and_approach(h, m, fallback, 4, false);
        return;
    }
    let delay = m.stats.aip(7, d);
    plan_next_ai_move(h, m, delay);
}

/// Start the spawn timer on this frame and clear the counter.
fn spawn_timer_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg0 = h.frame() as i32;
    m.ai.arg1 = 0;
}

/// Suppress treasure drops.
pub(super) const UNITFLAG_NOTC: u32 = 0x20000;

/// Check placement at the monster's own position.
pub(super) fn can_spawn_here<H: AiHost>(h: &mut H, m: &AiMonster, class: i32) -> bool {
    let room = room_arg(h, m.id);
    let (x, y) = h.position(m.id);
    can_spawn_monster_at(h, class, room, x, y, false)
}

/// Test placement with extra offsets for oversized monsters.
pub(super) fn can_spawn_monster_at<H: AiHost>(
    h: &mut H,
    class: i32,
    room: i32,
    x: i32,
    y: i32,
    allow_special: bool,
) -> bool {
    let count = h.monstats_count();
    if !(0..count).contains(&class) {
        return true;
    }
    let base = h.monster_stats(class).map_or(0, |s| i32::from(s.base_id));
    let Some(([x, y], flag)) = crate::preset_resources::monstats::spawn_clearance(base, count, [x, y], allow_special) else {
        return true;
    };
    let better = h.call(B::RoomFindBetterNearbyRoom, &[room, x, y]);
    if better < 0 {
        return false;
    }
    // Small unit size (2).
    h.call(B::CheckCollisionBlockAllWidth, &[better, x, y, 2, i32::from(flag)]) == 0
}

/// The spawner class argument: `class` when MonStats has that row, else -1.
pub(super) fn spawn_class<H: AiHost>(h: &H, class: i32) -> i32 {
    if h.monstats_count() <= class { -1 } else { class }
}

/// Check the nest's range, timer and placement before spawning a crow.
fn foul_crow_nest<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.distance > 0x14 {
        plan_next_ai_move(h, m, 0x19);
        return;
    }
    if m.ai.arg1 >= m.stats.aip(2, d) {
        m.flags |= UNITFLAG_NOTC;
        command_skill_at_position(h, m, mode::DEATH, 0, 0);
        return;
    }
    let since = (h.frame() as i32).wrapping_sub(m.ai.arg0).wrapping_abs();
    if m.stats.skills[0] >= 0 && since >= m.stats.aip(0, d) {
        m.ai.arg0 = h.frame() as i32;
        let class = spawn_class(h, 0xCE);
        if can_spawn_here(h, m, class) {
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
            cast_skill(h, m, skill_mode, skill, p.target, 0, 0);
            return;
        }
    }
    let roll = m.seed.draw();
    let delay = roll.wrapping_add(2u32.wrapping_sub(roll / 10).wrapping_mul(10));
    plan_next_ai_move(h, m, delay as i32);
}

/// Attack in melee or adjust approach speed using remaining life.
fn smith<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if p.engaged {
        change_mode_and_target(h, m, mode::ATTACK1, p.target);
        return;
    }
    let life = h.call(B::GetCurrentLifePercentage, &[m.id as i32]).clamp(0, 100);
    set_path_overrides(h, m, 0, (100 - life) >> 1, 0);
    command_walk_to_unit(h, m, p.target, 7);
}

/// Attack on an 80 percent roll when engaged, otherwise approach or wait.
fn griswold<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if p.engaged {
        if pct(m) < 0x50 {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
    } else if pct(m) < 0x32 {
        command_walk_to_unit(h, m, p.target, 7);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Leave the monster unchanged without scheduling a decision.
fn none<H: AiHost>(_h: &mut H, _m: &mut AiMonster, _p: &AiParam) {}

/// Wait 200 frames when the monster has a room.
fn idle<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if h.room(m.id).is_none() {
        return;
    }
    plan_next_ai_move(h, m, 200);
}

/// Cast MonStats skill slot `i` at `target`.
fn cast_slot<H: AiHost>(h: &mut H, m: &mut AiMonster, i: usize, target: Option<UnitId>) -> bool {
    let (skill, skill_mode) = (i32::from(m.stats.skills[i]), m.stats.sk_mode[i]);
    cast_skill(h, m, skill_mode, skill, target, 0, 0)
}

/// Chooses Andariel's next skill.
fn andariel<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(0, d) {
            cast_slot(h, m, 0, p.target);
            return;
        }
        change_mode_and_target(h, m, mode::ATTACK1, p.target);
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        plan_next_ai_move(h, m, 5);
        return;
    }
    if pct(m) < m.stats.aip(2, d) {
        if m.stats.skills[0] >= 0 && (m.seed.draw_below(100) as i32) < m.stats.aip(3, d) {
            cast_slot(h, m, 0, p.target);
            return;
        }
        if m.stats.skills[1] >= 0 {
            cast_slot(h, m, 1, p.target);
            return;
        }
    }
    set_path_overrides(h, m, 1, 0, 0);
    command_walk_to_unit(h, m, p.target, 7);
}

/// Fire every other decision while in range and below the shot cap. Otherwise retire the trap.
fn trap_fire<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam, cast: bool) {
    let d = h.difficulty();
    if p.target.is_some() && p.distance <= m.stats.aip(0, d) && m.ai.arg0 < m.stats.aip(1, d) {
        if m.ai.arg1 == 0 && (!cast || m.stats.skills[0] >= 0) {
            if cast {
                cast_slot(h, m, 0, p.target);
            } else {
                change_mode_and_target(h, m, mode::ATTACK1, p.target);
            }
            m.ai.arg0 = m.ai.arg0.wrapping_add(1);
            m.ai.arg1 = 1;
            return;
        }
        m.ai.arg1 = 0;
        plan_next_ai_move(h, m, m.stats.aip(2, d));
        return;
    }
    m.flags |= UNITFLAG_NOTC;
    command_skill_at_position(h, m, mode::DEATH, 0, 0);
}

/// Fire a missile trap using the primary attack.
fn trap_missile<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    trap_fire(h, m, p, false);
}

/// Cast the poison trap's first skill on the firing turn.
fn trap_poison<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    trap_fire(h, m, p, true);
}

/// Cast the nova trap's first skill on the firing turn.
fn trap_nova<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    trap_fire(h, m, p, true);
}

/// Roll a behavior variant in 0..3 once per level from level 40 onward.
pub(super) fn region_behavior_type<H: AiHost>(h: &mut H, m: &mut AiMonster) -> i32 {
    let room = room_arg(h, m.id);
    let level = h.call(B::RoomGetLevelIdFromRoom, &[room]);
    let mut kind = h.monster_region_behavior(level);
    if kind < 0 {
        kind = if level < 0x28 { 0 } else { m.seed.roll_range(0, 3) };
        h.set_monster_region_behavior(level, kind);
    }
    kind
}

/// Arrow trap axis (0 for x, 1 for y).
fn trap_arrow<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam, axis: usize) {
    let d = h.difficulty();
    if p.distance < m.stats.aip(0, d) || p.distance > m.stats.aip(1, d) {
        plan_next_ai_move(h, m, 0x28);
        return;
    }
    let me = h.position(m.id);
    let them = p.target.map_or((0, 0), |t| h.position(t));
    let delta = if axis == 0 { me.0.wrapping_sub(them.0) } else { me.1.wrapping_sub(them.1) };
    let frame = h.frame();
    if delta.wrapping_abs() <= 2 && frame > m.ai.arg0 as u32 {
        m.ai.arg0 = m.stats.aip(2, d).wrapping_add(frame as i32);
        if region_behavior_type(h, m) == 1 {
            if m.stats.skills[0] >= 0 {
                m.ai.arg2 = m.stats.aip(3, d).wrapping_add(frame as i32);
                cast_slot(h, m, 0, p.target);
                return;
            }
        } else {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
    }
    plan_next_ai_move(h, m, 0x1E);
}

/// Check x alignment for the right arrow trap.
fn trap_right_arrow<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    trap_arrow(h, m, p, 0);
}

/// Check y alignment for the left arrow trap.
fn trap_left_arrow<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    trap_arrow(h, m, p, 1);
}

/// Roll for a melee strike only while engaged.
fn trap_melee<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    plan_next_ai_move(h, m, 0x28);
}

/// Wait 50 frames when the spirit's first argument is set.
fn spirit<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if m.ai.arg0 != 0 {
        plan_next_ai_move(h, m, 0x32);
        return;
    }
    if p.engaged {
        m.ai.arg0 = 1;
        change_mode_and_target(h, m, mode::ATTACK1, p.target);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Clear Blood Raven's third AI argument.
fn blood_raven_init<H: AiHost>(_h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg2 = 0;
}

/// Weighted distance from the edge of the unit to a point.
pub(super) fn weighted_distance_to_point<H: AiHost>(h: &H, unit: UnitId, x: i32, y: i32) -> i32 {
    let (ux, uy) = h.position(unit);
    let half = ((h.unit_size_x(unit) as u32) >> 1) as i32 + 1;
    let dx = (ux.wrapping_sub(x).wrapping_abs().wrapping_sub(half)).max(0);
    let dy = (uy.wrapping_sub(y).wrapping_abs().wrapping_sub(half)).max(0);
    let sum = if dx <= dy { dx + dy * 2 } else { dy + dx * 2 };
    sum / 2
}

/// Moves Blood Raven to a random point near her target.
fn blood_raven_move_near<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, radius: u32) -> i32 {
    let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
    let r = (radius & 0xFF) as i32;
    let (mut ox, mut oy) = if m.seed.draw() & 1 != 0 {
        (r, m.seed.draw_below(r) as i32)
    } else {
        (m.seed.draw_below(r) as i32, r)
    };
    if m.seed.draw() & 1 != 0 {
        ox = ox.wrapping_neg();
    }
    if m.seed.draw() & 1 != 0 {
        oy = oy.wrapping_neg();
    }
    command_move_to_coords(h, m, tx.wrapping_add(ox), ty.wrapping_add(oy))
}

/// Run home with path overrides 7/100. A failed order drops the pending think timer.
fn blood_raven_go_home<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> bool {
    set_path_overrides(h, m, 7, 100, 0);
    if command_move_to_coords(h, m, x, y) != 0 {
        return true;
    }
    h.remove_timers(m.id, EVENT_AI_THINK);
    false
}


/// Use the stored home position to limit pursuit and choose when to return.
fn blood_raven<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let target = p.target;
    let mut dist = p.distance;
    let engaged = p.engaged;
    let home_cmd = |h: &H, m: &AiMonster| h.find_ai_cmd(m.id, 10);
    let mut home = home_cmd(h, m);
    if home.is_none() {
        let (x, y) = h.position(m.id);
        h.call(B::CreateAiCmdAndFill, &[m.id as i32, 10, x, y]);
        home = home_cmd(h, m);
    }
    let mut home_dist = 0;
    if let Some(c) = home {
        let (hx, hy) = (c[1], c[2]);
        home_dist = target.map_or(0, |t| weighted_distance_to_point(h, t, hx, hy));
        if dist > 0x2D {
            plan_next_ai_move(h, m, 5);
            return;
        }
        if home_dist >= 0x32 || weighted_distance_to_point(h, m.id, hx, hy) as u32 > 0x32 {
            m.ai.arg2 = 1;
            if blood_raven_go_home(h, m, hx, hy) {
                return;
            }
        }
        if m.ai.arg2 != 0 && weighted_distance_to_point(h, m.id, hx, hy) as u32 > 5 && blood_raven_go_home(h, m, hx, hy) {
            return;
        }
        m.ai.arg2 = 0;
    }
    if dist > 0x14 && home_dist < 0x32 {
        dist = (dist >> 1).max(0xC);
        set_path_overrides(h, m, 7, 100, 0);
        if blood_raven_move_near(h, m, target, dist as u32) != 0 {
            return;
        }
        h.remove_timers(m.id, EVENT_AI_THINK);
    }
    let d = h.difficulty();
    m.ai.arg0 = m.ai.arg0.wrapping_add(3);
    if m.stats.skills[0] >= 0 && !engaged && m.ai.arg1 < (d as i32) * 2 + 8 {
        let roll = m.seed.draw_below(100) as i32;
        if roll < m.ai.arg0 {
            let span = m.seed.draw_below(0xF) as i32 + 5;
            let (mut ox, mut oy);
            if m.seed.draw_masked(2) != 0 {
                ox = span;
                oy = m.seed.draw_below(span) as i32;
            } else {
                oy = span;
                ox = m.seed.draw_below(span) as i32;
            }
            if m.seed.draw_masked(2) != 0 {
                ox = ox.wrapping_neg();
            }
            if m.seed.draw_masked(2) != 0 {
                oy = oy.wrapping_neg();
            }
            let (tx, ty) = target.map_or((0, 0), |t| h.position(t));
            let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
            cast_skill(h, m, skill_mode, skill, None, tx.wrapping_add(ox), ty.wrapping_add(oy));
            m.ai.arg1 = m.ai.arg1.wrapping_add(1);
            m.ai.arg0 = 0;
            return;
        }
    }
    if dist > 5 {
        if pct(m) < 5 && home_dist < 0x32 {
            set_path_overrides(h, m, 7, 100, 0);
            blood_raven_move_near(h, m, target, 0xC);
            return;
        }
        let (found, _, _) = find_target_and_distance(h, m, true);
        if found.is_some() && !is_monster_attacking(h, m) && (m.seed.draw_below(100) as i32) < 0x50 {
            let odds = (d as i32 + 4) * 10;
            if m.stats.skills[1] >= 0 && (m.seed.draw_below(100) as i32) < odds {
                cast_slot(h, m, 1, found);
                return;
            }
            change_mode_and_target(h, m, mode::ATTACK1, found);
            return;
        }
        set_path_overrides(h, m, 0, 0x32, 0);
        if set_combat_state_and_approach(h, m, target, 4, true) != 0 {
            return;
        }
    }
    if pct(m) < 0x1E && dist < 0xC {
        set_path_overrides(h, m, 7, 100, 0);
        let flee = target.unwrap_or(0);
        if command_run_away_from_unit(h, m, flee, 0xCu8.wrapping_sub(dist as u8), false) != 0 {
            return;
        }
        h.remove_timers(m.id, EVENT_AI_THINK);
    }
    change_mode_and_target(h, m, mode::ATTACK1, target);
}

/// Suppress treasure and alternate attacks and skills around the target.
fn trapped_soul<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let target = p.target;
    // A later death event checks the live unit, even if this decision only schedules an idle.
    m.flags |= UNITFLAG_NOTC;
    let flags = h.unit_flags(m.id);
    if flags & UNITFLAG_NOTC == 0 {
        h.set_unit_flags(m.id, flags | UNITFLAG_NOTC);
    }
    let (ux, uy) = h.position(m.id);
    let Some(t) = target.filter(|_| p.distance < 5) else {
        if m.ai.arg0 != 0 {
            change_mode_and_target(h, m, mode::SKILL1, target);
        } else {
            plan_next_ai_move(h, m, 0xF);
        }
        return;
    };
    let frame = h.frame();
    if m.ai.arg0 == 0 {
        m.ai.arg0 = 1;
        m.ai.arg1 = frame as i32;
        change_mode_and_target(h, m, mode::SKILL2, target);
        return;
    }
    if !p.engaged || frame <= m.ai.arg1 as u32 {
        change_mode_and_target(h, m, mode::SKILL1, target);
        return;
    }
    let (tx, ty) = h.position(t);
    let (ux, uy, tx, ty) = (ux as u32, uy as u32, tx as u32, ty as u32);
    let short = 'pick: {
        if ux >= tx {
            if uy <= ty {
                change_mode_and_target(h, m, mode::ATTACK1, target);
                break 'pick false;
            }
            if ux > tx {
                break 'pick true;
            }
        }
        if uy >= ty {
            change_mode_and_target(h, m, mode::ATTACK2, target);
            false
        } else {
            true
        }
    };
    if short {
        change_mode_and_target(h, m, mode::SKILL1, target);
        m.ai.arg1 = (frame as i32).wrapping_add(5);
    } else {
        m.ai.arg1 = (frame as i32).wrapping_add(0x23);
    }
}

/// Check the nearest target before ordering a town rogue attack.
fn town_rogue<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let (found, dist, _) = find_target_and_distance(h, m, true);
    if found.is_some() && dist < 0x19 {
        change_mode_and_target(h, m, mode::ATTACK1, found);
        return;
    }
    plan_next_ai_move(h, m, 0x32);
}

/// Strike ten tiles to the left, then remove the illusion without treasure.
fn illusion_7t<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if m.ai.arg1 == 1 {
        m.flags |= UNITFLAG_NOTC;
        command_skill_at_position(h, m, mode::DEATH, 0, 0);
        return;
    }
    let (x, y) = h.position(m.id);
    command_skill_at_position(h, m, mode::ATTACK1, x.wrapping_sub(10), y);
    m.ai.arg1 = 1;
}

/// Converts trap direction to an octant.
const GARGOYLE_DIR_TO_OCTANT: [u8; 64] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0,
];
/// Remaps octants to trap directions.
const GARGOYLE_DIR_REMAP: [u8; 4] = [0x1F, 0x31, 0x00, 0x11];

/// Turn the gargoyle trap toward its target before casting.
fn gargoyle_trap<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg0 > 0 {
        plan_next_ai_move(h, m, m.ai.arg0);
        m.ai.arg0 = 0;
        return;
    }
    let target = p.target;
    h.call(B::SetTargetUnitForDynamicUnit, &[m.id as i32, target.map_or(0, |t| t as i32)]);
    // A gargoyle trap needs a target to aim.
    let Some(t) = target else { return };
    let (tx, ty) = h.position(t);
    let (sx, sy) = h.position(m.id);
    let dx = tx.wrapping_sub(sx);
    let dy = ty.wrapping_sub(sy);
    let (fx, fy) = if dx.wrapping_abs() < dy.wrapping_abs() { (sx, ty) } else { (tx, sy) };
    let dir = h.call(B::GetDirectionToCoords, &[m.id as i32, fx, fy]);
    let facing = GARGOYLE_DIR_REMAP[GARGOYLE_DIR_TO_OCTANT[(dir as u8) as usize & 0x3F] as usize];
    h.call(B::SetDirectionAndNewDirection, &[m.id as i32, i32::from(facing)]);
    let near = dx.wrapping_abs() < 6 || dy.wrapping_abs() < 6;
    if near && m.stats.skills[0] >= 0 && p.distance < m.stats.aip(0, d) && pct(m) < m.stats.aip(1, d) {
        cast_slot(h, m, 0, target);
        m.ai.arg0 = m.stats.aip(2, d);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}
