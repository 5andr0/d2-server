//! Movement orders, AI scheduling and skill casting shared by monster handlers.

use super::ai::{
    AiHost, AiMonster, EVENT_AI_THINK, ModeChange, UnitId, get_distance, init_mode_change, mode,
    plan_next_ai_move, random_offsets, set_path_overrides, start_monster_move,
};
use super::boundary::B;

/// Server skill execution flag.
const UNITFLAG_SKSRVDOFUNC: u32 = 0x40;
/// Monster sequence mode.
pub(super) const MODE_SEQUENCE: u32 = 14;

fn uid(u: Option<UnitId>) -> i32 {
    u.map_or(0, |u| u as i32)
}

/// Select a known skill, leaving the current skill unchanged if missing.
pub(super) fn select_skill<H: AiHost>(h: &mut H, m: &AiMonster, skill: i32) {
    let handle = h.call(B::GetSkillByIdAndOwner, &[m.id as i32, skill, -1]);
    if handle != 0 {
        h.call(B::SetCurrentSkill, &[m.id as i32, handle]);
    }
}

/// Cast at a unit or point in the requested mode.
pub(super) fn cast_skill<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    skill_mode: u8,
    skill: i32,
    target: Option<UnitId>,
    x: i32,
    y: i32,
) -> bool {
    if skill_mode >= 0x10 {
        return false;
    }
    select_skill(h, m, skill);
    m.flags |= UNITFLAG_SKSRVDOFUNC;
    h.set_step_num(m.id, 1);
    let change = ModeChange { target, x, y, ..init_mode_change(u32::from(skill_mode)) };
    if h.transition(m, change, false) != 0 {
        return true;
    }
    plan_next_ai_move(h, m, 10);
    false
}

/// Cast a skill at a point.
pub(super) fn command_skill_at_position<H: AiHost>(h: &mut H, m: &mut AiMonster, anim_mode: u32, x: i32, y: i32) -> i32 {
    let change = ModeChange { x, y, ..init_mode_change(anim_mode) };
    h.transition(m, change, true)
}

/// Issue a skill sequence using the skill table size as the upper bound.
pub(super) fn command_skill_sequence<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    skill: i32,
    target: Option<UnitId>,
    x: i32,
    y: i32,
) -> i32 {
    if skill < 0 || skill >= h.skills_count() {
        return 0;
    }
    select_skill(h, m, skill);
    h.set_step_num(m.id, 1);
    let change = ModeChange { target, x, y, ..init_mode_change(MODE_SEQUENCE) };
    h.transition(m, change, false)
}

/// Restart the next decision timer.
pub(super) fn restart_ai_think<H: AiHost>(h: &mut H, m: &AiMonster, frames: i32) {
    let frames = if frames == 0 { 1 } else { frames };
    h.remove_timers(m.id, EVENT_AI_THINK);
    h.set_event(m.id, EVENT_AI_THINK, h.frame().wrapping_add(frames as u32));
}

/// Schedule a decision for a future frame.
pub(super) fn schedule_ai_think<H: AiHost>(h: &mut H, m: &AiMonster, frames: i32) {
    let frames = if frames == 0 { 1 } else { frames };
    let existing = h.call(B::EventGetTimerFrame, &[m.id as i32, EVENT_AI_THINK as i32]) as u32;
    let frame = h.frame();
    if !(existing == 0 || existing == frame || existing >= frame.wrapping_add(frames as u32)) {
        return;
    }
    h.remove_timers(m.id, EVENT_AI_THINK);
    h.set_event(m.id, EVENT_AI_THINK, frame.wrapping_add(frames as u32));
}

/// Cast a skill in place.
pub(super) fn command_skill_in_place<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32, anim_mode: u32) {
    h.set_step_num(m.id, 0);
    let change = ModeChange { x, y, ..init_mode_change(anim_mode) };
    h.transition(m, change, true);
}

/// Move to the requested distance from a target.
pub(super) fn move_to_distance<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: UnitId,
    anim_mode: u32,
    max_step: i32,
    distance: i32,
) -> i32 {
    let dist = get_distance(h, m.id, target);
    let approach = if dist < distance { -1 } else { 1 };
    let step = dist.wrapping_sub(distance).wrapping_abs().min(max_step);
    let (tx, ty) = h.position(target);
    let (ux, uy) = h.position(m.id);
    let adx = tx.wrapping_sub(ux).wrapping_abs();
    let ady = ty.wrapping_sub(uy).wrapping_abs();
    let mut sum = ady.wrapping_add(adx);
    if sum < step {
        sum = step;
    }
    let (mut sx, mut sy) = (0i32, 0i32);
    if sum > 0 {
        sx = adx.wrapping_mul(step) / sum;
        sy = ady.wrapping_mul(step) / sum;
        while sy.wrapping_add(sx) < step {
            sy += 1;
            sx += 1;
        }
    }
    let dir_x: i32 = if tx < ux { -1 } else { i32::from(ux < tx) };
    let dir_y: i32 = if ty < uy { -1 } else { i32::from(uy < ty) };
    h.set_step_num(m.id, 1);
    let change = ModeChange {
        x: ux.wrapping_add(dir_x.wrapping_mul(sx).wrapping_mul(approach)),
        y: dir_y.wrapping_mul(sy).wrapping_mul(approach).wrapping_add(uy),
        ..init_mode_change(anim_mode)
    };
    h.transition(m, change, true)
}

/// Walk to the requested distance.
pub(super) fn command_walk_to_distance<H: AiHost>(h: &mut H, m: &mut AiMonster, target: UnitId, max_step: i32, distance: i32) -> i32 {
    move_to_distance(h, m, target, mode::WALK, max_step, distance)
}

/// Walk toward a unit.
pub(super) fn walk_to_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>) {
    h.set_step_num(m.id, 1);
    let change = ModeChange { target, ..init_mode_change(mode::WALK) };
    h.transition(m, change, true);
}

/// Run toward a unit.
pub(super) fn command_run_to_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, flags: u8) -> i32 {
    start_monster_move(h, m, target, mode::RUN, 0, 0, 1, flags)
}

/// Walk toward a unit using path type 13.
pub(super) fn command_walk_to_unit_path13<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, flags: u8) -> i32 {
    h.set_path_overrides(m.id, 0xD, 0, 0);
    start_monster_move(h, m, target, mode::WALK, 0, 0, 1, flags)
}

/// Start walking to a point.
pub(super) fn walk_to_coords<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> i32 {
    h.set_step_num(m.id, 1);
    let change = ModeChange { x, y, ..init_mode_change(mode::WALK) };
    h.transition(m, change, true)
}

fn run_or_walk_to<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32, retry: bool) -> i32 {
    let mut anim = mode::RUN;
    if h.unit_state(m.id, super::ai::STATE_DECREPIFY) {
        h.reset_path_overrides(m.id);
        anim = mode::WALK;
    }
    h.set_step_num(m.id, 1);
    let change = ModeChange { x, y, ..init_mode_change(anim) };
    let result = h.transition(m, change, true);
    if retry && result == 0 {
        h.remove_timers(m.id, EVENT_AI_THINK);
    }
    result
}

/// Issue a move to a point.
pub(super) fn command_move_to_coords<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> i32 {
    run_or_walk_to(h, m, x, y, false)
}

/// Retry movement to a point.
pub(super) fn command_move_to_coords_retry<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> i32 {
    run_or_walk_to(h, m, x, y, true)
}

/// Issue a walk to a point and handle failure.
pub(super) fn command_walk_to_coords<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> i32 {
    let result = walk_to_coords(h, m, x, y);
    if result == 0 {
        h.remove_timers(m.id, EVENT_AI_THINK);
    }
    result
}

/// Clear the step count before walking to the point.
pub(super) fn command_walk_to_coords_immediate<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> i32 {
    h.set_step_num(m.id, 0);
    let change = ModeChange { x, y, ..init_mode_change(mode::WALK) };
    h.transition(m, change, true)
}

/// Walk toward a unit with a minimum step count.
pub(super) fn command_walk_to_unit_min_step<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, min_step: u8) -> i32 {
    start_monster_move(h, m, target, mode::WALK, 0, 0, min_step.max(1), 0)
}

/// Run toward a unit with a minimum step count.
pub(super) fn command_run_to_unit_min_step<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>, min_step: u8) {
    start_monster_move(h, m, target, mode::RUN, 0, 0, min_step.max(1), 0);
}

/// The -1/0/1 step that points from `(tx, ty)` back towards `(ux, uy)`.
fn away(ux: i32, uy: i32, tx: i32, ty: i32) -> (i32, i32) {
    let dx = if tx > ux { -1 } else { i32::from(tx < ux) };
    let dy = if ty > uy { -1 } else { i32::from(ty < uy) };
    (dx, dy)
}

/// Choose a destination `offset` tiles away from the monster in the direction away from the target.
pub(super) fn walk_towards_unit_offset<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: Option<UnitId>,
    offset: u8,
    force: bool,
) -> i32 {
    let Some(target) = target else { return 0 };
    let (ux, uy) = h.position(m.id);
    let (tx, ty) = h.position(target);
    let (dx, dy) = away(ux, uy, tx, ty);
    if offset > 5 {
        set_path_overrides(h, m, 0, 0, offset);
    }
    let off = i32::from(offset);
    let x = ux.wrapping_add(off.wrapping_mul(dx));
    let y = off.wrapping_mul(dy).wrapping_add(uy);
    start_monster_move(h, m, None, mode::WALK, x, y, 1, if force { 4 } else { 0 })
}

/// Run away from a unit.
pub(super) fn command_run_away_from_unit<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    flee: UnitId,
    distance: u8,
    force: bool,
) -> i32 {
    let (ux, uy) = h.position(m.id);
    let (tx, ty) = h.position(flee);
    let (ux, uy, tx, ty) = (ux as u32, uy as u32, tx as u32, ty as u32);
    let dx: i32 = if tx < ux { 1 } else if tx > ux { -1 } else { 0 };
    let dy: i32 = if ty < uy { 1 } else if ty > uy { -1 } else { 0 };
    if distance > 5 {
        h.set_path_overrides(m.id, 0, 0, distance);
    }
    let d = u32::from(distance);
    let x = ux.wrapping_add(d.wrapping_mul(dx as u32)) as i32;
    let y = uy.wrapping_add(d.wrapping_mul(dy as u32)) as i32;
    start_monster_move(h, m, None, mode::RUN, x, y, 1, if force { 4 } else { 0 })
}

/// Walk away from a unit.
#[allow(dead_code)]
pub(super) fn command_walk_away_from_unit<H: AiHost>(h: &mut H, m: &mut AiMonster, flee: UnitId, distance: u8) {
    let (ux, uy) = h.position(m.id);
    let (tx, ty) = h.position(flee);
    h.call(B::UpdateDirection, &[flee as i32]);
    let (ux, uy, tx, ty) = (ux as u32, uy as u32, tx as u32, ty as u32);
    let dx: i32 = if tx < ux { 1 } else if tx > ux { -1 } else { 0 };
    let dy: i32 = if ty < uy { 1 } else if ty > uy { -1 } else { 0 };
    let d = u32::from(distance);
    let x = ux.wrapping_add(d.wrapping_mul(dx as u32)) as i32;
    let y = uy.wrapping_add(d.wrapping_mul(dy as u32)) as i32;
    walk_to_coords(h, m, x, y);
}

/// Choose a random offset around the monster itself. The center unit is ignored.
pub(super) fn command_walk_random_offset<H: AiHost>(h: &mut H, m: &mut AiMonster, radius: u8) -> i32 {
    let (x, y) = h.position(m.id);
    let (dx, dy) = random_offsets(&mut m.seed, u32::from(radius));
    h.set_step_num(m.id, 1);
    let change = ModeChange { x: x.wrapping_add(dx), y: y.wrapping_add(dy), ..init_mode_change(mode::WALK) };
    h.transition(m, change, true)
}

/// Set the combat state and approach the target.
pub(super) fn set_combat_state_and_approach<H: AiHost>(
    h: &mut H,
    m: &mut AiMonster,
    target: Option<UnitId>,
    state: u8,
    direction_flags: bool,
) -> i32 {
    let path_type = if m.seed.draw() & 0xFF < 0x80 { 5 } else { 6 };
    set_path_overrides(h, m, path_type, 0, state);
    start_monster_move(h, m, target, mode::WALK, 0, 0, 1, if direction_flags { 4 } else { 0 })
}

/// Cast at a random offset.
pub(super) fn cast_skill_at_random_offset<H: AiHost>(h: &mut H, m: &mut AiMonster, range: i32, skill: i32, skill_mode: u8) {
    let (x, y) = h.position(m.id);
    let diameter = range.wrapping_mul(2);
    let rx = (m.seed.draw_below(diameter) as i32).wrapping_sub(range).wrapping_add(x);
    let ry = (m.seed.draw_below(diameter) as i32).wrapping_sub(range).wrapping_add(y);
    cast_skill(h, m, skill_mode, skill, None, rx, ry);
}

/// Decode the unit argument as a target.
pub(super) fn arg(u: Option<UnitId>) -> i32 {
    uid(u)
}

/// Validate a skill at the proposed position.
pub(super) fn validate_skill_at_position<H: AiHost>(
    h: &mut H,
    m: &AiMonster,
    skill: i32,
    target: Option<UnitId>,
    x: i32,
    y: i32,
) -> bool {
    use super::ai_scan::{flags_of, room_arg};
    if skill < 0 || skill >= h.skills_count() {
        return false;
    }
    let Some((flags8, srvdofunc)) = h.skill_row(skill) else { return false };
    if skill == 0xA7 {
        return false;
    }
    let me = m.id;
    if flags8 & 1 != 0 {
        let Some(t) = target else { return false };
        if flags_of(h, m, t) & 2 == 0 {
            return false;
        }
        let pattern = h.collision_pattern(t);
        let (tx, ty) = h.position(t);
        return !h.block_player(h.room(t), tx, ty, pattern, 0x3C01);
    }
    if skill == 0xA4 {
        return target.is_some();
    }
    let los = |h: &mut H, x: i32, y: i32, room: i32, mask: i32| {
        let (ux, uy) = h.position(me);
        h.call(B::SkillsHasLineOfSight, &[ux, uy, x, y, room, mask]) != 0
    };
    let nearby_room = |h: &mut H| {
        let room = room_arg(h, me);
        let better = h.call(B::RoomFindBetterNearbyRoom, &[room, x, y]);
        (better >= 0 && h.call(B::RoomIsRoomInTown, &[better]) == 0).then_some(better)
    };
    if srvdofunc == 0x4D || srvdofunc == 0x4E {
        let Some(t) = target else { return false };
        if h.call(B::CheckIfMonsterIsDead, &[me as i32]) != 0 {
            return false;
        }
        let (ux, uy) = h.position(me);
        let (tx, ty) = h.position(t);
        let nx = tx.wrapping_mul(2).wrapping_sub(ux);
        let ny = ty.wrapping_mul(2).wrapping_sub(uy);
        let size = h.unit_size_x(me);
        let room = room_arg(h, me);
        // The search selects the room. Collision and sight still test the mirrored point.
        let Some((free, _, _)) = h.free_coordinates(room, nx, ny, size, 0x3C01, 0) else { return false };
        if h.call(B::RoomIsRoomInTown, &[free]) != 0 {
            return false;
        }
        let pattern = h.collision_pattern(me);
        if h.block_player(Some(free as u32), nx, ny, pattern, 0x3C01) {
            return false;
        }
        return los(h, nx, ny, free, 0xC01);
    }
    if skill == 199 {
        let room = target.map_or(-1, |t| room_arg(h, t));
        return h.call(B::MonsterSpawnPredefinedAtUnit, &[room, 0, 0, arg(target), 0x154, 1]) != 0;
    }
    if skill == 0xB8 {
        let Some(room) = nearby_room(h) else { return false };
        let pattern = h.collision_pattern(me);
        if h.block_player(Some(room as u32), x, y, pattern, 0x3C01) {
            return false;
        }
        return los(h, x, y, room, 0xC01);
    }
    if srvdofunc == 0x43 {
        return nearby_room(h).is_some_and(|room| los(h, x, y, room, 0xC01));
    }
    if skill != 0xCB {
        return true;
    }
    nearby_room(h).is_some_and(|room| los(h, x, y, room, 0x805))
}
