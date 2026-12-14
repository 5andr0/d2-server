//! Town and quest NPC decisions, dialogue, home positions and map behavior. Commands form a ring.
//! Look up and edit a command using the same ID.

use super::ai::{
    AiHost, AiMonster, AiParam, EVENT_AI_THINK, Think, UNIT_MONSTER, UNIT_PLAYER, UnitId, change_mode_and_target,
    command_walk_to_unit, get_distance, mode, plan_next_ai_move, set_path_overrides, walk_random_offset,
    walk_random_offset_around_unit,
};
use super::ai_act2::distance_to_coords;
use super::ai_act3::command_run_to_unit_direct;
use super::ai_move::{
    command_skill_at_position, command_walk_to_coords, command_walk_to_coords_immediate, command_walk_to_distance,
    restart_ai_think, walk_to_coords,
};
use super::ai_scan::{FAR, Scan, find_target_and_distance, for_each, room_arg, unit_at};
use super::ai_special::create_cmd_if_not_exists;
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &[
    "ThinkNpc",
    "ThinkTowner",
    "ThinkNpcStationary",
    "ThinkJarJar",
    "ThinkNpcOutOfTown",
    "ThinkNavi",
    "ThinkNpcBarb",
    "ThinkWussie",
];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkNpc" => npc::<H>,
        "ThinkTowner" => towner::<H>,
        "ThinkNpcStationary" => npc_stationary::<H>,
        "ThinkJarJar" => jar_jar::<H>,
        "ThinkNpcOutOfTown" => npc_out_of_town::<H>,
        "ThinkNavi" => navi::<H>,
        "ThinkNpcBarb" => npc_barb::<H>,
        "ThinkWussie" => wussie::<H>,
        _ => return None,
    })
}

pub(super) const CMD_QUEST_PHASE: i32 = 3;
const CMD_WALK: i32 = 4;
const CMD_RANDOM_WALK: i32 = 5;
const CMD_ANIM: i32 = 7;
const CMD_HOME: i32 = 10;
const UNITSTAT_HITPOINTS: i32 = 6;
const SOUND_NPC_GREETING: i32 = 0x12;
/// MonStats interaction flag (byte 1, bit 1).
const MONSTATS_INTERACT: usize = 9;
/// Target table index while a unit awaits reinsertion.
const NODE_TABLE_PENDING: i32 = 0xB;
const CLASS_JERHYN: i32 = 0xC9;
const CLASS_ALKOR: i32 = 0xFE;
const CLASS_ORMUS: i32 = 0xFF;
const CLASS_CAIN_TRISTRAM: i32 = 0x109;
const CLASS_ACT5_NPC: i32 = 0x200;
const CLASS_ANYA: i32 = 0x20F;
const CLASS_TYRAEL: i32 = 0xFB;
const CLASS_IZUAL_GHOST: i32 = 0x196;

/// Secondary AI argument, or zero when absent.
fn sub_ai<H: AiHost>(h: &H, m: &AiMonster) -> i32 {
    if h.has_monster_ai(m.id) { m.id as i32 } else { 0 }
}

fn has_ai_sub<H: AiHost>(h: &mut H, m: &AiMonster) -> bool {
    let sub = sub_ai(h, m);
    h.call(B::HasAiSub, &[sub]) != 0
}

fn set_cmd<H: AiHost>(h: &mut H, m: &AiMonster, id: i32, args: &[(usize, i32)]) {
    for &(i, v) in args {
        h.set_found_ai_cmd_arg(m.id, id, i, v);
    }
}

/// Find the first player within 15 tiles. Interactive NPCs require a closer player and an active
/// quest interaction.
fn nearby_player<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if h.unit_type(other) != UNIT_PLAYER {
        return None;
    }
    let dist = get_distance(h, m.id, other);
    if dist > 0xF {
        return None;
    }
    let interacts = h.monster_stats(m.class_id).is_some_and(|s| s.flag(MONSTATS_INTERACT));
    if interacts && !(h.call(B::QuestNpcWantsInteract, &[other as i32, m.id as i32]) != 0 && dist < w[1]) {
        return None;
    }
    w[1] = dist;
    w[0] = other as i32;
    Some(other)
}

/// Return the nearest player or the NPC itself, and whether the distance is below four tiles. A
/// missing room yields no unit.
pub(super) fn find_nearest_unit<H: AiHost>(h: &mut H, m: &mut AiMonster) -> (Option<UnitId>, bool) {
    if h.room(m.id).is_none() {
        return (None, false);
    }
    let mut w: Scan = [0; 10];
    w[1] = FAR;
    for_each(h, m, &mut w, Some(nearby_player::<H>), 2);
    match unit_at(w[0]) {
        None => (Some(m.id), false),
        Some(u) => (Some(u), w[1] < 4),
    }
}

/// Save the home position once in command 10.
pub(super) fn initialize_home_position<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    let home = create_cmd_if_not_exists(h, m, CMD_HOME);
    if home[1] == 0 && home[2] == 0 {
        let (x, y) = h.position(m.id);
        set_cmd(h, m, CMD_HOME, &[(1, x), (2, y)]);
        plan_next_ai_move(h, m, 0x14);
        return true;
    }
    false
}

/// Queue a walk home in command 4 beyond `threshold`.
fn check_return_to_home<H: AiHost>(h: &mut H, m: &mut AiMonster, threshold: u32) -> bool {
    let Some(home) = h.find_ai_cmd(m.id, CMD_HOME) else {
        return initialize_home_position(h, m);
    };
    if distance_to_coords(h, m.id, home[1], home[2]) as u32 > threshold {
        create_cmd_if_not_exists(h, m, CMD_WALK);
        set_cmd(h, m, CMD_WALK, &[(1, home[1]), (2, home[2]), (3, 0xC), (4, 10)]);
        plan_next_ai_move(h, m, 10);
        return true;
    }
    false
}

/// Greet or approach the nearest player, or return to the position in arguments 1 and 2 while the
/// dialogue timer in argument 0 runs down.
fn player_npc_interaction<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    // Distance checks require a room and a nearby unit.
    let (Some(player), _) = find_nearest_unit(h, m) else { return false };
    let dist = get_distance(h, m.id, player);
    if !h.has_monster_ai(m.id) {
        return false;
    }
    let me = m.id as i32;
    let mut busy = h.call(B::HasUnitInSubAi, &[me, player as i32]) != 0;
    if h.unit_type(player) == UNIT_PLAYER && h.call(B::GetPlayerTradeTickOrBusy, &[player as i32]) == 1 {
        busy = true;
    }
    let has_sub = h.call(B::HasAiSub, &[me]) != 0;
    if !has_sub && !busy && m.ai.arg0 <= 0 {
        if player == m.id {
            return false;
        }
        if dist.wrapping_sub(3) as u32 > 0x14 {
            h.call(B::ZeroPathPointsSize, &[me]);
            if m.ai.arg1 == 0 {
                m.ai.arg1 = 0x3C;
                if h.unit_type(player) == UNIT_PLAYER {
                    h.call(B::SetupUpdateEventAttachEventSound, &[me, SOUND_NPC_GREETING, player as i32]);
                    plan_next_ai_move(h, m, 0x14);
                    return true;
                }
            } else {
                if m.ai.arg1 < 0 {
                    m.ai.arg1 = 0;
                }
                if m.ai.arg1 > 0 {
                    m.ai.arg1 -= 1;
                }
            }
            plan_next_ai_move(h, m, 0x14);
            return true;
        }
        if !check_return_to_home(h, m, 0x10) {
            set_path_overrides(h, m, 1, 0, 0);
            let step = if dist >= 5 { 3 } else { dist - 2 };
            command_walk_to_distance(h, m, player, step, 2);
        }
        return true;
    }
    let to_spot = distance_to_coords(h, m.id, m.ai.arg1, m.ai.arg2) as u32;
    if to_spot <= 2 || m.ai.arg0 <= 0x24 {
        if m.ai.arg0 > 0 {
            h.call(B::ZeroPathPointsSize, &[me]);
            plan_next_ai_move(h, m, 8);
        }
    } else {
        let (x, y) = (m.ai.arg1, m.ai.arg2);
        walk_to_coords(h, m, x, y);
    }
    if m.ai.arg0 < 0 {
        m.ai.arg0 = 0;
        return true;
    }
    m.ai.arg0 -= 1;
    true
}

/// Advance command 4 (walk to a tile), 5 (random walk) or 7 (walk and animate).
fn execute_ai_commands<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    if let Some(c) = h.find_ai_cmd(m.id, CMD_WALK)
        && c[3] > 0
    {
        if c[1] != 0 && c[2] != 0 && distance_to_coords(h, m.id, c[1], c[2]) as u32 > 3 {
            let counter = h.ai_command_counter();
            set_path_overrides(h, m, if counter % 4 == 0 { 5 } else { 1 }, 0, 0);
            command_walk_to_coords_immediate(h, m, c[1], c[2]);
            h.set_ai_command_counter(counter.wrapping_add(1));
        } else {
            plan_next_ai_move(h, m, c[4]);
        }
        set_cmd(h, m, CMD_WALK, &[(3, c[3] - 1)]);
        return true;
    }
    if let Some(c) = h.find_ai_cmd(m.id, CMD_RANDOM_WALK) {
        let steps = c[1];
        if steps > 0 {
            if steps % 2 != 0 {
                walk_random_offset(h, m, u32::from(c[2] as u8));
                set_cmd(h, m, CMD_RANDOM_WALK, &[(1, steps - 1)]);
                return true;
            }
            if c[3] > 0 {
                plan_next_ai_move(h, m, c[4]);
                set_cmd(h, m, CMD_RANDOM_WALK, &[(1, steps - 1), (3, c[3] - 1)]);
                return true;
            }
            set_cmd(h, m, CMD_RANDOM_WALK, &[(1, steps - 1)]);
        } else if c[3] > 0 {
            plan_next_ai_move(h, m, c[4]);
            set_cmd(h, m, CMD_RANDOM_WALK, &[(3, c[3] - 1)]);
            return true;
        }
    }
    let Some(c) = h.find_ai_cmd(m.id, CMD_ANIM) else { return false };
    if c[1] == 0 {
        return false;
    }
    if !(8..=11).contains(&c[1]) {
        set_cmd(h, m, CMD_ANIM, &[(1, 0)]);
        plan_next_ai_move(h, m, 0x32);
        return true;
    }
    let dist = distance_to_coords(h, m.id, c[2], c[3]);
    if dist > 0 {
        if c[4] > 0 {
            set_path_overrides(h, m, 7, 0, 0);
            if command_walk_to_coords_immediate(h, m, c[2], c[3]) == 0 {
                plan_next_ai_move(h, m, 0x19);
            }
            set_cmd(h, m, CMD_ANIM, &[(4, c[4] - 1)]);
            return true;
        }
        if dist > 1 {
            set_cmd(h, m, CMD_ANIM, &[(1, 0)]);
        }
    }
    let me = m.id as i32;
    let anim = |h: &H| h.find_ai_cmd(m.id, CMD_ANIM).map_or(0, |c| c[1]);
    match m.class_id {
        0x9A => {
            h.call(B::PathSetNewDirection, &[me, 0x38]);
        }
        0x9B => {
            h.call(B::PathSetNewDirection, &[me, 0x34]);
        }
        0xB2 => {
            h.call(B::PathSetNewDirection, &[me, 4]);
        }
        0x195 => {
            if anim(h) == 8 {
                h.call(B::PathSetNewDirection, &[me, 0x34]);
            }
            if anim(h) == 9 {
                h.call(B::PathSetNewDirection, &[me, 0x30]);
            }
        }
        0x1FF => {
            if m.seed.draw_below(100) > 4 {
                set_cmd(h, m, CMD_ANIM, &[(1, 0)]);
                plan_next_ai_move(h, m, 0x32);
                return true;
            }
        }
        _ => {}
    }
    let wanted = anim(h);
    if wanted != mode::DEATH as i32 {
        if m.mode == wanted as u32 {
            plan_next_ai_move(h, m, 0x32);
            return true;
        }
        change_mode_and_target(h, m, wanted as u32, Some(m.id));
        set_cmd(h, m, CMD_ANIM, &[(1, 0)]);
        return true;
    }
    if m.class_id == 0xB2 && m.seed.draw_below(100) < 0x42 {
        set_cmd(h, m, CMD_ANIM, &[(1, 8)]);
    }
    false
}

/// Walk to the stored position.
fn walk_to_stored_position<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> bool {
    if x == 0 || y == 0 || distance_to_coords(h, m.id, x, y) as u32 == 0 {
        return false;
    }
    set_path_overrides(h, m, 7, 0, 0);
    command_walk_to_coords_immediate(h, m, x, y);
    create_cmd_if_not_exists(h, m, CMD_WALK);
    set_cmd(h, m, CMD_WALK, &[(1, x), (2, y), (3, 0xC), (4, 10)]);
    true
}

/// Walk slowly to the stored position.
fn walk_to_stored_position_slow<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32) -> bool {
    if x == 0 || y == 0 {
        return false;
    }
    let walked = walk_to_stored_position(h, m, x, y);
    create_cmd_if_not_exists(h, m, CMD_WALK);
    set_cmd(h, m, CMD_WALK, &[(1, x), (2, y), (3, 0x14), (4, 10)]);
    walked
}

/// Walk and face the destination using mode bit 8 or 9.
fn walk_to_position_and_face<H: AiHost>(h: &mut H, m: &mut AiMonster, x: i32, y: i32, bit: usize) -> bool {
    if x == 0 || y == 0 {
        return false;
    }
    let walked = walk_to_stored_position(h, m, x, y);
    create_cmd_if_not_exists(h, m, CMD_ANIM);
    let anim = if m.stats.mdt_flag(bit) { bit as i32 } else { mode::NEUTRAL as i32 };
    set_cmd(h, m, CMD_ANIM, &[(1, anim), (2, x), (3, y), (4, 4)]);
    create_cmd_if_not_exists(h, m, CMD_WALK);
    set_cmd(h, m, CMD_WALK, &[(1, x), (2, y), (3, 0xC), (4, 10)]);
    walked
}

/// Run a random map position's handler with 66% probability.
fn execute_map_ai_behavior<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    let Some(positions) = h.map_ai(m.id) else { return false };
    if m.seed.draw() % 100 >= 0x42 {
        return false;
    }
    if positions.is_empty() {
        return false;
    }
    let (direction, x, y) = positions[m.seed.draw_below(positions.len() as i32) as usize];
    match direction {
        1 | 3 => walk_to_stored_position(h, m, x, y),
        2 => walk_to_stored_position_slow(h, m, x, y),
        4 => walk_to_position_and_face(h, m, x, y, 8),
        5 => walk_to_position_and_face(h, m, x, y, 9),
        _ => false,
    }
}

/// The shared tail of the town NPCs: dialogue, command script, map AI.
fn npc_default<H: AiHost>(h: &mut H, m: &mut AiMonster) {
    if player_npc_interaction(h, m) || execute_ai_commands(h, m) || execute_map_ai_behavior(h, m) {
        return;
    }
    plan_next_ai_move(h, m, 8);
}

/// Save the home position before processing quest and dialogue actions.
fn npc<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if initialize_home_position(h, m) {
        return;
    }
    let me = m.id as i32;
    match m.class_id {
        CLASS_CAIN_TRISTRAM => {
            let (found, xy) = h.quest_out(B::Quest04GetCainPortalCoordinates, &[]);
            if found != 0 {
                if distance_to_coords(h, m.id, xy[0], xy[1]) as u32 > 2 {
                    walk_to_coords(h, m, xy[0], xy[1]);
                    return;
                }
                h.call(B::Quest04SetTristramActiveFlag, &[]);
            }
        }
        CLASS_ACT5_NPC => {
            h.call(B::Quest34NpcSpawnPortalInAct5, &[me]);
        }
        CLASS_ORMUS => {
            let (found, xy) = h.quest_out(B::Quest20GetSerpentLocation, &[]);
            if found != 0 {
                if distance_to_coords(h, m.id, xy[0], xy[1]) as u32 > 3 {
                    walk_to_coords(h, m, xy[0], xy[1]);
                    return;
                }
                command_skill_at_position(h, m, mode::SKILL1, 0, 0);
                h.call(B::Quest20ActivateSerpentObject, &[]);
                return;
            }
        }
        CLASS_JERHYN => {
            if h.call(B::QuestShouldBlockJerhyn, &[]) == 0 {
                plan_next_ai_move(h, m, 0x28);
                return;
            }
            let [moves, flag] = h.jerhyn_ai(m);
            if flag != 0 {
                plan_next_ai_move(h, m, 0x14);
            }
            if moves == 0 {
                return;
            }
            if h.call(B::Quest12CheckJerhynGateOpen, &[]) != 0 {
                create_cmd_if_not_exists(h, m, CMD_HOME);
                let (x, y) = h.position(m.id);
                set_cmd(h, m, CMD_HOME, &[(1, x.wrapping_add(9)), (2, y)]);
                plan_next_ai_move(h, m, 0x32);
                return;
            }
        }
        CLASS_ALKOR => {
            if h.call(B::Quest22IsGoldenBirdQuestActive, &[]) != 0 {
                command_skill_at_position(h, m, mode::SKILL1, 0, 0);
                h.call(B::Quest21ClearGoldenBirdQuestFlag, &[]);
                return;
            }
        }
        _ => {}
    }
    npc_default(h, m);
}

/// Try home setup, scripted commands and map behavior before idling.
fn towner<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if initialize_home_position(h, m) || execute_ai_commands(h, m) || execute_map_ai_behavior(h, m) {
        return;
    }
    plan_next_ai_move(h, m, 0xC);
}

/// Try the default idle behavior without secondary AI.
fn try_default_idle_if_no_sub<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    if has_ai_sub(h, m) {
        return false;
    }
    command_skill_at_position(h, m, mode::DEATH, 0, 0);
    true
}

/// Check nearby players and play quest completion sounds.
fn npc_stationary<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id as i32;
    let (near, _) = find_nearest_unit(h, m);
    match near.filter(|&u| u != m.id) {
        None => {
            let quest = match m.class_id {
                CLASS_TYRAEL => Some((B::Quest14IsNpcStationary, B::Quest14PlayCompletionSoundAll)),
                CLASS_IZUAL_GHOST => Some((B::Quest26CheckIzualNearPlayer, B::Quest26PlayIzualCompleteSoundToAll)),
                _ => None,
            };
            if let Some((check, sound)) = quest
                && h.call(check, &[me]) != 0
                && try_default_idle_if_no_sub(h, m)
            {
                command_skill_at_position(h, m, mode::DEATH, 0, 0);
                h.call(sound, &[]);
                return;
            }
        }
        Some(player) => {
            let dist = get_distance(h, m.id, player);
            if h.unit_type(player) == UNIT_PLAYER && h.call(B::GetPlayerTradeTickOrBusy, &[player as i32]) == 1 {
                plan_next_ai_move(h, m, 10);
                return;
            }
            if has_ai_sub(h, m) {
                plan_next_ai_move(h, m, 10);
                return;
            }
            if dist >= 0x18 {
                if m.ai.arg1 <= 0 {
                    m.ai.arg1 = 0x3C;
                }
                m.ai.arg1 -= 1;
                plan_next_ai_move(h, m, 0x14);
                return;
            }
            if m.ai.arg1 != 0 {
                m.ai.arg1 -= 1;
                plan_next_ai_move(h, m, 0x14);
                return;
            }
            m.ai.arg1 = 0x3C;
            if h.unit_type(player) == UNIT_PLAYER {
                h.call(B::SetupUpdateEventAttachEventSound, &[me, SOUND_NPC_GREETING, player as i32]);
            }
        }
    }
    plan_next_ai_move(h, m, 0x14);
}

/// Use the sanctuary quest and home position to choose a destination.
fn jar_jar<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if initialize_home_position(h, m) {
        return;
    }
    let home = h.find_ai_cmd(m.id, CMD_HOME);
    if h.call(B::Quest12IsSanctuaryComplete, &[]) == 0 {
        // An absent home command defaults to the origin.
        let home = home.unwrap_or([CMD_HOME, 0, 0, 0, 0]);
        let mut spot = [home[1], home[2]];
        let mut free = true;
        let (found, xy) = h.quest_out(B::Quest12GetSummonerCoords, &[]);
        if found != 0 {
            spot = xy;
            free = false;
        }
        let frame = h.frame();
        let last = home[4] as u32;
        if last < frame && frame.wrapping_sub(last) < 200 {
            plan_next_ai_move(h, m, 0x14);
            return;
        }
        if distance_to_coords(h, m.id, spot[0], spot[1]) > 1 {
            walk_to_coords(h, m, spot[0], spot[1]);
            set_cmd(h, m, CMD_HOME, &[(4, frame as i32)]);
            return;
        }
        if free && player_npc_interaction(h, m) {
            set_cmd(h, m, CMD_HOME, &[(4, frame as i32)]);
        } else {
            plan_next_ai_move(h, m, 0x14);
        }
        return;
    }
    if let Some(home) = home {
        // Skip distance checks when the NPC has no room.
        let (Some(near), _) = find_nearest_unit(h, m) else { return };
        let dist = get_distance(h, m.id, near);
        let journal = h.call(B::Quest12CheckJournalState, &[]) != 0;
        let (hx, hy) = (home[1], home[2].wrapping_sub(3));
        let to_home = distance_to_coords(h, m.id, hx, hy) as u32;
        if (journal && to_home > 2) || to_home > 7 {
            walk_to_coords(h, m, hx, hy);
            return;
        }
        if !player_npc_interaction(h, m) && near != m.id {
            if h.unit_type(near) == UNIT_PLAYER {
                if dist < 0xC {
                    if m.seed.draw_below(1000) < 100 {
                        walk_random_offset_around_unit(h, m, Some(near), 2);
                    }
                    plan_next_ai_move(h, m, 200);
                    return;
                }
                plan_next_ai_move(h, m, 0x14);
            }
            if m.seed.draw_below(1000) < 0x32 {
                walk_random_offset(h, m, 3);
            }
        }
    }
    plan_next_ai_move(h, m, 0x78);
}

/// The quest callbacks of the rescued NPCs (Cain in A1Q4, Anya in A5Q3).
struct RescueQuest {
    store_position: B,
    start: B,
    get_position: B,
    spawn: B,
}

fn rescue_quest(m: &AiMonster) -> RescueQuest {
    if m.class_id == CLASS_ANYA {
        RescueQuest {
            store_position: B::Quest33StoreAnyaPosition,
            start: B::Quest33StartAnyaRescuePhase,
            get_position: B::Quest33GetAnyaOrPortalCoords,
            spawn: B::Quest33SpawnPortalNearAnya,
        }
    } else {
        RescueQuest {
            store_position: B::Quest04StoreCairnStonesPosition,
            start: B::Quest04InitializeTristramObjects,
            get_position: B::Quest04GetCainPosition,
            spawn: B::Quest04SpawnCainCage,
        }
    }
}

/// Starts the rescue phase: kills the NPC (hit points 0, mode 12 in place).
fn start_rescue<H: AiHost>(h: &mut H, m: &mut AiMonster, start: B) {
    let me = m.id as i32;
    h.call(start, &[me]);
    h.call(B::StatListSetUnitStat, &[me, UNITSTAT_HITPOINTS, 0, 0]);
    let (x, y) = h.position(m.id);
    command_skill_at_position(h, m, mode::DEAD, x, y);
}

/// Initialize the quest NPC's rescue phase.
fn quest_npc_initialize_phase<H: AiHost>(h: &mut H, m: &mut AiMonster) -> bool {
    let phase = create_cmd_if_not_exists(h, m, CMD_QUEST_PHASE);
    if phase[1] != 0 || phase[2] != 0 {
        return false;
    }
    let (x, y) = h.position(m.id);
    set_cmd(h, m, CMD_QUEST_PHASE, &[(1, x.wrapping_add(3)), (2, y.wrapping_add(3))]);
    let quest = rescue_quest(m);
    if h.call(quest.store_position, &[m.id as i32]) == 0 {
        start_rescue(h, m, quest.start);
    }
    set_cmd(h, m, CMD_QUEST_PHASE, &[(3, 1), (4, 0)]);
    plan_next_ai_move(h, m, 1);
    true
}

/// Manage the rescue phase and dialogue for Cain or Anya.
fn npc_out_of_town<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let anya = m.class_id == CLASS_ANYA;
    if quest_npc_initialize_phase(h, m) {
        return;
    }
    if anya {
        h.call(B::Quest33OnNpcNotifyPlayers, &[]);
    }
    if has_ai_sub(h, m) {
        plan_next_ai_move(h, m, 0x28);
        return;
    }
    let has_phase = h.find_ai_cmd(m.id, CMD_QUEST_PHASE).is_some();
    if m.mode == mode::DEAD {
        return;
    }
    player_npc_interaction(h, m);
    if !has_phase {
        quest_npc_initialize_phase(h, m);
        plan_next_ai_move(h, m, 0x28);
        return;
    }
    let phase = h.find_ai_cmd(m.id, CMD_QUEST_PHASE).unwrap_or([CMD_QUEST_PHASE, 0, 0, 0, 0]);
    let quest = rescue_quest(m);
    if phase[3] >= 2 {
        let step = phase[3].wrapping_add(1);
        set_cmd(h, m, CMD_QUEST_PHASE, &[(3, step)]);
        let (found, xy) = h.quest_out(quest.get_position, &[m.id as i32]);
        if found != 0 {
            if step < 8 && distance_to_coords(h, m.id, xy[0], xy[1]) as u32 > 0 {
                walk_to_coords(h, m, xy[0], xy[1]);
                return;
            }
            start_rescue(h, m, quest.start);
            return;
        }
    } else {
        let dist = distance_to_coords(h, m.id, phase[1], phase[2]);
        if dist > 1 && phase[4] <= 5 {
            set_cmd(h, m, CMD_QUEST_PHASE, &[(4, phase[4].wrapping_add(1))]);
            if anya && h.call(B::Quest33IsFrozenAnyaAlive, &[]) != 0 {
                plan_next_ai_move(h, m, 0x14);
                set_cmd(h, m, CMD_QUEST_PHASE, &[(4, 0)]);
                return;
            }
            walk_to_coords(h, m, phase[1], phase[2]);
            return;
        }
        if phase[3] == 1 {
            if h.call(quest.spawn, &[m.id as i32]) == 0 {
                set_cmd(h, m, CMD_QUEST_PHASE, &[(3, 1), (4, 1)]);
                plan_next_ai_move(h, m, 0x14);
                return;
            }
            set_cmd(h, m, CMD_QUEST_PHASE, &[(3, 2)]);
        }
    }
    plan_next_ai_move(h, m, 0x14);
}

/// Wait for secondary AI or react to nearby players and targets.
fn navi<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    if has_ai_sub(h, m) {
        plan_next_ai_move(h, m, 10);
        return;
    }
    let (near, close) = find_nearest_unit(h, m);
    if let Some(player) = near
        && h.unit_type(player) == UNIT_PLAYER
        && h.call(B::GetPlayerTradeTickOrBusy, &[player as i32]) == 0
        && m.seed.draw_below(3) != 0
        && close
    {
        if m.ai.arg1 == 0 {
            m.ai.arg1 = 0x3C;
            h.call(B::SetupUpdateEventAttachEventSound, &[m.id as i32, SOUND_NPC_GREETING, player as i32]);
        } else {
            if m.ai.arg1 < 0 {
                m.ai.arg1 = 0;
            }
            if m.ai.arg1 > 0 {
                m.ai.arg1 -= 1;
            }
        }
        plan_next_ai_move(h, m, 0x14);
        return;
    }
    let (enemy, dist, _) = find_target_and_distance(h, m, true);
    if let Some(enemy) = enemy
        && dist < 0x19
    {
        change_mode_and_target(h, m, mode::ATTACK1, Some(enemy));
        return;
    }
    plan_next_ai_move(h, m, 0x32);
}

/// Restore the barbarian's target table entry before attacking or moving.
fn npc_barb<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let d = h.difficulty();
    if h.node_table_index(m.id) == NODE_TABLE_PENDING {
        h.call(B::AddNodeToTable, &[m.id as i32, 0, 8]);
    }
    if let Some(target) = p.target {
        if p.engaged {
            change_mode_and_target(h, m, mode::ATTACK1, Some(target));
            restart_ai_think(h, m, m.stats.aip(0, d));
            return;
        }
        if p.distance < m.stats.aip(2, d) && ((m.seed.draw() % 100) as i32) < m.stats.aip(1, d) {
            set_path_overrides(h, m, 0, 100, 0);
            command_run_to_unit_direct(h, m, Some(target));
            return;
        }
    }
    // Each walk draws once per axis.
    let (x, y) = h.position(m.id);
    let off = |r: u32| (r % 20) as i32;
    let rx = m.seed.draw();
    let ry = m.seed.draw();
    if command_walk_to_coords(h, m, off(rx) - 0x28 + x, off(ry) - 10 + y) != 0 {
        return;
    }
    let first = m.seed.draw();
    let rx = m.seed.draw();
    let ry = m.seed.draw();
    let side = if first & 1 != 0 { -0x1E } else { 0x1E };
    if command_walk_to_coords(h, m, off(rx) - 10 + x, side + off(ry) - 10 + y) != 0 {
        return;
    }
    let rx = m.seed.draw();
    let ry = m.seed.draw();
    if command_walk_to_coords(h, m, off(rx) - 10 + x, -side + off(ry) - 10 + y) != 0 {
        return;
    }
    plan_next_ai_move(h, m, 0xF);
}

/// Find the barricade portal and guide the rescued unit toward it.
fn wussie<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let me = m.id as i32;
    let (found, out) = h.quest_out(B::Quest32FindBarricadePortal, &[me]);
    if found != 0 {
        // A null portal skips both the walk and the despawn.
        if let Some(portal) = unit_at(out[0]) {
            if h.call(B::Quest32CheckWussieBarricade, &[me]) == 0 {
                let (px, py) = h.position(portal);
                if distance_to_coords(h, m.id, px, py) as u32 >= 4 {
                    if m.seed.draw() % 100 < 0x46 {
                        command_walk_to_unit(h, m, Some(portal), 7);
                        return;
                    }
                    if m.seed.draw_below(100) < 10 {
                        walk_random_offset(h, m, 4);
                        return;
                    }
                    plan_next_ai_move(h, m, 10);
                    return;
                }
            }
            h.call(B::Quest32IncrementWussieKillCount, &[me]);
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
        plan_next_ai_move(h, m, 0x19);
        return;
    }
    let (near, _) = find_nearest_unit(h, m);
    if let Some(player) = near
        && h.unit_type(player) == UNIT_PLAYER
    {
        let pl = player as i32;
        if h.call(B::Quest32CheckNearbyPrisoners, &[pl, me]) != 0 {
            h.call(B::Quest32OnBarricadeDestroyed, &[pl, me]);
            if h.node_table_index(m.id) == NODE_TABLE_PENDING {
                h.call(B::AddNodeToTable, &[me, 0, 8]);
                plan_next_ai_move(h, m, 0x19);
                return;
            }
        } else {
            h.call(B::Quest32OnWussieAllPrisonersFreed, &[pl, me]);
            if m.seed.draw_below(1000) < 100 {
                let guid = h.unit_guid(m.id) as i32;
                h.call(B::NETD2GSSERVERSend0x8ANpcWantsInteract, &[pl, 0x8A, UNIT_MONSTER as i32, guid]);
            }
        }
    }
    plan_next_ai_move(h, m, 0x19);
}
