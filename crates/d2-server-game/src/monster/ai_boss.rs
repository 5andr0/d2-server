//! Countess and Nihlathak decisions, timed casting and generic spawner class selection.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, Think, UnitId, change_mode_and_target, is_monster_attacking,
    plan_next_ai_move, set_path_overrides, walk_random_offset,
};
use super::ai_act1::{UNITFLAG_NOTC, can_spawn_here};
use super::ai_act2::distance_to_coords;
use super::ai_act3::{command_run_to_unit_direct, modulo};
use super::ai_act5::has_skill_in_slots;
use super::ai_act5_siege::overseer_find_minion;
use super::ai_move::{
    cast_skill, cast_skill_at_random_offset, command_move_to_coords, command_skill_at_position,
    command_skill_sequence, walk_to_unit, walk_towards_unit_offset,
};
use super::ai_scan::{Scan, for_each, room_arg, unit_at};
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkSpecialCountess",
    "InitializeGenericSpawner",
    "ThinkGenericSpawner",
    "ThinkNihlathak",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkSpecialCountess" => countess::<H>,
        "InitializeGenericSpawner" => generic_spawner_init::<H>,
        "ThinkGenericSpawner" => generic_spawner::<H>,
        "ThinkNihlathak" => nihlathak::<H>,
        _ => return None,
    })
}

const SKILL_NEST: i32 = 167;
const STATE_INFERNO: i32 = 12;
/// Class used to check placement for spawners.
const CLASS_SPAWN_TEST: i32 = 0x210;
/// Default and fallback spawn classes. Nihlathak also summons the default class.
const CLASS_SPAWN_DEFAULT: i32 = 0x1C5;
const CLASS_SPAWN_FALLBACK: i32 = 0x1F0;
/// MonStats genericSpawn flag (byte 2, bit 5).
const MONSTATS_GENERIC_SPAWN: u8 = 0x20;

/// `class` when it is a MonStats row, else -1.
fn class_or_none<H: AiHost>(h: &H, class: i32) -> i32 {
    if h.monstats_count() <= class { -1 } else { class }
}

/// Advance the seed and take the low word modulo 100.
fn roll100(m: &mut AiMonster) -> i32 {
    (m.seed.draw() % 100) as i32
}

/// Cast skill 1 in mode 4 at each map position. Reset the index after the final position and a
/// 700-frame wait.
fn try_cast_rate_limited_skill<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    let frame = h.frame() as i32;
    if let Some(positions) = h.map_ai(m.id).filter(|p| m.ai.arg0 < p.len() as i32) {
        // Invalid position indices skip the cast.
        let Some(&(_, x, y)) = usize::try_from(m.ai.arg0).ok().and_then(|i| positions.get(i)) else {
            return false;
        };
        let skill = i32::from(m.stats.skills[0]);
        if m.class_id >= 0 && m.class_id < h.monstats_count() && skill >= 0 && skill < h.skills_count() {
            cast_skill(h, m, 4, skill, None, x, y);
            m.ai.arg0 = m.ai.arg0.wrapping_add(1);
            m.ai.arg1 = frame;
            return true;
        }
        return false;
    }
    if frame.wrapping_sub(m.ai.arg1).wrapping_abs() > 700 {
        m.ai.arg0 = 0;
    }
    false
}

/// Walk home with path override 1. On failure, clear think timers and continue this decision.
fn countess_go_home<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> bool {
    h.set_path_overrides(m.id, 1, 0, 0);
    if command_move_to_coords(h, m, x, y) != 0 {
        return true;
    }
    h.remove_timers(m.id, EVENT_AI_THINK);
    false
}

/// The Countess holds her home cell and casts at map positions.
fn countess<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if h.room(m.id).is_none() {
        return;
    }
    let me = m.id as i32;
    let room = room_arg(h, m.id);
    let mut home = h.find_ai_cmd(m.id, 10);
    if home.is_none() {
        let (x, y) = h.position(m.id);
        h.call(B::CreateAiCmdAndFill, &[me, 10, x, y]);
        home = h.find_ai_cmd(m.id, 10);
    }
    let mut home = home.unwrap_or([10, 0, 0, 0, 0]);
    if home[1] == 0 || home[2] == 0 {
        let (x, y) = h.position(m.id);
        h.set_found_ai_cmd_arg(m.id, 10, 1, x);
        h.set_found_ai_cmd_arg(m.id, 10, 2, y);
        (home[1], home[2]) = (x, y);
    }
    let (hx, hy) = (home[1], home[2]);
    let home_grid = h.call(B::GetGridIndex, &[room, hx, hy]);
    let (x, y) = h.position(m.id);
    if home_grid != h.call(B::GetGridIndex, &[room, x, y]) && countess_go_home(h, m, hx, hy) {
        return;
    }
    // The grid check requires target coordinates.
    let Some(target) = p.target else { return };
    let (tx, ty) = h.position(target);
    if home_grid != h.call(B::GetGridIndex, &[room, tx, ty]) {
        if h.position(m.id) == (hx, hy) {
            if p.distance < 0x19 && try_cast_rate_limited_skill(h, m) {
                return;
            }
            plan_next_ai_move(h, m, 10);
            return;
        }
        if countess_go_home(h, m, hx, hy) {
            return;
        }
    }
    if distance_to_coords(h, m.id, hx, hy) as u32 > 0x28 && countess_go_home(h, m, hx, hy) {
        return;
    }
    if try_cast_rate_limited_skill(h, m) {
        return;
    }
    let d = h.difficulty();
    let roll = modulo(m, 100);
    if p.engaged {
        if roll < m.stats.aip(2, d).wrapping_add(10) {
            change_mode_and_target(h, m, 4, Some(target));
            return;
        }
    } else if roll < m.stats.aip(0, d) {
        set_path_overrides(h, m, 0, 100, 0);
        command_run_to_unit_direct(h, m, Some(target));
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(1, d));
}

/// Choose a random genericSpawn class for this level, then try the first listed class and finally
/// the fallback.
fn random_monster_class_for_level<H: AiHost>(h: &mut H, m: &mut AiMonster) -> i32 {
    let level = h.call(B::GetMonsterArea, &[m.id as i32]);
    let classes = h.monster_region_classes(level);
    let count = h.monstats_count();
    let generic = |h: &H, class: i32| {
        class >= 0 && class < count && h.monster_stats(class).is_some_and(|s| s.flags[2] & MONSTATS_GENERIC_SPAWN != 0)
    };
    let index = m.seed.draw_below(classes.len() as i32) as usize;
    // Empty regions use class zero for the initial check.
    let pick = classes.get(index).copied().unwrap_or(0);
    if generic(h, pick) {
        return pick;
    }
    if let Some(&class) = classes.iter().find(|&&c| generic(h, c)) {
        return class;
    }
    class_or_none(h, CLASS_SPAWN_FALLBACK)
}

/// Initialize a generic spawner's counters.
fn generic_spawner_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    // Initialize the spawn timer.
    m.ai.arg0 = h.frame() as i32;
    m.ai.arg1 = 0;
    m.ai.generic_spawner = -1;
}

/// Cast Nest on cooldown near a target up to the aip3 limit, then suppress drops and idle.
fn generic_spawner<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if let Some(target) = p.target {
        if m.ai.generic_spawner == -1 {
            // Class selection always supplies a fallback.
            m.ai.generic_spawner = random_monster_class_for_level(h, m);
        }
        if p.distance <= 0x14 {
            let d = h.difficulty();
            if m.ai.arg1 >= m.stats.aip(2, d) {
                m.flags |= UNITFLAG_NOTC;
                command_skill_at_position(h, m, 0, 0, 0);
                return;
            }
            let frame = h.frame() as i32;
            if frame.wrapping_sub(m.ai.arg0).wrapping_abs() >= m.stats.aip(0, d) {
                m.ai.arg0 = frame;
                let class = class_or_none(h, CLASS_SPAWN_TEST);
                if can_spawn_here(h, m, class) {
                    m.ai.arg1 = m.ai.arg1.wrapping_add(1);
                    command_skill_sequence(h, m, SKILL_NEST, Some(target), 0, 0);
                    return;
                }
            }
        }
    }
    plan_next_ai_move(h, m, 0x14);
}

/// Aim Nihlathak's skill 1 at a random offset.
fn nihlathak_offset_cast<H: AiHost>(h: &mut H, m: &mut AiMonster, handle: i32) {
    let d = h.difficulty();
    let skill_mode = h.call(B::SkillGetMode, &[handle]) as u8;
    let skill = h.call(B::GetSkillId, &[handle]);
    cast_skill_at_random_offset(h, m, m.stats.aip(1, d), skill, skill_mode);
}

fn cast_slot<H: AiHost>(h: &mut H, m: &mut AiMonster, i: usize, target: Option<UnitId>) -> bool {
    let (skill, skill_mode) = (i32::from(m.stats.skills[i]), m.stats.sk_mode[i]);
    cast_skill(h, m, skill_mode, skill, target, 0, 0)
}

// Scan slots shared with the overseer's minion search.
const BUFF_RANGE: usize = 1;
const LIFE_THRESHOLD: usize = 2;
const BUFF_TARGET: usize = 4;

/// Handle Nihlathak's quest state before choosing skills and positioning.
fn nihlathak<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let dist = p.distance;
    h.call(B::Quest34OnNihlathakAI, &[me]);
    if h.call(B::UnitGetUnitState, &[me, STATE_INFERNO]) != 0 {
        h.call(B::SetState, &[me, STATE_INFERNO, 0]);
    }
    let skill_of = |h: &mut H, slot: usize, m: &AiMonster| {
        h.call(B::SkillsGetSkillByEnum, &[me, i32::from(m.stats.skills[slot])])
    };
    let handle = skill_of(h, 0, m);
    let Some(target) = p.target else {
        if handle != 0 && is_monster_attacking(h, m) {
            nihlathak_offset_cast(h, m, handle);
            return;
        }
        plan_next_ai_move(h, m, 0x19);
        return;
    };
    if handle != 0 && p.engaged && roll100(m) < m.stats.aip(0, d) {
        nihlathak_offset_cast(h, m, handle);
        return;
    }
    if dist < m.stats.aip(4, d) && roll100(m) < 0x28 && walk_towards_unit_offset(h, m, Some(target), 5, true) != 0 {
        return;
    }
    let corpse_skill = i32::from(m.stats.skills[2]);
    if corpse_skill > 0 {
        let handle = skill_of(h, 2, m);
        if handle != 0 && roll100(m) < m.stats.aip(2, d) {
            let level = h.call(B::GetSkillLevel, &[me, handle, 1]);
            let corpse = h.call(B::SkillsFindNearbyCorpse, &[me, target as i32, corpse_skill, level]);
            if let Some(corpse) = unit_at(corpse)
                && cast_slot(h, m, 2, Some(corpse))
            {
                return;
            }
        }
    }
    let close_skill = i32::from(m.stats.skills[3]);
    if close_skill <= 0 || skill_of(h, 3, m) == 0 || roll100(m) >= 0x3C || dist >= 0xE {
        let buff_skill = i32::from(m.stats.skills[1]);
        if buff_skill > 0 && roll100(m) < m.stats.aip(3, d) && has_skill_in_slots(h, m, buff_skill) {
            let mut w: Scan = [0; 10];
            w[BUFF_RANGE] = 0x271;
            w[LIFE_THRESHOLD] = 0x32;
            for_each(h, m, &mut w, Some(overseer_find_minion::<H>), 1);
            if let Some(buff) = unit_at(w[BUFF_TARGET]) {
                cast_slot(h, m, 1, Some(buff));
                return;
            }
            if m.stats.skills[4] > 0 {
                let class = class_or_none(h, CLASS_SPAWN_TEST);
                if can_spawn_here(h, m, class) {
                    let room = room_arg(h, m.id);
                    let base = class_or_none(h, CLASS_SPAWN_DEFAULT);
                    m.ai.generic_spawner = h.call(B::GetMonsterBaseId, &[room, base]);
                    cast_slot(h, m, 4, Some(target));
                    return;
                }
            }
            walk_random_offset(h, m, 6);
            return;
        }
        if close_skill <= 0 || skill_of(h, 3, m) == 0 || dist >= 0xE {
            if roll100(m) < 0x3C {
                walk_to_unit(h, m, Some(target));
            }
            plan_next_ai_move(h, m, 5);
            return;
        }
    }
    cast_slot(h, m, 3, Some(target));
}
