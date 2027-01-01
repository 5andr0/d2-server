//! Item-event callbacks and item-triggered skill casts.
//!
//! Queue item events by stat and parameter. Attack, hit, kill, death and level changes can trigger
//! casts. Successful casts send 0x99 for a unit target or 0x9A for a position. Reanimation waits for
//! the corpse to enter its dead mode.

use super::skill_sor::{Other, UnitEvent};
use super::summon::{EVENT_AI_THINK, EVENT_UMOD, STATE_REVIVE, uflag};
use super::*;
use crate::monster::live::unit_queue::QueuedMsg;
use crate::monster::tables::flag;
use crate::monster::hit::StateArgs;

/// States used by item effects.
pub(crate) const STATE_SLOWED: u32 = 24;
pub(crate) const STATE_OPENWOUNDS: u32 = 62;
pub(crate) const STATE_CORPSE_NOSELECT: u32 = 118;
pub(crate) const STATE_RESTINPEACE: u32 = 172;
pub(crate) const STATE_CORPSEEXP: u32 = 173;

/// Stats read by item effects.
const STAT_DAMAGERESIST: u32 = 36;
const STAT_VELOCITYPERCENT: u32 = 67;
const STAT_HPREGEN: u32 = 74;

/// Valid target flag.
const UNITFLAG_ISVALIDTARGET: u32 = 1 << 2;
/// All flags needed for a valid, attackable and selectable target.
const UNITFLAG_TARGET_BITS: u32 = 0x1004 | 0x4000;
/// State that prevents interruption.
const STATE_UNINTERRUPTABLE: u32 = 54;
/// MonStats2 size flags occupy bits 10 and 11.
const FLAG2_SMALL: u32 = 10;
const FLAG2_LARGE: u32 = 11;
/// Skill ID for Dim Vision.
const SKILL_DIM_VISION: i32 = 71;

/// Default charged and triggered skill packing uses six low bits for the level.
pub(crate) const CHARGED_SKILL_LEVEL_BITS: u32 = 6;
pub(crate) const CHARGED_SKILL_LEVEL_MASK: u32 = (1 << CHARGED_SKILL_LEVEL_BITS) - 1;

/// Internal callback ID for reanimation on event 0xD after effect 31.
pub(crate) const FUNC_REANIMATE_CALLBACK: i32 = 32;

/// Use the player-count table through eight players, then 50 times the count minus two.
pub(crate) fn player_multiplier(players: i32) -> i32 {
    use crate::monster::live::PLAYER_MULTIPLIER;
    if players < 0 {
        0
    } else if (players as usize) < PLAYER_MULTIPLIER.len() {
        PLAYER_MULTIPLIER[players as usize]
    } else {
        players.wrapping_sub(2).wrapping_mul(0x32)
    }
}

/// Open Wounds uses five damage tiers with rates 9, 18, 27, 36 and 45.
pub(crate) fn open_wounds_hp_regen(level: i32) -> i32 {
    const T: [i32; 5] = [9, 0x12, 0x1B, 0x24, 0x2D];
    if level <= 1 {
        return 0;
    }
    if level > 0x3C {
        (T[3] + T[2] + T[1]) * 0xF + (level - 0x3C) * T[4] + T[0] * 0xE
    } else if level > 0x2D {
        (T[2] + T[1]) * 0xF + (level - 0x2D) * T[3] + T[0] * 0xE
    } else if level > 0x1E {
        (level - 0x1E) * T[2] + T[1] * 0xF + T[0] * 0xE
    } else if level > 0xF {
        (level - 0xF) * T[1] + T[0] * 0xE
    } else {
        (level - 1) * T[0]
    }
}

/// Equipment and every attached state list share one queue-2 callback per packed stat key.
/// No list is filtered out: `UnitStates::stat` reads them all, foreign-owned party auras included.
pub(crate) fn sync_player_item_events(st: &mut State, unit: UnitId) {
    let player = &st.units[unit as usize];
    let mut stats = player.item_stats.clone();
    for &(key, value) in player.states.lists.iter().flat_map(|list| &list.stats) {
        let total = stats.entry(key).or_insert(0);
        *total = total.wrapping_add(value);
    }
    sync_item_events(st, unit, &stats);
}

/// Call after state stats are written or detached. `stats` are the ids touched, so a stat
/// that dropped to zero still unregisters; other ids cost one table lookup.
pub(crate) fn sync_state_item_events(st: &mut State, unit: UnitId, stats: impl IntoIterator<Item = i32>) {
    if st.units[unit as usize].kind != UNIT_PLAYER {
        return;
    }
    let Some(events) = st.combat.rules.as_ref().map(|r| &r.summon.stat_events) else { return };
    let has_event = |id: i32| usize::try_from(id).ok().and_then(|i| events.get(i)).is_some_and(|ev| ev[0] > 0);
    if stats.into_iter().any(has_event) {
        sync_player_item_events(st, unit);
    }
}

/// Refresh queue 2 from nonzero carried stats with item events in `ItemStatCost`. Register both
/// event slots when present and remove events for stats that dropped to zero.
pub(super) fn sync_item_events(st: &mut State, unit: UnitId, item_stats: &BTreeMap<u32, i32>) {
    let Some(stat_events) = st.combat.rules.as_ref().map(|r| &r.summon.stat_events) else { return };
    // Collect active packed keys `(stat_id << 16) | param` that carry an item event.
    let mut active = Vec::new();
    for (&packed, &val) in item_stats {
        if val == 0 {
            continue;
        }
        let stat_id = (packed >> 16) as usize;
        let Some(&ev) = stat_events.get(stat_id) else { continue };
        if ev[0] > 0 {
            active.push((packed as i32, ev));
        }
    }
    let active_keys: BTreeSet<i32> = active.iter().map(|(k, _)| *k).collect();
    if let Some(list) = st.combat.sorc.unit_events.get_mut(&unit) {
        // Remove queue-2 events owned by an item stat key (owner == skill) that is no longer active.
        list.retain(|e| !(e.queue == 2 && e.owner == e.skill && !active_keys.contains(&e.owner)));
    }
    for (packed, ev) in active {
        let exists = st
            .combat
            .sorc
            .unit_events
            .get(&unit)
            .is_some_and(|l| l.iter().any(|e| e.queue == 2 && e.owner == packed && e.skill == packed));
        if exists {
            continue;
        }
        for (kind, func) in [(ev[0], ev[2]), (ev[1], ev[3])] {
            if kind <= 0 || func <= 0 {
                continue;
            }
            st.combat.sorc.add_event(
                unit,
                UnitEvent { kind: kind as u8, skill: packed, level: 0, func: i32::from(func), queue: 2, owner: packed },
            );
        }
    }
}

/// Register the stat's item events on queue 2 using the packed stat ID and parameter as owner.
pub(crate) fn register_stat_item_event(st: &mut State, unit: UnitId, stat_id: u32, param: u16) {
    let Some(ev) = st.combat.rules.as_ref().and_then(|r| r.summon.stat_events.get(stat_id as usize)).copied() else {
        return;
    };
    if ev[0] <= 0 {
        return;
    }
    let packed = ((stat_id << 16) | u32::from(param)) as i32;
    let exists = st
        .combat
        .sorc
        .unit_events
        .get(&unit)
        .is_some_and(|l| l.iter().any(|e| e.queue == 2 && e.owner == packed && e.skill == packed));
    if exists {
        return;
    }
    for (kind, func) in [(ev[0], ev[2]), (ev[1], ev[3])] {
        if kind <= 0 || func <= 0 {
            continue;
        }
        st.combat.sorc.add_event(
            unit,
            UnitEvent { kind: kind as u8, skill: packed, level: 0, func: i32::from(func), queue: 2, owner: packed },
        );
    }
}

impl Ctx<'_> {
    /// Read either stat layout. Unit stats store the parameter in the high half, item stats the stat
    /// ID.
    fn item_event_stat(&self, unit: UnitId, packed_skill: i32) -> i32 {
        let raw = packed_skill as u32;
        let stat_id = raw >> 16;
        let param = raw & 0xFFFF;
        self.u(unit).stat((param << 16) | stat_id)
    }

    /// Dispatch item effects 6–21 and 28–31 plus internal callback 32.
    pub(super) fn item_event(&mut self, kind: u8, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> Option<i32> {
        let res = match event.func {
            6 => self.ie_retaliate_damage(unit, other, event, 0),
            7 => self.ie_knockback(unit, other, damage, event),
            8 => self.ie_chance_to_fear(unit, other, event),
            9 => self.ie_chance_to_dim_vision(kind, unit, other, event),
            10 => self.ie_retaliate_damage(unit, other, event, 1),
            11 => self.ie_retaliate_damage(unit, other, event, 2),
            12 => self.ie_cold_damage_on_attacked(unit, other, event),
            13 => self.ie_damage_to_mana(unit, damage, event),
            14 => self.ie_freeze_target(kind, unit, other, event),
            15 => self.ie_open_wounds(kind, unit, other, event),
            16 => self.ie_crushing_blow(kind, unit, other, damage, event),
            17 => self.ie_replenish_mana_flat(unit, other, event),
            18 => self.ie_life_drain_demon(unit, other, event),
            19 => self.ie_slow_target(unit, other, event),
            20 => self.ie_cast_on_attack(unit, other, damage, event),
            21 => self.ie_skill_on_get_hit(unit, other, damage, event),
            28 => self.ie_replenish_life_flat(unit, other, event),
            29 => self.ie_set_rest_in_peace(other),
            30 => self.ie_cast_on_death(unit, other, event),
            31 => self.ie_revive_monster(unit, other, event),
            FUNC_REANIMATE_CALLBACK => self.ie_reanimate_monster_callback(unit, event),
            _ => return None,
        };
        Some(res)
    }

    /// Effects 6, 10 and 11 return physical, lightning and fire damage to the attacker.
    fn ie_retaliate_damage(&mut self, unit: UnitId, other: Other, event: UnitEvent, kind: u8) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.unit_flags_of(target) & UNITFLAG_ISVALIDTARGET == 0 {
            return 0;
        }
        let val = self.item_event_stat(unit, event.skill);
        if val <= 0 {
            return 0;
        }
        let mut dmg = Damage { result_flags: 0x4021, ..Damage::default() };
        match kind {
            0 => {
                dmg.phys = val.wrapping_shl(8);
                dmg.hit_class = 0x8D;
            }
            1 => {
                dmg.ltng = val.wrapping_shl(8);
                dmg.hit_class = 0x4D;
            }
            _ => {
                dmg.fire = val.wrapping_shl(8);
                dmg.hit_class = 0x2D;
            }
        }
        self.apply_damage_to_unit(unit, target, &mut dmg, true);
        self.get_hit_calculation(unit, target, &mut dmg);
        1
    }

    /// Effect 12 adds cold damage with a freeze duration.
    fn ie_cold_damage_on_attacked(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.unit_flags_of(target) & UNITFLAG_ISVALIDTARGET == 0 {
            return 0;
        }
        let val = self.item_event_stat(unit, event.skill);
        if val <= 0 {
            return 0;
        }
        let target_lvl = self.u(target).stat(stat::LEVEL);
        let attacker_lvl = self.u(unit).stat(stat::LEVEL);
        let cold_len = if attacker_lvl > target_lvl { (attacker_lvl - target_lvl) * 10 + 0x19 } else { 0x19 };
        let mut dmg = Damage {
            result_flags: 0x4021,
            cold: val.wrapping_shl(8),
            cold_len,
            hit_class: 0x3D,
            ..Damage::default()
        };
        self.apply_damage_to_unit(unit, target, &mut dmg, true);
        self.get_hit_calculation(unit, target, &mut dmg);
        1
    }

    /// Effect 7 knocks the target back.
    fn ie_knockback(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let (Other::Unit(target), Some(damage)) = (other, damage) else { return 0 };
        if self.item_event_stat(unit, event.skill) <= 0 {
            return 0;
        }
        let mut thresh = 0x40;
        if self.u(target).kind == UNIT_MONSTER {
            let class = &self.st.class_rules(target).class;
            if class.flag2(FLAG2_LARGE) {
                thresh = 0x20;
            } else if class.flag2(FLAG2_SMALL) {
                thresh = 0x80;
            }
        }
        if ((self.um(unit).seed.draw() & 0x7F) as i32) < thresh {
            damage.result_flags |= 8;
            return 1;
        }
        0
    }

    /// Effect 8 can frighten the target.
    fn ie_chance_to_fear(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.u(target).kind != UNIT_MONSTER {
            return 0;
        }
        if HitHost::check_monster_type(self, target, 0xC) {
            return 0;
        }
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let roll = self.um(unit).seed.draw_below(0x80) as i32;
        if roll >= chance {
            return 0;
        }
        self.terrorize(unit, target, 0x14);
        1
    }

    /// Effect 9 can cast Dim Vision.
    fn ie_chance_to_dim_vision(&mut self, kind: u8, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.u(target).kind != UNIT_MONSTER {
            return 0;
        }
        let chance = self.item_event_stat(unit, event.skill);
        if chance == 0 {
            return 0;
        }
        let att_lvl = self.u(unit).stat(stat::LEVEL);
        let tgt_lvl = self.u(target).stat(stat::LEVEL);
        let mut eff = (att_lvl + chance * 4 - tgt_lvl + 6) * 5;
        if kind == 6 && eff > 0 {
            eff /= 3;
        }
        eff = eff.clamp(1, 99);
        let roll = (self.um(unit).seed.draw() % 100) as i32;
        if roll >= eff {
            return 0;
        }
        let lvl = ((eff - roll) / 5 + 1).clamp(1, 0x14);
        self.apply_dim_vision_single(unit, target, SKILL_DIM_VISION, lvl);
        1
    }

    /// Effect 13 converts damage to mana.
    fn ie_damage_to_mana(&mut self, unit: UnitId, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        if self.u(unit).kind != UNIT_PLAYER {
            return 0;
        }
        let Some(damage) = damage else { return 0 };
        if damage.dmg_total <= 0 {
            return 0;
        }
        let pct = self.item_event_stat(unit, event.skill);
        if pct <= 0 {
            return 0;
        }
        let max_mana = self.u(unit).stat(cstat::MAXMANA);
        let cur_mana = self.u(unit).stat(cstat::MANA);
        if cur_mana >= max_mana {
            return 0;
        }
        let gain = apply_percent(damage.dmg_total, pct, 100);
        let new_mana = cur_mana.wrapping_add(gain).max(0).min(max_mana);
        self.um(unit).set(cstat::MANA, new_mana);
        self.set_unit_overlay(unit, 0x98);
        1
    }

    /// Effect 14 freezes the target.
    fn ie_freeze_target(&mut self, kind: u8, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        let stat_lvl = self.item_event_stat(unit, event.skill);
        if stat_lvl <= 0 {
            return 0;
        }
        let mut att_lvl = self.u(unit).stat(stat::LEVEL);
        let tgt_lvl = self.u(target).stat(stat::LEVEL);
        let bonus = (stat_lvl - 1).max(0);
        if kind == 6 {
            att_lvl -= 6;
        }
        let mut chance = (bonus * 4 - tgt_lvl + 10 + att_lvl) * 5;
        if kind == 6 {
            chance /= 3;
        }
        chance = chance.clamp(0, 100);
        let roll = (self.um(unit).seed.draw() % 100) as i32;
        if roll >= chance {
            return 0;
        }
        let frz_len = ((chance - roll) * 2 + 0x19).clamp(0x19, 0xFA);
        let mut dmg = Damage { frz_len, ..Damage::default() };
        self.apply_damage_to_unit(unit, target, &mut dmg, true);
        1
    }

    /// Effect 15 applies Open Wounds.
    fn ie_open_wounds(&mut self, kind: u8, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.u(target).kind == UNIT_PLAYER && self.u(target).god_mode {
            return 0;
        }
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let roll = (self.um(unit).seed.draw() % 100) as i32;
        if roll >= chance {
            return 0;
        }
        let lvl = self.u(unit).stat(stat::LEVEL).max(1);
        let mut regen = open_wounds_hp_regen(lvl) + 0x28;
        if self.u(target).kind == UNIT_PLAYER {
            regen /= 4;
            if kind == 6 {
                regen /= 2;
            }
        } else if self.u(target).kind == UNIT_MONSTER && HitHost::check_monster_type(self, target, 0xC) {
            regen /= 2;
        }
        let args = StateArgs {
            unit,
            target,
            skill: skill::ATTACK as u32,
            skill_level: 1,
            duration_frames: 200,
            stat: STAT_HPREGEN,
            skill_calc: -regen,
            state: STATE_OPENWOUNDS,
        };
        HitHost::set_state_with_expiry(self, args);
        1
    }

    /// Effect 16 applies Crushing Blow.
    fn ie_crushing_blow(&mut self, kind: u8, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.u(target).kind == UNIT_PLAYER && self.u(target).god_mode {
            return 0;
        }
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let roll = (self.um(unit).seed.draw() % 100) as i32;
        if roll >= chance {
            return 0;
        }
        let override_divisor = damage.as_deref().map_or(0, |d| i32::from(d.extra));
        let mut divisor = 4;
        if self.u(target).kind == UNIT_PLAYER {
            divisor = 10;
        } else if self.u(target).kind == UNIT_MONSTER {
            if self.ass_is_hireling(target) {
                divisor = 10;
            } else {
                if self.st.class_rules(target).class.flag(flag::BOSS) || HitHost::check_monster_type(self, target, 2) {
                    divisor = 8;
                }
                let pc = self.u(target).stat(stat::MONSTER_PLAYERCOUNT).max(1);
                let mult = player_multiplier(pc);
                if mult != 0 {
                    divisor += apply_percent(divisor, mult, 100);
                }
            }
        }
        if kind == 6 {
            divisor *= 2;
        }
        if self.st.rules.native_d2r && override_divisor > 0 {
            divisor = override_divisor;
        }
        let hp = self.u(target).stat(stat::HITPOINTS);
        let mut crush = hp / divisor;
        let res = self.u(target).stat(STAT_DAMAGERESIST).min(100);
        if res > 0 {
            crush -= apply_percent(crush, res, 100);
        }
        let new_hp = (hp - crush).max(0);
        self.um(target).set(stat::HITPOINTS, new_hp);
        if new_hp <= 0
            && let Some(damage) = damage
        {
            damage.result_flags |= 2;
        }
        if crush > 0 {
            self.set_unit_overlay(target, 0x93);
        }
        1
    }

    /// Effect 17 restores a fixed amount of mana.
    fn ie_replenish_mana_flat(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(_) = other else { return 0 };
        if self.u(unit).kind != UNIT_PLAYER {
            return 0;
        }
        let val = self.item_event_stat(unit, event.skill);
        if val == 0 {
            return 0;
        }
        let max_mana = self.u(unit).stat(cstat::MAXMANA);
        let cur_mana = self.u(unit).stat(cstat::MANA);
        if cur_mana >= max_mana {
            return 0;
        }
        let new_mana = cur_mana.wrapping_add(val.wrapping_shl(8)).max(0).min(max_mana);
        self.um(unit).set(cstat::MANA, new_mana);
        self.set_unit_overlay(unit, 0x98);
        1
    }

    /// Effect 18 drains life from demons.
    fn ie_life_drain_demon(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.u(target).kind != UNIT_MONSTER || !self.st.class_rules(target).class.flag(flag::DEMON) {
            return 0;
        }
        self.ie_replenish_life_flat(unit, other, event)
    }

    /// Effect 28 restores a fixed amount of life.
    fn ie_replenish_life_flat(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(_) = other else { return 0 };
        let val = self.item_event_stat(unit, event.skill);
        if val == 0 {
            return 0;
        }
        let max_hp = self.u(unit).stat(stat::MAXHP);
        let cur_hp = self.u(unit).stat(stat::HITPOINTS);
        if cur_hp >= max_hp {
            return 0;
        }
        let new_hp = cur_hp.wrapping_add(val.wrapping_shl(8)).max(0).min(max_hp);
        self.um(unit).set(stat::HITPOINTS, new_hp);
        self.set_unit_overlay(unit, 0x97);
        1
    }

    /// Effect 19 slows the target.
    fn ie_slow_target(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        let mut slow = self.item_event_stat(unit, event.skill);
        if slow == 0 {
            return 0;
        }
        if self.u(target).kind == UNIT_PLAYER {
            slow = slow.min(0x32);
        } else if self.u(target).kind == UNIT_MONSTER {
            if HitHost::check_monster_type(self, target, 0xC)
                || self.st.class_rules(target).class.flag(flag::BOSS)
                || self.ass_is_hireling(target)
            {
                slow = slow.min(0x32);
            } else if HitHost::check_monster_type(self, target, 2) {
                slow = slow.min(0x4B);
            } else {
                slow = slow.min(0x5A);
            }
        } else {
            return 0;
        }
        let args = StateArgs {
            unit,
            target,
            skill: skill::ATTACK as u32,
            skill_level: 1,
            duration_frames: 0x2EE,
            stat: STAT_VELOCITYPERCENT,
            skill_calc: -slow,
            state: STATE_SLOWED,
        };
        let Some(index) = self.state_with_expiry(args) else { return 0 };
        let list = &mut self.um(target).states.lists[index];
        list.set_stat(stat::ATTACKRATE, -slow, 0);
        list.set_stat(stat::OTHER_ANIMRATE, -slow, 0);
        self.update_anim_speed(target);
        1
    }

    /// Effect 20 can cast on attack, strike or kill.
    fn ie_cast_on_attack(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let encoded = (event.skill as u32) & 0xFFFF;
        let proc_skill = (encoded >> CHARGED_SKILL_LEVEL_BITS) as i32;
        let proc_level = (encoded & CHARGED_SKILL_LEVEL_MASK) as i32;
        if let Some(d) = damage
            && d.hit_flags & 0x20 == 0
        {
            return 0;
        }
        let roll = (self.um(unit).seed.draw() % 100) as i32;
        if roll >= chance {
            return 0;
        }
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(proc_skill as usize)).copied() else {
            return 0;
        };
        let target = match other {
            Other::Unit(t) => Some(t),
            _ => None,
        };
        // Bit 29 controls self-targeting.
        if row.flags & (1 << 29) != 0 {
            if let Some(t) = target {
                self.cast_on_target_unit(t, proc_skill, proc_level, t, 0);
                return 1;
            }
        } else if let Some(t) = target {
            self.cast_on_target_unit(unit, proc_skill, proc_level, t, 1);
            return 1;
        } else {
            self.cast_item_effect_at_path_target(unit, proc_skill, proc_level, 1);
        }
        1
    }

    /// Effect 21 can cast when struck.
    fn ie_skill_on_get_hit(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let encoded = (event.skill as u32) & 0xFFFF;
        let proc_skill = (encoded >> CHARGED_SKILL_LEVEL_BITS) as i32;
        let proc_level = (encoded & CHARGED_SKILL_LEVEL_MASK) as i32;
        if !damage.is_some_and(|d| d.result_flags & 4 != 0) {
            return 0;
        }
        let roll = self.um(unit).seed.draw_below(100) as i32;
        if roll >= chance {
            return 0;
        }
        if self.combat_rules().and_then(|r| r.skills.get(proc_skill as usize)).is_none() {
            return 0;
        }
        match other {
            Other::Unit(t) => {
                self.cast_on_target_unit(unit, proc_skill, proc_level, t, 0);
            }
            _ => {
                self.cast_item_effect_at_path_target(unit, proc_skill, proc_level, 0);
            }
        }
        1
    }

    /// Effect 29 marks the slain target as resting in peace.
    fn ie_set_rest_in_peace(&mut self, other: Other) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        self.set_state(target, STATE_RESTINPEACE, true);
        1
    }

    /// Effect 30 can cast on death or level gain.
    fn ie_cast_on_death(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let encoded = (event.skill as u32) & 0xFFFF;
        let proc_skill = (encoded >> CHARGED_SKILL_LEVEL_BITS) as i32;
        let proc_level = (encoded & CHARGED_SKILL_LEVEL_MASK) as i32;
        let roll = (self.um(unit).seed.draw() % 100) as i32;
        if roll >= chance {
            return 0;
        }
        if self.combat_rules().and_then(|r| r.skills.get(proc_skill as usize)).is_none() {
            return 0;
        }
        match other {
            Other::Unit(t) => {
                self.cast_on_target_unit(unit, proc_skill, proc_level, t, 0);
            }
            _ => {
                self.cast_item_effect_at_path_target(unit, proc_skill, proc_level, 0);
            }
        }
        1
    }

    /// Effect 31 schedules reanimation as a Returned.
    fn ie_revive_monster(&mut self, unit: UnitId, other: Other, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if self.u(target).kind != UNIT_MONSTER {
            return 0;
        }
        if HitHost::check_monster_type(self, target, 0xC) {
            return 0;
        }
        let chance = self.item_event_stat(unit, event.skill);
        if chance <= 0 {
            return 0;
        }
        let roll = self.um(unit).seed.draw_below(100) as i32;
        if roll >= chance {
            return 0;
        }
        let mut cur = Some(unit);
        let mut guard = 0;
        while let Some(u) = cur {
            if self.u(u).kind == UNIT_PLAYER {
                let owner_guid = self.u(u).guid as i32;
                let mon_class = ((event.skill as u32) & 0xFFFF) as i32;
                self.st.combat.sorc.add_event(
                    target,
                    UnitEvent {
                        kind: 0xD,
                        skill: mon_class,
                        level: owner_guid,
                        func: FUNC_REANIMATE_CALLBACK,
                        queue: 0,
                        owner: owner_guid,
                    },
                );
                return 1;
            }
            guard += 1;
            if guard > 8 {
                break;
            }
            cur = self.u(u).ai.as_ref().and_then(|ai| {
                let (otype, oguid) = (ai.ai.owner_type, ai.ai.owner_guid);
                self.st.units.iter().find(|cand| cand.kind == otype && cand.guid == oguid).map(|cand| cand.id)
            });
        }
        0
    }

    /// Reanimate on event 0xD once the corpse enters `mode::DEAD`.
    fn ie_reanimate_monster_callback(&mut self, corpse: UnitId, event: UnitEvent) -> i32 {
        if self.u(corpse).kind != UNIT_MONSTER {
            return 0;
        }
        let owner_guid = event.owner as u32;
        let Some(owner) = self.st.units.iter().find(|u| u.kind == UNIT_PLAYER && u.guid == owner_guid).map(|u| u.id) else {
            return 0;
        };
        if !self.is_selectable_corpse(corpse) {
            return 0;
        }
        let class = event.skill;
        if class < 0 || !self.ensure_class(class) {
            return 0;
        }
        let Some(revived) = self.spawn_monster_at_unit(corpse, class, mode::NEUTRAL, -1, 0x4A) else {
            return 0;
        };
        super::super::ai_view::set_unit_flag_bits(self.st, revived, UNITFLAG_TARGET_BITS);
        self.st.combat.summon.set_flag(revived, uflag::NOXP, true);
        self.st.combat.summon.set_flag(revived, uflag::NOTC, true);
        self.attach_ai(revived, 0);
        self.reschedule_think(revived);
        self.assign_minion_owner(revived, Some(owner), false, false);
        self.set_owner_guid_and_type(revived, owner);
        crate::monster::live::quest_hooks::set_conversion(self.st, revived, true, false);
        self.st.combat.summon.set_flag(revived, uflag::ISREVIVE, true);
        self.create_player_node(owner, revived);
        self.set_state(revived, STATE_REVIVE, true);
        self.init_umods(revived, 0x15, false);
        crate::monster::live::refresh_monster_collision(self.st, revived);
        self.set_state(revived, STATE_CORPSE_NOSELECT, true);
        self.set_state(corpse, STATE_CORPSEEXP, true);
        let now = self.now();
        self.remove_kind(revived, EVENT_AI_THINK);
        self.set_event_kind(revived, EVENT_AI_THINK, now + 0x19, 0, 0);
        self.set_event_kind(revived, EVENT_UMOD, now + 0x5DC, 0, 0);
        1
    }

    /// Cast at a unit and queue 0x99 on success.
    pub(crate) fn cast_on_target_unit(&mut self, unit: UnitId, skill: i32, level: i32, target: UnitId, param: i32) -> bool {
        if self.u(unit).state(STATE_UNINTERRUPTABLE) {
            return false;
        }
        let Some((out_target, _)) = self.ai_cast_item_effect_skill(unit, skill, level, Some(target), (0, 0), param) else {
            return false;
        };
        let (ttype, tguid) = out_target.unwrap_or((self.u(target).kind as u8, self.u(target).guid));
        self.queue_message(unit, QueuedMsg::CastOnUnit {
            skill: skill as u16,
            level: level.clamp(0, 255) as u8,
            target_type: ttype,
            target_guid: tguid,
            item_effect: param as u8,
        });
        true
    }

    /// Targetless item events use the current path point, including a zero point.
    /// A new point cast can still be waiting for writeback to the player's walk path.
    fn cast_item_effect_at_path_target(&mut self, unit: UnitId, skill: i32, level: i32, param: i32) -> bool {
        if self.u(unit).state(STATE_UNINTERRUPTABLE) {
            return false;
        }
        let path = &self.u(unit).path;
        let sorc = &self.st.combat.sorc;
        let (x, y) = if sorc.cast_sp1.contains(&unit) && let Some(&(x, y)) = sorc.cursor.get(&unit) {
            (i32::from(x as u16), i32::from(y as u16))
        } else {
            let [x, y] = path.dynamic.as_ref().map_or(path.walk_target, |p| p.target);
            (i32::from(x), i32::from(y))
        };
        let Some((_, out_xy)) = self.ai_cast_item_effect_skill(unit, skill, level, None, (x, y), param) else {
            return false;
        };
        let (ex, ey) = out_xy.unwrap_or((x, y));
        self.queue_message(unit, QueuedMsg::CastAtPoint {
            skill: skill as u32,
            level: level.clamp(0, 255) as u8,
            x: ex as u16,
            y: ey as u16,
            item_effect: param as u8,
        });
        true
    }

    /// Nested summit effects use the caster's point even during a moving
    /// skill. Publish the effect without replacing the attack or its path.
    pub(crate) fn colossal_cast(&mut self, unit: UnitId, skill: i32, level: i32) -> bool {
        if !self.st.rules.native_d2r || self.u(unit).kind != UNIT_MONSTER {
            return false;
        }
        let (x, y) = self.u(unit).pos;
        let saved_point = self.um(unit).path.dynamic.as_mut().map(|path| {
            let saved = (path.target, path.target_unit);
            path.set_sp1(x as u16, y as u16);
            saved
        });
        let saved_skill = self.st.combat.current_skill.get(&unit).copied();
        let cast = self.ai_cast_item_effect_skill(unit, skill, level, None, (x, y), 0);
        if let Some((point, target)) = saved_point
            && let Some(path) = self.um(unit).path.dynamic.as_mut()
        {
            path.target = point;
            path.target_unit = target;
        }
        if let Some(previous) = saved_skill {
            self.st.combat.current_skill.insert(unit, previous);
        } else {
            self.st.combat.current_skill.remove(&unit);
        }
        let Some((_, point)) = cast else { return false };
        let (x, y) = point.unwrap_or((x, y));
        self.queue_message(unit, QueuedMsg::CastAtPoint {
            skill: skill as u32, level: level.clamp(0, 255) as u8,
            x: x as u16, y: y as u16, item_effect: 0,
        });
        true
    }

    /// Execute an item-triggered skill.
    fn ai_cast_item_effect_skill(
        &mut self,
        unit: UnitId,
        skill: i32,
        level: i32,
        target: Option<UnitId>,
        xy: (i32, i32),
        param: i32,
    ) -> Option<(Option<(u8, u32)>, Option<(i32, i32)>)> {
        let row = self.combat_rules()?.skills.get(skill as usize).copied()?;
        if skill == skill::ATTACK || row.item_effect == 0 {
            return None;
        }
        let saved_target = self.u(unit).target;
        let saved_cursor = self.st.combat.sorc.cursor.get(&unit).copied();
        let saved_do_done = self.st.combat.do_done.contains(&unit);
        match target {
            Some(t) => self.um(unit).target = Some(t),
            None => {
                self.um(unit).target = None;
                self.st.combat.sorc.cursor.insert(unit, xy);
            }
        }
        let mut out_target: Option<(u8, u32)> = None;
        let mut out_xy: Option<(i32, i32)> = None;
        let mut ok = true;
        match row.item_target {
            1 => {
                self.um(unit).target = Some(unit);
                let u = self.u(unit);
                out_target = Some((u.kind as u8, u.guid));
            }
            2 => {
                let base = self.u(unit).pos;
                let dx = (self.um(unit).seed.draw_below(11) as i32) - 5;
                let dy = (self.um(unit).seed.draw_below(11) as i32) - 5;
                let pt = (base.0 + dx, base.1 + dy);
                self.um(unit).target = None;
                self.st.combat.sorc.cursor.insert(unit, pt);
                out_xy = Some(pt);
            }
            3 => {
                let center = target.map_or(self.u(unit).pos, |t| self.u(t).pos);
                let corpse = self
                    .st
                    .units
                    .iter()
                    .filter(|u| u.kind == UNIT_MONSTER && u.mode == mode::DEAD)
                    .map(|u| u.id)
                    .find(|&id| {
                        let p = self.u(id).pos;
                        let dx = p.0 - center.0;
                        let dy = p.1 - center.1;
                        dx * dx + dy * dy <= 100 && self.is_selectable_corpse(id)
                    });
                if let Some(c) = corpse {
                    self.um(unit).target = Some(c);
                    out_target = Some((self.u(c).kind as u8, self.u(c).guid));
                } else {
                    ok = false;
                }
            }
            4 => {
                if self.u(unit).target.is_none()
                    && let Some(killer) = self.u(unit).last_attacker
                {
                    self.um(unit).target = Some(killer);
                    out_target = Some((self.u(killer).kind as u8, self.u(killer).guid));
                }
            }
            _ => {}
        }
        let mut cast_ok = false;
        if ok {
            let start_ok = row.flags_hi & 2 == 0 || self.start_item_effect_skill(unit, skill, level);
            if start_ok {
                cast_ok = self.spawn_item_effect_skill(unit, skill, level, param != 0);
            }
        }
        // Restore the target, cursor and server skill function.
        self.um(unit).target = saved_target;
        match saved_cursor {
            Some(c) => {
                self.st.combat.sorc.cursor.insert(unit, c);
            }
            None => {
                self.st.combat.sorc.cursor.remove(&unit);
            }
        }
        if saved_do_done {
            self.st.combat.do_done.insert(unit);
        } else {
            self.st.combat.do_done.remove(&unit);
        }
        cast_ok.then_some((out_target, out_xy))
    }
}
