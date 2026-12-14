//! Owner-follow movement priorities and combat decisions for summoned pets.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, ModeChange, MonStatsAi, SkillField, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId,
    change_mode_and_target, command_walk_to_unit, find_best_target, get_distance, init_mode_change,
    is_monster_attacking, mode, plan_next_ai_move, set_path_overrides, walk_random_offset_around_unit,
};
use super::ai_act1::pct;
use super::ai_act2::distance_to_coords;
use super::ai_act3::modulo;
use super::ai_act4::composite_dimensions;
use super::ai_act5::summon_cooldown_done;
use super::ai_move::{
    cast_skill, command_move_to_coords, command_move_to_coords_retry, command_skill_at_position,
    command_walk_random_offset, command_walk_to_coords, walk_to_coords, walk_towards_unit_offset,
};
use super::ai_scan::{find_target_and_distance, owner_unit, room_arg};
use super::boundary::B;
use crate::seed::Seed;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkGenericPet",
    "ThinkRaven",
    "ThinkTotem",
    "ThinkVines",
    "ThinkCycleOfLife",
    "ThinkBladeCreeper",
    "ThinkDeathSentry",
    "ThinkInvisoPet",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkGenericPet" => generic_pet::<H>,
        "ThinkRaven" => raven::<H>,
        "ThinkTotem" => totem::<H>,
        "ThinkVines" => vines::<H>,
        "ThinkCycleOfLife" => cycle_of_life::<H>,
        "ThinkBladeCreeper" => blade_creeper::<H>,
        "ThinkDeathSentry" => death_sentry::<H>,
        "ThinkInvisoPet" => inviso_pet::<H>,
        _ => return None,
    })
}

/// Player animation modes checked by pets.
pub(super) const PLAYER_NEUTRAL: u32 = 1;
pub(super) const PLAYER_WALK: u32 = 2;
pub(super) const PLAYER_RUN: u32 = 3;
pub(super) const PLAYER_TOWN_WALK: u32 = 6;
const STATE_POISON: u32 = 2;
const UNITSTAT_HITPOINTS: i32 = 6;
const UNITSTAT_MANA: i32 = 8;
const UNITSTAT_TOHIT: i32 = 19;
const UNITSTAT_POISONRESIST: i32 = 45;
const UNITSTAT_ITEM_TOHIT_PERCENT: i32 = 119;
const SKILL_TELEPORT2: i32 = 292;
/// Extended flag for recently teleported units.
pub(super) const UNITFLAGEX_TELEPORTED: u32 = 0x1_0000;
/// Monster class used to look up the base class for relocation.
const RELOCATE_CLASS: i32 = 0x16B;
/// Map eight directions to movement steps.
const DIRECTION_TO_STEP: [u8; 8] = [4, 3, 2, 1, 0, 7, 6, 5];

fn frame<H: AiHost>(h: &H) -> i32 {
    h.frame() as i32
}

/// Use unsigned arithmetic for the average when either operand is unsigned.
fn half_unsigned(a: i32, b: u32) -> i32 {
    ((a as u32).wrapping_add(b) / 2) as i32
}

/// Scale a skill parameter or missile speed using the next parameter per level above one. Missing
/// rows or levels give zero.
pub(super) fn skill_level_param<H: AiHost>(h: &H, skill: i32, level: i32, base: usize, per_level: usize) -> i32 {
    if skill < 0 || skill >= h.skills_count() || level <= 0 {
        return 0;
    }
    level.wrapping_sub(1).wrapping_mul(h.skill_param(skill, per_level)).wrapping_add(h.skill_param(skill, base))
}

fn half(a: i32, b: i32) -> i32 {
    a.wrapping_add(b) / 2
}

/// Native demon parameters are triples of independent settings. Only the idle delay
/// varies with difficulty. Use the same short following radius as the other summons.
fn generic_pet<H: AiHost>(h: &mut H, m: &mut AiMonster, _: &AiParam) {
    const FOLLOW_RADIUS: i32 = 6;
    let delay = i32::from(m.stats.aidel[usize::from(h.difficulty().min(2))]);
    if h.is_dead(m.id) || h.room(m.id).is_none() || h.call(B::StatsGetCurrentStat, &[m.id as i32, UNITSTAT_HITPOINTS, 0]) <= 0 {
        return;
    }
    let Some(owner) = h.ai_owner_unit(m.id).filter(|&owner| {
        h.native_d2r() && matches!(m.class_id, 742..=744) && h.unit_type(owner) == UNIT_PLAYER
            && h.room(owner).is_some() && h.unit_act(owner) == h.unit_act(m.id) && !h.is_dead(owner)
            && h.call(B::StatsGetCurrentStat, &[owner as i32, UNITSTAT_HITPOINTS, 0]) > 0
            && h.player_pet_type(owner, h.unit_guid(m.id)).is_some()
    }) else {
        plan_next_ai_move(h, m, delay);
        return;
    };
    let [leash, warp, velocity] = m.stats.aip[0].map(i32::from);
    let distance = get_distance(h, m.id, owner);
    if warp > 0 && distance > warp {
        let room = room_arg(h, owner);
        let (x, y) = h.position(owner);
        if h.call(B::ServerUnitRelocateUnit, &[m.id as i32, room, x, y, 0, 0]) != 0 {
            plan_next_ai_move(h, m, delay);
            return;
        }
    }
    if distance <= leash && let Some(target) = h.generic_pet_target(m.id, owner, leash) {
        if generic_pet_attack(h, m, target) {
            return;
        }
        if m.stats.mdt_flag(mode::WALK as usize) && command_walk_to_unit(h, m, Some(target), 0) != 0 {
            return;
        }
    } else if distance > FOLLOW_RADIUS {
        set_path_overrides(h, m, 0, velocity.clamp(-126, 126), 0);
        if command_walk_to_unit(h, m, Some(owner), 0) != 0 {
            return;
        }
    } else if pct(m) < i32::from(m.stats.aip[1][0]) && command_walk_random_offset(h, m, 3) != 0 {
        return;
    }
    plan_next_ai_move(h, m, delay);
}

/// Approximate skill choice by sampling unlocked attacks in reach. The Defiler
/// uses its mode attack when a cast cannot add another enemy to a link.
fn generic_pet_attack<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId) -> bool {
    use super::live::combat::skill_pet::{CLEAVE, FRENZY, HEALTH_LINK};
    const GOATMAN_STUN: i32 = 416;
    const GOATMAN_BERSERK: i32 = 418;
    const TAINTED_FIRE_BALL: i32 = 422;
    let melee = h.in_melee_range(m.id, target);
    let [min, max, _] = m.stats.aip[5].map(i32::from);
    let distance = super::ai_scan::distance_between(h, m.id, target);
    let mut choices = [0; 8];
    let mut count = 0;
    for (slot, &id) in m.stats.skills.iter().enumerate() {
        let skill = i32::from(id);
        if skill <= 0 {
            continue;
        }
        let anim = m.stats.sk_mode[slot];
        let usable = match (skill, h.skill_txt(skill, SkillField::AiType), u32::from(anim)) {
            (GOATMAN_STUN | GOATMAN_BERSERK, 4, mode::ATTACK1) => melee,
            (FRENZY, 4, mode::ATTACK1) => melee && h.generic_pet_skill(m.id, target, skill),
            (CLEAVE, 4, mode::SEQUENCE) => melee && m.stats.sk_seq[slot] > 0 && h.generic_pet_skill(m.id, target, skill),
            (HEALTH_LINK, 2, mode::SKILL1) => (min * min..=max * max).contains(&distance)
                && h.generic_pet_skill(m.id, target, skill),
            (TAINTED_FIRE_BALL, 11, mode::ATTACK2) => (min * min..=max * max).contains(&distance)
                && h.skill_txt(skill, SkillField::SrvMissile0) >= 0,
            _ => false,
        };
        if !usable || !m.stats.mdt_flag(usize::from(anim)) {
            continue;
        }
        let handle = h.call(B::GetSkillByIdAndOwner, &[m.id as i32, skill, -1]);
        if handle != 0 && h.call(B::GetSkillLevel, &[m.id as i32, handle, 1]) > 0 {
            choices[count] = slot;
            count += 1;
        }
    }
    if count > 0 {
        let slot = choices[if count == 1 { 0 } else { modulo(m, count as i32) as usize }];
        let skill = i32::from(m.stats.skills[slot]);
        let anim = m.stats.sk_mode[slot];
        // A failed transition already schedules a retry.
        cast_skill(h, m, anim, skill, Some(target), 0, 0);
        return true;
    }
    // Goatman and Defiler have a mode attack. Tainted has none.
    let [anim, kind, _] = m.stats.aip[3];
    melee && anim == mode::ATTACK1 as i16 && matches!(kind, 2 | 4) && m.stats.mdt_flag(anim as usize)
        && change_mode_and_target(h, m, anim as u32, Some(target)) != 0
}

/// Follow the owner by flanking (0), tracing position history (1), shuffling (2), relocating (3),
/// stepping through a crowd (4) or circling (5).
pub(super) fn pet_movement<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    owner: UnitId,
    behavior: i32,
    run: bool,
    velocity: i32,
    walk_radius: i32,
) -> i32 {
    let o = owner as i32;
    let owner_mode = h.unit_mode(owner);
    let owner_tx = h.call(B::GetXSP3, &[o]);
    let owner_ty = h.call(B::GetYSP3, &[o]);
    let (pet_x, pet_y) = h.position(m.id);
    let (owner_x, owner_y) = h.position(owner);
    match behavior {
        0 => {
            let dir = h.call(B::GetDirectionToCoords, &[o, owner_tx, owner_ty]) & 0xFF;
            let mut dir = (h.call(B::MonstersGetGfxOffsetTable2, &[dir]) & 0xFF) as u8;
            let room = room_arg(h, owner);
            let owner_grid = h.call(B::GetGridIndex, &[room, owner_x, owner_y]);
            for _ in 0..8 {
                // Only the eight compass directions have a step.
                let Some(&step) = DIRECTION_TO_STEP.get(usize::from(dir)) else { return 0 };
                let (ox, oy) = composite_dimensions(step);
                let tx = (owner_tx as u32).wrapping_add((ox as u32).wrapping_mul(8));
                let ty = (owner_ty as u32).wrapping_add((oy as u32).wrapping_mul(8));
                let room = room_arg(h, owner);
                if h.call(B::GetGridIndex, &[room, tx as i32, ty as i32]) == owner_grid {
                    set_path_overrides(h, m, 0, velocity, 40);
                    let (mx, my) = (half_unsigned(pet_x, tx), half_unsigned(pet_y, ty));
                    if run {
                        if command_move_to_coords_retry(h, m, tx as i32, ty as i32) != 0
                            || command_move_to_coords_retry(h, m, mx, my) != 0
                        {
                            return 1;
                        }
                    } else if command_walk_to_coords(h, m, tx as i32, ty as i32) != 0
                        || command_walk_to_coords(h, m, mx, my) != 0
                    {
                        return 1;
                    }
                }
                dir = dir.wrapping_add(1) & 7;
            }
            h.remove_timers(m.id, EVENT_AI_THINK);
            if command_walk_random_offset(h, m, 4) != 0 {
                return 1;
            }
            let (mx, my) = (half(pet_x, owner_x), half(pet_y, owner_y));
            if run && command_move_to_coords_retry(h, m, mx, my) != 0 {
                return 1;
            }
            if command_walk_to_coords(h, m, mx, my) != 0 {
                return 1;
            }
            walk_to_coords(h, m, owner_x, owner_y)
        }
        1 => {
            if owner_mode == PLAYER_WALK {
                set_path_overrides(h, m, 0, 0, 100);
                if command_walk_to_coords(h, m, owner_tx, owner_ty) != 0
                    || command_walk_to_coords(h, m, half(pet_x, owner_tx), half(pet_y, owner_ty)) != 0
                {
                    return 1;
                }
            }
            let speed = if velocity != 0 { velocity } else { modulo(m, 40) + 40 };
            let (mut index, history) = h.player_position_history(owner);
            let mut overridden = false;
            for _ in 0..20 {
                index = if index == 0 { 19 } else { index - 1 };
                // A missing history slot defaults to the origin.
                let (hx, hy) = history.get(usize::from(index)).copied().unwrap_or((0, 0));
                if hx == 0 || hy == 0 || distance_to_coords(h, m.id, hx, hy) as u32 <= 5 {
                    continue;
                }
                set_path_overrides(h, m, 0, speed, 100);
                let moved = if run {
                    command_move_to_coords(h, m, hx, hy)
                } else {
                    command_walk_to_coords(h, m, hx, hy)
                };
                if moved != 0 {
                    return 1;
                }
                h.remove_timers(m.id, EVENT_AI_THINK);
                set_path_overrides(h, m, 15, speed, 100);
                if move_or_walk_retry(h, m, run, hx, hy) != 0 {
                    return 1;
                }
                if !overridden {
                    overridden = true;
                    // Apply path overrides directly without remapping the type.
                    h.set_path_overrides(m.id, 1, speed, 100);
                    if move_or_walk_retry(h, m, run, hx, hy) != 0 {
                        return 1;
                    }
                }
            }
            let distance = ((get_distance(h, m.id, owner) as u32) / 4).max(4);
            set_path_overrides(h, m, 0, 15, 0);
            i32::from(command_walk_random_offset(h, m, distance as u8) != 0)
        }
        2 => {
            if modulo(m, 100) < 10 {
                let radius = modulo(m, 3) + 3;
                if command_walk_random_offset(h, m, radius as u8) != 0 {
                    return 1;
                }
                h.remove_timers(m.id, EVENT_AI_THINK);
                set_path_overrides(h, m, 0, 0, 40);
                if command_walk_to_coords(h, m, owner_tx, owner_ty) != 0 {
                    return 1;
                }
            }
            plan_next_ai_move(h, m, 15);
            1
        }
        3 => {
            let room = room_arg(h, owner);
            let coords = h.call(B::RoomGetCoordListFromSubtilePos, &[room, owner_x, owner_y]);
            let base = if RELOCATE_CLASS < h.monstats_count() { RELOCATE_CLASS } else { -1 };
            let Some((sx, sy)) = h.spawn_random_position(room, coords, base, 0) else { return 0 };
            let target_room = h.call(B::RoomFindBetterNearbyRoom, &[room, sx, sy]);
            if target_room < 0 {
                return 0;
            }
            if h.call(B::ServerUnitRelocateUnit, &[m.id as i32, target_room, sx, sy, 0, 0]) == 0 {
                return 0;
            }
            h.call(B::ROOMLinkUnitToUpdateList, &[m.id as i32]);
            let flags = h.unit_flags_ex(m.id) | UNITFLAGEX_TELEPORTED;
            h.set_unit_flags_ex(m.id, flags);
            plan_next_ai_move(h, m, 5);
            1
        }
        4 => {
            // Other pets of the owner within one tile of this pet.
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
                if command_walk_random_offset(h, m, walk_radius as u8) != 0 {
                    return 1;
                }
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
            i32::from(command_walk_to_coords(h, m, owner_tx, owner_ty) != 0)
        }
        _ => 0,
    }
}

fn move_or_walk_retry<H: AiHost>(h: &mut H, m: &mut AiMonster, run: bool, x: i32, y: i32) -> i32 {
    if run { command_move_to_coords_retry(h, m, x, y) } else { command_walk_to_coords(h, m, x, y) }
}

/// Choose and execute an owner-follow movement. Zero lets the pet act independently.
pub(super) fn pet_priority<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: Option<UnitId>,
    owner: UnitId,
    engaged: bool,
    skip_idle: bool,
    radius: i32,
) -> i32 {
    let distance = get_distance(h, m.id, owner);
    let owner_mode = h.unit_mode(owner);
    let pets = h.call(B::PetsGetTotalPetCount, &[owner as i32]);
    let radius = radius.wrapping_add(pets >> 1).min(0x24);
    if distance <= 1 && owner_mode == PLAYER_NEUTRAL && !engaged {
        return pet_movement(h, m, owner, 5, false, 0, radius);
    }
    let in_town = target.is_some() && {
        let room = room_arg(h, m.id);
        h.call(B::RoomIsRoomInTown, &[room]) != 0
    };
    if target.is_some() && !in_town {
        if distance > 0x50 {
            return pet_movement(h, m, owner, 3, false, 0, radius);
        }
        return 0;
    }
    let (ox, oy) = h.position(owner);
    let room = room_arg(h, owner);
    let owner_grid = h.call(B::GetGridIndex, &[room, ox, oy]);
    let (px, py) = h.position(m.id);
    let room = room_arg(h, m.id);
    let pet_grid = h.call(B::GetGridIndex, &[room, px, py]);
    let o = owner as i32;
    let x1 = h.call(B::GetXSP1, &[o]);
    let y1 = h.call(B::GetYSP1, &[o]);
    let x3 = h.call(B::GetXSP3, &[o]);
    let y3 = h.call(B::GetYSP3, &[o]);
    let mut behavior = 2;
    if matches!(owner_mode, PLAYER_WALK | PLAYER_TOWN_WALK | PLAYER_RUN) {
        behavior = 0;
    }
    if x1 != x3 && y1 != y3 {
        behavior = 0;
    }
    if owner_grid != pet_grid {
        behavior = 1;
    }
    if distance > radius {
        behavior = 1;
    }
    if distance > 0x32 {
        behavior = 3;
    }
    let (rx, ry) = h.player_reveal_coords(owner);
    let reveal = distance_to_coords(h, m.id, rx, ry) as u32;
    if reveal < 0x1C && (behavior == 1 && distance < 0x1E || behavior == 2) {
        behavior = 4;
    }
    if !skip_idle || behavior != 2 {
        return pet_movement(h, m, owner, behavior, false, 0, radius);
    }
    0
}

/// Search around another unit using its room, position, act, alignment, seed and owner. Keep flag
/// updates on this monster's AI record so a raven can search around its owner.
pub(super) fn find_best_target_for<H: AiHost>(h: &mut H, m: &mut AiMonster, searcher: UnitId) -> Option<UnitId> {
    find_best_target_for_param(h, m, searcher).0
}

/// [`find_best_target_for`] with the distance and engaged outputs of the search.
pub(super) fn find_best_target_for_param<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    searcher: UnitId,
) -> (Option<UnitId>, AiParam) {
    let mut p = AiParam::default();
    if searcher == m.id {
        let found = find_best_target(h, m, &mut p);
        return (found, p);
    }
    let monster = h.unit_type(searcher) == UNIT_MONSTER;
    let class_id = h.unit_class(searcher);
    let mut ai = m.ai.clone();
    match h.monster_ai(searcher).map(|a| (a.owner_ex_type, a.owner_ex_guid)) {
        Some((kind, guid)) => (ai.owner_ex_type, ai.owner_ex_guid) = (kind, guid),
        None => (ai.owner_ex_type, ai.owner_ex_guid) = (0, u32::MAX),
    }
    let mut proxy = AiMonster {
        id: searcher,
        class_id,
        mode: h.unit_mode(searcher),
        act: h.unit_act(searcher),
        seed: h.unit_seed(searcher).cloned().unwrap_or(Seed::from_words(0, 0)),
        ai,
        stats: if monster { h.monster_stats(class_id).unwrap_or_default() } else { MonStatsAi::default() },
        vision: h.spawn_vision(searcher),
        flags: h.unit_flags(searcher),
    };
    let found = find_best_target(h, &mut proxy, &mut p);
    m.ai.flags = proxy.ai.flags;
    if let Some(seed) = h.unit_seed(searcher) {
        *seed = proxy.seed;
    }
    (found, p)
}

/// Approach a unit in combat.
fn command_walk_to_unit_with_combat<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: UnitId,
    steps: u8,
    path_type: i32,
) -> i32 {
    set_path_overrides(h, m, path_type, 0, steps);
    h.set_step_num(m.id, 1);
    let change = ModeChange { target: Some(target), ..init_mode_change(mode::WALK) };
    h.transition(m, change, true)
}

/// Walk to a point `distance` along the line from the target toward the monster.
fn walk_partial_toward_target<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId, distance: i32) -> i32 {
    let total = h.call(B::GetCollisionDistance, &[m.id as i32, target as i32]);
    let (tx, ty) = h.position(target);
    if total == 0 {
        return 0;
    }
    let (ux, uy) = h.position(m.id);
    let dx = ux.wrapping_sub(tx).wrapping_mul(distance).wrapping_div(total);
    let change = ModeChange {
        x: tx.wrapping_add(dx),
        y: uy.wrapping_sub(ty).wrapping_mul(distance).wrapping_div(total).wrapping_add(ty),
        ..init_mode_change(mode::WALK)
    };
    h.transition(m, change, true)
}

/// Check the raven's remaining attacks and look for targets around its owner.
fn raven<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let Some(owner) = owner_unit(h, m, m.id) else {
        plan_next_ai_move(h, m, 10);
        return;
    };
    let skill0 = i32::from(m.stats.skills[0]);
    if m.ai.arg0 == -1 {
        m.ai.arg0 = 3;
        if skill0 >= 0 {
            let handle = h.call(B::SkillsGetSkillByEnum, &[owner as i32, skill0]);
            let level = h.call(B::GetSkillLevel, &[owner as i32, handle, 1]);
            m.ai.arg0 = skill_level_param(h, skill0, level, 4, 5);
        }
    } else if m.ai.arg0 == 0 {
        let raven = m.id;
        h.server_kill_monster(m, Some(raven));
        return;
    }
    let to_owner = get_distance(h, m.id, owner);
    if to_owner > 0x32 {
        pet_movement(h, m, owner, 3, false, 0, 0);
        return;
    }
    let (velocity, run) = (i32::from(m.stats.velocity), i32::from(m.stats.run));
    let mut speed = 100;
    if velocity > 0 {
        let ratio = run.wrapping_mul(100).wrapping_div(velocity).wrapping_sub(100);
        if ratio < 100 {
            speed = ratio;
        }
    }
    if to_owner > 0x1C {
        pet_movement(h, m, owner, 0, false, speed, 0);
        return;
    }
    if let Some(found) = find_best_target_for(h, m, owner) {
        h.call(B::GetCollisionDistance, &[m.id as i32, found as i32]);
    }
    let average = (m.stats.aip(1, d) + m.stats.aip(0, d)) / 2;
    if let Some(target) = p.target
        && m.ai.arg1 < frame(h)
        && modulo(m, 100) < m.stats.aip(3, d)
        && p.distance < m.stats.aip(4, d)
    {
        if p.engaged {
            change_mode_and_target(h, m, mode::ATTACK1, Some(target));
            let delay = m.stats.aip[2][usize::from(d)];
            m.ai.arg0 = m.ai.arg0.wrapping_sub(1);
            m.ai.arg1 = frame(h).wrapping_add(i32::from(delay).wrapping_mul(10));
            return;
        }
        command_walk_to_unit(h, m, Some(target), 0);
        return;
    }
    if to_owner <= m.stats.aip(0, d) && to_owner >= m.stats.aip(1, d) {
        let path = |toggle: i32| if toggle != 0 { 5 } else { 6 };
        if command_walk_to_unit_with_combat(h, m, owner, 4, path(m.ai.arg2)) != 0 {
            return;
        }
        m.ai.arg2 = i32::from(m.ai.arg2 == 0);
        if command_walk_to_unit_with_combat(h, m, owner, 4, path(m.ai.arg2)) != 0 {
            return;
        }
    }
    if walk_partial_toward_target(h, m, owner, average) != 0 {
        return;
    }
    pet_movement(h, m, owner, 1, false, 0, 0);
}

/// Follow the owner and relocate the totem when needed.
fn totem<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let Some(owner) = owner_unit(h, m, m.id) else {
        plan_next_ai_move(h, m, 10);
        return;
    };
    // Limit the target search to 24 tiles.
    let mut sp = AiParam::default();
    let mut near = find_best_target(h, m, &mut sp);
    if sp.distance > 0x18 {
        near = None;
    }
    let mut engaged = sp.engaged;
    if engaged
        && let Some(t) = near
        && pct(m) < m.stats.aip(0, d)
        && walk_towards_unit_offset(h, m, Some(t), 6, true) != 0
    {
        return;
    }
    if pct(m) < m.stats.aip(1, d) {
        near = None;
        engaged = false;
    }
    let to_owner = h.call(B::GetCollisionDistance, &[m.id as i32, owner as i32]);
    if to_owner > m.stats.aip(2, d) {
        let (ox, oy) = h.position(owner);
        let room = room_arg(h, owner);
        if h.call(B::ServerUnitRelocateUnit, &[m.id as i32, room, ox, oy, 0, 0]) != 0 {
            plan_next_ai_move(h, m, 0x19);
            return;
        }
    }
    let owner_mode = h.unit_mode(owner);
    if to_owner > m.stats.aip(3, d) {
        if matches!(owner_mode, PLAYER_WALK | PLAYER_TOWN_WALK) && pet_movement(h, m, owner, 0, false, 0, 0) != 0 {
            return;
        }
        if owner_mode == PLAYER_RUN && pet_movement(h, m, owner, 0, false, 0x3C, 0) != 0 {
            return;
        }
    }
    if pet_priority(h, m, near, owner, engaged, false, 6) != 0 {
        return;
    }
    plan_next_ai_move(h, m, 0x19);
}

/// Prioritize following the owner before searching for a target outside town.
fn vines<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let Some(owner) = owner_unit(h, m, m.id) else {
        plan_next_ai_move(h, m, 0x19);
        return;
    };
    let to_owner = h.call(B::GetCollisionDistance, &[m.id as i32, owner as i32]);
    if to_owner >= m.stats.aip(4, d) && pet_movement(h, m, owner, 3, false, 0, 6) != 0 {
        return;
    }
    let room = room_arg(h, m.id);
    if h.call(B::RoomIsRoomInTown, &[room]) != 0 {
        if pet_priority(h, m, None, owner, false, false, 6) == 0 {
            plan_next_ai_move(h, m, m.stats.aip(2, d));
        }
        return;
    }
    let (found, distance, engaged) = find_target_and_distance(h, m, true);
    let target = found.filter(|_| distance < m.stats.aip(1, d));
    if pet_priority(h, m, target, owner, engaged, false, 6) != 0 {
        return;
    }
    if let Some(t) = target {
        if h.unit_state(t, STATE_POISON)
            || h.call(B::StatsGetCurrentStat, &[t as i32, UNITSTAT_POISONRESIST, 0]) == 100
        {
            walk_towards_unit_offset(h, m, Some(t), m.stats.aip(3, d) as u8, false);
            return;
        }
        if engaged {
            let skill = i32::from(m.stats.skills[0]);
            if skill >= 0 && m.stats.aip(0, d).wrapping_add(m.ai.arg1) < frame(h) {
                cast_skill(h, m, m.stats.sk_mode[0], skill, Some(t), 0, 0);
                m.ai.arg1 = frame(h);
                return;
            }
        } else {
            command_walk_to_unit(h, m, Some(t), 7);
            return;
        }
    }
    plan_next_ai_move(h, m, m.stats.aip(2, d));
}

/// Check sentry lifetime and search for a target and nearby corpse.
fn death_sentry<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if summon_cooldown_done(h, m, false) {
        return;
    }
    let d = h.difficulty();
    let me = m.id as i32;
    let skill = i32::from(m.stats.skills[0]);
    let handle = h.call(B::SkillsGetSkillByEnum, &[me, skill]);
    if handle == 0 {
        return;
    }
    let level = h.call(B::GetSkillLevel, &[me, handle, 1]);
    if level <= 0 {
        return;
    }
    let (near, distance, _) = find_target_and_distance(h, m, true);
    let Some(near) = near else {
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    };
    let corpse = h.call(B::SkillsFindNearbyCorpse, &[me, near as i32, skill, level]);
    let last = m.ai.arg0;
    let reach = skill_level_param(h, skill, level, 2, 3) / 2;
    if corpse != 0 && h.unit_guid(corpse as UnitId) as i32 != last {
        let gap = h.call(B::GetCollisionDistance, &[near as i32, corpse]);
        if gap < reach {
            if summon_cooldown_done(h, m, true) {
                return;
            }
            m.ai.arg0 = h.unit_guid(corpse as UnitId) as i32;
            cast_skill(h, m, 9, skill, Some(corpse as UnitId), 0, 0);
            return;
        }
    }
    if distance < m.stats.aip(3, d) && modulo(m, 100) < m.stats.aip(2, d) {
        if summon_cooldown_done(h, m, true) {
            return;
        }
        cast_skill(h, m, 0xE, i32::from(m.stats.skills[1]), Some(near), 0, 0);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(1, d));
}

/// Follow the owner and compute the vine's search range from its skill.
fn cycle_of_life<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    let Some(owner) = owner_unit(h, m, m.id) else { return };
    let me = m.id as i32;
    let mut target = p.target;
    let mut engaged = p.engaged;
    let to_owner = h.call(B::GetCollisionDistance, &[me, owner as i32]);
    if to_owner >= m.stats.aip(4, d) && pet_movement(h, m, owner, 3, false, 0, 6) != 0 {
        return;
    }
    if let Some(t) = target
        && h.is_dead(t)
    {
        target = None;
        engaged = false;
    }
    let mut corpse = None;
    let mut corpse_distance = 0;
    let skill = i32::from(m.stats.skills[0]);
    if skill > 0 {
        let has_row = skill < h.skills_count();
        let handle = h.call(B::SkillsGetSkillByEnum, &[me, skill]);
        if has_row && handle != 0 {
            let level = h.call(B::GetSkillLevel, &[me, handle, 1]);
            let calc = h.skill_aura_range_calc(skill);
            let range = h.call(B::D2GetSkillCalc, &[me, calc, skill, level]).clamp(5, 0x32);
            let found = h.call(B::EnemySkillFindNearbyCorpse, &[me, owner as i32, range]);
            if found != 0 {
                corpse = Some(found as UnitId);
                corpse_distance = h.call(B::GetCollisionDistance, &[me, found]);
            }
        }
    }
    let mut in_melee = false;
    if corpse_distance >= m.stats.aip(1, d) {
        corpse = None;
    } else if let Some(c) = corpse {
        in_melee = h.in_melee_range(m.id, c);
    }
    if pet_priority(h, m, corpse, owner, in_melee, false, 6) != 0 {
        return;
    }
    let mut owner_needs_heal = true;
    match m.class_id {
        0x1AA => {
            let life = h.call(B::StatsGetCurrentStat, &[owner as i32, UNITSTAT_HITPOINTS, 0]);
            if life >= h.call(B::StatListGetMaxLifeFromUnit, &[owner as i32]) {
                owner_needs_heal = false;
            }
        }
        0x1AB => {
            let mana = h.call(B::StatsGetCurrentStat, &[owner as i32, UNITSTAT_MANA, 0]);
            if mana >= h.call(B::StatListGetMaxManaFromUnit, &[owner as i32]) {
                owner_needs_heal = false;
            }
        }
        _ => {}
    }
    if let Some(c) = corpse
        && in_melee
        && owner_needs_heal
        && m.stats.aip(0, d).wrapping_add(m.ai.arg1) < frame(h)
    {
        cast_skill(h, m, 8, skill, Some(c), 0, 0);
        m.ai.arg1 = frame(h);
        return;
    }
    if engaged
        && let Some(t) = target
        && modulo(m, 100) < 0x19
    {
        walk_towards_unit_offset(h, m, Some(t), m.stats.aip(3, d) as u8, false);
        return;
    }
    if let Some(c) = corpse {
        command_walk_to_unit(h, m, Some(c), 7);
        return;
    }
    plan_next_ai_move(h, m, m.stats.aip(2, d));
}

/// Use skill timing and missile data to control the blade's attacks.
fn blade_creeper<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id as i32;
    let skill = i32::from(m.stats.skills[0]);
    let handle = if skill < 0 || skill >= h.skills_count() { 0 } else { h.call(B::SkillsGetSkillByEnum, &[me, skill]) };
    if handle == 0 {
        command_skill_at_position(h, m, 0, 0, 0);
        return;
    }
    let mut level = h.call(B::GetSkillLevel, &[me, handle, 1]);
    if m.ai.arg0 < 0 {
        let calc = h.skill_calc(skill, 3);
        m.ai.arg0 = h.call(B::D2GetSkillCalc, &[me, calc, skill, level]).wrapping_add(frame(h));
    }
    if m.ai.arg0 < frame(h) {
        command_skill_at_position(h, m, 0, 0, 0);
        return;
    }
    let missile = i32::from(h.skill_srv_missile(skill, 1));
    if m.ai.arg2 == 0 && missile >= 0 && missile < h.missiles_count() {
        let owner = owner_unit(h, m, m.id).unwrap_or(m.id) as i32;
        let (x, y) = h.position(m.id);
        let created = h.call(B::SkillsCreateMissileAtTarget, &[owner, skill, level, missile, x, y]);
        if created != 0 {
            h.call(B::StoreOwner, &[created, me]);
            let rate = h.call(B::GetAttackRate, &[owner]);
            h.call(B::StatListAddUnitStat, &[me, UNITSTAT_TOHIT, rate, 0]);
            level = h.call(B::StatsGetCurrentStat, &[owner, UNITSTAT_ITEM_TOHIT_PERCENT, 0]);
            let weapon = h.call(B::PlayerGetActiveWeaponForSkill, &[owner]);
            if weapon != 0 {
                level = level.wrapping_add(h.call(B::SkillsGetItemBonusDamage, &[owner, weapon, 0, 0]));
            }
            h.call(B::StatListAddUnitStat, &[me, UNITSTAT_ITEM_TOHIT_PERCENT, level, 0]);
        }
        m.ai.arg2 = 1;
    }
    let Some(cmd) = h.ai_cmd(m.id) else {
        plan_next_ai_move(h, m, 3);
        return;
    };
    set_path_overrides(h, m, 0xF, 0, 0x14);
    let (first, second) = if m.ai.arg1 != 0 { ((cmd[3], cmd[4]), (cmd[1], cmd[2])) } else { ((cmd[1], cmd[2]), (cmd[3], cmd[4])) };
    if command_walk_to_coords(h, m, first.0, first.1) != 0 {
        return;
    }
    m.ai.arg1 = i32::from(m.ai.arg1 == 0);
    if command_walk_to_coords(h, m, second.0, second.1) != 0 {
        return;
    }
    let owner = owner_unit(h, m, m.id);
    if walk_random_offset_around_unit(h, m, owner, 5) != 0 {
        return;
    }
    plan_next_ai_move(h, m, 5);
}

/// Check the owner's mode before choosing a random cast point.
fn inviso_pet<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let d = h.difficulty();
    let owner = owner_unit(h, m, m.id);
    let mut range = m.stats.aip(0, d);
    let owner_running = owner.is_some_and(|o| h.unit_mode(o) == PLAYER_RUN);
    if owner_running {
        range /= 2;
    }
    if m.ai.arg0 >= frame(h) && !owner_running && !is_monster_attacking(h, m) {
        plan_next_ai_move(h, m, m.stats.aip(1, d));
        return;
    }
    // This movement requires a live owner record.
    let Some(owner) = owner else { return };
    let (ox, oy) = h.position(owner);
    let span = range.wrapping_mul(2);
    let x = (m.seed.draw_below(span) as i32).wrapping_sub(range).wrapping_add(ox);
    let y = (m.seed.draw_below(span) as i32).wrapping_sub(range).wrapping_add(oy);
    cast_skill(h, m, 9, SKILL_TELEPORT2, None, x, y);
    m.ai.arg0 = m.stats.aip(1, d).wrapping_add(frame(h));
}
