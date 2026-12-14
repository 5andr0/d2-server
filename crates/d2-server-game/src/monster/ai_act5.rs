//! Act V monster decisions and initialization of general and special AI states.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, ModeChange, STATE_UNINTERRUPTABLE, Think, UNIT_MONSTER, UNIT_PLAYER,
    UnitId, change_mode_and_target, command_walk_to_unit, get_distance, init_mode_change, mode, plan_next_ai_move,
    set_path_overrides, walk_random_offset,
};
use super::ai_act1::pct;
use super::ai_act3::modulo;
use super::ai_act4::select_target;
use super::ai_move::{
    cast_skill, command_skill_at_position, command_skill_sequence, command_walk_to_unit_min_step, restart_ai_think,
    walk_to_unit, walk_towards_unit_offset,
};
use super::ai_scan::{Scan, distance_between, find_target_and_distance, for_each, owner_unit, room_arg, unit_at};
use super::boundary::B;

#[path = "ai_colossal.rs"]
pub(super) mod colossal;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "InitializeSentryTimerInit",
    "InitializeBladeCreeper",
    "InitializeRaven",
    "InitializeShadowWarrior",
    "InitializeVineInit",
    "InitializeImp",
    "InitializeNpcBarb",
    "InitializeNihlathak",
    "InitializeBaalThrone",
    "InitializeShadowMasterNoInit",
    "InitializeSpecialMounting",
    "InitializeSpecialTerror",
    "InitializeBoneWall",
    "ThinkBoneWall",
    "ThinkPutridDefiler",
    "ThinkBaalToStairs",
    "ThinkBloodLord",
    "ThinkBaalMinion",
    "ThinkBaalTentacle",
    "ThinkInvisoSpawner",
    "ThinkMinionSpawner",
    "ThinkSuicideMinion",
    "ThinkBaalTaunt",
    "ThinkAssassinSentry",
    "ThinkAncient",
    "ThinkAncientStatue",
    "ThinkBuffy",
    "ThinkCatapult",
    "ThinkSpecialDimVision",
    "ThinkSiegeTower",
    "ThinkDeathMauler",
    "ThinkHydra",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "InitializeSentryTimerInit" => sentry_timer_init::<H>,
        "InitializeBladeCreeper" => blade_creeper_init::<H>,
        "InitializeRaven" => raven_init::<H>,
        "InitializeShadowWarrior" => shadow_warrior_init::<H>,
        "InitializeVineInit" => vine_init::<H>,
        "InitializeImp" => imp_init::<H>,
        "InitializeNpcBarb" | "InitializeNihlathak" | "InitializeBaalThrone" => empty::<H>,
        "InitializeShadowMasterNoInit" => shadow_master_no_init::<H>,
        "InitializeSpecialMounting" => special_mounting_init::<H>,
        "InitializeSpecialTerror" => special_terror_init::<H>,
        "InitializeBoneWall" => bone_wall_init::<H>,
        "ThinkBoneWall" => bone_wall::<H>,
        "ThinkPutridDefiler" => putrid_defiler::<H>,
        "ThinkBaalToStairs" => baal_to_stairs::<H>,
        "ThinkBloodLord" => blood_lord::<H>,
        "ThinkBaalMinion" => baal_minion::<H>,
        "ThinkBaalTentacle" => baal_tentacle::<H>,
        "ThinkInvisoSpawner" => inviso_spawner::<H>,
        "ThinkMinionSpawner" => minion_spawner::<H>,
        "ThinkSuicideMinion" => suicide_minion::<H>,
        "ThinkBaalTaunt" => baal_taunt::<H>,
        "ThinkAssassinSentry" => assassin_sentry::<H>,
        "ThinkAncient" => ancient::<H>,
        "ThinkAncientStatue" => ancient_statue::<H>,
        "ThinkBuffy" => buffy::<H>,
        "ThinkCatapult" => catapult::<H>,
        "ThinkSpecialDimVision" => special_dim_vision::<H>,
        "ThinkSiegeTower" => siege_tower::<H>,
        "ThinkDeathMauler" => death_mauler::<H>,
        "ThinkHydra" => hydra::<H>,
        _ => return colossal::think::<H>(name),
    })
}

const UNIT_OBJECT: u32 = 2;
const UNIT_MISSILE: u32 = 3;
const STATE_INFERNO: i32 = 12;
const STATE_INVIS: i32 = 146;
const SKILL_ATTACK: i32 = 0;
const SKILL_BAAL_TAUNT: i32 = 284;
const SKILL_IMPREGNATE: i32 = 300;
const SKILL_MINION_SPAWNER: i32 = 302;
/// Class of Baal's portal.
pub(crate) const OBJECT_BAAL_PORTAL: i32 = 0x233;
/// MonStats rows for the Ancients.
const CLASS_KORIC: i32 = 0x21C;
const CLASS_TALIC: i32 = 0x21D;
const CLASS_MADAWC: i32 = 0x21E;
/// The Ancients charge with path type 100, disabling path movement and velocity.
const KORIC_ANIMATED_MODE2: i32 = 100;

fn empty<H: AiHost>(_h: &mut H, _m: &mut AiMonster, _p: &AiParam) {}

/// Record the sentry's start frame and set its second argument to -1.
fn sentry_timer_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg0 = h.frame() as i32;
    m.ai.arg1 = -1;
}

/// Reset the blade creeper's three AI arguments.
fn blade_creeper_init<H: AiHost>(_h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg0 = -1;
    m.ai.arg1 = 1;
    m.ai.arg2 = 0;
}

/// Set the raven's counter and draw its initial random bit.
fn raven_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg0 = -1;
    m.ai.arg1 = m.stats.aip(2, h.difficulty()).wrapping_add(1);
    m.ai.arg2 = (m.seed.draw() & 1) as i32;
}

/// Look up the owner's skill level using the skill ID in aip[7][0].
fn owner_skill_level<H: AiHost>(h: &mut H, m: &AiMonster, owner: UnitId) -> Option<i32> {
    let skill = h.call(B::SkillsGetSkillByEnum, &[owner as i32, m.stats.aip(7, 0)]);
    (skill != 0).then(|| h.call(B::GetSkillLevel, &[owner as i32, skill, 1]))
}

/// Default the shadow's level to one if the owner lacks the skill.
fn shadow_warrior_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg2 = 1;
    let Some(owner) = owner_unit(h, m, m.id) else { return };
    if let Some(level) = owner_skill_level(h, m, owner) {
        m.ai.arg2 = level;
    }
}

/// Reset the vine's first argument.
fn vine_init<H: AiHost>(_h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg0 = 0;
}

/// Start the imp without a stored target.
fn imp_init<H: AiHost>(_h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg0 = -1;
}

/// Use the player owner's skill level and ensure Attack is available on the left.
fn shadow_master_no_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    m.ai.arg2 = 1;
    let Some(owner) = owner_unit(h, m, m.id).filter(|&o| h.unit_type(o) == UNIT_PLAYER) else { return };
    if let Some(level) = owner_skill_level(h, m, owner) {
        m.ai.arg2 = level;
    }
    let me = m.id as i32;
    if h.call(B::GetSkillByIdAndOwner, &[me, SKILL_ATTACK, -1]) == 0 {
        h.call(B::AddSkill, &[me, SKILL_ATTACK, 1, 0, 0xC1D]);
    }
    h.call(B::SelectSkillLeft, &[me, SKILL_ATTACK, -1]);
    h.call(B::SelectSkillRight, &[me, 0, -1]);
}

/// Select a mounting wave and its skill.
fn special_mounting_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    const WAVE_SKILLS: [i32; 4] = [2, 0, 4, 0];
    let mut wave = (m.seed.draw() & 1) as usize;
    for _ in 0..2 {
        wave = (wave + 1) % 2;
        let slot = WAVE_SKILLS[wave * 2];
        let skill = i32::from(m.stats.skills[slot as usize]);
        if h.call(B::GetSkillByIdAndOwner, &[m.id as i32, skill, -1]) != 0 {
            m.ai.arg1 = slot;
            m.ai.arg2 = WAVE_SKILLS[wave * 2 + 1];
            return;
        }
    }
    m.ai.arg1 = 0;
    m.ai.arg2 = 0;
}

/// Save the current target for the terror state.
fn special_terror_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let target = h.call(B::GetTargetEx, &[m.id as i32]);
    let Some(target) = unit_at(target) else { return };
    let kind = match h.unit_type(target) {
        UNIT_PLAYER => 1,
        UNIT_MONSTER => 2,
        UNIT_MISSILE => 4,
        _ => return,
    };
    let guid = h.unit_guid(target) as i32;
    h.call(B::AiSetSwitchAiTargetParams, &[m.id as i32, kind, guid]);
}

/// Compute the wall's expiry frame from its skill.
fn bone_wall_init<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let skill = i32::from(m.stats.skills[0]);
    if skill <= 0 {
        return;
    }
    let param = if skill < h.skills_count() { h.skill_param(skill, 1) } else { 0 };
    m.ai.arg0 = (h.frame() as i32).wrapping_add(param);
}

/// Remove the wall once its lifetime has elapsed.
fn bone_wall<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if m.ai.arg0 < h.frame() as i32 {
        command_skill_at_position(h, m, 0, 0, 0);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Finds a host for a Putrid Defiler.
fn putrid_defiler_find_host<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, _w: &mut Scan) -> Option<UnitId> {
    if h.call(B::MonsterSkillCanImpregnateTarget, &[m.id as i32, other as i32]) == 0 {
        return None;
    }
    ((get_distance(h, m.id, other) as u32) <= 0x19).then_some(other)
}

/// Attack in melee or find a host for the defiler.
fn putrid_defiler<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.target.is_some() && p.engaged {
        change_mode_and_target(h, m, mode::ATTACK1, p.target);
        return;
    }
    let mut w: Scan = [0, 0x19, 0, 0, 0, 0, 0, 0, 0, 0];
    if let Some(host) = for_each(h, m, &mut w, Some(putrid_defiler_find_host::<H>), 1) {
        if h.in_melee_range(m.id, host) {
            cast_skill(h, m, 8, SKILL_IMPREGNATE, Some(host), 0, 0);
            return;
        }
        walk_to_unit(h, m, Some(host));
        return;
    }
    if p.distance < m.stats.aip(0, d) {
        walk_towards_unit_offset(h, m, p.target, m.stats.aip(1, d) as u8, false);
        return;
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Checks for a nearby portal to Baal.
fn baal_portal_in_range<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if h.unit_type(other) != UNIT_OBJECT || h.unit_class(other) != OBJECT_BAAL_PORTAL {
        return None;
    }
    let dist = h.call(B::GetCollisionDistance, &[other as i32, m.id as i32]);
    (dist <= w[1]).then_some(other)
}

/// Look for Baal's portal and open the stairs on arrival.
fn baal_to_stairs<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let mut w: Scan = [0, 0x19, 0, 0, 0, 0, 0, 0, 0, 0];
    let Some(portal) = for_each(h, m, &mut w, Some(baal_portal_in_range::<H>), 1) else {
        plan_next_ai_move(h, m, 0x19);
        return;
    };
    if h.call(B::GetCollisionDistance, &[me, portal as i32]) < m.stats.aip(0, d) {
        h.call(B::SetFlagToOpenedStairs, &[]);
        h.call(B::SetState, &[me, STATE_INVIS, 1]);
        h.call(B::ZeroPathPointsSize, &[me]);
        h.remove_timers(m.id, EVENT_AI_THINK);
        let room = room_arg(h, m.id);
        let guid = h.unit_guid(m.id) as i32;
        h.call(B::AllocDrlgDelete, &[room, UNIT_MONSTER as i32, guid]);
        h.call(B::RemoveCollisionVector, &[me]);
        h.call(B::RemoveUnitFromRoom, &[me]);
        h.call(B::FreeServerUnit, &[me]);
        return;
    }
    set_path_overrides(h, m, 1, 0, 0);
    walk_to_unit(h, m, Some(portal));
}

/// Choose a skill or primary attack in melee, otherwise approach.
fn blood_lord<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            if pct(m) < m.stats.aip(2, d) {
                cast_skill(h, m, 5, i32::from(m.stats.skills[0]), p.target, 0, 0);
                return;
            }
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(3, d));
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        walk_to_unit(h, m, p.target);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(3, d));
}

/// Close in on the target or alternate a skill with a melee strike.
fn baal_minion<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.target.is_none() || !p.engaged {
        if pct(m) < m.stats.aip(1, d) {
            walk_to_unit(h, m, p.target);
        }
    } else if pct(m) < m.stats.aip(0, d) {
        let cast = m.stats.skills[0] >= 0 && modulo(m, 100) < m.stats.aip(2, d);
        if cast {
            cast_skill(h, m, m.stats.sk_mode[0], i32::from(m.stats.skills[0]), p.target, 0, 0);
        } else {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
        }
    } else {
        plan_next_ai_move(h, m, m.stats.aip(2, d));
    }
    restart_ai_think(h, m, m.stats.aip(3, d));
}

/// Returns the owner only while alive.
fn live_unit_owner<H: AiHost>(h: &H, unit: UnitId) -> Option<UnitId> {
    h.unit_owner(unit).filter(|&o| !h.is_dead(o))
}

/// Keep attacking while the tentacle has a living owner.
fn baal_tentacle<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if live_unit_owner(h, m.id).is_some() {
        let d = h.difficulty();
        if m.ai.arg2 == 0 {
            let n = m.stats.aip(2, d);
            let roll = modulo(m, n);
            m.ai.arg2 = (h.frame() as i32).wrapping_add(roll.wrapping_add(n).wrapping_mul(0x19));
        }
        if h.frame() as i32 <= m.ai.arg2 {
            if p.engaged && modulo(m, 100) < m.stats.aip(0, d) {
                change_mode_and_target(h, m, mode::ATTACK1, p.target);
                return;
            }
            plan_next_ai_move(h, m, m.stats.aip(1, d));
            return;
        }
    }
    h.server_kill_monster(m, None);
}

/// Find a random spawn position for the configured class.
fn inviso_spawner<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg0 == 0 {
        m.ai.arg1 = m.stats.aip(0, d);
    }
    if p.distance <= m.stats.aip(1, d) {
        if m.ai.arg1 <= 0 {
            command_skill_at_position(h, m, 0, 0, 0);
            return;
        }
        if m.ai.arg0 <= h.frame() as i32 {
            let room = room_arg(h, m.id);
            let class = if h.monstats_count() <= 0x60 { -1 } else { 0x60 };
            let base = h.call(B::GetMonsterBaseId, &[room, class]);
            if let Some((x, y)) = h.spawn_random_position(room, 0, base, 0)
                && h.call(B::SpawnMonsterAtRoomPos, &[room, x, y, base, mode::NEUTRAL as i32, 2, 0x42]) != 0
            {
                m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
                m.ai.arg0 = m.stats.aip(2, d).wrapping_add(h.frame() as i32);
            }
        }
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Counts minions in the first scan slot.
fn count_minions<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if other == m.id || h.unit_type(other) != UNIT_MONSTER || h.is_dead(other) {
        return None;
    }
    let base = h.call(B::TableMonStatsGetBaseId, &[other as i32]);
    let base = if base < 0 || base >= h.monstats_count() { -1 } else { base };
    if matches!(base, 0x1C5 | 0x1CD) && h.alignment(other) == 0 {
        w[0] = w[0].wrapping_add(1);
    }
    None
}

/// Count nearby minions and enforce the spawn limit and timer.
fn minion_spawner<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if m.ai.arg1 >= m.stats.aip(0, d) {
        return;
    }
    if p.distance > m.stats.aip(3, d) || (h.frame() as i32) < m.ai.arg0 {
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    let mut w: Scan = [0; 10];
    for_each(h, m, &mut w, Some(count_minions::<H>), 1);
    if m.stats.skills[0] >= 0 && w[0] < m.stats.aip(1, d) {
        m.ai.arg0 = m.stats.aip(2, d).wrapping_add(h.frame() as i32);
        m.ai.arg1 = m.ai.arg1.wrapping_add(1);
        cast_skill(h, m, m.stats.sk_mode[0], i32::from(m.stats.skills[0]), p.target, 0, 0);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(1, d));
}

/// Approach the target and enter death mode when the fuse expires.
fn suicide_minion<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let fuse = m.ai.arg0;
    if fuse != 0 {
        if h.frame() as i32 > fuse {
            change_mode_and_target(h, m, mode::DEATH, p.target);
            return;
        }
    } else if !p.engaged {
        if pct(m) < m.stats.aip(2, d) {
            command_walk_to_unit(h, m, p.target, 0);
            return;
        }
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    } else {
        m.ai.arg0 = m.stats.aip(4, d).wrapping_add(h.frame() as i32);
    }
    plan_next_ai_move(h, m, m.stats.aip(1, d));
}

/// Check the target's mode before casting a taunt or relocating.
fn baal_taunt<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if let Some(target) = p.target {
        let neutral = matches!(h.unit_type(target), UNIT_PLAYER | UNIT_MONSTER) && h.unit_mode(target) == mode::NEUTRAL;
        let mut taunt = false;
        if neutral {
            m.ai.arg0 = m.ai.arg0.wrapping_add(1);
            taunt = m.ai.arg0 > m.stats.aip(1, d);
        }
        if !neutral || taunt {
            m.ai.arg0 = 0;
            if taunt {
                cast_skill(h, m, 4, SKILL_BAAL_TAUNT, Some(target), 0, 0);
                return;
            }
        }
        if p.distance > m.stats.aip(2, d) {
            let room = room_arg(h, target);
            let (x, y) = h.position(target);
            if h.call(B::ServerUnitRelocateUnit, &[m.id as i32, room, x, y, 0, 0]) != 0 {
                plan_next_ai_move(h, m, 0x19);
                return;
            }
        }
        if p.distance > m.stats.aip(0, d) {
            walk_to_unit(h, m, Some(target));
            return;
        }
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Returns true after the summon enters death mode.
pub(super) fn summon_cooldown_done<H: AiHost>(h: &mut H, m: &mut AiMonster, decrement: bool) -> bool {
    let owner_ok = owner_unit(h, m, m.id).and_then(|o| h.room(o)).is_some_and(|room| !h.room_in_town(room));
    if !owner_ok {
        command_skill_at_position(h, m, 0, 0, 0);
        return true;
    }
    if m.ai.arg1 < 0 {
        let skill = i32::from(m.stats.skills[0]);
        let handle = if skill < 0 || skill >= h.skills_count() {
            0
        } else {
            h.call(B::SkillsGetSkillByEnum, &[m.id as i32, skill])
        };
        if handle == 0 {
            command_skill_at_position(h, m, 0, 0, 0);
            return true;
        }
        let level = h.call(B::GetSkillLevel, &[m.id as i32, handle, 1]);
        let calc = h.skill_calc(skill, 3);
        m.ai.arg1 = h.call(B::D2GetSkillCalc, &[m.id as i32, calc, skill, level]);
    }
    if m.ai.arg1 > 0 {
        if decrement {
            m.ai.arg1 = m.ai.arg1.wrapping_sub(1);
        }
        return false;
    }
    command_skill_at_position(h, m, 0, 0, 0);
    true
}

/// Check the sentry's remaining lifetime and firing range.
fn assassin_sentry<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    let range = m.stats.aip(3, d);
    let skill = i32::from(m.stats.skills[0]);
    if summon_cooldown_done(h, m, false) {
        return;
    }
    let handle = h.call(B::SkillsGetSkillByEnum, &[me, skill]);
    if handle == 0 {
        command_skill_at_position(h, m, 0, 0, 0);
        return;
    }
    if h.call(B::UnitGetUnitState, &[me, STATE_INFERNO]) != 0 {
        h.call(B::SetState, &[me, STATE_INFERNO, 0]);
    }
    let (target, dist, _) = find_target_and_distance(h, m, true);
    let Some(target) = target.filter(|_| dist < range) else {
        plan_next_ai_move(h, m, m.stats.aip(2, d));
        return;
    };
    if modulo(m, 100) >= m.stats.aip(0, d) {
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    if !summon_cooldown_done(h, m, true) {
        h.remove_timers(m.id, EVENT_AI_THINK);
        let skill_mode = h.call(B::SkillGetMode, &[handle]) as u8;
        cast_skill(h, m, skill_mode, skill, Some(target), 0, 0);
    }
}

/// Limits target selection to the same level.
fn same_level<H: AiHost>(h: &H, me: UnitId, target: UnitId) -> bool {
    let level = |u: UnitId| h.room(u).map_or(0, |r| h.room_level(r));
    level(me) == level(target)
}

/// Checks the monster's own skill slots.
pub(super) fn has_skill_in_slots<H: AiHost>(h: &H, m: &AiMonster, skill: i32) -> bool {
    m.class_id >= 0 && m.class_id < h.monstats_count() && m.stats.skills.iter().any(|&s| i32::from(s) == skill)
}

/// Attack 1 or 2 on a coin flip (the Ancients' melee choice).
fn ancient_melee<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId) {
    let attack = if modulo(m, 2) != 0 { mode::ATTACK1 } else { mode::ATTACK2 };
    change_mode_and_target(h, m, attack, Some(target));
}

/// Start a direct sequence aimed the specified distance beyond the target.
fn ancient_whirl<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId, skill: i32, reach: i32) {
    let me = m.id as i32;
    let (tx, ty) = h.position(target);
    let (ux, uy) = h.position(m.id);
    let dx = tx.wrapping_sub(ux);
    let dy = ty.wrapping_sub(uy);
    let mut to_target = h.call(B::GetDistanceToXY, &[me, tx, ty]);
    if to_target == 0 {
        to_target = 1;
    }
    let ox = reach.wrapping_mul(dx) / to_target;
    let oy = reach.wrapping_mul(dy) / to_target;
    let handle = h.call(B::SkillsGetSkillByEnum, &[me, skill]);
    h.call(B::SetCurrentSkill, &[me, handle]);
    h.set_step_num(m.id, 1);
    let change = ModeChange {
        x: ox.wrapping_add(tx),
        y: oy.wrapping_add(ty),
        path_type: Some(KORIC_ANIMATED_MODE2),
        ..init_mode_change(u32::from(m.stats.sk_mode[0]))
    };
    h.transition(m, change, false);
}

/// Koric's combat decisions.
fn ancient_koric<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    if h.call(B::GetQuestDataAncients, &[]) != 0 || h.unit_state(m.id, STATE_UNINTERRUPTABLE) {
        plan_next_ai_move(h, m, 0x19);
        return;
    }
    let target = p.target.or_else(|| select_target(h, m, None, same_level::<H>).0);
    let Some(target) = target else {
        plan_next_ai_move(h, m, 0x19);
        return;
    };
    let melee = h.in_melee_range(m.id, target);
    let dist = h.call(B::GetCollisionDistance, &[me, target as i32]);
    let skill = i32::from(m.stats.skills[0]);
    if skill > 0 && has_skill_in_slots(h, m, skill) && dist < m.stats.aip(0, d) && m.stats.aip(1, d) > modulo(m, 100) {
        ancient_whirl(h, m, target, skill, m.stats.aip(3, d));
        return;
    }
    if !melee {
        walk_to_unit(h, m, Some(target));
        restart_ai_think(h, m, 10);
        return;
    }
    if modulo(m, 100) < m.stats.aip(2, d) {
        ancient_melee(h, m, target);
        return;
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Talic's combat decisions.
fn ancient_talic<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    if h.call(B::GetQuestDataAncients, &[]) != 0 {
        plan_next_ai_move(h, m, 0x19);
        return;
    }
    let Some(target) = select_target(h, m, None, same_level::<H>).0 else {
        plan_next_ai_move(h, m, 0x19);
        return;
    };
    let melee = h.in_melee_range(m.id, target);
    let dist = h.call(B::GetCollisionDistance, &[me, target as i32]);
    if melee
        && pct(m) < m.stats.aip(3, d)
        && walk_towards_unit_offset(h, m, Some(target), m.stats.aip(4, d) as u8, true) != 0
    {
        restart_ai_think(h, m, 0x19);
        return;
    }
    let skill = i32::from(m.stats.skills[0]);
    if skill > 0 && skill < h.skills_count() {
        let (aura, aura_target, _) = h.skill_aura(skill).unwrap_or((0, 0, 0));
        let states = h.states_count();
        let unset = |h: &H, unit: UnitId, state: i16| {
            state <= 0 || i32::from(state) > states || !h.unit_state(unit, state as u32)
        };
        if unset(h, m.id, aura)
            && unset(h, target, aura_target)
            && pct(m) < m.stats.aip(2, d)
            && cast_skill(h, m, m.stats.sk_mode[0], skill, None, 0, 0)
        {
            return;
        }
    }
    let range = m.stats.aip(0, d);
    if dist < range && pct(m) < m.stats.aip(1, d) && change_mode_and_target(h, m, mode::ATTACK1, Some(target)) != 0 {
        return;
    }
    if dist >= range && command_walk_to_unit_min_step(h, m, Some(target), (dist as u8).wrapping_sub(range as u8)) != 0 {
        return;
    }
    plan_next_ai_move(h, m, 10);
}

/// Madawc's combat decisions.
fn ancient_madawc<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let me = m.id as i32;
    if h.call(B::GetQuestDataAncients, &[]) != 0 {
        plan_next_ai_move(h, m, 0x19);
        return;
    }
    if let Some(target) = select_target(h, m, None, same_level::<H>).0 {
        let melee = h.in_melee_range(m.id, target);
        let dist = h.call(B::GetCollisionDistance, &[me, target as i32]);
        let skill = i32::from(m.stats.skills[0]);
        if skill > 0
            && dist < m.stats.aip(0, d)
            && modulo(m, 100) < m.stats.aip(1, d)
            && has_skill_in_slots(h, m, skill)
        {
            command_skill_sequence(h, m, skill, Some(target), 0, 0);
            return;
        }
        if !melee {
            walk_to_unit(h, m, Some(target));
            restart_ai_think(h, m, 10);
            return;
        }
        if pct(m) < m.stats.aip(2, d) {
            ancient_melee(h, m, target);
            return;
        }
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Dispatch to the appropriate Ancient by monster class.
fn ancient<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    match m.class_id {
        CLASS_KORIC => ancient_koric(h, m, p),
        CLASS_TALIC => ancient_talic(h, m, p),
        CLASS_MADAWC => ancient_madawc(h, m, p),
        _ => {}
    }
}

/// Check quest progress and the statue's state before activating it.
fn ancient_statue<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if h.call(B::Quest35IsAncientsActive, &[]) != 0
        && h.call(B::Quest35GetAncientsState, &[]) == 0
        && h.call(B::UnitGetUnitState, &[m.id as i32, STATE_INVIS]) == 0
    {
        let room = room_arg(h, m.id);
        h.call(B::ToggleHasPortalFlagRoom, &[room, 0]);
        let (x, y) = h.position(m.id);
        cast_skill(h, m, 4, SKILL_MINION_SPAWNER, None, x, y);
        return;
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Schedule another decision in 200 frames while in a room.
fn buffy<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if h.room(m.id).is_some() {
        plan_next_ai_move(h, m, 200);
    }
}

/// Fire on a successful roll or wait 15 frames.
fn catapult<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if pct(m) < m.stats.aip(0, h.difficulty()) {
        change_mode_and_target(h, m, mode::ATTACK1, None);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Under Dim Vision, attack if eligible in melee, otherwise wander or wait.
fn special_dim_vision<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if p.engaged && !m.stats.flag(9) && m.stats.mdt_flag(4) {
        change_mode_and_target(h, m, mode::ATTACK1, p.target);
        return;
    }
    if pct(m) < 0x14 {
        walk_random_offset(h, m, 3);
    } else {
        plan_next_ai_move(h, m, 10);
    }
}

/// Finds an unassigned imp within the squared distance in the first scan slot.
pub(super) fn find_unassigned_imp<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if other == m.id || h.unit_type(other) != UNIT_MONSTER || h.is_dead(other) {
        return None;
    }
    let imp = if h.monstats_count() <= 0x1EC { -1 } else { 0x1EC };
    if h.call(B::TableMonStatsGetBaseId, &[other as i32]) != imp
        || h.call(B::IsAllyOf, &[m.id as i32, other as i32]) == 0
        || h.alignment(other) != 0
        || h.unit_owner(m.id).is_some()
        || h.monster_ai(other).map(|ai| ai.arg0) != Some(-1)
    {
        return None;
    }
    (distance_between(h, m.id, other) <= w[0]).then_some(other)
}

/// Updates the imp's closest target using the tower.
pub(super) fn update_closest_target<H: AiHost>(h: &mut H, imp: UnitId, tower: UnitId) {
    let current = h.monster_ai(imp).map_or(0, |ai| ai.arg0);
    if let Some(current) = h.find_unit(UNIT_MONSTER, current as u32)
        && distance_between(h, imp, tower) > distance_between(h, imp, current)
    {
        return;
    }
    let guid = h.unit_guid(tower) as i32;
    if let Some(ai) = h.monster_ai(imp) {
        ai.arg0 = guid;
    }
}

/// Search for an available imp when the tower lacks a living owner.
fn siege_tower<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let delay = m.stats.aip(0, h.difficulty());
    if live_unit_owner(h, m.id).is_none() && p.target.is_some() {
        let mut w: Scan = [0x190, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        if let Some(imp) = for_each(h, m, &mut w, Some(find_unassigned_imp::<H>), 1) {
            update_closest_target(h, imp, m.id);
            plan_next_ai_move(h, m, delay);
        }
    }
    plan_next_ai_move(h, m, delay);
}

/// Choose a melee strike, ranged skill or approach based on engagement.
fn death_mauler<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if p.engaged {
        if pct(m) < m.stats.aip(0, d) {
            change_mode_and_target(h, m, mode::ATTACK1, p.target);
        } else {
            plan_next_ai_move(h, m, 0xF);
        }
        return;
    }
    if m.stats.skills[0] >= 0 && p.distance < m.stats.aip(2, d) && pct(m) < m.stats.aip(3, d) {
        cast_skill(h, m, m.stats.sk_mode[0], i32::from(m.stats.skills[0]), p.target, 0, 0);
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        command_walk_to_unit(h, m, p.target, 0);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Check the Hydra's expiry frame before casting at a target.
fn hydra<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    if m.ai.arg0 < h.frame() as i32 {
        command_skill_at_position(h, m, 0, 0, 0);
        return;
    }
    if p.target.is_none() || p.distance >= 0x19 {
        plan_next_ai_move(h, m, 10);
        return;
    }
    if pct(m) < 0x3C {
        cast_skill(h, m, m.stats.sk_mode[0], i32::from(m.stats.skills[0]), p.target, 0, 0);
        return;
    }
    plan_next_ai_move(h, m, 10);
}
