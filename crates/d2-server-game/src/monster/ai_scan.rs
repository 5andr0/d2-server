//! Unit scans for threats, allies, doors and special-state targets. Each scan uses ten words. Unit
//! slots hold IDs with zero for no unit.

use super::ai::{AiHost, AiMonster, UNIT_MONSTER, UNIT_PLAYER, UnitId, get_distance};
use super::boundary::B;
use crate::seed::Seed;

pub(super) type Scan = [i32; 10];
pub(super) type Callback<H> = fn(&mut H, &mut AiMonster, UnitId, &mut Scan) -> Option<UnitId>;

const UNIT_OBJECT: u32 = 2;
const UNIT_MISSILE: u32 = 3;
const STATE_INVIS: u32 = 146;
const UNITFLAG_CANBEATTACKED: u32 = 4;
const MODE_DEATH: u32 = 0;
/// Monster dead mode shares a value with player Kick.
const MODE_DEAD: u32 = 12;
pub(super) const FAR: i32 = 0x7FFF_FFFF;

pub(super) fn unit_at(w: i32) -> Option<UnitId> {
    (w != 0).then_some(w as UnitId)
}

/// The seed of any unit (the monster's own lives in `m`).
pub(super) fn seed_of<'a, H: AiHost>(h: &'a mut H, m: &'a mut AiMonster, unit: UnitId) -> &'a mut Seed {
    if unit == m.id {
        &mut m.seed
    } else {
        h.unit_seed(unit).expect("unit seed")
    }
}

pub(super) fn flags_of<H: AiHost>(h: &H, m: &AiMonster, unit: UnitId) -> u32 {
    if unit == m.id { m.flags } else { h.unit_flags(unit) }
}

fn is_unit_or_monster<H: AiHost>(h: &H, unit: UnitId) -> bool {
    h.unit_type(unit) <= UNIT_MONSTER
}

/// Room argument for a host call, or -1 without a room.
pub(super) fn room_arg<H: AiHost>(h: &H, unit: UnitId) -> i32 {
    h.room(unit).map_or(-1, |r| r as i32)
}

/// Squared Euclidean distance.
pub(super) fn distance_between<H: AiHost>(h: &H, a: UnitId, b: UnitId) -> i32 {
    let (ax, ay) = h.position(a);
    let (bx, by) = h.position(b);
    let dx = ax.wrapping_sub(bx);
    let dy = ay.wrapping_sub(by);
    dy.wrapping_mul(dy).wrapping_add(dx.wrapping_mul(dx))
}

/// Whether the unit can attack the target.
pub(super) fn can_attack<H: AiHost>(h: &mut H, unit: UnitId, target: UnitId) -> bool {
    h.call(B::UnitsCheckIfCanAttackTarget, &[unit as i32, target as i32]) != 0
}

/// Summoner or pack leader of the monster.
pub(super) fn owner_unit<H: AiHost>(h: &mut H, m: &AiMonster, unit: UnitId) -> Option<UnitId> {
    if unit == m.id {
        return h.find_unit(m.ai.owner_ex_type, m.ai.owner_ex_guid);
    }
    let (kind, guid) = h.monster_ai(unit).map(|ai| (ai.owner_ex_type, ai.owner_ex_guid))?;
    h.find_unit(kind, guid)
}

/// Threat level used to rank targets.
pub(super) fn threat_level<H: AiHost>(h: &H, unit: UnitId) -> i32 {
    match h.unit_type(unit) {
        UNIT_MONSTER => h.monster_stats(h.unit_class(unit)).map_or(0, |s| i32::from(s.threat)),
        UNIT_PLAYER => 0xE,
        _ => 0,
    }
}

/// Checks whether a unit qualifies for targeting.
pub(super) fn can_target_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId) -> bool {
    if !is_unit_or_monster(h, target) || h.is_dead(target) || h.is_dead(m.id) {
        return false;
    }
    let room = room_arg(h, target);
    if h.call(B::RoomIsRoomInTown, &[room]) != 0 {
        return false;
    }
    if flags_of(h, m, target) & UNITFLAG_CANBEATTACKED == 0 {
        return false;
    }
    if h.unit_state(target, STATE_INVIS) {
        match h.unit_type(target) {
            UNIT_PLAYER => {
                if seed_of(h, m, target).draw_below(100) < 0x50 && !h.in_melee_range(m.id, target) {
                    return false;
                }
            }
            UNIT_MONSTER => {
                if h.in_melee_range(m.id, target) {
                    return false;
                }
            }
            _ => {}
        }
    }
    can_attack(h, m.id, target)
}

/// Validates a potential target.
pub(super) fn is_valid_target<H: AiHost>(h: &mut H, m: &AiMonster, other: UnitId) -> bool {
    if !is_unit_or_monster(h, other) || h.is_dead(other) || flags_of(h, m, other) & UNITFLAG_CANBEATTACKED == 0 {
        return false;
    }
    can_attack(h, m.id, other)
}

/// Nearest ally slots hold unit, distance, count and radius.
fn find_nearest_ally<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if other == m.id || h.unit_type(other) != UNIT_MONSTER || h.is_dead(other) {
        return None;
    }
    let dist = get_distance(h, m.id, other);
    if dist < w[3] {
        if can_attack(h, m.id, other) {
            return None;
        }
        w[2] = w[2].wrapping_add(1);
        if dist < w[1] {
            w[1] = dist;
            w[0] = other as i32;
        }
    }
    None
}

/// Dying monster search uses a radius.
fn find_dying_monster<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if h.unit_type(other) != UNIT_MONSTER || h.unit_mode(other) != MODE_DEATH {
        return None;
    }
    ((get_distance(h, other, m.id) as u32) < w[0] as u32).then_some(other)
}

/// Threat slots hold the best unit, distance, visibility requirement, radius, grid, low-threat unit
/// and its distance.
fn scan_targets_by_threat<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if !is_valid_target(h, m, other) {
        if h.unit_type(other) == UNIT_MONSTER
            && h.alignment(m.id) == 0
            && w[2] != 0
            && h.call(B::CheckIfMonsterIsDead, &[other as i32]) == 0
        {
            let flagged = if other == m.id {
                m.ai.flags & 8 != 0
            } else {
                h.monster_ai(other).is_some_and(|ai| ai.flags & 8 != 0)
            };
            if flagged {
                let (x, y) = h.position(other);
                let room = room_arg(h, other);
                if h.call(B::GetGridIndex, &[room, x, y]) == w[4] {
                    if other == m.id {
                        m.ai.set(8);
                    } else if let Some(ai) = h.monster_ai(other) {
                        ai.set(8);
                    }
                    w[2] = 0;
                }
            }
        }
        return None;
    }
    let dist = get_distance(h, other, m.id);
    if dist > w[3] {
        return None;
    }
    let threat = threat_level(h, other);
    if threat > 1 {
        if dist >= w[1] {
            return None;
        }
    } else if dist >= w[6] {
        return None;
    }
    if w[2] == 0 || !h.collision_blocks(other, m.id, 4) {
        if threat > 1 {
            w[0] = other as i32;
            w[1] = dist;
        } else {
            w[5] = other as i32;
            w[6] = dist;
        }
    }
    None
}

/// Nearest threat slots hold primary and secondary units, each followed by its distance.
fn nearest_target_by_threat<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if !can_target_unit(h, m, other) {
        return None;
    }
    let dist = get_distance(h, other, m.id);
    if dist > 0x30 {
        return None;
    }
    let threat = threat_level(h, other);
    if threat > 1 {
        if dist >= w[1] {
            return None;
        }
    } else if dist >= w[3] {
        return None;
    }
    if h.collision_blocks(other, m.id, 4) {
        return None;
    }
    if threat > 1 {
        w[0] = other as i32;
        w[1] = dist;
    } else {
        w[2] = other as i32;
        w[3] = dist;
    }
    None
}

/// Alternate high-threat slots hold unit, distance and excluded unit.
fn alt_high_threat_target<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if other as i32 == w[2] || !can_target_unit(h, m, other) {
        return None;
    }
    let dist = get_distance(h, other, m.id);
    if dist > 0x30 || threat_level(h, other) <= 1 || dist >= w[1] {
        return None;
    }
    if !h.collision_blocks(other, m.id, 4) {
        w[0] = other as i32;
        w[1] = dist;
    }
    None
}

/// Nearest closed door slots hold the door and distance.
fn nearest_closed_door<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if h.unit_type(other) == UNIT_OBJECT
        && h.call(B::IsDoor, &[other as i32]) != 0
        && h.unit_mode(other) == MODE_DEATH
    {
        let dist = distance_between(h, other, m.id);
        if dist < w[1] {
            w[0] = other as i32;
            w[1] = dist;
        }
    }
    None
}

/// Minion corpse slots hold corpse, count, distance and radius.
fn find_own_minion_corpse<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    let dist = get_distance(h, m.id, other);
    if dist <= w[3]
        && h.unit_type(other) == UNIT_MONSTER
        && h.unit_mode(other) == MODE_DEAD
        && flags_of(h, m, other) & 2 != 0
        && h.call(B::StatesHasUdeadFlagState, &[other as i32]) == 0
        && owner_unit(h, m, other) == Some(m.id)
    {
        w[1] = w[1].wrapping_add(1);
        w[0] = other as i32;
        w[2] = dist;
    }
    None
}

/// Alternate reachable target slots hold unit, distance and excluded unit.
fn alt_hittable_target<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if other as i32 == w[2] || !is_valid_target(h, m, other) {
        return None;
    }
    let dist = get_distance(h, other, m.id);
    if dist <= 0x30
        && threat_level(h, other) > 1
        && dist < w[1]
        && h.call(B::TestIfMonsterCanHitTarget, &[m.id as i32, other as i32]) != 0
    {
        w[0] = other as i32;
        w[1] = dist;
    }
    None
}

/// Class count slots hold class, radius and count.
fn count_class_in_range<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if h.unit_type(other) != UNIT_MONSTER || h.unit_class(other) != w[0] || h.is_dead(other) {
        return None;
    }
    if get_distance(h, m.id, other) <= w[1] {
        w[2] = w[2].wrapping_add(1);
    }
    None
}

/// Nearest hostile monster slots hold unit and distance.
pub(super) fn find_nearest_evil_monster<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    other: UnitId,
    w: &mut Scan,
) -> Option<UnitId> {
    if other != m.id
        && h.unit_type(other) == UNIT_MONSTER
        && h.alignment(other) == 0
        && h.call(B::CheckIfMonsterIsDead, &[other as i32]) == 0
    {
        let dist = distance_between(h, m.id, other);
        if dist < w[1] {
            w[0] = other as i32;
            w[1] = dist;
        }
    }
    None
}

/// Fallen revival slots hold corpse, count, distance and radius.
pub(super) fn find_fallen_for_revival<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    other: UnitId,
    w: &mut Scan,
) -> Option<UnitId> {
    if other == m.id || h.unit_type(other) != UNIT_MONSTER {
        return None;
    }
    let base = h.call(B::TableMonStatsGetBaseId, &[other as i32]);
    if base < 0 || base >= h.monstats_count() || !(base == 0x13 || base == 0x3A) {
        return None;
    }
    if h.alignment(other) != 0
        || flags_of(h, m, other) & 2 == 0
        || h.call(B::StatesHasUdeadFlagState, &[other as i32]) != 0
        || h.unit_mode(other) != MODE_DEAD
        || h.call(B::StatesHasHideFlagState, &[other as i32]) != 0
    {
        return None;
    }
    let dist = distance_between(h, m.id, other);
    if dist <= w[3] && !h.check_monster_type(other, 0xC) {
        w[1] = w[1].wrapping_add(1);
        w[0] = other as i32;
        w[2] = dist;
    }
    None
}

fn table<H: AiHost>(index: usize) -> (u8, Option<Callback<H>>) {
    match index {
        2 => (1, None),
        3 => (0, Some(find_nearest_ally::<H>)),
        4 => (0, Some(find_dying_monster::<H>)),
        5 => (2, Some(scan_targets_by_threat::<H>)),
        6 => (0, Some(nearest_target_by_threat::<H>)),
        7 => (0, Some(alt_high_threat_target::<H>)),
        8 => (0, Some(nearest_closed_door::<H>)),
        9 => (3, Some(find_own_minion_corpse::<H>)),
        10 => (3, None),
        11 => (2, Some(alt_hittable_target::<H>)),
        12 => (0, Some(count_class_in_range::<H>)),
        _ => (0, None),
    }
}

/// Scan entry `index` until its callback returns a unit. Use `backup` when the entry has no
/// callback.
pub(super) fn for_each<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    w: &mut Scan,
    backup: Option<Callback<H>>,
    index: usize,
) -> Option<UnitId> {
    let (kind, callback) = table::<H>(index);
    let callback = callback.or(backup)?;
    let units: Vec<UnitId> = match kind {
        1 => {
            let Some(room) = h.room(m.id) else { return None };
            h.adjacent_rooms(room).into_iter().flat_map(|r| h.room_clients(r)).collect()
        }
        2 => {
            if h.is_dead(m.id) {
                return None;
            }
            let Some(room) = h.room(m.id) else { return None };
            let mut out = Vec::new();
            for r in h.adjacent_rooms(room) {
                if !h.room_in_town(r) && !h.room_clients(r).is_empty() {
                    out.extend(h.room_units(r));
                }
            }
            out
        }
        3 => {
            let owner = owner_unit(h, m, m.id)?;
            if h.unit_type(owner) != UNIT_MONSTER {
                return None;
            }
            // The scan passes the owner to the minion iterator, which resolves its own owner.
            let leader = owner_unit(h, m, owner)?;
            if h.unit_type(leader) != UNIT_MONSTER {
                return None;
            }
            h.minion_guids(leader).into_iter().filter_map(|g| h.find_unit(UNIT_MONSTER, g)).collect()
        }
        _ => {
            let Some(room) = h.room(m.id) else { return None };
            h.adjacent_rooms(room).into_iter().flat_map(|r| h.room_units(r)).collect()
        }
    };
    for other in units {
        if let Some(found) = callback(h, m, other, w) {
            return Some(found);
        }
    }
    None
}

/// Return true to accept the candidate. A reachable alternative can replace `best`.
pub(super) fn validate_switch_target<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    best: &mut Option<UnitId>,
    best_dist: &mut i32,
    candidate: Option<UnitId>,
    candidate_dist: i32,
) -> bool {
    // Pets can run the scan around their player owner, who never switches targets.
    if h.unit_type(m.id) == UNIT_PLAYER || candidate.is_none() {
        return false;
    }
    let Some(current) = *best else { return true };
    if candidate_dist <= 5 {
        let me = m.id as i32;
        let saved = h.call(B::GetPathType, &[me]);
        let previous = h.call(B::GetTargetUnit, &[me]);
        let sx = h.call(B::GetXSP1, &[me]);
        let sy = h.call(B::GetYSP1, &[me]);
        h.call(B::SetTarget, &[me, current as i32]);
        h.call(B::PathSetPathType, &[me, 2]);
        h.call(B::PathCalculatePath, &[me, me, 0]);
        h.call(B::SetTarget, &[me, previous]);
        h.call(B::SetSP1, &[me, i32::from(sx as i16), i32::from(sy as i16)]);
        h.call(B::PathSetPathType, &[me, saved]);
        if h.call(B::GetPathPointsSize, &[me]) == 0 {
            let mut w: Scan = [0; 10];
            w[1] = FAR;
            w[2] = current as i32;
            for_each(h, m, &mut w, None, 7);
            if w[0] == 0 || w[1] >= 0x14 {
                return true;
            }
            *best = unit_at(w[0]);
            *best_dist = w[1];
        }
    }
    false
}

/// Find a replacement target for a special AI state.
pub(super) fn find_switch_ai_target<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    need_los: bool,
    require_los: bool,
) -> Option<(UnitId, i32)> {
    if h.unit_type(m.id) != UNIT_MONSTER {
        return None;
    }
    let me = m.id as i32;
    let param = h.call(B::AiGetSwitchAiParam1, &[me]);
    if param == 0 {
        return None;
    }
    let found = match param {
        1 | 2 | 4 => {
            let guid = h.call(B::AiGetSwitchAiParam2, &[me]) as u32;
            let kind = match param {
                1 => UNIT_PLAYER,
                2 => UNIT_MONSTER,
                _ => UNIT_MISSILE,
            };
            h.find_unit(kind, guid).and_then(|t| {
                let dist = get_distance(h, t, m.id);
                (!require_los || !h.collision_blocks(t, m.id, 4)).then_some((t, dist))
            })
        }
        3 => {
            let align = h.call(B::StatsGetAlignment, &[me]);
            let roll = m.seed.draw_masked(2);
            if align == 1 {
                h.call(B::SetAlignment, &[me, if roll != 0 { 2 } else { 0 }, 1]);
            } else if roll != 0 {
                if align == 0 {
                    h.call(B::SetAlignment, &[me, 2, 1]);
                } else if align == 2 {
                    h.call(B::SetAlignment, &[me, 0, 1]);
                }
            }
            let mut w: Scan = [0; 10];
            w[1] = FAR;
            if !require_los {
                let (x, y) = h.position(m.id);
                let room = room_arg(h, m.id);
                w[4] = h.call(B::GetGridIndex, &[room, x, y]);
                w[2] = i32::from(need_los);
                w[3] = 0x23;
                w[6] = FAR;
                for_each(h, m, &mut w, None, 5);
            } else {
                w[3] = FAR;
                for_each(h, m, &mut w, None, 6);
            }
            h.call(B::SetAlignment, &[me, align & 0xFF, 1]);
            unit_at(w[0]).map(|t| (t, w[1]))
        }
        _ => None,
    };
    if let Some((target, dist)) = found {
        let valid = match h.unit_type(target) {
            UNIT_PLAYER | UNIT_MONSTER => !h.is_dead(target),
            UNIT_MISSILE => true,
            _ => false,
        };
        if valid {
            return Some((target, dist));
        }
    }
    h.call(B::AiClearSwitchAiTargetParams, &[me]);
    None
}

/// Return the target, distance and melee reach. Only test reach when `want_melee` is set.
pub(super) fn find_target_and_distance<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    want_melee: bool,
) -> (Option<UnitId>, i32, bool) {
    let (target, dist) = match find_switch_ai_target(h, m, false, true) {
        Some((t, d)) => (Some(t), d),
        None => {
            let mut w: Scan = [0; 10];
            w[1] = FAR;
            w[3] = FAR;
            for_each(h, m, &mut w, None, 6);
            let mut best = unit_at(w[0]);
            let mut best_dist = w[1];
            if validate_switch_target(h, m, &mut best, &mut best_dist, unit_at(w[2]), w[3]) {
                (unit_at(w[2]), w[3])
            } else {
                (best, best_dist)
            }
        }
    };
    match target {
        None => (None, FAR, false),
        Some(t) => (Some(t), dist, want_melee && h.in_melee_range(m.id, t)),
    }
}
