//! AI dispatch and attachment, hidden targeting, emergency boss teleports and single-use skill
//! handlers.

use super::ai::{
    AiHost, AiListEntry, AiMonster, AiParam, EVENT_AI_THINK, STATE_UNINTERRUPTABLE, Think, UnitId, find_best_target,
    plan_next_ai_move, run_think, walk_random_offset,
};
use super::ai_act1::pct;
use super::ai_act2::clear_collision_and_reset_path;
use super::ai_act3::{life_pct, modulo};
use super::ai_move::{cast_skill, restart_ai_think, schedule_ai_think};
use super::ai_scan::room_arg;
use super::boundary::B;
use super::general_ai_table::{GENERAL_AI, SPECIAL_STATE_AI};

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "SandMaggotAi_CastDelayedSkill",
    "BatDemonAi_HandleThrowCompletion",
    "SecondaryFrogDemon",
    "FetishShamanAi_ClearInfernoState",
    "NihlathakMercAi_ClearInfernoState",
    "DiabloAi_ResetInfernoAndReattach",
    "BaalCrabAi_ResetInfernoAndReattach",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "SandMaggotAi_CastDelayedSkill" => sand_maggot_cast_delayed_skill::<H>,
        "BatDemonAi_HandleThrowCompletion" => bat_demon_handle_throw_completion::<H>,
        "SecondaryFrogDemon" => frog_demon_secondary::<H>,
        "FetishShamanAi_ClearInfernoState" | "NihlathakMercAi_ClearInfernoState" => clear_inferno_state::<H>,
        "DiabloAi_ResetInfernoAndReattach" | "BaalCrabAi_ResetInfernoAndReattach" => reset_inferno_and_reattach::<H>,
        _ => return None,
    })
}

const STATE_INFERNO: u32 = 12;
const STATE_PREVENTHEAL: u32 = 52;
const UNITSTAT_HITPOINTS: i32 = 6;
const UNITSTAT_LEVEL: i32 = 12;
const SKILL_MON_TELEPORT: i32 = 184;
/// Throw mode used by the Bat Demon.
const PLAYER_MODE_THROW: u32 = 11;

/// Select the general entry when the special-state ID is zero or out of range.
pub(crate) fn ai_function_from_table<H: AiHost>(h: &mut H, m: &AiMonster, function_id: i32) -> &'static AiListEntry {
    if function_id != 0 {
        let special = usize::try_from(function_id).ok().and_then(|i| SPECIAL_STATE_AI.get(i));
        if let Some(entry) = special {
            let switch = matches!(function_id, 10..=12);
            if !switch || h.call(B::CanSwitchAI, &[m.class_id]) != 0 {
                return entry;
            }
        }
    }
    // The native table extends the classic ordinals. Keep special-state overrides above it.
    if m.stats.ai == 148 && h.native_d2r() {
        return &AiListEntry { kind: super::ai::TargetKind::Default, init: "", main: "ThinkGenericPet", secondary: "" };
    }
    if (149..=154).contains(&m.stats.ai) && h.native_d2r() {
        return &super::ai_act5::colossal::ENTRIES[(m.stats.ai - 149) as usize];
    }
    let index = usize::try_from(m.stats.ai).ok().filter(|&i| i < GENERAL_AI.len()).unwrap_or(0);
    &GENERAL_AI[index]
}

/// Attach a handler unless the unit is uninterruptible. Missing initialization handlers return
/// false before changing the active function.
pub(crate) fn attach_correct_ai_function<H: AiHost>(h: &mut H, m: &mut AiMonster, function_id: i32) -> bool {
    if h.unit_state(m.id, STATE_UNINTERRUPTABLE) || function_id >= 0x12 {
        return true;
    }
    let function_id = if m.class_id >= h.monstats_count() { 1 } else { function_id };
    let current = ai_function_from_table(h, m, m.ai.function_id);
    let keep_secondary = m.ai.function.is_some_and(|f| f == current.main) && !current.secondary.is_empty();
    if keep_secondary {
        m.ai.function_id = function_id;
        m.ai.function = Some(current.secondary);
        return true;
    }
    m.ai.arg0 = 0;
    m.ai.arg1 = 0;
    m.ai.arg2 = 0;
    h.call(B::ResetAiGeneralStrc, &[m.id as i32]);
    let entry = ai_function_from_table(h, m, function_id);
    if !entry.init.is_empty() && !run_think(h, m, &AiParam::default(), entry.init) {
        return false;
    }
    m.ai.function_id = function_id;
    m.ai.function = Some(if entry.main.is_empty() { "ThinkIdle" } else { entry.main });
    true
}

/// Select a target while hidden.
pub(crate) fn get_target_hidden<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &mut AiParam) -> Option<UnitId> {
    if let Some(target) = find_best_target(h, m, p) {
        return Some(target);
    }
    let pattern = h.collision_pattern(m.id);
    let (x, y) = h.position(m.id);
    if h.block_player(h.room(m.id), x, y, pattern, 0x40) && m.stats.mdt_flag(2) {
        walk_random_offset(h, m, 5);
        return None;
    }
    h.remove_timers(m.id, EVENT_AI_THINK);
    h.set_event(m.id, EVENT_AI_THINK, h.frame().wrapping_add(0x14));
    None
}

/// Decide whether the boss needs an emergency teleport.
pub(crate) fn check_if_boss_needs_to_teleport<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) -> bool {
    let me = m.id as i32;
    if h.is_dead(m.id) || !m.ai.has(0x20) || pct(m) >= 0x28 {
        return false;
    }
    let id = h.call(B::TableMonStatsGetBaseId, &[me]);
    let base = if id >= 0 && id < h.monstats_count() { id } else { -1 };
    let no_heal = m.stats.flag(1) || matches!(base, 10 | 0x159 | 0x22D);
    let life = life_pct(h, me);
    if life >= 0x1E && (no_heal || (p.distance as u32) >= 10) {
        return false;
    }
    if modulo(m, 100) >= 0xF {
        return false;
    }
    let room = room_arg(h, m.id);
    let (x, y) = h.position(m.id);
    let coords = h.call(B::RoomGetCoordListFromSubtilePos, &[room, x, y]);
    let Some((sx, sy)) = h.spawn_random_position(room, coords, base, 0) else {
        return false;
    };
    let target_room = h.call(B::RoomFindBetterNearbyRoom, &[room, sx, sy]);
    if target_room < 0 || h.call(B::RoomIsRoomInTown, &[target_room]) != 0 {
        return false;
    }
    if life < 0x1E && modulo(m, 100) < 0x19 && !h.unit_state(m.id, STATE_PREVENTHEAL) {
        let mut heal = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_LEVEL, 0]).wrapping_shl(8);
        let current = h.call(B::StatsGetCurrentStat, &[me, UNITSTAT_HITPOINTS, 0]);
        let max = h.call(B::StatListGetMaxLifeFromUnit, &[me]);
        if current.wrapping_add(heal) > max {
            heal = max.wrapping_sub(current);
        }
        h.call(B::StatListAddUnitStat, &[me, UNITSTAT_HITPOINTS, heal, 0]);
    }
    cast_skill(h, m, 4, SKILL_MON_TELEPORT, None, sx, sy);
    true
}

/// Get the command arguments, creating the command if necessary.
pub(super) fn create_cmd_if_not_exists<H: AiHost>(h: &mut H, m: &AiMonster, cmd_id: i32) -> [i32; 5] {
    h.call(B::AiCreateCmdIfNotExists, &[m.id as i32, cmd_id, 0]);
    h.find_ai_cmd(m.id, cmd_id).unwrap_or([cmd_id, 0, 0, 0, 0])
}

/// Cast the Sand Maggot's delayed skill.
fn sand_maggot_cast_delayed_skill<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let cmd = create_cmd_if_not_exists(h, m, 0xE);
    if cmd[4] == 1 && m.stats.skills[0] >= 0 {
        let target = h.call(B::GetTargetEx, &[m.id as i32]);
        let target = (target != 0).then_some(target as UnitId);
        cast_skill(h, m, m.stats.sk_mode[0], i32::from(m.stats.skills[0]), target, 0, 0);
        schedule_ai_think(h, m, 0x1E);
        h.set_found_ai_cmd_arg(m.id, 0xE, 4, 0);
        return;
    }
    let saved = m.ai.arg2;
    attach_correct_ai_function(h, m, m.ai.function_id);
    m.ai.arg2 = saved;
    schedule_ai_think(h, m, 1);
}

/// Finish the Bat Demon's throw.
fn bat_demon_handle_throw_completion<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if m.mode == PLAYER_MODE_THROW {
        m.ai.arg0 = 1;
        restart_ai_think(h, m, 1);
        return;
    }
    if m.ai.arg0 == 4 {
        m.ai.arg0 = 1;
        super::ai::change_mode_and_target(h, m, 10, None);
        return;
    }
    attach_correct_ai_function(h, m, m.ai.function_id);
    plan_next_ai_move(h, m, 1);
}

/// Secondary Frog Demon decision.
fn frog_demon_secondary<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let function_id = m.ai.function_id;
    if function_id != 10 && function_id != 0xB && m.stats.skills[0] >= 0 && m.ai.arg2 >= 2 {
        cast_skill(h, m, m.stats.sk_mode[0], i32::from(m.stats.skills[0]), p.target, 0, 0);
        m.ai.arg2 = 1;
        clear_collision_and_reset_path(h, m);
        return;
    }
    attach_correct_ai_function(h, m, function_id);
    restart_ai_think(h, m, 1);
}

/// Clear the inferno state for a shaman or Nihlathak mercenary.
fn clear_inferno_state<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if h.unit_state(m.id, STATE_INFERNO) {
        h.call(B::SetState, &[m.id as i32, STATE_INFERNO as i32, 0]);
    }
    attach_correct_ai_function(h, m, m.ai.function_id);
    plan_next_ai_move(h, m, 1);
}

/// Reset inferno and restore the boss's main handler.
fn reset_inferno_and_reattach<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let home = |h: &H, m: &AiMonster| h.find_ai_cmd(m.id, 10);
    let (x, y) = home(h, m).map_or((0, 0), |c| (c[1], c[2]));
    if h.unit_state(m.id, STATE_INFERNO) {
        h.call(B::SetState, &[m.id as i32, STATE_INFERNO as i32, 0]);
    }
    attach_correct_ai_function(h, m, m.ai.function_id);
    if home(h, m).is_none() && x != 0 && y != 0 {
        h.call(B::CreateAiCmdAndFill, &[m.id as i32, 10, x, y]);
    }
    plan_next_ai_move(h, m, 1);
}
