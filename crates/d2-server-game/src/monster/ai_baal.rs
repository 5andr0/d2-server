//! Baal's throne waves, target selection, weighted combat actions and clone behavior. Uber Baal
//! uses `ai_uber`.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, STATE_CHANGE_CLASS, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId,
    change_mode_and_target, get_distance, mode, plan_next_ai_move, walk_random_offset,
};
use super::ai_act1::{level_difficulty, weighted_distance_to_point};
use super::ai_act3::{collision_with_wall, life_pct};
use super::ai_act4::{calculate_risk_baal, select_target_with, within_boss_range};
use super::ai_move::{
    cast_skill, command_walk_to_distance, restart_ai_think, set_combat_state_and_approach, walk_to_coords,
};
use super::ai_scan::{Scan, for_each, owner_unit, room_arg, unit_at};
use super::ai_special::attach_correct_ai_function;
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &["ThinkBaalThrone", "ThinkBaalCrab", "ThinkBaalCrabClone"];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkBaalThrone" => baal_throne::<H>,
        "ThinkBaalCrab" => baal_crab::<H>,
        "ThinkBaalCrabClone" => baal_crab_clone::<H>,
        _ => return None,
    })
}

const UNIT_OBJECT: u32 = 2;
const SKILL_IMMOLATION_ARROW: i32 = 27;
const SKILL_FIRE_WALL: i32 = 51;
const SKILL_METEOR: i32 = 56;
const SKILL_BLIZZARD: i32 = 59;
const SKILL_BAAL_CORPSE_EXPLODE: i32 = 285;
const SKILL_BAAL_MONSTER_SPAWN: i32 = 286;
const SKILL_BAAL_TENTACLE: i32 = 315;
const SKILL_BAAL_NOVA: i32 = 316;
const SKILL_BAAL_INFERNO: i32 = 317;
const SKILL_BAAL_COLD_MISSILES: i32 = 318;
const STATE_COLD: i32 = 11;
const UNITSTAT_HITPOINTS: i32 = 6;
const UNITSTAT_MAXHP: i32 = 7;
const UNITSTAT_HPREGEN: i32 = 74;
const UNITFLAG_NOTC: u32 = 0x0002_0000;
const UNITFLAG_NOXP: u32 = 0x0400_0000;
const LEVEL_WORLDSTONE_CHAMBER: i32 = 132;
/// The class Baal's throne controller turns into after the last wave.
pub(crate) const CLASS_BAAL: i32 = 0x22F;
/// Class used when Baal creates a clone.
const CLASS_BAAL_CLONE: i32 = 0x23A;
/// The class whose teleport (action 14) lands on the target itself.
const CLASS_UBER_BAAL: i32 = 0x2C5;
/// SuperUnique indices for the throne waves.
const BAAL_WAVES: [i32; 5] = [0x3D, 0x3E, 0x3F, 0x40, 0x41];
/// Death and dead modes excluded from the living minion count.
const MODE_DEATH: u32 = 0;
const MODE_DEAD: u32 = 12;

fn stat<H: AiHost>(h: &mut H, unit: UnitId, id: i32) -> i32 {
    h.call(B::StatsGetCurrentStat, &[unit as i32, id, 0])
}

fn unit_state<H: AiHost>(h: &mut H, unit: UnitId, state: i32) -> bool {
    h.call(B::UnitGetUnitState, &[unit as i32, state]) != 0
}

/// Anchor position stored in command 10.
fn anchor<H: AiHost>(h: &H, m: &AiMonster) -> Option<(i32, i32)> {
    h.find_ai_cmd(m.id, 10).map(|c| (c[1], c[2]))
}

/// The anchor command, created at the monster's position when missing.
pub(super) fn anchor_or_create<H: AiHost>(h: &mut H, m: &AiMonster) -> Option<(i32, i32)> {
    if let Some(found) = anchor(h, m) {
        return Some(found);
    }
    let (x, y) = h.position(m.id);
    h.call(B::CreateAiCmdAndFill, &[m.id as i32, 10, x, y]);
    anchor(h, m)
}

/// Checks whether the skill qualifies as powerful.
fn powerful_skill<H: AiHost>(h: &mut H, unit: UnitId, skill: i32) -> bool {
    if skill == 0 {
        return false;
    }
    let id = h.call(B::GetSkillId, &[skill]);
    if id == SKILL_BLIZZARD || id == SKILL_METEOR {
        return true;
    }
    if id == SKILL_FIRE_WALL {
        return h.call(B::GetSkillLevel, &[unit as i32, skill, 1]) > 3;
    }
    if id == SKILL_IMMOLATION_ARROW {
        return h.call(B::GetSkillLevel, &[unit as i32, skill, 1]) > 7;
    }
    false
}

/// Check the right skill first, then the left.
fn has_powerful_skill<H: AiHost>(h: &mut H, unit: UnitId) -> bool {
    let right = h.call(B::GetRightSkill, &[unit as i32]);
    if powerful_skill(h, unit, right) {
        return true;
    }
    let left = h.call(B::GetLeftSkill, &[unit as i32]);
    powerful_skill(h, unit, left)
}

/// Draw from Baal's weighted table, falling back to action 1 if no bucket matches.
fn roll_weighted(m: &mut AiMonster, w: &[i32; 16]) -> i32 {
    let total = w.iter().fold(0i32, |a, &b| a.wrapping_add(b));
    let roll = m.seed.draw_below(total) as i32;
    let mut sum = 0i32;
    for (i, &weight) in w.iter().enumerate() {
        sum = sum.wrapping_add(weight);
        if roll < sum {
            return i as i32;
        }
    }
    1
}

/// Choose an action in melee range.
fn clone_choose_action<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId, wall: bool) -> i32 {
    let mut w: [i32; 16] = [0, 0x32, 0, 0, 0, 0, 0, 0, 0x14, 0x1E, 0x96, 10, 10, 0x46, 0x28, 0];
    if h.difficulty() == 0 {
        w[1] = 0x4B;
        w[13] = 0x2D;
    }
    if life_pct(h, target as i32) < 0x21 {
        w[10] = 200;
    }
    w[1] = w[1].wrapping_add(100i32.wrapping_sub(life_pct(h, m.id as i32)));
    if unit_state(h, target, STATE_COLD) {
        w[8] = 0;
        w[13] = 0;
        w[11] = 0;
    }
    if !wall {
        w[11] = 0;
        w[13] = 0;
        w[12] = 0;
    }
    roll_weighted(m, &w)
}

/// Choose a ranged action with a clear line to the target.
fn throne_room_choose_action<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: UnitId,
    count: i32,
    very_far: bool,
    beyond: bool,
) -> i32 {
    let mut w: [i32; 16] = [0, 100, 0x14, 0x14, 0x14, 0, 0x14, 0, 0x50, 0x46, 0, 0, 0, 0, 0, 0];
    if h.difficulty() == 0 {
        w[1] = 0x7D;
    }
    if count < 2 {
        w[2] = 0x2D;
        w[10] = 0x19;
    }
    w[1] = w[1].wrapping_add(100i32.wrapping_sub(life_pct(h, m.id as i32)));
    if has_powerful_skill(h, target) && !very_far {
        w[13] = 0x32;
        w[14] = 0x32;
    } else if very_far {
        w[13] = 0x19;
        w[2] = 0;
        w[6] = 0;
        w[3] = 0x23;
        w[11] = 0x19;
    }
    if beyond {
        w[5] = 0x3C;
    }
    roll_weighted(m, &w)
}

/// Choose an action when a wall blocks the target.
#[allow(clippy::too_many_arguments)]
fn select_action_weighted<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: UnitId,
    count: i32,
    very_far: bool,
    beyond: bool,
    in_throne: bool,
    best: i32,
) -> i32 {
    let mut w: [i32; 16] = [0, 100, 5, 5, 5, 0, 5, 0, 0x28, 0x28, 0, 0x46, 0x50, 0x3C, 0x14, 0];
    if h.difficulty() == 0 {
        w[1] = 0x7D;
        w[13] = 0x28;
    }
    w[15] = 2i32.wrapping_sub(m.ai.arg1).wrapping_mul(10).max(0);
    let dist = get_distance(h, m.id, target);
    if dist > 0x23 {
        w[6] = 0xF;
        w[13] = 0;
    }
    w[1] = w[1].wrapping_add(100i32.wrapping_sub(life_pct(h, m.id as i32)));
    if dist > 0x19 {
        w[14] = 0x1E;
        w[11] = 0;
    }
    if count < 2 {
        w[11] -= 10;
    }
    if count > 3 {
        w[13] += 0x19;
    }
    if best > 0x3C {
        w[8] = 0x46;
    }
    let level = level_difficulty(h, m);
    if count < 2 && level < 2 {
        w[8] = 0;
    }
    if has_powerful_skill(h, target) && !very_far {
        w[6] += 0x1E;
        w[11] += 10;
        w[14] += 0xF;
    } else if very_far {
        w[6] += 0x19;
        w[14] += 0x23;
        w[2] = 0;
        w[3] = 0x19;
    }
    if beyond {
        w[5] = 0x3C;
    }
    if in_throne {
        w[7] = 0;
    }
    roll_weighted(m, &w)
}

/// Evaluate combat actions using the best risk score and candidate count.
pub(super) fn evaluate_combat_action<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    best: i32,
    count: i32,
    anchor: Option<(i32, i32)>,
    target: Option<UnitId>,
) -> i32 {
    if m.ai.arg0 != 0 {
        return m.ai.arg0;
    }
    let me = m.id;
    let Some(target) = target else {
        let (x, y) = h.position(me);
        if h.block_player(h.room(me), x, y, 2, 0x40) {
            return 4;
        }
        return if m.seed.draw() % 100 < 8 { 9 } else { 1 };
    };
    let mut in_throne = false;
    if h.unit_type(target) == UNIT_PLAYER {
        let guid = h.call(B::GetPlayerUniqueId, &[target as i32]) as u32;
        if let Some(marker) = h.find_unit(UNIT_OBJECT, guid) {
            let room = room_arg(h, marker);
            if h.call(B::RoomGetLevelIdFromRoom, &[room]) == LEVEL_WORLDSTONE_CHAMBER
                && anchor.is_none_or(|(ax, ay)| (h.call(B::GetDistanceToXY, &[marker as i32, ax, ay]) as u32) < 0x4B)
            {
                in_throne = true;
            }
        }
    }
    let (mut very_far, mut beyond) = (false, false);
    if let Some((ax, ay)) = anchor {
        let dist = weighted_distance_to_point(h, target, ax, ay);
        very_far = dist > 0x4B;
        beyond = dist > 100;
    }
    let melee = h.in_melee_range(me, target);
    let wall = collision_with_wall(h, me, Some(target));
    if melee {
        return clone_choose_action(h, m, target, wall);
    }
    if wall {
        return select_action_weighted(h, m, target, count, very_far, beyond, in_throne, best);
    }
    throne_room_choose_action(h, m, target, count, very_far, beyond)
}

/// Spawn one clone at a time with a third of Baal's life.
fn spawn_clone<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    let me = m.id;
    let mut living = 0;
    if let Some(owner) = owner_unit(h, m, me)
        && h.unit_type(owner) == UNIT_MONSTER
    {
        for guid in h.minion_guids(owner) {
            if let Some(minion) = h.find_unit(UNIT_MONSTER, guid)
                && minion != me
                && !matches!(h.unit_mode(minion), MODE_DEATH | MODE_DEAD)
            {
                living += 1;
            }
        }
    }
    if living != 0 {
        return false;
    }
    // A live owner prevents another spawn because the clone becomes Baal's owner.
    if let Some(owner) = h.unit_owner(me)
        && !h.is_dead(owner)
    {
        return false;
    }
    let class = if h.monstats_count() <= CLASS_BAAL_CLONE { -1 } else { CLASS_BAAL_CLONE };
    let difficulty = i32::from(h.difficulty());
    let (class, _, _, spawn_mode) = h.spawn_parameters_for(me, class, difficulty, &mut m.seed, None);
    let target = unit_at(h.call(B::GetTargetEx, &[me as i32]));
    let (cx, cy) = h.position(target.unwrap_or(me));
    // Draw x first, then y.
    let rx = (m.seed.draw() % 0x18) as i32 - 0xC;
    let ry = (m.seed.draw() % 0x18) as i32 - 0xC;
    let (x, y) = (rx.wrapping_add(cx), ry.wrapping_add(cy));
    let room = room_arg(h, me);
    let better = h.call(B::RoomFindBetterNearbyRoom, &[room, x, y]);
    if better < 0 {
        return false;
    }
    h.call(B::RoomFindBetterNearbyRoom, &[room, x, y]);
    let spawned = h.call(B::SpawnMonsterAtRoomPos, &[better, x, y, class, spawn_mode as i32, -1, 0]);
    let Some(clone) = unit_at(spawned) else { return false };
    let flags = h.unit_flags(clone) | UNITFLAG_NOXP | UNITFLAG_NOTC;
    h.set_unit_flags(clone, flags);
    h.remove_timers(clone, EVENT_AI_THINK);
    h.set_event(clone, EVENT_AI_THINK, h.frame().wrapping_add(0xF));
    let (kind, guid) = (h.unit_type(me) as i32, h.unit_guid(me) as i32);
    h.call(B::AssignMinionOwner, &[me as i32, guid, kind, 1, 0]);
    // The decision writes its own AI record back. Carry over just the owner and the flag
    // set by this callback, keeping the decision's other flags and arguments intact.
    if let Some(live) = h.monster_ai(me) {
        m.ai.owner_ex_guid = live.owner_ex_guid;
        m.ai.owner_ex_type = live.owner_ex_type;
        m.ai.flags |= live.flags & 1;
    }
    h.call(B::AddMinionToList, &[me as i32, clone as i32]);
    h.call(B::AssignMinionOwner, &[clone as i32, guid, kind, 1, 0]);
    let max = h.call(B::StatListGetMaxLifeFromUnit, &[me as i32]) / 3;
    h.call(B::StatListSetUnitStat, &[clone as i32, UNITSTAT_MAXHP, max, 0]);
    let hp = stat(h, me, UNITSTAT_HITPOINTS) / 3;
    h.call(B::StatListSetUnitStat, &[clone as i32, UNITSTAT_HITPOINTS, hp, 0]);
    h.call(B::StatListSetUnitStat, &[clone as i32, UNITSTAT_HPREGEN, 0, 0]);
    h.call(B::StoreOwner, &[clone as i32, me as i32]);
    h.call(B::StoreOwner, &[me as i32, clone as i32]);
    h.attach_event_sound(me, 0x10);
    m.ai.arg1 = m.ai.arg1.wrapping_add(1);
    true
}

/// A MonStats skill slot cast at the target.
fn cast_slot<H: AiHost>(h: &mut H, m: &mut AiMonster, slot: usize, target: Option<UnitId>, x: i32, y: i32) {
    let (skill, skill_mode) = (i32::from(m.stats.skills[slot]), m.stats.sk_mode[slot]);
    cast_skill(h, m, skill_mode, skill, target, x, y);
}

/// Execute the chosen action relative to the anchor in command 10.
pub(super) fn execute_action<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    mut target: Option<UnitId>,
    mut action: i32,
    anchor: Option<(i32, i32)>,
) {
    let me = m.id;
    loop {
        if m.class_id < 0 || m.class_id >= h.monstats_count() {
            return;
        }
        match action {
            8 => {
                let Some(t) = target else {
                    action = 0;
                    continue;
                };
                if m.stats.skills[5] > 0 {
                    let life = h.call(B::StatListGetMaxLifeFromUnit, &[t as i32]);
                    let mana = h.call(B::StatListGetMaxManaFromUnit, &[t as i32]);
                    if life > mana || h.unit_type(t) != UNIT_PLAYER {
                        cast_slot(h, m, 5, Some(t), 0, 0);
                        return;
                    }
                }
                if m.stats.skills[6] > 0 && h.unit_type(t) == UNIT_PLAYER {
                    cast_slot(h, m, 6, Some(t), 0, 0);
                }
                return;
            }
            5 => {
                if let Some((ax, ay)) = anchor {
                    walk_to_coords(h, m, ax, ay);
                    return;
                }
            }
            4 => {
                walk_random_offset(h, m, 0x10);
                return;
            }
            3 => {
                set_combat_state_and_approach(h, m, target, 6, true);
                return;
            }
            2 | 6 => {
                // A null target reaches the walk as unit 0 here.
                command_walk_to_distance(h, m, target.unwrap_or(0), 0xC, 0);
                return;
            }
            9 => {
                cast_skill(h, m, 9, SKILL_BAAL_TENTACLE, target, 0, 0);
                return;
            }
            0xB => {
                h.call(B::AddSkill, &[me as i32, SKILL_BAAL_NOVA, 1, 0, 0x452]);
                cast_skill(h, m, 10, SKILL_BAAL_NOVA, target, 0, 0);
                return;
            }
            0xD => {
                cast_skill(h, m, 4, SKILL_BAAL_COLD_MISSILES, target, 0, 0);
                return;
            }
            10 => {
                change_mode_and_target(h, m, mode::ATTACK2, target);
                return;
            }
            0xC => {
                cast_skill(h, m, 8, SKILL_BAAL_INFERNO, target, 0, 0);
                return;
            }
            0xE => {
                let Some(t) = target else {
                    action = 0;
                    continue;
                };
                let (ux, uy) = h.position(me);
                let (tx, ty) = h.position(t);
                let mut dist = h.call(B::GetCollisionDistance, &[me as i32, t as i32]);
                if dist == 0 {
                    dist = 1;
                }
                let x = ux.wrapping_sub(tx).wrapping_mul(0x19).wrapping_div(dist).wrapping_add(ux);
                let y = uy.wrapping_sub(ty).wrapping_mul(0x19).wrapping_div(dist).wrapping_add(uy);
                if m.class_id == CLASS_UBER_BAAL {
                    cast_slot(h, m, 4, None, tx, ty);
                    return;
                }
                let room = room_arg(h, me);
                if let Some((sx, sy)) = h.spawn_random_position_at(room, 0, m.class_id, 0, x, y) {
                    cast_slot(h, m, 4, None, sx, sy);
                    return;
                }
                target = Some(t);
                action = 0;
                continue;
            }
            0xF => {
                spawn_clone(h, m);
            }
            1 => {
                let idle = match h.difficulty() {
                    1 => 0xF,
                    2 => 5,
                    _ => 0x23,
                };
                plan_next_ai_move(h, m, idle);
                return;
            }
            _ => {}
        }
        plan_next_ai_move(h, m, 5);
        return;
    }
}

/// Choose a target within range without an anchor.
pub(super) fn select_target_baal<H: AiHost>(h: &mut H, m: &AiMonster) -> (Option<UnitId>, i32, i32) {
    select_target_with(h, m, None, within_boss_range::<H>, calculate_risk_baal::<H>)
}

/// Baal's combat decision.
pub(super) fn baal_crab<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let (target, best, count) = select_target_baal(h, m);
    let anchor = anchor_or_create(h, m);
    let action = evaluate_combat_action(h, m, best, count, anchor, target);
    execute_action(h, m, target, action, anchor);
    restart_ai_think(h, m, 0x19);
}

/// The clone dies with its owner and skips actions reserved for Baal.
fn baal_crab_clone<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id;
    let ai_owner_dead = owner_unit(h, m, me).is_some_and(|o| h.is_dead(o));
    let alive = !ai_owner_dead && h.unit_owner(me).is_some_and(|o| !h.is_dead(o));
    if !alive {
        h.server_kill_monster(m, None);
        return;
    }
    let (target, best, count) = select_target_baal(h, m);
    let anchor = anchor_or_create(h, m);
    let mut action = evaluate_combat_action(h, m, best, count, anchor, target);
    if matches!(action, 7 | 9 | 0xE | 0xF) {
        action = 2;
    }
    if target.is_some() {
        execute_action(h, m, target, action, anchor);
        restart_ai_think(h, m, 0x19);
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Cast the wave spawn at Baal's feet.
fn throne_clear<H: AiHost>(h: &mut H, m: &mut AiMonster, preset: i32) {
    let me = m.id as i32;
    h.call(B::AddSkill, &[me, SKILL_BAAL_MONSTER_SPAWN, 1, 0, 0x1700]);
    let skill = h.call(B::SkillsGetSkillByEnum, &[me, SKILL_BAAL_MONSTER_SPAWN]);
    if skill == 0 {
        // Spawning a wave requires the skill.
        return;
    }
    h.call(B::SkillSetParam1, &[skill, preset]);
    let (x, y) = h.position(m.id);
    cast_skill(h, m, 10, SKILL_BAAL_MONSTER_SPAWN, None, x, y.wrapping_add(0xD));
    m.ai.arg0 = m.ai.arg0.wrapping_add(1);
    m.ai.arg2 = (h.frame() as i32).wrapping_add(100);
    m.ai.arg1 = (m.ai.arg1 | 2) & !1;
}

/// SuperUniques.txt row for a throne wave.
fn wave_super_unique<H: AiHost>(h: &mut H, wave: i32) -> i32 {
    // An invalid wave counter falls back to index zero.
    let hardcoded = usize::try_from(wave).ok().and_then(|i| BAAL_WAVES.get(i)).copied().unwrap_or(0);
    h.call(B::TableSuperUniquesHardcodedGetSuperUniqueIndex, &[hardcoded])
}

/// Spawn the minion waves, then change into Baal.
fn baal_throne<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let me = m.id as i32;
    let frame = h.frame();
    let next = m.ai.arg2;
    if (frame as i32) < next {
        plan_next_ai_move(h, m, (frame as i32).wrapping_sub(next));
        return;
    }
    let wave = m.ai.arg0;
    let mut w: Scan = [0; 10];
    w[1] = 0x40;
    w[3] = 0x40;
    for_each(h, m, &mut w, None, 3);
    if w[2] == 0 {
        if m.ai.arg1 & 1 != 0 {
            if wave >= 5 {
                h.transform_self(m, CLASS_BAAL, 1);
                m.class_id = h.unit_class(m.id);
                if let Some(stats) = h.monster_stats(m.class_id) {
                    m.stats = stats;
                }
                attach_correct_ai_function(h, m, 0);
                h.call(B::SetState, &[me, STATE_CHANGE_CLASS as i32, 1]);
                h.attach_class_change_list(m.id, CLASS_BAAL);
                plan_next_ai_move(h, m, 5);
                return;
            }
            let index = wave_super_unique(h, wave);
            let preset = h.call(B::MonsterTablesMapSuperUniqueId, &[2, index]);
            throne_clear(h, m, preset);
            return;
        }
        if wave as u32 <= 4 {
            let index = wave_super_unique(h, wave);
            let Some(class) = h.super_unique_class(index) else { return };
            if class < 0 {
                return;
            }
            h.call(B::ServerUnitQueuePacket0xA4, &[me, class]);
            let sound = match class {
                62 => Some(23),
                105 => Some(381),
                _ => None,
            };
            if let Some(sound) = sound {
                h.call(B::ServerUnitQueuePacket0xA4, &[me, sound]);
            }
        }
        cast_skill(h, m, 10, SKILL_BAAL_CORPSE_EXPLODE, Some(m.id), 0, 0);
        m.ai.arg1 |= 1;
        m.ai.arg2 = (frame as i32).wrapping_add(0xFA);
        h.attach_event_sound(m.id, 0x10);
        return;
    }
    let d = h.difficulty();
    if m.stats.skills[0] > 0
        && let Some(target) = p.target
        && let Some((aura, target_aura, _)) = h.skill_aura(i32::from(m.stats.skills[0]))
    {
        let states = h.states_count();
        let free = |s: i16| s < 0 || i32::from(s) >= states;
        if (free(aura) || !unit_state(h, m.id, i32::from(aura)))
            && (free(target_aura) || !unit_state(h, target, i32::from(target_aura)))
            && (m.seed.draw_below(100) as i32) < m.stats.aip(0, d)
        {
            let (skill, skill_mode) = (i32::from(m.stats.skills[0]), m.stats.sk_mode[0]);
            cast_skill(h, m, skill_mode, skill, Some(target), 0, 0);
            return;
        }
    }
    plan_next_ai_move(h, m, 10);
}
