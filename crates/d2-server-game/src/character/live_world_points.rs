//! Stat and skill allocation, respecs, gold drops, emotes, position sync and quest spawns.

use std::collections::BTreeSet;

use crate::egress::frame;
use d2_gs::{d2gs_messages::{ServerMessage, s2c}, movement::MoveCommand};

use super::{
    LiveWorld, PLAYER_UNIT_TYPE, RELOCATE_MASK, STAT_HITPOINTS, STAT_LEVEL,
    STAT_MAXHP, STAT_MAXMANA, STAT_MAXSTAMINA, STAT_NEWSKILLS, STAT_STATPTS, pmode,
};
use crate::{
    item::skill_select,
    monster::{
        ai::UnitId,
        live::{Area, SpawnSpec, combat::skill_cast},
    },
    npc::{CharStatsRow, SkillAllocRow, packets},
    path::{CollisionMap, DynamicPath, PathEnv, UnitKind},
    quest::{Target, UnitRef, a1q4, int, unit},
    world::{free_coords, portal, transition},
};

/// Base attribute and vital stat IDs.
const STAT_STRENGTH: u32 = 0;
const STAT_ENERGY: u32 = 1;
const STAT_DEXTERITY: u32 = 2;
const STAT_VITALITY: u32 = 3;
const STAT_MANA: u32 = 8;
const STAT_STAMINA: u32 = 10;

/// Attack skill ID returned in 0x21 after an invalid allocation.
const SKILL_ATTACK: u16 = 0;
/// Carried gold allowance per level.
const GOLD_PER_LEVEL: i32 = 10_000;
/// Maximum gold in one drop.
const MAX_DROP_GOLD: u32 = 2_000_000_000;
/// Sound for level-ups and Akara's respec.
const SOUND_RESPEC: u16 = 2;
/// States for uninterruptible actions and recent sync warps.
const STATE_UNINTERRUPTABLE: u32 = 54;
const STATE_SYNC_WARPED: u32 = 108;
/// Sync warps normally lock for five seconds. Five or more in 90 seconds trigger a variable delay.
const SYNC_WARP_DEFAULT_FRAMES: u32 = 0x7D;
const SYNC_WARP_WINDOW_MS: u32 = 90_000;
const SYNC_WARP_RATE_LIMIT: usize = 5;
const SYNC_WARP_TABLE: [(i32, u32); 3] = [(0x32, 0x5DC), (0x19, 0xBB8), (0x19, 0x1194)];
/// Collision mask, path type and distance limit for validating a sync warp.
const SYNC_WARP_COLLISION_MASK: u16 = 0x409;
const SYNC_WARP_PATH_TYPE: i32 = 0xF;
const SYNC_WARP_MAX_DIST: u8 = 0x4D;
/// Larzuk and Anya's town classes for the Harrogath quest markers.
const CLASS_LARZUK: i32 = 0x1FF;
const CLASS_ANYA_TOWN: i32 = 0x200;

/// Octagonal distance adds half the shorter axis to the longer one.
pub(crate) fn distance_to_xy(from: [i32; 2], to: [i32; 2]) -> i32 {
    let dx = to[0].wrapping_sub(from[0]).wrapping_abs().max(0);
    let dy = to[1].wrapping_sub(from[1]).wrapping_abs().max(0);
    if dx > dy {
        dy.wrapping_add(dx.wrapping_mul(2)) / 2
    } else {
        dx.wrapping_add(dy.wrapping_mul(2)) / 2
    }
}

/// Probe the requested point on the live path. Even a short route replaces the waypoints
/// and saved destination. Restoring a tracked unit leaves the computed endpoint in SP1.
fn validate_sync_warp_path(path: &mut DynamicPath, map: &mut CollisionMap, x: u16, y: u16) -> bool {
    let (mask, kind, max_dist) = (path.move_test_mask, path.path_type, path.dist_max);
    let (target, sp1) = (path.target_unit, path.target);
    path.move_test_mask = SYNC_WARP_COLLISION_MASK;
    path.set_path_type(SYNC_WARP_PATH_TYPE);
    path.overwrite_dist_and_max(SYNC_WARP_MAX_DIST);
    path.set_sp1(x, y);
    let points = path.calculate_path(
        &mut PathEnv { map, target: None, owner_collision_removable: true, can_be_in_town: true, seed: None },
        false,
    );
    path.move_test_mask = mask;
    path.set_path_type(kind);
    path.overwrite_dist_and_max(max_dist);
    if target.is_some() {
        path.set_target(target);
    } else {
        path.set_sp1(sp1[0], sp1[1]);
    }
    points > 0 && path.path_points[(points - 1) as usize] == [x, y]
}

/// Mana gained from energy in 8.8 fixed point. Multiply the class rate by points and 0x40 with
/// 32-bit wrapping.
pub(crate) fn energy_mana_delta(cs: &CharStatsRow, points: i32) -> i32 {
    u32::from(cs.mana_per_magic).wrapping_mul(points as u32).wrapping_mul(0x40) as i32
}

/// Life and stamina gained from vitality in 8.8 fixed point. Scale each class rate by points and
/// 0x40.
pub(crate) fn vitality_deltas(cs: &CharStatsRow, points: i32) -> (i32, i32) {
    let life = u32::from(cs.life_per_vitality).wrapping_mul(points as u32).wrapping_mul(0x40) as i32;
    let stamina = u32::from(cs.stamina_per_vitality).wrapping_mul(points as u32).wrapping_mul(0x40) as i32;
    (life, stamina)
}

/// Use the configured positive rank limit or default to 20.
pub(crate) fn skill_max_level(row: &SkillAllocRow) -> i32 {
    if row.maxlvl > 0 { i32::from(row.maxlvl) } else { 20 }
}

/// Weighted lockout duration for repeated sync warps.
pub(crate) fn sync_warp_penalty_frames(roll_mod_100: i32) -> u32 {
    let mut rem = roll_mod_100;
    for &(chance, frames) in &SYNC_WARP_TABLE {
        if rem < chance {
            return frames;
        }
        rem -= chance;
    }
    SYNC_WARP_DEFAULT_FRAMES
}

/// Recent sync warps for one client's rate limit.
#[derive(Clone, Debug, Default)]
pub(super) struct SyncWarpState {
    timestamps: Vec<Vec<u32>>,
}

impl SyncWarpState {
    fn record_and_check_exceeded(&mut self, index: usize, now_ms: u32) -> bool {
        if self.timestamps.len() <= index {
            self.timestamps.resize_with(index + 1, Vec::new);
        }
        let history = &mut self.timestamps[index];
        history.push(now_ms);
        history.retain(|&ts| now_ms.wrapping_sub(ts) <= SYNC_WARP_WINDOW_MS);
        history.len() >= SYNC_WARP_RATE_LIMIT
    }

    pub(super) fn clear_client(&mut self, index: usize) {
        if let Some(history) = self.timestamps.get_mut(index) {
            history.clear();
        }
    }
}

/// Outcome of checking skill allocation requirements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SkillCheck {
    Ok,
    /// An invalid skill ID triggers an Attack skill update (0x21).
    OutOfRange,
    /// Silently reject unavailable skills or unmet class, level, prerequisite or attribute
    /// requirements.
    Refused,
}

impl LiveWorld {
    /// Player `UnitId` in the area for `index`.
    pub(super) fn player_unit_id(&self, index: usize) -> Option<UnitId> {
        self.area.st.units.iter().find(|u| u.kind == u32::from(PLAYER_UNIT_TYPE) && u.client == Some(index)).map(|u| u.id)
    }

    /// `CharStatsRow` for `index`'s player class.
    fn player_char_stats(&self, index: usize) -> Option<CharStatsRow> {
        let class = usize::from(self.game.clients.get(index)?.class);
        self.npc.tables.as_ref()?.char_stats.get(class).copied()
    }

    /// A three-byte request encodes a stat ID below 16 and a repeat count minus one. Allocate up to
    /// 100 points to attributes 0 through 3, stopping when unspent points run out.
    pub(super) fn alloc_stat_point(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 3 {
            return;
        }
        let packed = u16::from_le_bytes([packet[1], packet[2]]);
        let stat_id = u32::from(packed & 0xFF);
        let remaining = u32::from(packed >> 8) + 1;
        if stat_id >= 0x10 || !(1..=100).contains(&remaining) {
            return;
        }
        let Some(unit_id) = self.player_unit_id(index) else { return };
        let Some(cs) = self.player_char_stats(index) else { return };
        let mut changed = BTreeSet::new();
        let mut linked = false;
        for _ in 0..remaining {
            let statpts = self.area.st.units[unit_id as usize].base_stats().get(&STAT_STATPTS).copied().unwrap_or(0);
            if statpts <= 0 {
                break;
            }
            match stat_id {
                STAT_STRENGTH => {
                    self.add_base_stat(unit_id, STAT_STATPTS, -1);
                    self.add_base_stat(unit_id, STAT_STRENGTH, 1);
                    changed.insert(STAT_STRENGTH);
                    changed.insert(STAT_STATPTS);
                    linked = true;
                }
                STAT_ENERGY => {
                    self.add_energy_points(unit_id, &cs, 1, &mut changed);
                }
                STAT_DEXTERITY => {
                    self.add_base_stat(unit_id, STAT_STATPTS, -1);
                    self.add_base_stat(unit_id, STAT_DEXTERITY, 1);
                    changed.insert(STAT_DEXTERITY);
                    changed.insert(STAT_STATPTS);
                    linked = true;
                }
                STAT_VITALITY => {
                    self.add_vitality_points(unit_id, &cs, 1, &mut changed);
                }
                _ => break,
            }
        }
        if !changed.is_empty() {
            if linked {
                frame::link_unit(&mut self.game, index);
            }
            self.sync_player_stats_after_change(index, unit_id, &changed);
        }
    }

    /// An obelisk consumes the item before rolling its effect. Each group of three
    /// subtypes shares a stat, and even a guaranteed refill advances the player seed.
    pub(super) fn apply_obelisk_effect(&mut self, index: usize, class_id: i32) -> bool {
        let Some(loot) = self.area.st.loot.as_ref() else { return false };
        let tables = &loot.data.tables;
        if tables.is_native() {
            // Native item tables keep their existing acceptance without a legacy bonus.
            return true;
        }
        let Some(item) = tables.item(class_id) else { return false };
        let subtype = item.obelisk_subtype();
        let tier = usize::from(subtype % 3);
        let (stat, chance) = match subtype {
            0..=2 => (STAT_MAXMANA, 100),
            3..=5 => (STAT_ENERGY, [5, 10, 15][tier]),
            6..=8 => (STAT_DEXTERITY, [5, 10, 15][tier]),
            9..=11 => (STAT_VITALITY, [5, 10, 15][tier]),
            12..=14 => (STAT_STRENGTH, [5, 10, 15][tier]),
            15..=17 => (STAT_MAXHP, 100),
            18..=20 => (STAT_NEWSKILLS, [3, 6, 10][tier]),
            _ => return false,
        };
        let Some(id) = self.player_unit_id(index) else { return false };
        let unit = &mut self.area.st.units[id as usize];
        if unit.seed.draw_below(100) >= chance {
            return false;
        }
        if matches!(stat, STAT_MAXMANA | STAT_MAXHP) {
            let current = if stat == STAT_MAXMANA { STAT_MANA } else { STAT_HITPOINTS };
            let old_max = unit.stat(stat);
            let value = old_max.wrapping_add([1, 1, 2][tier] << 8);
            unit.set(current, value);
            unit.set(stat, value);
            unit.rescale_resource(current, stat, old_max);
        } else {
            self.add_base_stat(id, stat, 1);
        }
        self.sync_player_stats_after_change(index, id, &BTreeSet::from([stat]));
        true
    }

    /// Add the delta to the unit's base stat.
    fn add_base_stat(&mut self, unit_id: UnitId, stat: u32, delta: i32) {
        let u = &mut self.area.st.units[unit_id as usize];
        let base = u.base_stats().get(&stat).copied().unwrap_or(0);
        u.set(stat, base.wrapping_add(delta));
    }

    /// Apply the maximum's change immediately. Positive energy grants mana before
    /// this step, while vitality grants life and stamina after each maximum changes.
    fn change_resource_maximum(&mut self, unit_id: UnitId, current: u32, maximum: u32, delta: i32) {
        let old_max = self.area.st.units[unit_id as usize].stat(maximum);
        self.add_base_stat(unit_id, maximum, delta);
        self.area.st.units[unit_id as usize].rescale_resource(current, maximum, old_max);
    }

    /// Apply mana gains from energy.
    fn add_energy_points(&mut self, unit_id: UnitId, cs: &CharStatsRow, points: i32, changed: &mut BTreeSet<u32>) {
        if points == 0 {
            return;
        }
        let delta = energy_mana_delta(cs, points);
        self.add_base_stat(unit_id, STAT_STATPTS, points.wrapping_neg());
        self.add_base_stat(unit_id, STAT_ENERGY, points);
        if points > 0 {
            self.add_base_stat(unit_id, STAT_MANA, delta);
        }
        self.change_resource_maximum(unit_id, STAT_MANA, STAT_MAXMANA, delta);
        let u = &mut self.area.st.units[unit_id as usize];
        let max_mana = u.stat(STAT_MAXMANA);
        let cur_mana = u.stat(STAT_MANA);
        if cur_mana > max_mana {
            let bonus = cur_mana.wrapping_sub(u.base_stats().get(&STAT_MANA).copied().unwrap_or(0));
            u.set(STAT_MANA, max_mana.wrapping_sub(bonus));
        }
        changed.extend([STAT_ENERGY, STAT_STATPTS, STAT_MAXMANA]);
    }

    /// Apply life and stamina gains from vitality.
    fn add_vitality_points(&mut self, unit_id: UnitId, cs: &CharStatsRow, points: i32, changed: &mut BTreeSet<u32>) {
        if points == 0 {
            return;
        }
        let (life_delta, stam_delta) = vitality_deltas(cs, points);
        self.add_base_stat(unit_id, STAT_STATPTS, points.wrapping_neg());
        self.add_base_stat(unit_id, STAT_VITALITY, points);
        self.change_resource_maximum(unit_id, STAT_HITPOINTS, STAT_MAXHP, life_delta);
        if points > 0 {
            self.add_base_stat(unit_id, STAT_HITPOINTS, life_delta);
        }
        {
            let u = &mut self.area.st.units[unit_id as usize];
            let max_hp = u.stat(STAT_MAXHP);
            let cur_hp = u.stat(STAT_HITPOINTS);
            if cur_hp > max_hp {
                let bonus = cur_hp.wrapping_sub(u.base_stats().get(&STAT_HITPOINTS).copied().unwrap_or(0));
                u.set(STAT_HITPOINTS, max_hp.wrapping_sub(bonus));
            }
        }
        self.change_resource_maximum(unit_id, STAT_STAMINA, STAT_MAXSTAMINA, stam_delta);
        if points > 0 {
            self.add_base_stat(unit_id, STAT_STAMINA, stam_delta);
        }
        {
            let u = &mut self.area.st.units[unit_id as usize];
            let max_stam = u.stat(STAT_MAXSTAMINA);
            let cur_stam = u.stat(STAT_STAMINA);
            if cur_stam > max_stam {
                let bonus = cur_stam.wrapping_sub(u.base_stats().get(&STAT_STAMINA).copied().unwrap_or(0));
                u.set(STAT_STAMINA, max_stam.wrapping_sub(bonus));
            }
        }
        changed.extend([STAT_VITALITY, STAT_STATPTS, STAT_MAXHP, STAT_MAXSTAMINA]);
    }

    /// Keep current life, mana and stamina in the vitals pass. Owner attributes report
    /// base values, while movement and vitals use totals including bonuses.
    fn sync_player_stats_after_change(&mut self, index: usize, unit_id: UnitId, changed: &BTreeSet<u32>) {
        if crate::item::stats::warlock_equipment(&self.area.st, unit_id) || crate::item::stats::native_assassin_claws(&self.area.st, unit_id) {
            self.area.with_ctx(|ctx| ctx.refresh_carried_equipment(unit_id));
        } else {
            let before = self.area.st.units[unit_id as usize].item_stats.clone();
            crate::item::stats::sync_player(&mut self.area.st, unit_id, index);
            self.area.with_game_ctx(Some(&mut self.game), |ctx| ctx.sync_item_auras(unit_id, &before));
        }
        let u = &mut self.area.st.units[unit_id as usize];
        let base = |u: &crate::monster::live::Unit, id: u32| u.base_stats().get(&id).copied().unwrap_or(0);
        // A respec may lower maxima even after applying item bonuses.
        for (cur_id, max_id) in [(STAT_HITPOINTS, STAT_MAXHP), (STAT_MANA, STAT_MAXMANA), (STAT_STAMINA, STAT_MAXSTAMINA)] {
            let max_val = u.stat(max_id);
            let cur_val = u.stat(cur_id);
            if cur_val > max_val {
                let bonus = cur_val.wrapping_sub(base(u, cur_id));
                u.set(cur_id, max_val.wrapping_sub(bonus));
            }
        }
        let max_life = u.stat(STAT_MAXHP);
        let max_mana = u.stat(STAT_MAXMANA);
        let max_stamina = u.stat(STAT_MAXSTAMINA);
        u.synced_max_bonus = [
            max_life.wrapping_sub(base(u, STAT_MAXHP)),
            max_mana.wrapping_sub(base(u, STAT_MAXMANA)),
            max_stamina.wrapping_sub(base(u, STAT_MAXSTAMINA)),
        ];
        let hp = u.stat(STAT_HITPOINTS);
        let mana = u.stat(STAT_MANA);
        let stamina = u.stat(STAT_STAMINA);
        let strength = u.stat(STAT_STRENGTH);
        let dexterity = u.stat(STAT_DEXTERITY);
        if let Some(vitals) = self.game.clients[index].unit.as_mut() {
            vitals.hitpoints = hp;
            vitals.max_life = max_life;
            vitals.mana = mana;
            vitals.max_mana = max_mana;
            vitals.stamina = stamina;
            vitals.max_stamina = max_stamina;
        }
        if let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut) {
            slot.walker.strength = strength;
            slot.walker.dexterity = dexterity;
        }
        self.game.clients[index].changed_stats.extend(changed.iter().filter_map(|&id| {
            Some((u16::try_from(id).ok()?, base(u, id) as u32))
        }));
    }

    /// Check the requested skill's class, availability, attributes and rank limit. Require the
    /// listed level plus the current base rank and at least one base point in each prerequisite.
    /// Spend one point, refresh passives and pets and send the new rank (0x21).
    pub(super) fn alloc_skill_point(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 3 {
            return;
        }
        let skill_id = i32::from(u16::from_le_bytes([packet[1], packet[2]]));
        let Some(unit_id) = self.player_unit_id(index) else { return };
        let player_guid = self.game.clients[index].guid;
        let Some(tables) = self.npc.tables.clone() else { return };
        match self.check_if_can_be_skilled(unit_id, skill_id, &tables.skill_alloc) {
            SkillCheck::Ok => {}
            SkillCheck::OutOfRange => {
                let bonus = crate::item::skill_select::skill_bonus(&self.area.st, unit_id, i32::from(SKILL_ATTACK));
                let pkt = packets::set_skill_level(PLAYER_UNIT_TYPE, player_guid, SKILL_ATTACK, 1, bonus as u8, 0);
                self.game.clients[index].queue_packet(&pkt);
                return;
            }
            SkillCheck::Refused => return,
        }
        let row = tables.skill_alloc[skill_id as usize];
        let cur_base = self
            .area
            .st
            .combat
            .skill_levels
            .get(&unit_id)
            .and_then(|m| m.get(&skill_id))
            .copied()
            .unwrap_or(0);
        if cur_base >= skill_max_level(&row) {
            let bonus = crate::item::skill_select::skill_bonus(&self.area.st, unit_id, i32::from(SKILL_ATTACK));
            let pkt = packets::set_skill_level(PLAYER_UNIT_TYPE, player_guid, SKILL_ATTACK, 1, bonus as u8, 0);
            self.game.clients[index].queue_packet(&pkt);
            return;
        }
        // A skill point cost of -1 means one point per rank.
        let cost = 1i32;
        let available = self.area.st.units[unit_id as usize].base_stats().get(&STAT_NEWSKILLS).copied().unwrap_or(0);
        if available < cost {
            return;
        }
        let new_points = available.wrapping_sub(cost);
        self.area.st.units[unit_id as usize].set(STAT_NEWSKILLS, new_points);
        self.game.clients[index].changed_stats.push((STAT_NEWSKILLS as u16, new_points as u32));
        let new_level = cur_base.wrapping_add(1);
        self.area.st.combat.set_player_skill(unit_id, skill_id, new_level);
        if let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut) {
            slot.skills_dirty = true;
        }
        self.area.update_passives_and_pets(unit_id);
        let bonus = crate::item::skill_select::skill_bonus(&self.area.st, unit_id, skill_id);
        let pkt = packets::set_skill_level(PLAYER_UNIT_TYPE, player_guid, skill_id as u16, new_level as u8, bonus as u8, 0);
        self.game.clients[index].queue_packet(&pkt);
        if row.passivestate > 0 {
            let state = row.passivestate as u32;
            if self.area.st.rules.states.valid(state) {
                let rules = self.area.st.rules.states.clone();
                self.area.st.units[unit_id as usize].states.set(&rules, state, true);
            }
            let mut unported = Vec::new();
            skill_cast::update_passive_skill_stats(&mut self.area.st, unit_id, skill_id, &mut unported);
            frame::link_unit(&mut self.game, index);
        }
        self.area.update_passives_and_pets(unit_id);
        if skill_id == crate::monster::live::combat::skill_hex::LEVITATE && crate::item::stats::warlock_equipment(&self.area.st, unit_id) {
            self.area.with_ctx(|ctx| ctx.refresh_carried_equipment(unit_id));
        }
    }

    /// Check class, availability, level, prerequisites and attributes.
    fn check_if_can_be_skilled(&self, unit_id: UnitId, skill_id: i32, skill_alloc: &[SkillAllocRow]) -> SkillCheck {
        let Some(&row) = usize::try_from(skill_id).ok().and_then(|i| skill_alloc.get(i)) else {
            return SkillCheck::OutOfRange;
        };
        let u = &self.area.st.units[unit_id as usize];
        if u.kind != u32::from(PLAYER_UNIT_TYPE) || i32::from(row.charclass) != u.class_id {
            return SkillCheck::Refused;
        }
        let learned = self.area.st.combat.skill_levels.get(&unit_id);
        let base_of = |id: i32| learned.and_then(|m| m.get(&id)).copied().unwrap_or(0);
        let unit_level = u.stat(STAT_LEVEL);
        let req_level = i32::from(row.reqlevel).wrapping_add(base_of(skill_id));
        if req_level > unit_level {
            return SkillCheck::Refused;
        }
        for req in row.reqskill {
            if req < 0 {
                continue;
            }
            let req_id = i32::from(req);
            if (req_id as usize) >= skill_alloc.len() || base_of(req_id) <= 0 {
                return SkillCheck::Refused;
            }
        }
        if !row.in_game {
            return SkillCheck::Refused;
        }
        if i32::from(row.reqstr) > u.stat(STAT_STRENGTH)
            || i32::from(row.reqdex) > u.stat(STAT_DEXTERITY)
            || i32::from(row.reqint) > u.stat(STAT_ENERGY)
            || i32::from(row.reqvit) > u.stat(STAT_VITALITY)
        {
            return SkillCheck::Refused;
        }
        SkillCheck::Ok
    }

    /// Reset skills and attributes, then play sound 2 for the owner. The caller consumes Akara's
    /// respec reward.
    pub(super) fn respec_player(&mut self, index: usize) {
        let Some(unit_id) = self.player_unit_id(index) else { return };
        let Some(tables) = self.npc.tables.clone() else { return };
        let Some(cs) = self.player_char_stats(index) else { return };
        let player_guid = self.game.clients[index].guid;
        let player_class = i32::from(self.game.clients[index].class);

        // 1. Clear all player-owned class skills. Equipment grants an entry even at zero
        // hard points, but only invested points are refunded.
        let update = |skill: i32, remove, bonus_level| {
            ServerMessage::ItemOskill(s2c::ItemOskill {
                unit_type: PLAYER_UNIT_TYPE,
                remove,
                unit_id: player_guid,
                skill: skill as u16,
                level: 0,
                bonus_level,
                pad_0b: 0,
            }).encode()
        };
        let grants: BTreeSet<_> = skill_select::granted_skills(&self.area.st, unit_id)
            .filter(|&id| tables.skill_alloc.get(id as usize).is_some_and(|row| i32::from(row.charclass) == player_class))
            .collect();
        let mut refunded_skills = 0i32;
        let class_skills: Vec<(i32, SkillAllocRow)> = tables
            .skill_alloc
            .iter()
            .enumerate()
            .filter(|(_, r)| i32::from(r.charclass) == player_class)
            .map(|(id, &r)| (id as i32, r))
            .collect();
        for (skill_id, row) in class_skills {
            let level = self
                .area
                .st
                .combat
                .skill_levels
                .get(&unit_id)
                .and_then(|m| m.get(&skill_id))
                .copied()
                .unwrap_or(0);
            if level > 0 || grants.contains(&skill_id) {
                refunded_skills = refunded_skills.wrapping_add(level);
                if let Some(m) = self.area.st.combat.skill_levels.get_mut(&unit_id) {
                    m.remove(&skill_id);
                }
                skill_select::clear_class_skill(&mut self.area.st, unit_id, index, skill_id);
                if row.passivestate > 0 {
                    let mut unported = Vec::new();
                    skill_cast::update_passive_skill_stats(&mut self.area.st, unit_id, skill_id, &mut unported);
                    let state = row.passivestate as u32;
                    if self.area.st.rules.states.valid(state) {
                        let rules = self.area.st.rules.states.clone();
                        self.area.st.units[unit_id as usize].states.set(&rules, state, false);
                    }
                }
                self.area.update_passives_and_pets(unit_id);
                self.game.clients[index].queue_packet(&update(skill_id, 1, 0));
            }
        }
        if refunded_skills != 0 {
            self.add_base_stat(unit_id, STAT_NEWSKILLS, refunded_skills);
            let total = self.area.st.units[unit_id as usize].stat(STAT_NEWSKILLS);
            self.game.clients[index].changed_stats.push((STAT_NEWSKILLS as u16, total as u32));
        }
        // Equipment restores class skill entries without reselecting them. Charged skills
        // have separate owners and retain their hand selections across the equipment pass.
        crate::item::stats::sync_player(&mut self.area.st, unit_id, index);
        for (skill, bonus) in skill_select::respec_grant_updates(&self.area.st, unit_id, &grants) {
            self.game.clients[index].queue_packet(&update(skill, 0, bonus as u8));
        }
        for skill in grants {
            skill_cast::update_passive_skill_stats(&mut self.area.st, unit_id, skill, &mut Vec::new());
        }
        let mut skill_packets = Vec::new();
        let detached = crate::item::skill_use::restore_respec_charges(&mut self.area.st, unit_id, &mut skill_packets);
        crate::item::skill_use::validate_weapon_skills(&mut self.area.st, unit_id, &mut skill_packets);
        if detached && skill_select::apply_selection(&mut self.area.st, index)
            && let Some(vitals) = self.game.clients[index].unit.as_mut()
        {
            vitals.no_mana_regen = false;
        }
        for pkt in skill_packets {
            self.game.clients[index].queue_packet(&pkt);
        }
        // Check requirements while the old attributes still apply. Even unchanged gear
        // requests one inventory refresh for the owner and nearby players.
        self.area.with_ctx(|ctx| ctx.refresh_carried_equipment(unit_id));
        frame::link_unit(&mut self.game, index);

        // 2. Reset base attributes.
        let mut changed = BTreeSet::new();
        let base_of = |world: &LiveWorld, stat: u32| {
            world.area.st.units[unit_id as usize].base_stats().get(&stat).copied().unwrap_or(0)
        };
        let str_delta = i32::from(cs.str_base).wrapping_sub(base_of(self, STAT_STRENGTH));
        if str_delta != 0 {
            self.add_base_stat(unit_id, STAT_STATPTS, str_delta.wrapping_neg());
            self.add_base_stat(unit_id, STAT_STRENGTH, str_delta);
            changed.extend([STAT_STRENGTH, STAT_STATPTS]);
            frame::link_unit(&mut self.game, index);
        }
        let ene_delta = i32::from(cs.int_base).wrapping_sub(base_of(self, STAT_ENERGY));
        self.add_energy_points(unit_id, &cs, ene_delta, &mut changed);
        let dex_delta = i32::from(cs.dex_base).wrapping_sub(base_of(self, STAT_DEXTERITY));
        if dex_delta != 0 {
            self.add_base_stat(unit_id, STAT_STATPTS, dex_delta.wrapping_neg());
            self.add_base_stat(unit_id, STAT_DEXTERITY, dex_delta);
            changed.extend([STAT_DEXTERITY, STAT_STATPTS]);
            frame::link_unit(&mut self.game, index);
        }
        let vit_delta = i32::from(cs.vit_base).wrapping_sub(base_of(self, STAT_VITALITY));
        self.add_vitality_points(unit_id, &cs, vit_delta, &mut changed);

        if !changed.is_empty() {
            self.sync_player_stats_after_change(index, unit_id, &changed);
        }
        // 3. Play the respec sound for the owner.
        if let Some(slot) = self.slots.get_mut(index).and_then(Option::as_mut) {
            slot.skills_dirty = true;
        }
        self.area.attach_player_event_sound(&mut self.game, index, SOUND_RESPEC, true);
    }

    /// A nine-byte gold drop must name the player and fit both the carried balance and level cap.
    /// Refuse during player trades. Deduct each pile as it spawns.
    pub(super) fn drop_gold(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 9 {
            return;
        }
        let unit_guid = u32::from_le_bytes(packet[1..5].try_into().expect("checked length"));
        let gold_amount = u32::from_le_bytes(packet[5..9].try_into().expect("checked length"));
        let player_guid = self.game.clients[index].guid;
        if unit_guid != player_guid {
            return;
        }
        // Block drops during a trade with another player.
        let trading_player = self.area.st.loot.as_mut().is_some_and(|loot| {
            let inv = loot.inventory(index);
            (inv.interact.is_some() || inv.hand_item().is_some())
                && inv.interact.is_some_and(|(kind, _)| kind == PLAYER_UNIT_TYPE)
        });
        if trading_player {
            return;
        }
        let Some((_, picker)) = self.area.picker(&self.game, index) else { return };
        let Some(room) = picker.room else { return };
        let amount = gold_amount as i32;
        let limit = picker.level.wrapping_mul(GOLD_PER_LEVEL);
        let Some(loot) = self.area.st.loot.as_mut() else { return };
        let current = loot.inventory(index).gold;
        if amount < 0 || amount > current || amount > limit {
            return;
        }
        if amount == 0 {
            return;
        }
        let clamped = (amount as u32).min(MAX_DROP_GOLD) as i32;
        let first = loot.items.len();
        let piles = loot.spawn_gold_piles(&mut self.area.st.map, picker.pos, room, picker.expansion, clamped);
        loot.mark_treasure_since(first, crate::egress::frame::link_mark(&self.game));
        let inventory = loot.inventory(index);
        for pile in piles {
            inventory.gold = inventory.gold.wrapping_sub(pile);
        }
    }

    /// A three-byte emote request accepts IDs 0x19 through 0x20. A pending sound suppresses the
    /// emote. Otherwise the speaker and nearby players receive 0x2C.
    pub(super) fn play_emote(&mut self, index: usize, packet: &[u8]) {
        if packet.len() != 3 {
            return;
        }
        let emote_id = u16::from_le_bytes([packet[1], packet[2]]);
        if emote_id.wrapping_sub(0x19) > 7 {
            return;
        }
        if self.area.player_sound_pending(&self.game, index) {
            return;
        }
        self.area.attach_player_event_sound(&mut self.game, index, emote_id, false);
    }

    /// Position sync (0x5F) carries two 16-bit coordinates. Ignore busy or dead players and
    /// distances below five. At 15 through 45 subtiles without a cooldown, validate the route and
    /// warp or send the authoritative position on failure. Otherwise an untargeted player walks or
    /// runs toward the point.
    pub(super) fn sync_position(&mut self, index: usize, packet: &[u8]) {
        let Some(MoveCommand::UpdatePlayerPos(pos)) = MoveCommand::decode(packet) else { return };
        let (x, y) = (pos.x, pos.y);
        let Some(unit_id) = self.player_unit_id(index) else { return };
        let cur_mode = self.area.st.units[unit_id as usize].mode;
        if matches!(cur_mode, pmode::DEATH | pmode::DEAD) || self.area.st.combat.current_skill.contains_key(&unit_id) {
            return;
        }
        if !matches!(cur_mode, pmode::NEUTRAL | pmode::TOWN_NEUTRAL | pmode::WALK | pmode::TOWN_WALK | pmode::RUN) {
            return;
        }
        let Some(slot) = self.slots[index].as_ref() else { return };
        let path = &slot.walker.path;
        let cur_pos = path.subtile();
        let dist = distance_to_xy([i32::from(cur_pos[0]), i32::from(cur_pos[1])], [i32::from(x), i32::from(y)]);
        if dist < 5 {
            return;
        }
        let room = path.room;
        // A stopped walker can retain the route from an earlier approach. Only the
        // current movement's target can be restored or suppress a fallback walk.
        let target = path.target_unit.filter(|_| slot.walker.moving.is_some());
        let target = target.filter(|t| {
            let world = &self.act_slot(self.client_act(index)).world;
            !(t.kind == UnitKind::Player && t.id == self.game.clients[index].guid)
                && super::live_world_cmds::resolve_entity_target(world, &self.area, t.kind as u8, t.id).is_some()
        });
        let sync_warped = self.area.st.units[unit_id as usize].states.get(STATE_SYNC_WARPED);
        if !sync_warped && (15..=45).contains(&dist) {
            if !self.area.st.units[unit_id as usize].states.get(STATE_UNINTERRUPTABLE)
                && self.area.map().find_better_nearby_room(room, i32::from(x), i32::from(y)).is_some()
            {
                let walker = &mut self.slots[index].as_mut().expect("active slot").walker;
                if target.is_none() {
                    walker.target = None;
                    walker.entity_target = None;
                }
                let path = &mut walker.path;
                path.set_target(target);
                path.target = super::kept_sp1(&self.game, index, path);
                let reachable = validate_sync_warp_path(path, &mut self.area.st.map, x, y);
                super::mirror_walk_path(&mut self.area, &mut self.game, index, &walker.path);
                if reachable && self.relocate_and_apply_sync_warp(index, unit_id, x, y) {
                    return;
                }
            }
            // Correct the position with 0x15 without a fade.
            let guid = self.game.clients[index].guid;
            let [sx, sy] = cur_pos;
            let pkt = ServerMessage::Reassign(s2c::Reassign {
                unit_type: PLAYER_UNIT_TYPE,
                unit_id: guid,
                x: sx,
                y: sy,
                reassign: 0,
            })
            .encode();
            self.game.clients[index].queue_packet(&pkt);
            return;
        }
        if target.is_none() {
            let move_mode = if cur_mode == pmode::RUN { pmode::RUN } else { pmode::WALK };
            self.move_to(index, move_mode, [x, y]);
        }
    }

    /// Relocate without a fade, record the warp time and apply the temporary cooldown.
    fn relocate_and_apply_sync_warp(&mut self, index: usize, unit_id: UnitId, x: u16, y: u16) -> bool {
        let act = self.client_act(index);
        let mut target = [i32::from(x), i32::from(y)];
        let Some((dest_local, room_base)) = self
            .act_slot(act)
            .world
            .room_at(target)
            .map(|local| (local, self.act_slot(act).room_base))
        else {
            return false;
        };
        let dest_room = room_base + dest_local;
        let Some(free_room) = free_coords::with_neighbour_rooms(
            self.area.map_mut(),
            Some(dest_room),
            &mut target,
            portal::PLAYER_SIZE,
            RELOCATE_MASK,
            false,
        ) else {
            return false;
        };
        let Some(free_local) = self.act_slot(act).world.local_room(free_room) else { return false };
        let Some(slot) = self.slots[index].as_mut() else { return false };
        let old_room = slot.walker.path.room;
        if !slot.walker.path.move_unit_to_position(self.area.map_mut(), Some(free_room), target) {
            return false;
        }
        let new_room = slot.walker.path.room.unwrap_or(free_room);
        let [nx, ny] = slot.walker.path.subtile();
        if old_room != Some(new_room) {
            slot.walker.room_link = crate::unit_guids::next_room_link();
        }
        self.area.relocate_player_to_room(index, i32::from(nx), i32::from(ny), Some(new_room as u32));
        // Reveal the room and reassign the player without a fade.
        let reveal = transition::map_reveal(&self.act_slot(act).world, free_local);
        self.game.clients[index].queue_packet(&reveal);
        let guid = self.game.clients[index].guid;
        let reassign = ServerMessage::Reassign(s2c::Reassign {
            unit_type: PLAYER_UNIT_TYPE,
            unit_id: guid,
            x: nx,
            y: ny,
            reassign: 0,
        })
        .encode();
        let client = &mut self.game.clients[index];
        client.sync_reassign = Some(reassign);
        client.unit_room = Some(new_room as u32);
        if let Some(vitals) = client.unit.as_mut() {
            vitals.position = (u32::from(nx), u32::from(ny));
        }
        frame::link_unit(&mut self.game, index);
        if old_room != Some(new_room) {
            let players = super::players(&self.slots, &self.game, &self.area, &self.act_slot(act).world);
            let path = &mut self.slots[index].as_mut().expect("active slot").walker.path;
            transition::update_player_path_visibility(&mut self.game, Some(&self.area), &players, index, path);
        }
        self.area.record_player_relocation(index, (target[0], target[1]));
        let now_ms = self.game.frame.wrapping_mul(40);
        let delay = if self.sync_warp.record_and_check_exceeded(index, now_ms) {
            let roll = self.area.st.units[unit_id as usize].seed.draw_below(100) as i32;
            sync_warp_penalty_frames(roll)
        } else {
            SYNC_WARP_DEFAULT_FRAMES
        };
        self.area.add_player_timed_state(&mut self.game, index, STATE_SYNC_WARPED, delay, (u32::from(PLAYER_UNIT_TYPE), guid));
        true
    }

    /// Place a quest monster at or near the requested location and return its unit ID.
    pub(super) fn spawn_quest_monster(&mut self, class: i32, room: Option<u32>, x: i32, y: i32) -> Option<u32> {
        let act = room.and_then(|r| self.act_of_global_room(r as usize)).unwrap_or(0);
        let room = room.or_else(|| {
            let slot = self.act_slot(act);
            slot.world.room_at([x, y]).map(|r| slot.world.global_room(r) as u32)
        })?;
        if let Ok(Some(rules)) = self.act_slot_mut(act).world.rules_for_new_class(class) {
            self.area.add_class_if_missing(rules);
        }
        let mut pt = [x, y];
        let placed_room = free_coords::with_neighbour_rooms(
            self.area.map_mut(),
            Some(room as usize),
            &mut pt,
            2,
            0x3c01 | 0x100,
            false,
        )
        .map_or(room, |r| r as u32);
        let (guid, seed) = self.create_monster_unit();
        let player_count = self.slots.iter().flatten().count();
        self.area.add_spawns(
            &self.game,
            &[SpawnSpec { guid, x: pt[0], y: pt[1], seed, room: placed_room, class: Some(class), creation_level: None }],
            player_count,
        );
        if let Some(quests) = self.area.quests_mut() {
            if class == CLASS_LARZUK
                && let Some(index) = quests.find(int::SIEGE)
            {
                let data = &mut quests.list[index].sp.a5q1;
                data.larzuk_spawned = true;
                data.larzuk_guid = guid;
                data.map_ai.transfer(UnitRef { unit_type: unit::MONSTER, guid }, &mut quests.requests);
            } else if class == CLASS_ANYA_TOWN
                && let Some(index) = quests.find(int::PRISON_OF_ICE)
            {
                let data = &mut quests.list[index].sp.a5q3;
                data.town_anya_spawned = true;
                data.town_anya_guid = guid;
                data.map_ai.transfer(UnitRef { unit_type: unit::MONSTER, guid }, &mut quests.requests);
            }
        }
        Some(guid)
    }
}

/// Pass Cain's start position to the quest once the marker room in the Rogue Encampment populates.
pub(super) fn sync_cain_start(slot: &mut super::live_world_act::ActSlot, area: &mut Area) {
    use crate::preset_resources::act1_town::moor_border::room_population::TownCain;
    let placement = std::mem::take(&mut slot.world.population.quest_view.town_cain);
    let cain = match placement {
        TownCain::Placed(guid) => area.initialize_town_cain(guid),
        _ => None,
    };
    let Some((guid, _)) = slot.world.population.cain_start else { return };
    let Some(object) = slot.world.object(guid as u32) else { return };
    let Some(quests) = area.quests_mut() else { return };
    let Some(index) = quests.find(int::CAIN) else { return };
    let room = Some(slot.world.global_room(object.room) as u32);
    let [x, y] = object.position;
    let marker = Target { guid: object.guid, class: object.class, unit_type: unit::OBJECT, room, mode: object.mode, x, y };
    let data = &mut quests.list[index].sp.a1q4;
    if matches!(placement, TownCain::Placed(_) | TownCain::Blocked) {
        data.cain_spawn_object = Some(marker);
        if let Some(cain) = cain {
            data.record_town_cain(cain.guid);
        }
    } else if data.cain_spawn_object.is_none_or(|saved| saved.guid != object.guid) {
        a1q4::init_cain_start(quests, marker, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npc::{NpcTables, store};
    use crate::quest::{Quests, act1, qs, real};

    #[test]
    fn distance_to_xy_matches_d2common_octagonal() {
        assert_eq!(distance_to_xy([10, 10], [10, 10]), 0);
        assert_eq!(distance_to_xy([10, 10], [14, 10]), 4);
        assert_eq!(distance_to_xy([10, 10], [15, 10]), 5);
        assert_eq!(distance_to_xy([10, 10], [20, 20]), 15);
        assert_eq!(distance_to_xy([10, 10], [25, 10]), 15);
        assert_eq!(distance_to_xy([10, 10], [55, 10]), 45);
        assert_eq!(distance_to_xy([10, 10], [56, 10]), 46);
    }

    #[test]
    fn energy_and_vitality_deltas_use_wrapping_quarter_points() {
        let sorc = CharStatsRow {
            str_base: 10,
            dex_base: 25,
            int_base: 35,
            vit_base: 10,
            life_per_vitality: 8,
            stamina_per_vitality: 4,
            mana_per_magic: 8,
            mana_regen: 0,
        };
        assert_eq!(energy_mana_delta(&sorc, 1), 512);
        assert_eq!(energy_mana_delta(&sorc, -3), -1536);
        assert_eq!(vitality_deltas(&sorc, 2), (1024, 512));
        assert_eq!(vitality_deltas(&sorc, -2), (-1024, -512));
    }

    #[test]
    fn skill_max_level_defaults_to_20() {
        let mut row = SkillAllocRow::default();
        assert_eq!(skill_max_level(&row), 20);
        row.maxlvl = 1;
        assert_eq!(skill_max_level(&row), 1);
        row.maxlvl = 20;
        assert_eq!(skill_max_level(&row), 20);
    }

    #[test]
    fn sync_probe_keeps_the_partial_endpoint_and_restores_the_unit_and_search_settings() {
        use crate::path::{COLLIDE_WALL, RoomGrid, TargetRef};

        let mut map = CollisionMap::default();
        let room = Some(map.add_room(RoomGrid::new(60, 60, 100, 100, false)));
        let mut path = DynamicPath::new_player(100, 100, room, 2);
        path.set_sp1(100, 110);
        let target = TargetRef { kind: UnitKind::Monster, id: 33 };
        path.set_target(Some(target));
        let settings = (path.move_test_mask, path.path_type, path.dist_max, path.flags);
        map.add_width(room, 120, 100, 1, COLLIDE_WALL);
        assert!(!validate_sync_warp_path(&mut path, &mut map, 120, 100));
        assert_eq!(path.target_unit, Some(target));
        assert_eq!(path.saved_target, [120, 100]);
        assert!(path.points > 0);
        assert_eq!(path.target, path.path_points[path.points as usize - 1]);
        assert_ne!(path.target, [120, 100]);
        assert_ne!(path.target, [100, 110]);
        assert_eq!((path.move_test_mask, path.path_type, path.dist, path.dist_max), (settings.0, settings.1, settings.2, settings.2));
        assert_eq!(path.flags & 0x7ff00, settings.3 & 0x7ff00);
    }

    #[test]
    fn sync_probe_restores_only_the_point_target_without_a_unit() {
        let mut map = CollisionMap::default();
        let room = Some(map.add_room(crate::path::RoomGrid::new(60, 60, 100, 100, false)));
        let mut path = DynamicPath::new_player(100, 100, room, 2);
        path.set_sp1(100, 110);
        assert!(validate_sync_warp_path(&mut path, &mut map, 120, 100));
        assert_eq!(path.target, [100, 110]);
        assert_eq!(path.saved_target, [120, 100]);
        assert_eq!(path.path_points[path.points as usize - 1], [120, 100]);
        assert_eq!(path.target_unit, None);
    }

    #[test]
    fn sync_warp_rate_limit_and_penalty_table() {
        let mut state = SyncWarpState::default();
        for i in 0..4 {
            assert!(!state.record_and_check_exceeded(0, i * 1_000));
        }
        assert!(state.record_and_check_exceeded(0, 4_000));
        // After 90s window expires, old entries drop.
        assert!(!state.record_and_check_exceeded(0, 100_000));
        state.clear_client(0);
        assert!(!state.record_and_check_exceeded(0, 101_000));

        assert_eq!(sync_warp_penalty_frames(0), 0x5DC);
        assert_eq!(sync_warp_penalty_frames(49), 0x5DC);
        assert_eq!(sync_warp_penalty_frames(50), 0xBB8);
        assert_eq!(sync_warp_penalty_frames(74), 0xBB8);
        assert_eq!(sync_warp_penalty_frames(75), 0x1194);
        assert_eq!(sync_warp_penalty_frames(99), 0x1194);
    }

    #[test]
    fn zero_path_points_size_clears_points_and_flag() {
        let mut path = DynamicPath::new_player(100, 100, Some(0), 2);
        path.flags |= 0x20;
        path.points = 5;
        path.zero_path_points_size();
        assert_eq!(path.points, 0);
        assert_eq!(path.flags & 0x20, 0);
    }

    #[test]
    fn deactivate_respec_updates_quest_bits() {
        let mut q = Quests::new(1, true, 0);
        let p = q.add_player(0, 1, 1, 0xFFFF, [0; 48]);
        q.qset(p, real::RESPEC, qs::REWARD_AWAITS);
        q.qset(p, real::RESPEC, qs::JUST_COMPLETED);
        act1::deactivate_respec(&mut q, p);
        assert!(!q.qget(p, real::RESPEC, qs::REWARD_AWAITS));
        assert!(q.qget(p, real::RESPEC, qs::COMPLETED));
    }

    #[test]
    fn set_skill_level_packet_matches_0x21_layout() {
        let pkt = packets::set_skill_level(0, 0x1122_3344, 39, 3, 2, 1);
        assert_eq!(pkt.len(), 12);
        assert_eq!(pkt[0], 0x21);
        assert_eq!(pkt[1], 0);
        assert_eq!(pkt[2], 1);
        assert_eq!(u32::from_le_bytes(pkt[3..7].try_into().unwrap()), 0x1122_3344);
        assert_eq!(u16::from_le_bytes(pkt[7..9].try_into().unwrap()), 39);
        assert_eq!(pkt[9], 3);
        assert_eq!(pkt[10], 2);
        assert_eq!(pkt[11], 0);
    }

    #[test]
    fn refresh_gamble_for_all_npcs_queues_action_4() {
        let mut ctrl = store::NpcControl::new();
        if let Some(gheed) = ctrl.npc(0x93) {
            gheed.store_filled = true;
            gheed.trading = true;
        }
        store::refresh_gamble_for_all_npcs(&mut ctrl, 15);
        let gheed = ctrl.npc(0x93).unwrap();
        assert_eq!(gheed.overflow.len(), 1);
        assert!(matches!(gheed.overflow[0], store::QueueEntry::Trade { unit: 15, param: 1, action: 4 }));
    }

    #[test]
    fn installed_charstats_skills_and_carry1_tables() {
        let Ok(dir) = std::env::var("D2_SERVER_TEST_DATA") else { return };
        let mut archives = crate::data_source::DataSource::open_legacy(std::path::Path::new(&dir), true).unwrap();
        let loot = crate::item::ground::LootData::load(&mut archives).unwrap();
        let strings = archives.load_strings().unwrap();
        let tables = NpcTables::load(&mut archives, &loot.tables, &strings).unwrap();
        // 7 classes in expansion charstats.bin.
        assert_eq!(tables.char_stats.len(), 7);
        // Sorceress (class 1): str 10, dex 25, int 35, vit 10, life/vit 8 (2.0), stam/vit 4 (1.0), mana/int 8 (2.0).
        let sorc = tables.char_stats[1];
        assert_eq!((sorc.str_base, sorc.dex_base, sorc.int_base, sorc.vit_base), (10, 25, 35, 10));
        assert_eq!((sorc.life_per_vitality, sorc.stamina_per_vitality, sorc.mana_per_magic), (8, 4, 8));
        // Barbarian (class 4): str 30, dex 20, int 10, vit 25, life/vit 16, stam/vit 4, mana/int 4.
        let barb = tables.char_stats[4];
        assert_eq!((barb.str_base, barb.dex_base, barb.int_base, barb.vit_base), (30, 20, 10, 25));
        assert_eq!((barb.life_per_vitality, barb.stamina_per_vitality, barb.mana_per_magic), (16, 4, 4));
        // Sorceress Ice Bolt (39): class 1, reqlevel 1, in_game true, no prereq.
        let ice_bolt = tables.skill_alloc[39];
        assert_eq!(ice_bolt.charclass, 1);
        assert_eq!(ice_bolt.reqlevel, 1);
        assert!(ice_bolt.in_game);
        assert_eq!(ice_bolt.reqskill[0], -1);
        // Sorceress Ice Blast (45): class 1, reqlevel 6, requires Ice Bolt (39).
        let ice_blast = tables.skill_alloc[45];
        assert_eq!(ice_blast.charclass, 1);
        assert_eq!(ice_blast.reqlevel, 6);
        assert!(ice_blast.reqskill.contains(&39));
        // Amazon Critical Strike (9): class 0, passive state > 0.
        let crit = tables.skill_alloc[9];
        assert_eq!(crit.charclass, 0);
        assert!(crit.passivestate > 0);
        // uniqueitems.bin has carry1 charms (Annihilus / Gheed's Fortune / Hellfire Torch).
        assert!(tables.unique_carry1.iter().any(|&c| c));
    }
}
