//! Uber Tristram bosses count nearby monsters before summoning. The presence of another boss
//! changes the caps. Mephisto summons undead, Diablo opens demon holes and Baal summons Specters or
//! Dark Lords.

use super::ai::{AiHost, AiMonster, AiParam, Think, UNIT_MONSTER, UnitId, collision_distance, get_distance, mode};
use super::ai_act3::mephisto;
use super::ai_act4::uber_diablo_think;
use super::ai_baal::{anchor_or_create, evaluate_combat_action, execute_action, select_target_baal};
use super::ai_move::{cast_skill, restart_ai_think};
use super::ai_scan::{FAR, Scan, room_arg, unit_at};
use super::boundary::B;

/// Handlers available for dispatch in this module.
pub(super) const NAMES: &[&str] = &["ThinkUberMephisto", "ThinkUberDiablo", "ThinkUberBaal"];

pub(super) fn think<H: AiHost>(name: &str) -> Option<Think<H>> {
    Some(match name {
        "ThinkUberMephisto" => uber_mephisto::<H>,
        "ThinkUberDiablo" => uber_diablo::<H>,
        "ThinkUberBaal" => uber_baal::<H>,
        _ => return None,
    })
}

const UNITFLAG_NOXP: u32 = 0x0400_0000;
pub(super) const STATE_UBERMINION: i32 = 184;

/// Undead choices in Skill1 mode. Repeated entries increase selection weight.
pub(super) const UBER_MEPHISTO_MINIONS: [i32; 8] = [0x2D5, 0x2D5, 0x2D6, 0x2D6, 0x2D7, 0x2D8, 0x2D9, 0x2DA];
/// Demon holes spawn Pit Lords.
pub(super) const CLASS_DEMON_HOLE: i32 = 0x2C7;
/// Baal's summon classes and modes. The seed's low bit selects between the first two.
pub(super) const UBER_BAAL_MINIONS: [(i32, u32); 3] = [(0x2DC, mode::NEUTRAL), (0x2DB, 7), (0x2DD, mode::SKILL1)];

/// The three Tristram bosses in the order of their census buckets.
const TRISTRAM_BOSSES: [i32; 3] = [0x2C0, 0x2C1, 0x2C5];
/// Monster count buckets by class.
pub(super) const BUCKET_OTHER: usize = 4;
pub(super) const BUCKET_DEMON_HOLE: usize = 5;
pub(super) const BUCKET_BAAL_MINION: usize = 6;
pub(super) const BUCKET_PIT_LORD: usize = 7;
/// The census word holding the range.
const CENSUS_RANGE_WORD: usize = 3;

/// Player class weights, roll modulus and collision distance limit for summon placement.
const MINION_SPOT_WEIGHTS: [i32; 7] = [35, 40, 30, 20, 0, 25, 10];
const MINION_SPOT_ROLL: u32 = 20;
const MINION_SPOT_RANGE: u32 = 1020;

/// Uber Mephisto: one minion while fewer other monsters than this are counted (neither other
/// boss near, one near).
pub(super) const UBER_MEPHISTO_CAPS: [i32; 2] = [30, 15];
/// Uber Diablo, neither other boss near: the roll, the hole cap and the Pit Lord cap.
pub(super) const UBER_DIABLO_ALONE: (u32, i32, i32) = (33, 2, 10);
/// Uber Diablo, another boss near: the roll, the hole cap (no hole open) and the Pit Lord cap.
pub(super) const UBER_DIABLO_NEAR: (u32, i32, i32) = (15, 1, 4);
/// Uber Baal: the roll and the cap of his Specters, Dark Lords and Burning Souls (neither other
/// boss near, one near).
pub(super) const UBER_BAAL_ALONE: (u32, i32) = (45, 15);
pub(super) const UBER_BAAL_NEAR: (u32, i32) = (30, 7);
/// Uber Baal's Chilling Armor and teleport: MonStats skill slots 8 and 5.
const UBER_BAAL_ARMOR_SLOT: usize = 7;
const UBER_BAAL_TELEPORT_SLOT: usize = 4;
/// The collision mask of a wall between Uber Baal and his target.
const SIGHT_OR_BARRIER: u32 = 6;

/// Draw once for the class and spawn within a radius of four around `at` or the boss. The minion
/// carries the uber state and grants no experience.
pub(super) fn uber_boss_spawn_minion<H: AiHost>(h: &mut H, m: &mut AiMonster, at: Option<UnitId>) -> Option<UnitId> {
    let index = (m.seed.draw() & 7) as usize;
    let anchor = at.unwrap_or(m.id);
    let spawned = h.call(B::SpawnMonsterAtUnit, &[anchor as i32, UBER_MEPHISTO_MINIONS[index], mode::SKILL1 as i32, 4, 0]);
    let minion = unit_at(spawned)?;
    mark_uber_minion(h, minion);
    Some(minion)
}

/// Open a demon hole around the unit with radius 4 and flags 0x40. Skip if no unit was selected.
pub(super) fn spawn_specific_minions<H: AiHost>(h: &mut H, at: Option<UnitId>) -> Option<UnitId> {
    let at = at?;
    unit_at(h.call(B::SpawnMonsterAtUnit, &[at as i32, CLASS_DEMON_HOLE, mode::NEUTRAL as i32, 4, 0x40]))
}

/// Draw once for a Specter or Dark Lord and find a free size-2 cell in Baal's room with mask 0x100.
/// The minion carries the uber state and grants no experience.
pub(super) fn baal_spawn_minion<H: AiHost>(h: &mut H, m: &mut AiMonster) -> Option<UnitId> {
    let (x, y) = h.position(m.id);
    let bit = (m.seed.draw() & 1) as usize;
    let room = room_arg(h, m.id);
    let (found, x, y) = h.free_coordinates(room, x, y, 2, 0x100, 0)?;
    let (class, spawn_mode) = UBER_BAAL_MINIONS[bit];
    let spawned = h.call(B::SpawnMonsterAtRoomPos, &[found, x, y, class, spawn_mode as i32, -1, 0]);
    let minion = unit_at(spawned)?;
    mark_uber_minion(h, minion);
    Some(minion)
}

fn mark_uber_minion<H: AiHost>(h: &mut H, minion: UnitId) {
    let flags = h.unit_flags(minion) | UNITFLAG_NOXP;
    h.set_unit_flags(minion, flags);
    if h.state_unclaimed(STATE_UBERMINION as u32) {
        h.call(B::SetState, &[minion as i32, STATE_UBERMINION, 1]);
    }
}

/// Check the head of each of eight player lists. Each nearby living player on the boss's level
/// consumes one draw. The last to pass the class weight roll wins.
pub(super) fn find_random_target_player<H: AiHost>(h: &mut H, m: &mut AiMonster) -> Option<UnitId> {
    let (x, y) = h.position(m.id);
    let level = h.room(m.id).map(|r| h.room_level(r));
    let mut found = None;
    for table in 0..8 {
        let Some(&player) = h.unit_node_chain(table).first() else { continue };
        if h.room(player).map(|r| h.room_level(r)) != level || h.is_dead(player) {
            continue;
        }
        if collision_distance(h, player, x, y) >= MINION_SPOT_RANGE {
            continue;
        }
        let weight = usize::try_from(h.unit_class(player)).ok().and_then(|c| MINION_SPOT_WEIGHTS.get(c)).copied().unwrap_or(0);
        let roll = m.seed.draw() % MINION_SPOT_ROLL;
        if weight + roll as i32 > -1 {
            found = Some(player);
        }
    }
    found
}

/// Count living monsters within `w[3]`. Slots 0-2 count the bosses, 5 counts holes, 7 counts Pit
/// Lords, 6 counts Dark Lords, Specters and Burning Souls, and 4 counts the rest.
pub(super) fn count_nearby_minions_by_class<H: AiHost>(h: &mut H, m: &mut AiMonster, other: UnitId, w: &mut Scan) -> Option<UnitId> {
    if h.unit_type(other) != UNIT_MONSTER || h.call(B::CheckForModeZeroDeath, &[other as i32]) != 0 {
        return None;
    }
    if get_distance(h, m.id, other) > w[CENSUS_RANGE_WORD] {
        return None;
    }
    let bucket = match h.unit_class(other) {
        0x2C0 => 0,
        0x2C1 => 1,
        0x2C5 => 2,
        0x2C7 => BUCKET_DEMON_HOLE,
        0x2C8 => BUCKET_PIT_LORD,
        0x2DB..=0x2DD => BUCKET_BAAL_MINION,
        _ => BUCKET_OTHER,
    };
    w[bucket] = w[bucket].wrapping_add(1);
    None
}

/// The census of every monster in the rooms near `centre` (its room among them), whatever the
/// distance.
pub(super) fn census_around<H: AiHost>(h: &mut H, m: &mut AiMonster, centre: UnitId) -> Scan {
    let mut w: Scan = [0; 10];
    w[CENSUS_RANGE_WORD] = FAR;
    let Some(room) = h.room(centre) else { return w };
    for near in h.adjacent_rooms(room) {
        for unit in h.room_units(near) {
            count_nearby_minions_by_class(h, m, unit, &mut w);
        }
    }
    w
}

/// The census a boss decides on, around `target` (the boss without one), and whether one of the
/// two other Tristram bosses is near: when that census saw neither, a second one around the boss
/// looks for them.
pub(super) fn census<H: AiHost>(h: &mut H, m: &mut AiMonster, target: Option<UnitId>) -> (Scan, bool) {
    let own = TRISTRAM_BOSSES.iter().position(|&c| c == m.class_id);
    let other_boss = |w: &Scan| (0..TRISTRAM_BOSSES.len()).any(|b| Some(b) != own && w[b] > 0);
    let w = census_around(h, m, target.unwrap_or(m.id));
    if other_boss(&w) {
        return (w, true);
    }
    let around_me = census_around(h, m, m.id);
    (w, other_boss(&around_me))
}

/// One seed step on the boss below `chance` percent.
fn roll(m: &mut AiMonster, chance: u32) -> bool {
    m.seed.draw() % 100 < chance
}

/// Summon one minion under the cap, then run Mephisto's usual decision.
fn uber_mephisto<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let (w, near) = census(h, m, p.target);
    if w[BUCKET_OTHER] < UBER_MEPHISTO_CAPS[usize::from(near)] {
        let at = find_random_target_player(h, m);
        uber_boss_spawn_minion(h, m, at);
    }
    mephisto(h, m, p);
}

/// Roll for a demon hole under both caps, then run Uber Diablo's combat decision including the
/// eighth skill recast.
fn uber_diablo<H: AiHost>(h: &mut H, m: &mut AiMonster, p: &AiParam) {
    let (w, near) = census(h, m, p.target);
    let under = |(_, holes, pit_lords): (u32, i32, i32)| w[BUCKET_DEMON_HOLE] < holes && w[BUCKET_PIT_LORD] < pit_lords;
    let open = if near {
        under(UBER_DIABLO_NEAR) && roll(m, UBER_DIABLO_NEAR.0)
    } else {
        roll(m, UBER_DIABLO_ALONE.0) && under(UBER_DIABLO_ALONE)
    };
    if open {
        let at = find_random_target_player(h, m);
        spawn_specific_minions(h, at);
    }
    uber_diablo_think(h, m, p);
}

/// Pick a target, roll for a summon under the cap, maintain Chilling Armor and roll an action. Stop
/// without a target. Teleport through a blocking wall or execute the action.
fn uber_baal<H: AiHost>(h: &mut H, m: &mut AiMonster, _p: &AiParam) {
    let (target, best, count) = select_target_baal(h, m);
    let (w, near) = census(h, m, target);
    let spawn = if near {
        w[BUCKET_BAAL_MINION] < UBER_BAAL_NEAR.1 && roll(m, UBER_BAAL_NEAR.0)
    } else {
        roll(m, UBER_BAAL_ALONE.0) && w[BUCKET_BAAL_MINION] < UBER_BAAL_ALONE.1
    };
    if spawn {
        baal_spawn_minion(h, m);
    }
    let skill = i32::from(m.stats.skills[UBER_BAAL_ARMOR_SLOT]);
    if skill >= 0
        && let Some((state, _, _)) = h.skill_aura(skill)
        && state >= 0
        && h.call(B::UnitGetUnitState, &[m.id as i32, i32::from(state)]) == 0
    {
        let skill_mode = m.stats.sk_mode[UBER_BAAL_ARMOR_SLOT];
        if cast_skill(h, m, skill_mode, skill, None, 0, 0) {
            return;
        }
    }
    let anchor = anchor_or_create(h, m);
    let action = evaluate_combat_action(h, m, best, count, anchor, target);
    let Some(target_unit) = target else { return };
    let teleport = i32::from(m.stats.skills[UBER_BAAL_TELEPORT_SLOT]);
    if teleport >= 0 && h.collision_blocks(m.id, target_unit, SIGHT_OR_BARRIER) {
        let (tx, ty) = h.position(target_unit);
        let skill_mode = m.stats.sk_mode[UBER_BAAL_TELEPORT_SLOT];
        cast_skill(h, m, skill_mode, teleport, None, tx, ty);
        return;
    }
    execute_action(h, m, target, action, anchor);
    restart_ai_think(h, m, 0x19);
}
