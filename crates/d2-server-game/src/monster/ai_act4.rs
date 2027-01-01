//! Act IV monster and boss behavior, Kurast tentacles, Uber Izual and shared directional summons.

use super::ai::{
    AiHost, AiMonster, AiParam, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId, change_mode_and_target, command_walk_to_unit,
    is_monster_attacking, mode, plan_next_ai_move, set_path_overrides, walk_random_offset,
    walk_random_offset_around_unit,
};
use super::ai_act1::{UNITFLAG_NOTC, can_spawn_monster_at, pct};
use super::ai_act2::cast_slot;
use super::ai_act3::{life_pct, modulo, run_bonus, validate_class_id};
use super::ai_move::{
    cast_skill, command_skill_at_position, command_walk_to_distance, command_walk_to_unit_min_step,
    command_walk_to_unit_path13, restart_ai_think, set_combat_state_and_approach, walk_towards_unit_offset,
};
use super::ai_scan::{FAR, Scan, distance_between, find_target_and_distance, flags_of, for_each, owner_unit, room_arg, unit_at};
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkHellMeteor",
    "ThinkPinHead",
    "ThinkMegademon",
    "ThinkTentacle",
    "ThinkTentacleHead",
    "ThinkVileMother",
    "ThinkVileDog",
    "ThinkFingerMage",
    "ThinkRegurgitator",
    "ThinkDoomKnight",
    "ThinkAbyssKnight",
    "ThinkOblivionKnight",
    "ThinkQuillMother",
    "ThinkEvilHole",
    "ThinkIzual",
    "ThinkUberIzual",
    "ThinkDiablo",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkHellMeteor" => hell_meteor::<H>,
        "ThinkPinHead" => pin_head::<H>,
        "ThinkMegademon" => megademon::<H>,
        "ThinkTentacle" => tentacle::<H>,
        "ThinkTentacleHead" => tentacle_head::<H>,
        "ThinkVileMother" => vile_mother::<H>,
        "ThinkVileDog" => vile_dog::<H>,
        "ThinkFingerMage" => finger_mage::<H>,
        "ThinkRegurgitator" => regurgitator::<H>,
        "ThinkDoomKnight" => doom_knight::<H>,
        "ThinkAbyssKnight" => abyss_knight::<H>,
        "ThinkOblivionKnight" => oblivion_knight::<H>,
        "ThinkQuillMother" => quill_mother::<H>,
        "ThinkEvilHole" => evil_hole::<H>,
        "ThinkIzual" => izual::<H>,
        "ThinkUberIzual" => uber_izual::<H>,
        "ThinkDiablo" => diablo::<H>,
        _ => return None,
    })
}

const STATE_INFERNO: i32 = 12;
const STATE_FINGERMAGECURSE: i32 = 84;
const SRV_DO_FINGER_MAGE: i32 = 101;
const STATE_UBERMINION: i32 = 184;
/// Kick mode checked on a swallowed unit or owner.
const MODE_KICK: u32 = 12;
/// The player Skill2 mode.
const MODE_SKILL2: u32 = 14;
const UNITFLAG_NOXP: u32 = 0x0400_0000;
/// MonStats2 soft flag at 0x04.
const MONSTATS2_SOFT: i32 = 12;

/// The level of skill slot 0 for the inferno range checks (at least 1).
fn skill0_level<H: AiHost>(h: &mut H, m: &AiMonster, missing: i32) -> i32 {
    let me = m.id as i32;
    let skill0 = i32::from(m.stats.skills[0]);
    let mut level = missing;
    if skill0 >= 0 {
        let skill = h.call(B::GetSkillByIdAndOwner, &[me, skill0, -1]);
        if skill != 0 {
            level = h.call(B::GetSkillLevel, &[me, skill, 1]);
        }
    }
    if level <= 0 { 1 } else { level }
}

/// Choose a random offset for the meteor cast.
fn hell_meteor<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(0, d) {
        let range = m.stats.aip(2, d);
        let (x, y) = h.position(m.id);
        let mx = x.wrapping_sub(range).wrapping_add(m.seed.draw_below(range.wrapping_mul(2)) as i32);
        let my = y.wrapping_sub(range).wrapping_add(m.seed.draw_below(range.wrapping_mul(2)) as i32);
        let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
        cast_skill(h, m, skill_mode, skill, None, mx, my);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(1, d));
}

/// Choose a skill or melee strike, or walk toward the target.
fn pin_head<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if p.engaged {
        if m.ai.arg0 != 0 && pct(m) >= m.stats.aip(0, d) {
            plan_next_ai_move(h, m, m.stats.aip(1, d));
            return;
        }
        m.ai.arg0 = 1;
        if m.stats.skills[0] >= 0 && pct(m) < m.stats.aip(4, d) {
            cast_slot(h, m, 0, target);
            return;
        }
        if m.stats.skills[1] >= 0 && pct(m) < m.stats.aip(5, d) {
            cast_slot(h, m, 1, target);
            return;
        }
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    m.ai.arg0 = 0;
    if pct(m) < m.stats.aip(2, d) {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}

/// Check Inferno range and timing before casting or closing in.
fn megademon<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let level = skill0_level(h, m, 0);
    let inferno = h.call(B::UnitGetUnitState, &[me, STATE_INFERNO]) != 0;
    if m.stats.skills[0] >= 0 && !p.engaged && p.distance < level && !inferno {
        if h.frame() > m.ai.arg0 as u32 && modulo(m, 100) < m.stats.aip(0, d) {
            m.ai.arg0 = m.stats.aip(5, d).wrapping_add(h.frame() as i32);
            cast_slot(h, m, 0, target);
            return;
        }
    } else if inferno {
        h.call(B::SetState, &[me, STATE_INFERNO, 0]);
    }
    if p.engaged {
        if m.stats.skills[0] >= 0 && h.frame() > m.ai.arg0 as u32 && pct(m) < m.stats.aip(1, d) {
            m.ai.arg0 = m.stats.aip(5, d).wrapping_add(h.frame() as i32);
            cast_slot(h, m, 0, target);
            return;
        }
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if pct(m) < m.stats.aip(4, d) {
            set_combat_state_and_approach(h, m, target, 3, false);
            return;
        }
        plan_next_ai_move(h, m, 5);
        return;
    }
    if pct(m) < m.stats.aip(3, d) {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Casts skill slot 0 and arms the second-skill timer (the tentacle cycle).
fn tentacle_strike<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, delay: i32) {
    let d = h.difficulty();
    cast_slot(h, m, 0, target);
    restart_ai_think(h, m, delay);
    m.ai.arg1 = m.stats.aip(2, d).wrapping_mul(0x19).wrapping_add(h.frame() as i32);
    m.ai.arg2 = 1;
}

/// The second-skill self cast of the tentacle cycle.
fn tentacle_anchor<H: AiHost>(h: &mut H, m: &mut AiMonster) {
    let d = h.difficulty();
    let (skill, skill_mode) = (i32::from(m.stats.skills[1]), m.stats.sk_mode[1]);
    cast_skill(h, m, skill_mode, skill, Some(m.id), 0, 0);
    m.ai.arg1 = m.stats.aip(3, d).wrapping_mul(0x19).wrapping_add(h.frame() as i32);
    m.ai.arg2 = 2;
}

/// Check the tentacle's owner before continuing its timed strikes.
fn tentacle<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let dist = p.distance;
    let Some(owner) = owner_unit(h, m, m.id) else {
        h.server_kill_monster(m, None);
        return;
    };
    let owner_mode = h.unit_mode(owner);
    if owner_mode == MODE_KICK && pct(m) < 0x28 {
        let killer = h.call(B::GetTargetEx, &[owner as i32]);
        h.server_kill_monster(m, unit_at(killer));
        return;
    }
    let frame = h.frame();
    if m.stats.skills[0] >= 0 && m.ai.arg2 == 0 {
        tentacle_strike(h, m, target, 8);
        return;
    }
    if m.stats.skills[0] >= 0
        && m.ai.arg2 == 2
        && frame > m.ai.arg1 as u32
        && (dist > m.stats.aip(5, d)
            || !p.engaged && modulo(m, 100) < m.stats.aip(1, d)
            || owner_mode == MODE_SKILL2 && modulo(m, 100) < 0x32)
    {
        tentacle_strike(h, m, target, 8);
        return;
    }
    if m.stats.skills[1] >= 0
        && m.ai.arg2 == 1
        && frame > m.ai.arg1 as u32
        && (p.engaged || dist < m.stats.aip(5, d) || owner_mode != MODE_SKILL2 && modulo(m, 100) < 5)
    {
        tentacle_anchor(h, m);
        return;
    }
    if m.ai.arg2 == 1 {
        restart_ai_think(h, m, m.stats.aip(4, d));
        return;
    }
    if p.engaged && modulo(m, 100) < m.stats.aip(0, d) {
        change_mode_and_target(h, m, mode::ATTACK1, target);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(4, d));
}

/// Find a target and alternate strikes with the tentacle's anchor skill.
fn tentacle_head<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    let dist = p.distance;
    let frame = h.frame();
    let mut retarget = false;
    if m.stats.skills[0] >= 0 {
        if m.ai.arg2 == 0 {
            tentacle_strike(h, m, target, 8);
            return;
        }
        if m.ai.arg2 == 2
            && frame > m.ai.arg1 as u32
            && (dist > m.stats.aip(5, d) || !p.engaged && modulo(m, 100) < m.stats.aip(1, d))
        {
            tentacle_strike(h, m, target, 0x14);
            return;
        }
    }
    if m.stats.skills[1] >= 0 {
        if m.ai.arg2 != 1 {
            retarget = true;
        } else if frame > m.ai.arg1 as u32 && (p.engaged || dist < m.stats.aip(5, d)) {
            tentacle_anchor(h, m);
            return;
        }
    }
    if !retarget && m.ai.arg2 == 1 {
        restart_ai_think(h, m, m.stats.aip(4, d));
        return;
    }
    let (found, _, _) = find_target_and_distance(h, m, false);
    if pct(m) < m.stats.aip(0, d) {
        change_mode_and_target(h, m, mode::ATTACK1, found);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(4, d));
}

/// Offset for a direction slot.
pub(super) fn composite_dimensions(direction: u8) -> (i32, i32) {
    const OFFSET_Y: [i8; 32] = [
        -1, -1, 0, 1, 1, 1, 0, -1, -2, -2, -2, -1, 0, 1, 2, 2, 2, 2, 2, 1, 0, -1, -2, -2, -3, -3, 0, 3, 3, 3, 0, -3,
    ];
    const OFFSET_X: [i8; 32] = [
        0, -1, -1, -1, 0, 1, 1, 1, 0, -1, -2, -2, -2, -2, -2, -1, 0, 1, 2, 2, 2, 2, 2, 1, 0, -3, -3, -3, 0, 3, 3, 3,
    ];
    let i = usize::from(direction) & 31;
    (i32::from(OFFSET_X[i]), i32::from(OFFSET_Y[i]))
}

/// Try eight directions starting toward the target, seeking a free spawn point three offsets away.
fn cast_directional_skill_at_target<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId) -> bool {
    const FRAME_OFFSETS: [u8; 8] = [6, 4, 2, 2, 2, 0, 6, 6];
    let (tx, ty) = h.position(target);
    let dir = h.call(B::GetDirectionToCoords, &[m.id as i32, tx, ty]);
    let mut octant = (h.call(B::MonstersGetGfxOffsetTable2, &[dir & 0xFF]) & 0xFF) as u8;
    for _ in 0..8 {
        octant &= 7;
        let (ox, oy) = composite_dimensions(FRAME_OFFSETS[usize::from(octant)]);
        let (x, y) = h.position(m.id);
        let (sx, sy) = (x.wrapping_add(ox.wrapping_mul(3)), y.wrapping_add(oy.wrapping_mul(3)));
        let class = validate_class_id(h, 0x12A);
        if m.stats.skills[0] >= 0 {
            let room = room_arg(h, m.id);
            if can_spawn_monster_at(h, class, room, sx, sy, false) {
                let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
                cast_skill(h, m, skill_mode, skill, None, sx, sy);
                return true;
            }
        }
        octant = octant.wrapping_add(1);
    }
    false
}

/// Follow NextInClass once per upgrade step from the base class.
pub(super) fn monster_class_by_difficulty<H: AiHost>(h: &H, class: i32, steps: i32) -> i32 {
    let Some(row) = (class >= 0 && class < h.monstats_count()).then(|| h.monster_stats(class)).flatten() else {
        return -1;
    };
    let mut row = row;
    let mut id = i32::from(row.base_id);
    for _ in 0..steps.max(0) {
        id = i32::from(row.next_in_class);
        match (id >= 0 && id < h.monstats_count()).then(|| h.monster_stats(id)).flatten() {
            Some(next) => row = next,
            None => return id,
        }
    }
    id
}

/// Resolve the offspring class and search for a clear spawn direction.
fn vile_mother<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let target = p.target;
    let steps = h.call(B::MonsterTablesGetUpgradeDataByMonStatsId, &[m.class_id]);
    let base = if h.monstats_count() <= 0x12D { -1 } else { 0x12D };
    let spawn_class = monster_class_by_difficulty(h, base, steps);
    if m.ai.arg0 < m.stats.aip(0, d) && h.call(B::StatsGetAlignment, &[me]) == 0 && pct(m) < m.stats.aip(2, d) {
        let mut w: Scan = [0; 10];
        w[0] = spawn_class;
        w[1] = 0x19;
        for_each(h, m, &mut w, None, 12);
        // Skip the cast without a target.
        if w[2] < m.stats.aip(1, d) && target.is_some_and(|t| cast_directional_skill_at_target(h, m, t)) {
            m.ai.arg0 = m.ai.arg0.wrapping_add(1);
            return;
        }
    }
    if p.engaged {
        if pct(m) < m.stats.aip(3, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(6, d));
        return;
    }
    if m.ai.arg0 < m.stats.aip(0, d) && pct(m) >= m.stats.aip(4, d) {
        if pct(m) < m.stats.aip(5, d) {
            set_combat_state_and_approach(h, m, target, 4, false);
            return;
        }
        plan_next_ai_move(h, m, 0xF);
        return;
    }
    command_walk_to_unit(h, m, target, 7);
}

/// Bite in melee or walk toward the target.
fn vile_dog<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg0 == 0 {
        m.ai.arg0 = 1;
        plan_next_ai_move(h, m, 5);
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    if pct(m) < m.stats.aip(2, d) {
        command_walk_to_unit(h, m, p.target, 7);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Use health, owner and attack state to select a cast or movement.
fn finger_mage<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    let target = p.target;
    let life = life_pct(h, m.id as i32);
    let bonus = run_bonus(m);
    if is_monster_attacking(h, m) {
        m.ai.arg0 = 0;
        if p.engaged {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if m.stats.skills[0] >= 0 && dist < m.stats.aip(4, d) {
            cast_slot(h, m, 0, target);
            return;
        }
    }
    if m.ai.arg0 == 1 {
        m.ai.arg1 = m.ai.arg1.wrapping_add(1);
        if life > m.stats.aip(2, d) || pct(m) < 0x19 || m.ai.arg1 > m.stats.aip(5, d) {
            m.ai.arg0 = 0;
        } else if dist < 0xE {
            set_path_overrides(h, m, 0, bonus, 0);
            walk_towards_unit_offset(h, m, target, 0xE, false);
            return;
        }
        plan_next_ai_move(h, m, 0xF);
        return;
    }
    if owner_unit(h, m, m.id).is_none() && life < m.stats.aip(3, d) {
        m.ai.arg0 = 1;
        m.ai.arg1 = 0;
        walk_towards_unit_offset(h, m, target, 9, false);
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        if m.stats.skills[0] >= 0 && modulo(m, 100) < m.stats.aip(1, d) {
            cast_slot(h, m, 0, target);
            return;
        }
        set_combat_state_and_approach(h, m, target, 5, false);
        return;
    }
    if dist < m.stats.aip(4, d) {
        if m.stats.skills[0] >= 0 && modulo(m, 100) < m.stats.aip(1, d) {
            cast_slot(h, m, 0, target);
            return;
        }
        let cursed = h.state_granted_by(SRV_DO_FINGER_MAGE, STATE_FINGERMAGECURSE as u32)
            && h.call(B::UnitGetUnitState, &[super::ai_move::arg(target), STATE_FINGERMAGECURSE]) != 0;
        if cursed {
            command_walk_to_unit(h, m, target, 0);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(7, d));
        return;
    }
    if dist < m.stats.aip(6, d) {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Test a bit in the MonStats2 flag word at 0x04.
fn monstats2_flag<H: AiHost>(h: &H, class: i32, bit: i32) -> bool {
    class >= 0
        && class < h.monstats_count()
        && h.monster_stats(class).is_some_and(|s| s.flags2 & (1 << (bit & 31)) != 0)
}

/// Corpse selection slots hold the best candidate and its distance.
fn find_corpse_for_raising<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let o = other as i32;
    if other == m.id || h.unit_type(other) != UNIT_MONSTER {
        return None;
    }
    let flags = flags_of(h, m, other);
    if flags & 0x200 != 0 || flags & 2 == 0 {
        return None;
    }
    if h.call(B::CheckIfMonsterIsDead, &[o]) != 0
        && h.call(B::StatesHasUdeadFlagState, &[o]) == 0
        && h.call(B::StatsGetAlignment, &[o]) == 0
        && monstats2_flag(h, h.unit_class(other), MONSTATS2_SOFT)
    {
        let dist = distance_between(h, m.id, other);
        if dist <= w[1] {
            w[0] = o;
            w[1] = dist;
        }
    }
    None
}

fn regurgitator_reset<H: AiHost>(h: &mut H, m: &mut AiMonster) {
    m.ai.arg0 = 0;
    m.ai.arg1 = 0;
    m.ai.arg2 = 0;
    walk_random_offset(h, m, 8);
}

/// Swallowed unit in argument 1 while it remains in Kick mode.
fn swallowed<H: AiHost>(h: &mut H, m: &AiMonster) -> Option<UnitId> {
    h.find_unit(UNIT_MONSTER, m.ai.arg1 as u32).filter(|&u| h.unit_mode(u) == MODE_KICK)
}

fn approach_corpse<H: AiHost>(h: &mut H, m: &mut AiMonster, corpse: UnitId) {
    command_walk_to_unit_min_step(h, m, Some(corpse), 1);
    m.ai.arg0 = 2;
    m.ai.arg1 = h.unit_guid(corpse) as i32;
    m.ai.arg2 = 0;
}

/// Track a swallowed unit or search for a corpse to approach.
fn regurgitator<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    match m.ai.arg0 {
        5 => {
            walk_towards_unit_offset(h, m, target, 0x10, true);
            m.ai.arg0 = 0;
            return;
        }
        2 => {
            let Some(unit) = swallowed(h, m) else {
                regurgitator_reset(h, m);
                return;
            };
            if distance_between(h, m.id, unit) > 4 {
                if m.ai.arg2 >= 6 {
                    regurgitator_reset(h, m);
                    return;
                }
                command_walk_to_unit_min_step(h, m, Some(unit), 1);
                m.ai.arg2 = m.ai.arg2.wrapping_add(1);
            }
            m.ai.arg0 = 3;
            plan_next_ai_move(h, m, 8);
            return;
        }
        3 => {
            let unit = swallowed(h, m);
            if m.stats.skills[0] >= 0
                && let Some(unit) = unit
            {
                cast_slot(h, m, 0, Some(unit));
                m.ai.arg0 = 4;
                return;
            }
            regurgitator_reset(h, m);
            return;
        }
        4 => {
            if !p.engaged {
                change_mode_and_target(h, m, mode::ATTACK2, target);
                m.ai.arg0 = 5;
                return;
            }
            walk_towards_unit_offset(h, m, target, 8, true);
            return;
        }
        _ => {}
    }
    let mut w: Scan = [0; 10];
    let radius = m.stats.aip(5, d);
    w[1] = radius.wrapping_mul(radius);
    for_each(h, m, &mut w, Some(find_corpse_for_raising::<H>), 1);
    let corpse = unit_at(w[0]);
    if m.ai.arg0 == 1 {
        if let Some(c) = corpse {
            m.ai.arg1 = h.unit_guid(c) as i32;
            if distance_between(h, m.id, c) > 2 {
                command_walk_to_unit_min_step(h, m, Some(c), 1);
                m.ai.arg0 = 2;
                m.ai.arg2 = 0;
                return;
            }
            plan_next_ai_move(h, m, 8);
            m.ai.arg0 = 3;
            m.ai.arg2 = 0;
            return;
        }
        if modulo(m, 100) < 0x14 {
            m.ai.arg0 = 0;
            m.ai.arg1 = 0;
            m.ai.arg2 = 0;
            return;
        }
        walk_random_offset(h, m, 8);
        return;
    }
    if let Some(c) = corpse {
        if (distance_between(h, m.id, c) < 9 && modulo(m, 100) < m.stats.aip(1, d))
            || modulo(m, 100) < m.stats.aip(4, d)
        {
            approach_corpse(h, m, c);
            return;
        }
    }
    let roll = modulo(m, 100);
    if p.engaged {
        if roll < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, 0xF);
        return;
    }
    if roll < m.stats.aip(2, d) {
        command_walk_to_unit(h, m, target, 0);
        return;
    }
    if let Some(c) = corpse
        && modulo(m, 100) < m.stats.aip(3, d)
    {
        approach_corpse(h, m, c);
        return;
    }
    plan_next_ai_move(h, m, 8);
}

/// Strike in melee or approach using path type 13.
fn doom_knight<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    if pct(m) < m.stats.aip(2, d) {
        command_walk_to_unit_path13(h, m, p.target, 7);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}

/// Caster and target aura states for an existing skill row.
fn aura_states<H: AiHost>(h: &H, skill: i32) -> Option<(i16, i16)> {
    h.skill_aura(skill).map(|(aura, target, _)| (aura, target))
}

/// Component 10 must be below 4. Units without monster data pass.
fn component_ok<H: AiHost>(h: &H, unit: UnitId) -> bool {
    h.unit_type(unit) != UNIT_MONSTER || h.monster_component(unit, 10) < 4
}

/// Check active auras and appearance before selecting a skill or attack.
fn abyss_knight<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let dist = p.distance;
    let target = p.target;
    let life = life_pct(h, me);
    if m.stats.skills[1] >= 0
        && let Some((state, _)) = aura_states(h, i32::from(m.stats.skills[1]))
        && state >= 0
        && h.call(B::UnitGetUnitState, &[me, i32::from(state)]) == 0
        && life < m.stats.aip(0, d)
        && modulo(m, 100) < m.stats.aip(1, d)
    {
        cast_slot(h, m, 1, None);
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(3, d));
        return;
    }
    if dist < m.stats.aip(4, d) && m.ai.arg0 <= 0 {
        m.ai.arg0 = m.stats.aip(5, d);
    }
    if m.stats.skills[0] >= 0 && m.ai.arg0 == 0 && component_ok(h, m.id) {
        cast_slot(h, m, 0, target);
        m.ai.arg0 = m.stats.aip(5, d);
        return;
    }
    if m.ai.arg0 > 0 {
        m.ai.arg0 -= 1;
    }
    if pct(m) < m.stats.aip(6, d) {
        let steps = (m.seed.draw() & 1) as u8 + 6;
        set_path_overrides(h, m, 2, 0, steps);
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    if dist < m.stats.aip(7, d) {
        set_combat_state_and_approach(h, m, target, 3, false);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Blood Lord scan (base ID 0x136) tracks the nearest and wounded units, distance limit and both
/// distances.
fn blood_lord_scan<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let o = other as i32;
    if other == m.id || h.unit_type(other) != UNIT_MONSTER {
        return None;
    }
    if h.call(B::CheckIfMonsterIsDead, &[o]) != 0 || flags_of(h, m, other) & 2 == 0 {
        return None;
    }
    let base = h.call(B::TableMonStatsGetBaseId, &[o]);
    if !(base >= 0 && base < h.monstats_count() && base == 0x136) {
        return None;
    }
    let dist = distance_between(h, m.id, other);
    if dist > w[2] || h.call(B::IsAllyOf, &[m.id as i32, o]) == 0 || h.call(B::StatsGetAlignment, &[o]) != 0 {
        return None;
    }
    if dist < w[3] {
        w[0] = o;
        w[3] = dist;
    }
    if dist < w[4] && life_pct(h, o) < 0x28 {
        w[1] = o;
        w[4] = dist;
    }
    None
}

/// Scan for wounded Blood Lords before choosing support or combat skills.
fn oblivion_knight<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    let target = p.target;
    let mut w: Scan = [0; 10];
    w[2] = 0x9C4;
    w[3] = FAR;
    w[4] = FAR;
    for_each(h, m, &mut w, Some(blood_lord_scan::<H>), 1);
    let lord = unit_at(w[0]);
    if dist < m.stats.aip(0, d) {
        if m.stats.skills[3] > 0
            && let Some((_, state)) = aura_states(h, i32::from(m.stats.skills[3]))
            && state > 0
            && h.call(B::UnitGetUnitState, &[super::ai_move::arg(target), i32::from(state)]) == 0
        {
            cast_slot(h, m, 3, target);
            m.ai.arg0 = m.stats.aip(2, d).wrapping_add(h.frame() as i32);
            return;
        }
        // Skip the distance test without a target. This case is unresolved.
        if let (Some(lord), Some(t)) = (lord, target)
            && distance_between(h, lord, t) > dist.wrapping_mul(dist)
            && command_walk_to_unit(h, m, Some(lord), 4) != 0
        {
            return;
        }
        set_path_overrides(h, m, 2, 0x32, 0);
        if walk_towards_unit_offset(h, m, target, 10, true) != 0 {
            return;
        }
        if m.stats.skills[2] >= 0 {
            cast_slot(h, m, 2, target);
            return;
        }
    }
    let (found, found_dist, _) = find_target_and_distance(h, m, false);
    if found.is_some() && found_dist < m.stats.aip(1, d) {
        if m.stats.skills[5] > 0 && h.frame() > m.ai.arg0 as u32 && modulo(m, 100) < m.stats.aip(3, d) {
            cast_slot(h, m, 5, target);
            m.ai.arg0 = m.stats.aip(2, d).wrapping_add(h.frame() as i32);
            return;
        }
        if pct(m) < m.stats.aip(4, d) {
            if m.stats.skills[2] >= 0 && modulo(m, 100) < m.stats.aip(5, d) {
                cast_slot(h, m, 2, found);
                return;
            }
            if m.stats.skills[0] >= 0 && component_ok(h, m.id) {
                cast_slot(h, m, 0, found);
                return;
            }
        }
    }
    if dist > m.stats.aip(7, d) && pct(m) < m.stats.aip(6, d) {
        walk_random_offset_around_unit(h, m, target, 6);
        return;
    }
    if pct(m) < 0x46 {
        set_combat_state_and_approach(h, m, target, 3, false);
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Coordinate minions during an attack and approach when outside melee.
fn quill_mother<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let target = p.target;
    if is_monster_attacking(h, m) {
        let kind = target.map_or(6, |t| h.unit_type(t) as i32);
        let guid = target.map_or(-1, |t| h.unit_guid(t) as i32);
        h.call(B::CreateMinion, &[m.id as i32, 1, kind, guid]);
        if p.engaged {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(2, d));
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        command_walk_to_unit(h, m, target, 7);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}

/// Use the hole's timer to place a new monster in a suitable room.
fn evil_hole<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let frame = h.frame() as i32;
    let anim = h.unit_mode(m.id);
    if m.ai.arg0 <= 0 {
        m.ai.arg0 = m.stats.aip(1, d).wrapping_add(frame);
        m.ai.arg1 = m.stats.aip(0, d);
    }
    if anim == mode::NEUTRAL {
        if p.distance > 5 {
            plan_next_ai_move(h, m, 5);
            return;
        }
        command_skill_at_position(h, m, mode::SKILL3, 0, 0);
    } else if anim == mode::SKILL3 {
        command_skill_at_position(h, m, mode::SKILL4, 0, 0);
    } else if anim == mode::SKILL4 && m.ai.arg1 > 0 {
        if h.frame() > m.ai.arg0 as u32 {
            m.ai.arg0 = m.stats.aip(1, d).wrapping_add(frame);
            let (class, x, y, spawn_mode) = h.spawn_parameters(m.id, None);
            let room = room_arg(h, m.id);
            let better = h.call(B::RoomFindBetterNearbyRoom, &[room, x, y]);
            if better >= 0 {
                let spawned = h.call(B::SpawnMonsterAtRoomPos, &[better, x, y, class, spawn_mode as i32, 2, 0x42]);
                if let Some(u) = unit_at(spawned) {
                    m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
                    let flags = h.unit_flags(u) | UNITFLAG_NOXP | UNITFLAG_NOTC;
                    h.set_unit_flags(u, flags);
                    if m.class_id == 0x2C7 {
                        if h.state_unclaimed(STATE_UBERMINION as u32) {
                            h.call(B::SetState, &[u as i32, STATE_UBERMINION, 1]);
                        }
                        h.call(B::SetOverlay, &[u as i32, 0xCA, 0]);
                    }
                }
            }
        }
        restart_ai_think(h, m, m.stats.aip(1, d));
        return;
    } else {
        command_skill_at_position(h, m, 0, 0, 0);
        return;
    }
    restart_ai_think(h, m, 0x14);
}

/// Izual's skill 0 cast at the target's position with its cooldown.
fn izual_cast<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId) {
    let d = h.difficulty();
    let (tx, ty) = h.position(target);
    let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
    cast_skill(h, m, skill_mode, skill, Some(target), tx, ty);
    m.ai.arg1 = m.stats.aip(4, d);
    m.ai.arg2 = m.stats.aip(5, d);
}

/// Handle Izual's quest death and timed skill casts.
fn izual<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let dist = p.distance;
    // Target coordinates are required for this decision.
    let Some(target) = p.target else { return };
    if m.ai.arg0 == 0 {
        m.ai.arg0 = 1;
        h.call(B::Quest26NotifyIzualKilledToPlayers, &[]);
    }
    if m.ai.arg1 != 0 {
        plan_next_ai_move(h, m, m.ai.arg1);
        m.ai.arg1 = 0;
        return;
    }
    let aidel = i32::from(m.stats.aidel[usize::from(d)]);
    if p.engaged {
        if m.ai.arg2 <= 0 && pct(m) >= m.stats.aip(0, d) {
            m.ai.arg2 = 0;
            if m.stats.skills[0] < 0 || modulo(m, 100) >= m.stats.aip(3, d) {
                plan_next_ai_move(h, m, aidel);
                return;
            }
            izual_cast(h, m, target);
            return;
        }
        if m.ai.arg2 > 0 {
            m.ai.arg2 -= 1;
        }
        change_mode_and_target(h, m, mode::ATTACK1, Some(target));
        return;
    }
    if m.stats.skills[0] >= 0 && dist < 10 {
        if m.ai.arg2 > 0 {
            command_walk_to_unit(h, m, Some(target), 7);
            return;
        }
        if modulo(m, 100) < m.stats.aip(2, d) {
            izual_cast(h, m, target);
            return;
        }
    }
    if m.ai.arg2 <= 0 && pct(m) >= m.stats.aip(1, d) {
        if dist > 0xA {
            command_walk_to_distance(h, m, target, 6, 9);
            return;
        }
        plan_next_ai_move(h, m, aidel);
        return;
    }
    command_walk_to_unit(h, m, Some(target), 7);
}

/// Check active auras and obstacles before choosing a cast or approach.
fn uber_izual<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let dist = p.distance;
    // Target coordinates are required for this decision.
    let Some(target) = p.target else { return };
    let (tx, ty) = h.position(target);
    if m.stats.skills[1] >= 0
        && let Some((state, _)) = aura_states(h, i32::from(m.stats.skills[1]))
        && state >= 0
        && h.call(B::UnitGetUnitState, &[me, i32::from(state)]) == 0
    {
        cast_slot(h, m, 1, None);
        return;
    }
    if h.collision_blocks(m.id, target, 6) {
        let (skill, skill_mode) = (i32::from(m.stats.skills[2]), m.stats.sk_mode[2]);
        cast_skill(h, m, skill_mode, skill, None, tx, ty);
        return;
    }
    if m.ai.arg1 != 0 {
        plan_next_ai_move(h, m, m.ai.arg1);
        m.ai.arg1 = 0;
        return;
    }
    let aidel = i32::from(m.stats.aidel[usize::from(d)]);
    if !p.engaged {
        if m.stats.skills[0] >= 0 && dist < 10 && m.ai.arg2 <= 0 && modulo(m, 100) < m.stats.aip(2, d) {
            izual_cast(h, m, target);
            return;
        }
        if m.ai.arg2 <= 0 && modulo(m, 100) >= m.stats.aip(1, d) {
            if dist > 0xA {
                command_walk_to_distance(h, m, target, 6, 9);
                return;
            }
            plan_next_ai_move(h, m, aidel);
            return;
        }
        command_walk_to_unit(h, m, Some(target), 7);
        return;
    }
    if m.ai.arg2 > 0 || modulo(m, 100) < m.stats.aip(0, d) {
        if m.ai.arg2 > 0 {
            m.ai.arg2 -= 1;
        }
        change_mode_and_target(h, m, mode::ATTACK1, Some(target));
        return;
    }
    m.ai.arg2 = 0;
    if m.stats.skills[0] >= 0 && modulo(m, 100) < m.stats.aip(3, d) {
        izual_cast(h, m, target);
        return;
    }
    plan_next_ai_move(h, m, aidel);
}

const UNITSTAT_MAXDAMAGE: i32 = 22;
const UNITSTAT_DAMAGERESIST: i32 = 36;
const UNITSTAT_MAGICRESIST: i32 = 37;
const UNITSTAT_FIRERESIST: i32 = 39;
const UNITSTAT_LIGHTRESIST: i32 = 41;
const UNITSTAT_COLDRESIST: i32 = 43;
const UNITSTAT_FIREMAXDAM: i32 = 49;
const UNITSTAT_LIGHTMAXDAM: i32 = 51;
const UNITSTAT_MAGICMAXDAM: i32 = 53;
const UNITSTAT_COLDMAXDAM: i32 = 55;
const UNITSTAT_POISONMAXDAM: i32 = 58;
const STATE_COLD: i32 = 11;
const SKILL_IMMOLATION_ARROW: i32 = 27;
const SKILL_FIRE_WALL: i32 = 51;
const SKILL_METEOR: i32 = 56;
const SKILL_BLIZZARD: i32 = 59;
const SKILL_DIAB_PRISON: i32 = 199;
const LEVEL_CHAOS_SANCTUARY: i32 = 108;
const UNIT_OBJECT: u32 = 2;
/// Player death and dead modes.
const PLAYER_MODE_DEATH: u32 = 0;
const PLAYER_MODE_DEAD: u32 = 17;

fn stat<H: AiHost>(h: &mut H, unit: UnitId, id: i32) -> i32 {
    h.call(B::StatsGetCurrentStat, &[unit as i32, id, 0])
}

/// The level and attackrank of a target's left or right skill.
fn skill_rank<H: AiHost>(h: &mut H, unit: UnitId, which: B) -> (i32, i32) {
    let skill = h.call(which, &[unit as i32]);
    if skill == 0 {
        return (0, 0);
    }
    let level = h.call(B::GetSkillLevel, &[unit as i32, skill, 1]);
    let id = h.call(B::GetSkillId, &[skill]);
    // Skills outside the table have rank zero.
    let rank = h.skill_aura(id).map_or(0, |(_, _, rank)| i32::from(rank));
    (level, rank)
}

/// Risk to the Ancients or Diablo relative to the home position in command 10.
pub(super) fn calculate_risk<H: AiHost>(h: &mut H, unit: UnitId, target: UnitId, home: Option<(i32, i32)>) -> i32 {
    risk_score(h, unit, target, home, 0x55, false)
}

/// Baal uses a 0x4B arena radius and considers cold resistance even outside melee range.
pub(super) fn calculate_risk_baal<H: AiHost>(h: &mut H, unit: UnitId, target: UnitId, home: Option<(i32, i32)>) -> i32 {
    risk_score(h, unit, target, home, 0x4B, true)
}

fn risk_score<H: AiHost>(
    h: &mut H,
    unit: UnitId,
    target: UnitId,
    home: Option<(i32, i32)>,
    arena: i32,
    cold_always: bool,
) -> i32 {
    let melee = h.in_melee_range(unit, target);
    let mut arena_bonus = 0;
    if let Some((hx, hy)) = home
        && super::ai_act1::weighted_distance_to_point(h, unit, hx, hy) > arena
        && super::ai_act1::weighted_distance_to_point(h, target, hx, hy) < arena
    {
        arena_bonus = 100;
    }
    let dr = stat(h, target, UNITSTAT_DAMAGERESIST);
    let fire = stat(h, target, UNITSTAT_FIRERESIST);
    let light = stat(h, target, UNITSTAT_LIGHTRESIST);
    let magic = stat(h, target, UNITSTAT_MAGICRESIST);
    let cold = if melee || cold_always { stat(h, target, UNITSTAT_COLDRESIST) } else { 0 };
    let resist_risk = cold.wrapping_add(dr.wrapping_add(magic.wrapping_mul(2)).wrapping_mul(4)).wrapping_add(light).wrapping_add(fire) / 0xF;
    let max = stat(h, target, UNITSTAT_MAXDAMAGE);
    let fire_max = stat(h, target, UNITSTAT_FIREMAXDAM);
    let light_max = stat(h, target, UNITSTAT_LIGHTMAXDAM);
    let magic_max = stat(h, target, UNITSTAT_MAGICMAXDAM);
    let cold_max = stat(h, target, UNITSTAT_COLDMAXDAM);
    let poison_max = stat(h, target, UNITSTAT_POISONMAXDAM) >> 8;
    let damage_risk = poison_max
        .wrapping_add(cold_max)
        .wrapping_add(magic_max)
        .wrapping_add(light_max)
        .wrapping_add(fire_max)
        .wrapping_add(max)
        / 2;
    let cold_risk = if h.call(B::UnitGetUnitState, &[target as i32, STATE_COLD]) != 0 { 100 } else { 0 };
    let low_life_risk: i32 = if life_pct(h, target as i32) < 0x14 { 100 } else { 0 };
    let (left_level, left_rank) = skill_rank(h, target, B::GetLeftSkill);
    let (right_level, right_rank) = skill_rank(h, target, B::GetRightSkill);
    let rank_risk = right_rank.wrapping_mul(right_level).wrapping_add(left_rank.wrapping_mul(left_level)) / 4;
    let range_risk: i32 = if melee {
        0x64
    } else if super::ai_act3::collision_with_wall(h, unit, Some(target)) {
        0x4B
    } else {
        0
    };
    if h.unit_type(target) == UNIT_MONSTER {
        let class = h.unit_class(target);
        let row = (class >= 0 && class < h.monstats_count()).then(|| h.monster_stats(class)).flatten();
        match row {
            Some(row) if row.threat > 1 => {}
            _ => return 0,
        }
    }
    let risk = low_life_risk
        .wrapping_mul(3)
        .wrapping_add(resist_risk)
        .wrapping_add(range_risk.wrapping_add(arena_bonus).wrapping_mul(5))
        .wrapping_add(rank_risk.wrapping_add(cold_risk * 2).wrapping_add(damage_risk).wrapping_mul(2))
        / 0x16;
    if risk != 0 { risk } else { 1 }
}

/// Tests whether a target lies within the boss's range.
pub(super) fn within_boss_range<H: AiHost>(h: &H, unit: UnitId, target: UnitId) -> bool {
    if h.unit_act(unit) != h.unit_act(target) {
        return false;
    }
    let (x, y) = h.position(unit);
    super::ai::collision_distance(h, target, x, y) < 0x3FC
}

/// Returns the target, best risk score and candidate count.
pub(super) fn select_target<H: AiHost>(
    h: &mut H,
    m: &AiMonster,
    home: Option<(i32, i32)>,
    filter: fn(&H, UnitId, UnitId) -> bool,
) -> (Option<UnitId>, i32, i32) {
    select_target_with(h, m, home, filter, calculate_risk::<H>)
}

/// The risk score of a target selection.
pub(super) type RiskFn<H> = fn(&mut H, UnitId, UnitId, Option<(i32, i32)>) -> i32;

/// Selects a target using the supplied risk function.
pub(super) fn select_target_with<H: AiHost>(
    h: &mut H,
    m: &AiMonster,
    home: Option<(i32, i32)>,
    filter: fn(&H, UnitId, UnitId) -> bool,
    calculate_risk: RiskFn<H>,
) -> (Option<UnitId>, i32, i32) {
    let me = m.id;
    let (ux, uy) = h.position(me);
    let act = h.unit_act(me);
    let mut best: Option<UnitId> = None;
    let mut best_risk = 0;
    let mut count = 0;
    for table in 0..8 {
        let chain = h.unit_node_chain(table);
        let Some(&head) = chain.first() else { continue };
        assert_eq!(h.unit_type(head), UNIT_PLAYER, "player node table {table} holds a non-player");
        if !filter(h, me, head) {
            continue;
        }
        let head_mode = h.unit_mode(head);
        let mut risk =
            if head_mode == PLAYER_MODE_DEAD || head_mode == PLAYER_MODE_DEATH { 0 } else { calculate_risk(h, me, head, home) };
        // Score the rest of the chain without repeating the filter or death test.
        for (i, &unit) in chain.iter().enumerate() {
            if i > 0 {
                risk = calculate_risk(h, me, unit, home);
            }
            if best_risk < risk {
                best = Some(unit);
                best_risk = risk;
            }
            count += 1;
        }
    }
    for unit in h.unit_node_chain(8) {
        if h.unit_act(unit) == act {
            let risk = calculate_risk(h, me, unit, home);
            if best_risk < risk {
                best = Some(unit);
                best_risk = risk;
            }
            count += 1;
        }
    }
    let mut second: Option<UnitId> = None;
    let mut second_risk = 0;
    for unit in h.unit_node_chain(9) {
        if h.unit_act(unit) == act {
            let risk = calculate_risk(h, me, unit, home);
            if second_risk < risk {
                second = Some(unit);
                second_risk = risk;
            }
        }
    }
    if let Some(second) = second
        && super::ai::collision_distance(h, second, ux, uy) < 5
    {
        let melee = h.call(B::IsInMeleeRange, &[me as i32, super::ai_move::arg(best), 0]) != 0;
        if !melee {
            let me = me as i32;
            h.call(B::SetTarget, &[me, super::ai_move::arg(best)]);
            h.call(B::PathSetPathType, &[me, 2]);
            h.call(B::PathCalculatePath, &[me, me, 0]);
            if h.call(B::GetPathPointsSize, &[me]) == 0 {
                best = Some(second);
                best_risk = second_risk;
            }
        }
    }
    (best, best_risk, count)
}

/// Whether the target's left or right skill is one Diablo avoids.
fn feared_skill<H: AiHost>(h: &mut H, target: UnitId, which: B) -> bool {
    let skill = h.call(which, &[target as i32]);
    if skill == 0 {
        return false;
    }
    let id = h.call(B::GetSkillId, &[skill]);
    let mut feared = id == SKILL_BLIZZARD || id == SKILL_METEOR;
    if id == SKILL_FIRE_WALL {
        if h.call(B::GetSkillLevel, &[target as i32, skill, 1]) > 3 {
            feared = true;
        }
    } else if id == SKILL_IMMOLATION_ARROW && h.call(B::GetSkillLevel, &[target as i32, skill, 1]) > 7 {
        feared = true;
    }
    feared
}

/// Chooses Diablo's or Uber Diablo's action using the selected target's risk and the candidate count.
pub(super) fn diablo_decide<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: Option<UnitId>,
    risk: i32,
    count: i32,
    home: Option<(i32, i32)>,
    uber: bool,
) -> i32 {
    if m.ai.arg0 != 0 {
        return m.ai.arg0;
    }
    let me = m.id;
    let Some(target) = target else {
        let (x, y) = h.position(me);
        let room = h.room(me);
        if h.block_player(room, x, y, 2, 0x40) {
            return 0x10;
        }
        return if m.seed.draw() % 1000 < 1 { 4 } else { 0xB };
    };
    let mut marker: Option<UnitId> = None;
    let mut marker_near_center = false;
    if h.unit_type(target) == UNIT_PLAYER {
        let guid = h.call(B::GetPlayerUniqueId, &[target as i32]) as u32;
        marker = h.find_unit(UNIT_OBJECT, guid);
        if let Some(marker) = marker {
            let room = room_arg(h, marker);
            if h.call(B::RoomGetLevelIdFromRoom, &[room]) == LEVEL_CHAOS_SANCTUARY {
                // Missing home coordinates default to the origin.
                let (hx, hy) = home.unwrap_or((0, 0));
                if (h.call(B::GetDistanceToXY, &[marker as i32, hx, hy]) as u32) < 0x55 {
                    marker_near_center = true;
                }
            }
        }
    }
    let feared_left = feared_skill(h, target, B::GetLeftSkill);
    let feared_right = feared_skill(h, target, B::GetRightSkill);
    let feared = feared_left || feared_right;
    let (mut far, mut very_far) = (false, false);
    if let Some((hx, hy)) = home {
        let dist = if uber {
            super::ai::get_distance(h, target, me)
        } else {
            super::ai_act1::weighted_distance_to_point(h, target, hx, hy)
        };
        far = dist > 0x55;
        very_far = dist > 0x69;
    }
    let melee = h.in_melee_range(me, target);
    let open = super::ai_act3::collision_with_wall(h, me, Some(target));
    let fire = stat(h, target, UNITSTAT_FIRERESIST);
    let light = stat(h, target, UNITSTAT_LIGHTRESIST);
    let mut w = [0i32; 17];
    let mut initialized = false;
    if melee {
        w = [0, 0, 40, 70, 0, if uber { 75 } else { 40 }, 24, 40, 15, 0, 0, 0, 0, 0, 0, 0, 0];
        if life_pct(h, target as i32) < 20 {
            w[2] = 50;
        }
        if h.call(B::UnitGetUnitState, &[target as i32, STATE_COLD]) != 0 {
            w[7] = 0;
            w[8] = 0;
        }
        if fire > light {
            w[6] -= 10;
        }
        if fire < light {
            w[6] += 10;
        }
        if !open {
            w[5] = 0;
            w[6] = 0;
        }
        if marker_near_center {
            w[15] = 10;
        }
        initialized = true;
    }
    if !open {
        if !initialized {
            w = [0, 0, 0, 0, 5, 0, 25, 0, 25, 40, 0, 0, 25, 0, 0, 0, 0];
            if count < 2 {
                w[6] = 0;
                w[1] = 25;
                w[8] -= 5;
                w[9] = 0;
            }
            if feared && !far {
                w[13] = 15;
            } else if far {
                w[1] = if uber { 60 } else { 0 };
                w[12] = 15;
                w[13] = 25;
                if w[9] == 0 {
                    w[9] = 20;
                }
                if count < 2 {
                    w[9] -= 5;
                }
            }
            if very_far {
                if uber {
                    w[1] = 60;
                } else {
                    w[14] = 60;
                }
            }
            if marker_near_center {
                w[15] = 20;
            }
        }
    } else if !initialized {
        w = [0, 0, 0, 0, 0, if uber { 5 } else { 25 }, 25, 0, 15, 20, 10, 0, 20, 0, 0, 0, 0];
        if super::ai::get_distance(h, me, target) > 25 {
            w[10] = 20;
            w[5] = 0;
            w[8] -= 5;
        }
        if fire > light {
            w[6] -= 10;
            w[8] -= 10;
        }
        if fire < light {
            w[6] += 10;
            w[8] += 10;
        }
        if count < 2 {
            w[6] -= 10;
        }
        if count > 3 {
            w[6] += 5;
        }
        if risk as u32 > 60 {
            w[9] += 10;
        }
        let level_difficulty = super::ai_act1::level_difficulty(h, m);
        if count < 2 && level_difficulty < 2 {
            w[9] = 0;
        }
        if feared && !far {
            w[6] += 10;
            w[10] = 30;
            w[13] = 15;
        } else if far {
            if uber {
                w[1] = 50;
            } else {
                w[1] = 0;
                w[12] = 10;
            }
            w[10] = 0;
            w[13] = 15;
            if w[9] == 0 {
                w[9] = 10;
            }
        }
        if very_far {
            w[9] = 20;
            if uber {
                w[1] = 60;
            } else {
                w[14] = 60;
            }
        }
        if marker_near_center {
            w[15] = 15;
        }
    }
    if super::ai_move::validate_skill_at_position(h, m, SKILL_DIAB_PRISON, Some(target), 0, 0) {
        w[9] = 0;
    }
    if w[15] != 0
        && let Some(marker) = marker
        && !super::ai_move::validate_skill_at_position(h, m, SKILL_DIAB_PRISON, Some(marker), 0, 0)
    {
        w[15] = 0;
    }
    let total = w.iter().fold(0i32, |a, &b| a.wrapping_add(b));
    let roll = m.seed.draw_below(total) as i32;
    let mut sum = 0i32;
    for (i, &weight) in w.iter().enumerate() {
        sum = sum.wrapping_add(weight);
        if roll < sum {
            return i as i32;
        }
    }
    11
}

/// A skill slot cast at the target, or a 2-frame delay without the skill.
fn diablo_cast<H: AiHost>(h: &mut H, m: &mut AiMonster, slot: usize, target: Option<UnitId>) {
    if m.stats.skills[slot] < 0 {
        plan_next_ai_move(h, m, 2);
        return;
    }
    let (skill, skill_mode) = (i32::from(m.stats.skills[slot]), m.stats.sk_mode[slot]);
    cast_skill(h, m, skill_mode, skill, target, 0, 0);
}

/// Score targets relative to home before choosing Diablo's attack or movement.
pub(super) fn diablo<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    diablo_think(h, m, p, false);
}

/// Score targets and choose Uber Diablo's attack or chase movement.
pub(super) fn uber_diablo_think<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    diablo_think(h, m, p, true);
}

fn diablo_think<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam, uber: bool) {
    let me = m.id as i32;
    let home_cmd = |h: &H, m: &AiMonster| h.find_ai_cmd(m.id, 10).map(|c| (c[1], c[2]));
    let mut home = home_cmd(h, m);
    if home.is_none() {
        let (x, y) = h.position(m.id);
        h.call(B::CreateAiCmdAndFill, &[me, 10, x, y]);
        home = home_cmd(h, m);
    }
    let (target, risk, count) = select_target(h, m, home, within_boss_range::<H>);
    let decision = diablo_decide(h, m, target, risk, count, home, uber);
    if decision != 5
        && m.stats.skills[7] >= 0
        && let Some((state, _, _)) = h.skill_aura(i32::from(m.stats.skills[7]))
        && state >= 0
        && h.call(B::UnitGetUnitState, &[me, i32::from(state)]) == 0
    {
        let (skill, skill_mode) = (i32::from(m.stats.skills[7]), m.stats.sk_mode[7]);
        if cast_skill(h, m, skill_mode, skill, target, 0, 0) {
            m.ai.arg0 = 0;
            return;
        }
    }
    let mut keep = false;
    match decision {
        1 => {
            set_path_overrides(h, m, 0, 20, 0);
            let (x, y) = target.map_or((0, 0), |t| h.position(t));
            super::ai_move::walk_to_coords(h, m, x, y);
        }
        2 => {
            change_mode_and_target(h, m, mode::ATTACK1, target);
        }
        3 => {
            change_mode_and_target(h, m, mode::ATTACK2, target);
        }
        4 => {
            change_mode_and_target(h, m, mode::SKILL4, target);
        }
        5 => {
            if m.stats.skills[0] < 0 {
                plan_next_ai_move(h, m, 2);
            } else if h.call(B::UnitGetUnitState, &[me, STATE_INFERNO]) != 0 {
                h.call(B::SetState, &[me, STATE_INFERNO, 0]);
                plan_next_ai_move(h, m, 2);
            } else {
                let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
                cast_skill(h, m, skill_mode, skill, target, 0, 0);
                keep = true;
            }
        }
        6 => diablo_cast(h, m, 2, target),
        7 => diablo_cast(h, m, 1, target),
        8 => diablo_cast(h, m, 3, target),
        13 => diablo_cast(h, m, 5, target),
        9 => diablo_cast(h, m, 6, target),
        10 => diablo_cast(h, m, 4, target),
        12 => {
            set_combat_state_and_approach(h, m, target, 4, false);
        }
        14 => {
            // Missing home coordinates default to the origin.
            let (hx, hy) = home.unwrap_or((0, 0));
            set_path_overrides(h, m, 0, 50, 100);
            if super::ai_move::command_walk_to_coords(h, m, hx, hy) == 0 {
                h.call(B::EventRemoveUnitTimersByType, &[me, super::ai::EVENT_AI_THINK as i32, 0]);
                let (x, y) = h.position(m.id);
                let dist = super::ai_act2::distance_to_coords(h, m.id, hx, hy);
                let dx = if x > hx { 1 } else if x < hx { -1 } else { 0 };
                let dy = if y > hy { 1 } else if y < hy { -1 } else { 0 };
                set_path_overrides(h, m, 0, 50, 100);
                let (wx, wy) = (hx.wrapping_add((dist >> 1).wrapping_mul(dx)), hy.wrapping_add((dist >> 1).wrapping_mul(dy)));
                if super::ai_move::command_walk_to_coords(h, m, wx, wy) == 0 {
                    h.call(B::EventRemoveUnitTimersByType, &[me, super::ai::EVENT_AI_THINK as i32, 0]);
                    plan_next_ai_move(h, m, 2);
                }
            }
        }
        15 => {
            if target.is_none_or(|t| h.unit_type(t) != UNIT_PLAYER) {
                plan_next_ai_move(h, m, 3);
            } else {
                let guid = h.call(B::GetPlayerUniqueId, &[super::ai_move::arg(target)]);
                if h.find_unit(UNIT_OBJECT, guid as u32).is_none() {
                    plan_next_ai_move(h, m, 2);
                } else if m.stats.skills[6] >= 0 {
                    let (skill, skill_mode) = (i32::from(m.stats.skills[6]), m.stats.sk_mode[6]);
                    cast_skill(h, m, skill_mode, skill, None, guid, 2);
                } else {
                    plan_next_ai_move(h, m, 2);
                }
            }
        }
        16 => {
            set_path_overrides(h, m, 0, 20, 0);
            walk_random_offset(h, m, 5);
        }
        _ => {
            let idle = match h.difficulty() {
                1 => 8,
                2 => 4,
                _ => 12,
            };
            plan_next_ai_move(h, m, idle);
        }
    }
    m.ai.arg0 = if keep { decision } else { 0 };
}
