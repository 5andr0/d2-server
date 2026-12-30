//! Necromancer curses, corpse skills, summons, guided missiles and damage events.

use crate::monster::ai::{AiHost, ModeChange};
use crate::monster::hit::StateArgs;
use crate::monster::states::{Expire, StatList};
use super::skill_cast::MissileArgs;
use super::skill_sor::{Other, UnitEvent};
use super::summon::{PetCast, STATE_REVIVE, EVENT_UMOD, EVENT_AI_THINK, montype, uflag};
use super::*;

/// Missile movement handlers for guided flight (7) and Bone Wall growth (13).
pub(crate) const NEC_PORTED_DO: [i32; 2] = [7, 13];

/// States that override monster AI.
pub(crate) const STATE_DIMVISION: u32 = 23;
pub(crate) const STATE_TAUNT: u32 = 27;
pub(crate) const STATE_TERROR: u32 = 56;
/// Target slowing state.
const STATE_SLOWED: u32 = 24;
const STATE_CORPSE_NODRAW: u32 = 104;
/// Alignment state and stat.
const STATE_ALIGNMENT: u32 = 105;
const UNITSTAT_ALIGNMENT: u32 = 172;
const STATE_CORPSE_NOSELECT: u32 = 118;
const STAT_UNSENTPARAM1: u32 = 84;
const STAT_VELOCITYPERCENT: u32 = 67;
const STAT_ITEM_SLOW: u32 = 150;
/// Targetable, attackable and valid-target bits.
const UNITFLAG_TARGETABLE: u32 = 2;
pub(crate) const UNITFLAG_CANBEATTACKED: u32 = 4;
pub(crate) const UNITFLAG_ISVALIDTARGET: u32 = 8;
/// MonStats2 `corpseSel` (flag dword bit 7).
const FLAG2_CORPSE_SEL: u32 = 7;
/// Monster AI switching flag in byte 2.
const FLAG_SWITCHAI: usize = 16;
/// Default area filter for attackable, valid players and monsters outside town.
const DEFAULT_AREA_FLAGS: u32 = 0x583;
/// Timer that clears the alternate AI target.
pub(crate) const EVENT_AI_RESET: u8 = 10;
/// Player class subject to blood cost.
const BLOOD_COST_CLASS: u32 = 3;
/// Twelve Bone Prison offsets around the cursor.
pub(crate) const BONE_PRISON_DX: [i32; 12] = [-1, 1, 3, 4, 4, 3, -1, 1, -3, -4, -4, -3];
pub(crate) const BONE_PRISON_DY: [i32; 12] = [-4, -4, -3, -1, 1, 3, 4, 4, 3, -1, 1, -3];

/// One Necromancer step for the encounter report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NecEvent {
    /// A curse (or a conversion, `convert`) landed on a unit.
    Curse { frame: u32, caster: UnitId, target: UnitId, state: u32, duration: i32 },
    /// Corpse Explosion rolled `damage` (physical part `phys`) from a corpse.
    CorpseExplosion { frame: u32, caster: UnitId, corpse: UnitId, damage: i32, phys: i32 },
    /// Revived unit and its rolled, level-scaled life before summon bonuses.
    Revive { frame: u32, owner: UnitId, unit: UnitId, hp: i32 },
    /// The blood cost of a corpse skill.
    BloodCost { frame: u32, unit: UnitId, damage: i32 },
    /// Bone Armor absorbed `absorbed` physical damage, `left` remains.
    BoneArmor { frame: u32, unit: UnitId, absorbed: i32, left: i32 },
    /// Reflected damage drained by the Blood Golem and the 20 percent used for healing.
    ThornsLeech { frame: u32, golem: UnitId, unit: UnitId, owner: Option<UnitId>, leech: i32, heal: i32 },
    /// Alternate AI target (`kind` 1 player, 2 monster, 3 any, 4 missile).
    SwitchAi { frame: u32, unit: UnitId, kind: i32, guid: u32 },
}

/// Curse parameters.
#[derive(Clone, Copy)]
pub(super) struct CurseArgs {
    pub(super) caster: UnitId,
    pub(super) skill: i32,
    pub(super) level: i32,
    pub(super) duration: i32,
    pub(super) register: bool,
    pub(super) anim: bool,
    pub(super) stats: [i32; 6],
    pub(super) values: [i32; 6],
    pub(super) state: u32,
    pub(super) events: [i32; 3],
    pub(super) funcs: [i32; 3],
}

/// Squared distance between cells.
pub(super) fn distance_squared(a: (i32, i32), b: (i32, i32)) -> i32 {
    let (dx, dy) = (a.0 - b.0, a.1 - b.1);
    dx.wrapping_mul(dx).wrapping_add(dy.wrapping_mul(dy))
}

/// Map Dim Vision, Terror and Taunt to AI states 10, 11 and 12.
pub(crate) fn ai_special_from_state(state: u32) -> i32 {
    match state {
        STATE_DIMVISION => 10,
        STATE_TERROR => 11,
        STATE_TAUNT => 12,
        _ => 0,
    }
}

/// Dim Vision and Terror register a curse expiry callback.
pub(crate) fn registers_expire(state: i32) -> bool {
    state == STATE_DIMVISION as i32 || state == STATE_TERROR as i32
}

/// Roll between percentages of corpse life, scale down for a lower-level caster and split off the
/// elemental share. Return total, elemental and physical damage.
pub(crate) fn corpse_explosion_roll(seed: &mut Seed, life: i32, calc: [i32; 3], level: i32, target_level: i32, elemental: bool) -> (i32, i32, i32) {
    let min = apply_percent(calc[0], life, 100);
    let max = apply_percent(calc[1], life, 100);
    let mut damage = min.wrapping_add(seed.draw_below(max - min) as i32);
    if target_level != 0 && level < target_level {
        damage = apply_percent(damage, level, target_level);
    }
    let pct = calc[2].clamp(0, 100);
    let total = damage;
    let mut elem = 0;
    if pct > 0 && elemental {
        elem = apply_percent(damage, pct, 100);
        damage = apply_percent(damage, 100 - pct, 100);
    }
    (total, elem, damage)
}


impl Ctx<'_> {
    fn nec_log(&mut self, event: NecEvent) {
        self.st.combat.nec_log.push(event);
    }

    /// Unit flags derived from the current AI state.
    pub(super) fn unit_flags_of(&mut self, unit: UnitId) -> u32 {
        crate::monster::live::ai_view::unit_flags(self, unit)
    }

    /// A class 3 player pays one eighth of maximum life as physical damage.
    fn apply_blood_cost(&mut self, unit: UnitId) {
        if self.u(unit).kind != UNIT_PLAYER || self.u(unit).class != BLOOD_COST_CLASS as i32 {
            return;
        }
        let max = self.u(unit).stat(stat::MAXHP);
        let mut damage = Damage { hit_flags: 0x1000, result_flags: 4, phys: max / 8, dmg_total: max / 8, ..Damage::default() };
        self.apply_damage_to_unit(unit, unit, &mut damage, false);
        self.get_hit_calculation(unit, unit, &mut damage);
        let frame = self.now();
        self.nec_log(NecEvent::BloodCost { frame, unit, damage: max / 8 });
    }

    /// A competing raise can unregister the target between the player's cast and action
    /// frames. Exploded and revived monsters stay registered for the skill-specific checks.
    fn nec_corpse_target(&mut self, caster: UnitId) -> Option<UnitId> {
        if self.u(caster).kind == UNIT_PLAYER {
            self.get_target_ex(caster)
        } else {
            // Monster effects can temporarily select a corpse independently of their path.
            self.u(caster).target
        }
    }

    /// Consumable corpses require a mobile, selectable monster without a `udead` state.
    /// Optionally accept monsters still dying.
    pub(crate) fn corpse_consumable(&self, unit: UnitId, check_dead: bool) -> bool {
        let u = self.u(unit);
        if u.kind != UNIT_MONSTER || u.airborne || self.st.combat.summon.freed.contains(&unit) {
            return false;
        }
        if !(u.mode == mode::DEAD || (check_dead && u.mode == mode::DEATH)) || self.has_udead_state(unit) {
            return false;
        }
        let class = &self.st.class_rules(unit).class;
        class.flag2(FLAG2_CORPSE_SEL) && class.velocity != 0
    }

    /// Selectable corpses need `corpseSel`, no `udead` state, and must not be freed.
    pub(crate) fn is_selectable_corpse(&self, unit: UnitId) -> bool {
        self.selectable_corpse(unit) && !self.st.combat.summon.freed.contains(&unit)
    }

    /// AI switching requires a non-boss class with movement and `switchai` enabled.
    fn class_can_switch_ai(&self, unit: UnitId) -> bool {
        crate::monster::live::ai_view::can_switch_ai_class(self.st, self.u(unit).class_id)
    }

    /// Unique and superunique monsters resist AI changes. Special states 10 through 12 also check
    /// the superunique bit.
    pub(crate) fn can_switch_ai(&mut self, unit: UnitId, special: i32) -> bool {
        let u = self.u(unit);
        if u.kind != UNIT_MONSTER {
            return false;
        }
        if self.st.class_rules(unit).class.base_id == 0x1EC && crate::monster::states::vanilla::attached(self.skill_rows()).is_some_and(|state| u.state(state)) {
            return false;
        }
        if special > 0x13 || u.state(STATE_UNINTERRUPTABLE) || !self.class_can_switch_ai(unit) {
            return false;
        }
        if self.unit_flags_of(unit) & UNITFLAG_CANBEATTACKED == 0 && !self.mode_zero_death(unit) {
            return false;
        }
        if self.check_monster_type(unit, montype::SUPERUNIQUE | montype::UNIQUE) {
            return false;
        }
        if special != 0x13 && matches!(special, 10..=12) {
            return !self.check_monster_type(unit, montype::SUPERUNIQUE) && self.class_can_switch_ai(unit);
        }
        true
    }

    /// Visit eligible units in area order as an approximation of room order. Skip the caster and
    /// exclude town for mask 0x2000.
    pub(super) fn units_in_range(&mut self, owner: UnitId, at: (i32, i32), radius: i32, flags: u32, skip: Option<UnitId>) -> Vec<UnitId> {
        let r2 = radius.wrapping_mul(radius);
        let candidates: Vec<UnitId> = self
            .st
            .units
            .iter()
            .filter(|u| Some(u.id) != skip && u.room.is_some() && !self.st.combat.summon.freed.contains(&u.id))
            .filter(|u| matches!(u.kind, UNIT_PLAYER | UNIT_MONSTER))
            .filter(|u| distance_squared(at, u.pos) <= r2)
            .filter(|u| flags & 0x2000 == 0 || !self.unit_in_town(u.id))
            .map(|u| u.id)
            .collect();
        candidates.into_iter().filter(|&u| self.check_target_flags(owner, u, flags)).collect()
    }

    /// Check whether the caster can attack this target.
    pub(super) fn validate_attackable_target(&mut self, caster: UnitId, target: UnitId) -> bool {
        if self.u(target).kind == UNIT_MONSTER && (!self.st.class_rules(target).class.mdt_flag(2) || self.check_monster_type(target, 0x20)) {
            return false;
        }
        let flags = self.unit_flags_of(target);
        let need = UNITFLAG_TARGETABLE | UNITFLAG_CANBEATTACKED | UNITFLAG_ISVALIDTARGET;
        if flags & need != need || self.mode_zero_death(target) {
            return false;
        }
        HitHost::can_attack(self, caster, target)
    }

    pub(super) fn curse_divisor(&self, value: i32) -> i32 {
        let d = usize::from(self.st.rules.difficulty);
        match self.summon_rules().and_then(|r| r.curse_divisor.get(d)).copied() {
            Some(divisor) if divisor != 0 => value / divisor,
            _ => value,
        }
    }

    fn anim_stat(&self, stat_id: i32) -> bool {
        self.summon_rules().and_then(|r| r.anim_stats.get(stat_id as usize)).copied().unwrap_or(false)
    }

    /// Read curse aura stats through the first invalid entry. Mark the end with -1 and leave
    /// unused slots zeroed.
    pub(super) fn curse_stats(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow, first: usize) -> ([i32; 6], [i32; 6], bool) {
        let count = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        let (mut stats, mut values, mut anim) = ([-1; 6], [0; 6], false);
        for k in first..6 {
            let id = row.aurastat[k];
            if id < 0 || id >= count {
                stats[k] = -1;
                break;
            }
            anim |= self.anim_stat(id);
            stats[k] = id;
            values[k] = self.skill_calc_value(caster, row.aurastatcalc[k], skill_id, level);
        }
        (stats, values, anim)
    }

    /// Attach the expiry callback to the timed state list.
    fn state_with_expire(&mut self, args: StateArgs, expire: Expire) -> Option<usize> {
        let target = args.target;
        let index = self.state_with_expiry(args)?;
        self.um(target).states.lists[index].expire = expire;
        Some(index)
    }

    /// Apply a curse and its associated state to one unit.
    pub(super) fn apply_curse_to_unit(&mut self, unit: UnitId, a: &CurseArgs) -> bool {
        if a.register {
            if self.u(unit).kind != UNIT_MONSTER {
                return false;
            }
            // Neutral alignment is 2 in the area.
            if AiHost::alignment(self, unit) == 2 {
                return false;
            }
            if !self.can_switch_ai(unit, ai_special_from_state(a.state)) {
                return false;
            }
        }
        let mut value = 0;
        if a.stats[0] >= 0 {
            value = self.clamp_resist_penalty(unit, a.stats[0], a.values[0]);
            if value == 0 {
                return false;
            }
        }
        if !self.validate_attackable_target(a.caster, unit) {
            return false;
        }
        let args = StateArgs {
            unit: a.caster,
            target: unit,
            skill: a.skill as u32,
            skill_level: a.level,
            duration_frames: a.duration,
            stat: if a.stats[0] >= 0 { a.stats[0] as u32 } else { u32::MAX },
            skill_calc: value,
            state: a.state,
        };
        let expire = if a.register { Expire::NecCurse } else { Expire::Default };
        // A refresh retains the original callback. A rejected curse must not reattach AI.
        let Some(index) = self.set_state_with_expiry_list(args, expire) else { return false };
        if a.register {
            // Assign the curse's special AI state.
            let fid = ai_special_from_state(a.state);
            self.attach_ai(unit, fid);
        }
        let count = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        for k in 1..6 {
            if a.stats[k] < 0 || a.stats[k] >= count {
                continue;
            }
            let v = self.clamp_resist_penalty(unit, a.stats[k], a.values[k]);
            if v != 0 {
                // Assume refreshing a curse replaces its stat value so equal levels do not stack.
                self.um(unit).states.lists[index].set_stat(a.stats[k] as u32, v, 0);
            }
        }
        item_events::sync_state_item_events(self.st, unit, a.stats);
        if a.anim {
            self.update_anim_speed(unit);
        }
        if a.events[0] >= 0 && a.funcs[0] > 0 {
            self.st.combat.sorc.remove_events(unit, 1, a.state as i32);
            // The loop tests entry 0 each time: all three entries register.
            for k in 0..3 {
                let event = UnitEvent { kind: a.events[k] as u8, skill: a.skill, level: a.level, func: a.funcs[k], queue: 1, owner: a.state as i32 };
                self.st.combat.sorc.add_event(unit, event);
            }
        }
        let frame = self.now();
        self.nec_log(NecEvent::Curse { frame, caster: a.caster, target: unit, state: a.state, duration: a.duration });
        true
    }

    /// Apply a curse to eligible units in the area.
    fn cast_curse_aoe(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.cast_curse_aoe_at(caster, skill_id, level, row, None)
    }

    pub(super) fn cast_curse_aoe_at(
        &mut self,
        caster: UnitId,
        skill_id: i32,
        level: i32,
        row: &SkillRow,
        origin: Option<(i32, i32)>,
    ) -> bool {
        let isc = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        if row.aurastat[0] < -1 || row.aurastat[0] >= isc {
            return false;
        }
        if row.auratargetstate < 0 || !self.st.class_rules(caster).states.valid(row.auratargetstate as u32) {
            return false;
        }
        self.st.combat.do_done.insert(caster);
        let register = registers_expire(row.auratargetstate);
        let range = self.skill_calc_value(caster, row.aurarangecalc, skill_id, level);
        let mut duration = self.skill_calc_value(caster, row.auralencalc, skill_id, level);
        if register {
            duration = self.curse_divisor(duration);
        }
        let (stats, values, anim) = self.curse_stats(caster, skill_id, level, row, 0);
        let args = CurseArgs {
            caster,
            skill: skill_id,
            level,
            duration,
            register,
            anim,
            stats,
            values,
            state: row.auratargetstate as u32,
            events: row.auraevent,
            funcs: row.auraeventfunc,
        };
        let flags = row.aurafilter as u32;
        if let Some(at) = origin {
            for unit in self.units_in_range(caster, at, range, flags, None) {
                self.apply_curse_to_unit(unit, &args);
            }
        } else {
            self.apply_area_effect_from(aura::AreaSource::TargetOrCursor(caster), range, flags, false, |ctx, unit| {
                ctx.apply_curse_to_unit(unit, &args)
            });
        }
        true
    }

    /// Apply single-target Dim Vision from an item event.
    pub(super) fn apply_dim_vision_single(&mut self, caster: UnitId, target: UnitId, skill_id: i32, level: i32) {
        let row = self.skill_row(skill_id);
        let raw_len = self.skill_calc_value(caster, row.auralencalc, skill_id, level);
        let duration = self.curse_divisor(raw_len);
        let (stats, values, anim) = self.curse_stats(caster, skill_id, level, &row, 0);
        let args = CurseArgs {
            caster,
            skill: skill_id,
            level,
            duration,
            register: true,
            anim,
            stats,
            values,
            state: STATE_DIMVISION,
            events: row.auraevent,
            funcs: row.auraeventfunc,
        };
        self.apply_curse_to_unit(target, &args);
    }

    /// Require a hostile, living, attackable monster outside town that can switch AI.
    fn validate_corpse_target(&mut self, caster: UnitId, unit: UnitId) -> bool {
        AiHost::alignment(self, unit) == 0
            && self.can_switch_ai(unit, 0x13)
            && !self.mode_zero_death(unit)
            && !self.unit_in_town(unit)
            && HitHost::can_attack(self, caster, unit)
    }

    /// The limit applies to the switch mode, independently of the monster's animation.
    pub(in crate::monster::live) fn set_switch_ai_target(&mut self, unit: UnitId, kind: i32, guid: u32) -> bool {
        if self.u(unit).kind != UNIT_MONSTER || kind >= 5 || !self.st.class_rules(unit).class.flag(FLAG_SWITCHAI) {
            return false;
        }
        self.st.combat.summon.switch_ai.insert(unit, (kind, guid));
        let frame = self.now();
        self.nec_log(NecEvent::SwitchAi { frame, unit, kind, guid });
        true
    }

    /// Set area alignment (0 hostile, 1 friendly, 2 neutral). The count flag controls spawn
    /// accounting.
    fn set_alignment(&mut self, unit: UnitId, alignment: i32, count: bool) {
        if !crate::monster::live::quest_hooks::set_alignment(self.st, unit, alignment, count) {
            return;
        }
        // The alignment stat swaps friendly and neutral values relative to the area.
        let value = match alignment {
            1 => 2,
            2 => 1,
            other => other,
        };
        let index = match self.u(unit).states.by_state(STATE_ALIGNMENT) {
            Some(index) => index,
            None => {
                let (kind, guid) = (self.u(unit).kind, self.u(unit).guid);
                let mut list = StatList::new(0, 0, kind, guid);
                list.state = STATE_ALIGNMENT;
                self.um(unit).states.attach(list);
                self.set_state(unit, STATE_ALIGNMENT, true);
                self.u(unit).states.by_state(STATE_ALIGNMENT).expect("attached alignment list")
            }
        };
        // Replace the previous stat value.
        self.um(unit).states.lists[index].set_stat(UNITSTAT_ALIGNMENT, value, 0);
        self.toggle_gfx(unit, STATE_ALIGNMENT);
    }

    /// Attract makes the target neutral and redirects nearby hostile monsters toward it.
    fn cast_corpse_skill(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(caster).target else { return false };
        if !self.validate_corpse_target(caster, target) {
            return false;
        }
        let isc = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        if row.aurastat[0] < -1 || row.aurastat[0] >= isc || row.auratargetstate < 0 || !self.st.class_rules(caster).states.valid(row.auratargetstate as u32) {
            return false;
        }
        self.st.combat.do_done.insert(caster);
        self.set_alignment(target, 2, true);
        self.st.ai.add_node(target, 9);
        self.free_monster_minions(target);
        let range = self.skill_calc_value(caster, row.aurarangecalc, skill_id, level);
        let length = self.skill_calc_value(caster, row.auralencalc, skill_id, level);
        let duration = self.curse_divisor(length);
        let (kind, guid) = (if self.u(target).kind == UNIT_PLAYER { 1 } else { 2 }, self.u(target).guid);
        let at = self.u(target).pos;
        for unit in self.units_in_range(caster, at, range, row.aurafilter as u32, None) {
            if !self.validate_corpse_target(caster, unit) {
                continue;
            }
            self.set_switch_ai_target(unit, kind, guid);
            self.remove_kind(unit, EVENT_AI_RESET);
            let frame = self.now().wrapping_add(duration as u32);
            self.set_event_kind(unit, EVENT_AI_RESET, frame, 0, 0);
        }
        let args = StateArgs {
            unit: caster,
            target,
            skill: skill_id as u32,
            skill_level: level,
            duration_frames: duration,
            stat: u32::MAX,
            skill_calc: 0,
            state: row.auratargetstate as u32,
        };
        self.state_with_expire(args, Expire::NecShred);
        let frame = self.now();
        self.nec_log(NecEvent::Curse { frame, caster, target, state: row.auratargetstate as u32, duration });
        true
    }

    /// Test eligibility for revival.
    fn validate_revive_target(&mut self, caster: UnitId, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER
            && AiHost::alignment(self, unit) == 0
            && HitHost::can_attack(self, caster, unit)
            && !self.mode_zero_death(unit)
            && self.can_switch_ai(unit, 0xB)
    }

    /// Temporarily change the target's allegiance.
    fn apply_convert_to_unit(&mut self, unit: UnitId, a: &CurseArgs) -> bool {
        if !self.validate_revive_target(a.caster, unit) {
            return false;
        }
        let mut stat0 = a.stats[0];
        let mut value = 0;
        if stat0 >= 0 {
            value = self.clamp_resist_penalty(unit, stat0, a.values[0]);
            if value == 0 {
                stat0 = -1;
            }
        }
        let args = StateArgs {
            unit: a.caster,
            target: unit,
            skill: a.skill as u32,
            skill_level: a.level,
            duration_frames: a.duration,
            stat: if stat0 >= 0 { stat0 as u32 } else { u32::MAX },
            skill_calc: value,
            state: a.state,
        };
        let Some(index) = self.state_with_expire(args, Expire::NecConvert) else { return false };
        let count = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        for k in 1..6 {
            if a.stats[k] < 0 || a.stats[k] >= count {
                continue;
            }
            let v = self.clamp_resist_penalty(unit, a.stats[k], a.values[k]);
            if v != 0 {
                self.um(unit).states.lists[index].set_stat(a.stats[k] as u32, v, 0);
            }
        }
        item_events::sync_state_item_events(self.st, unit, a.stats);
        if a.anim {
            self.update_anim_speed(unit);
        }
        self.confuse_target(unit, a.duration);
        let frame = self.now();
        self.nec_log(NecEvent::Curse { frame, caster: a.caster, target: unit, state: a.state, duration: a.duration });
        true
    }

    pub(super) fn confuse_target(&mut self, unit: UnitId, duration: i32) {
        self.set_alignment(unit, 2, true);
        self.st.ai.add_node(unit, 9);
        self.set_switch_ai_target(unit, 3, 0);
        self.remove_kind(unit, EVENT_AI_RESET);
        let frame = self.now().wrapping_add(duration as u32);
        self.set_event_kind(unit, EVENT_AI_RESET, frame, 0, 0);
    }

    /// Apply Confuse in an area.
    fn cast_convert_aoe(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let isc = self.summon_rules().map_or(0, |r| r.stat_events.len() as i32);
        if row.aurastat[0] < -1 || row.aurastat[0] >= isc || row.auratargetstate < 0 || !self.st.class_rules(caster).states.valid(row.auratargetstate as u32) {
            return false;
        }
        self.st.combat.do_done.insert(caster);
        let range = self.skill_calc_value(caster, row.aurarangecalc, skill_id, level);
        let length = self.skill_calc_value(caster, row.auralencalc, skill_id, level);
        let duration = self.curse_divisor(length);
        let (mut stats, mut values, anim) = self.curse_stats(caster, skill_id, level, row, 1);
        stats[0] = 0;
        values[0] = 0;
        let args = CurseArgs {
            caster,
            skill: skill_id,
            level,
            duration,
            register: false,
            anim,
            stats,
            values,
            state: row.auratargetstate as u32,
            events: [-1; 3],
            funcs: [0; 3],
        };
        let at = self.target_or_cursor(caster);
        let at = if at == (0, 0) { self.u(caster).pos } else { at };
        for unit in self.units_in_range(caster, at, range, row.aurafilter as u32, None) {
            self.apply_convert_to_unit(unit, &args);
        }
        true
    }

    /// Consume a corpse to raise a skeleton or skeletal mage.
    fn raise_skeleton(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(corpse) = self.nec_corpse_target(caster) else { return false };
        if !self.corpse_consumable(corpse, false) {
            return false;
        }
        self.apply_blood_cost(caster);
        let (class, summon_mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = row.pettype as i8 as i32;
        if pet_type < 0 || pet_type >= self.summon_rules().map_or(0, |r| r.pet_types.len() as i32) {
            return false;
        }
        let at = self.u(corpse).pos;
        // The pet broadcast is immediate. The room update removes the corpse before
        // assigning the summon, so skip direct removal for previously revealed clients.
        if self.st.loot.is_some() && self.u(corpse).room.is_some() {
            self.alloc_drlg_delete(corpse);
            self.um(corpse).revealed.clear();
        }
        self.free_unit(corpse);
        let calc = self.skill_calc_value(caster, row.petmax, skill_id, level);
        let cast = PetCast { owner: caster, class, mode: summon_mode, flags: 1, at, pet_type, skill_calc: calc, function_id: 0 };
        let Some(summon) = self.create_summon(cast) else { return false };
        self.set_summon_base_stats(caster, summon, 0, level);
        self.dispatch_summon_mastery(caster, summon, skill_id, level);
        self.apply_summon_buffs(caster, summon, skill_id, level, 0);
        self.apply_summon_resist_passive(caster, summon);
        self.create_player_node(caster, summon);
        true
    }

    /// Golems and native demons share the placement, initialization and ownership path.
    pub(super) fn summon_servant(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(caster);
        let count = self.summon_rules().map_or(0, |r| r.monstats_count);
        if row.summon < 0 || row.summon >= count {
            return false;
        }
        let pet_type = self.summon_pet_type(skill_id);
        let summon_mode = if (row.summode as u8) >= 0x10 { 1 } else { row.summode as u8 as u32 };
        let calc = self.skill_calc_value(caster, row.petmax, skill_id, level);
        let cast = PetCast { owner: caster, class: row.summon, mode: summon_mode, flags: 0, at: (0, 0), pet_type, skill_calc: calc, function_id: 0 };
        let Some(summon) = self.create_summon(cast) else { return false };
        self.set_summon_base_stats(caster, summon, 0, level);
        self.apply_summon_buffs(caster, summon, skill_id, level, 0);
        if self.st.rules.native_d2r && matches!(skill_id, 373 | 376 | 377) {
            self.register_warlock_minion(summon, skill_id, level);
            self.demon_passives(caster, summon, skill_id, level);
        }
        self.apply_summon_resist_passive(caster, summon);
        self.send_pet_ally_info(caster, summon);
        self.create_player_node(caster, summon);
        true
    }

    /// Return the index of an identified, unowned metal item on the ground.
    pub(crate) fn ground_item_for_iron_golem(&self, player: UnitId) -> Option<usize> {
        let guid = *self.st.combat.summon.item_target.get(&player)?;
        let loot = self.st.loot.as_ref()?;
        let index = loot.find(guid)?;
        let item = &loot.items[index].item;
        let row = loot.data.tables.item(item.class_id)?;
        (item.mode == 3 && row.bitfield1() & 2 != 0 && item.flags & crate::item::generate::flag::IDENTIFIED != 0).then_some(index)
    }

    /// Spawn an Iron Golem at the item, remove the item from the ground and equip it on the
    /// golem. Initialize the summon, notify the caster and register ownership.
    fn iron_golem(&mut self, caster: UnitId, skill_id: i32, level: i32) -> bool {
        let Some(index) = self.ground_item_for_iron_golem(caster) else { return false };
        self.st.combat.do_done.insert(caster);
        let (class, summon_mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = self.summon_pet_type(skill_id);
        let row = self.skill_row(skill_id);
        let calc = self.skill_calc_value(caster, row.petmax, skill_id, level);
        let at = self.st.loot.as_ref().map_or(self.u(caster).pos, |l| l.items[index].item.pos);
        let cast = PetCast { owner: caster, class, mode: summon_mode, flags: 1, at, pet_type, skill_calc: calc, function_id: 0 };
        let Some(golem) = self.create_summon(cast) else { return false };
        if let Some(loot) = self.st.loot.as_mut() {
            let data = std::sync::Arc::clone(&loot.data);
            let mut item = loot.take_from_ground(&mut self.st.map, index);
            let body = data.tables.item_type_row(item.item_type).map_or(0, |t| t.body().1);
            let request = super::summon::SummonItem { loc: body, code: item.code, item_level: item.item_level, quality: item.quality };
            self.st.combat.summon.items.entry(golem).or_default().push(request);
            // Remove the item from play even if equipping it fails.
            item.mode = crate::item::generate::mode::CURSOR;
            let guid = item.guid;
            let equipped = self.equip_item_to_body_loc(golem, item, body, &data);
            let frame = self.now();
            self.summon_log(super::summon::SummonEvent::Equip { frame, unit: golem, item: request, guid: equipped.then_some(guid) });
        }
        self.st.combat.summon.item_target.remove(&caster);
        self.set_summon_base_stats(caster, golem, 0, level);
        self.apply_summon_buffs(caster, golem, skill_id, level, 0);
        self.apply_summon_resist_passive(caster, golem);
        self.send_pet_ally_info(caster, golem);
        self.create_player_node(caster, golem);
        true
    }

    /// End guided flight in town or when the owner dies or leaves. Keep the current path for
    /// invalid targets. Steer before movement every `Param1` frames (default five) at collision
    /// distances 4 through 24.
    pub(crate) fn guided_missile(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let owner = flight.owner;
        let here = cell(flight.fixed);
        if !self.missile_owner_present(owner) || self.mode_zero_death(owner) || self.flight_in_town(&flight) {
            self.retire(guid, here, Retire::Expired);
            return;
        }
        if flight.target_xy.0 & 1 == 0 {
            return;
        }
        let Some(target) = self.missile_target(guid) else { return };
        if self.mode_zero_death(target) || !self.can_attack_target(owner, target) {
            return;
        }
        let period = if row.param[0] <= 0 { 5 } else { row.param[0] };
        if flight.remaining % period != 0 {
            return;
        }
        let distance = missile_collision_distance(here, row.size, self.u(target).pos, AiHost::unit_size_x(self, target));
        if (4..=0x18).contains(&distance) {
            self.guided_steer(guid, target, distance);
        }
    }

    /// Grow one Bone Wall segment on each cell change. Link it to the wall in `TargetX` and
    /// decrement `TargetY`. A dead caster can still grow the wall while registered.
    pub(crate) fn bone_wall_maker(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let owner = flight.owner;
        if !self.missile_owner_present(owner) || flight.target_xy.1 == 0 {
            let here = cell(flight.fixed);
            self.retire(guid, here, Retire::Expired);
            return;
        }
        if !flight.moved {
            return;
        }
        let (class, summon_mode) = self.summon_class(flight.skill);
        if class < 0 {
            return;
        }
        let pet_type = self.summon_pet_type(flight.skill);
        let Some(wall) = self.find_monster(flight.target_xy.0 as u32) else { return };
        let at = cell(flight.fixed);
        let cast = PetCast { owner, class, mode: summon_mode, flags: 0xD, at, pet_type, skill_calc: 0, function_id: 0 };
        let Some(piece) = self.create_summon(cast) else { return };
        self.assign_minion_owner(piece, Some(wall), false, false);
        self.add_minion_to_list(wall, Some(piece));
        self.init_umods(piece, 0xF, false);
        self.apply_summon_buffs(owner, piece, flight.skill, flight.level, 0);
        self.store_owner(piece, Some(owner));
        self.st.ai.add_node(piece, 9);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.1 -= 1;
        }
    }

    /// Require a revivable corpse whose class allows AI changes.
    fn corpse_consumed_check(&mut self, unit: UnitId) -> bool {
        self.u(unit).kind == UNIT_MONSTER
            && self.st.class_rules(unit).class.flag2(8)
            && self.mode_zero_death(unit)
            && self.corpse_consumable(unit, false)
            && self.can_switch_ai(unit, 7)
    }

    /// Assume removing corpse collision frees the current cell. Revive in neutral mode without a
    /// position search.
    fn revive_corpse(&mut self, unit: UnitId) {
        self.st.combat.summon.set_flag(unit, uflag::NOXP, true);
        self.st.combat.summon.set_flag(unit, uflag::NOTC, true);
        self.reschedule_think(unit);
        let at = self.u(unit).pos;
        let change = ModeChange { mode: mode::NEUTRAL, target: None, x: at.0, y: at.1, path_type: None };
        self.lifecycle_transition(unit, change, true);
        self.free_monster_minions(unit);
        self.remove_kind(unit, skill_sor::EVENT_PERIODIC_SKILLS);
    }

    /// Revive the selected corpse.
    fn revive(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let pet_type = self.summon_pet_type(skill_id);
        let Some(target) = self.nec_corpse_target(caster) else { return false };
        if !self.corpse_consumed_check(target) {
            return false;
        }
        self.apply_blood_cost(caster);
        self.revive_corpse(target);
        let rules = self.st.class_rules(target);
        let target_level = self.u(target).stat(stat::LEVEL);
        let scaled = crate::monster::live::level_scaled(rules, self.st.rules.multiplayer, target_level, 1);
        let roll = self.um(target).seed.draw_below(scaled.max_hp - scaled.min_hp + 1) as i32;
        let mut hp = roll.wrapping_add(scaled.min_hp) << 8;
        let u = self.um(target);
        u.set(stat::MAXHP, hp);
        u.set(stat::HITPOINTS, hp);
        let caster_level = self.u(caster).stat(stat::LEVEL);
        if target_level != 0 && caster_level < target_level {
            hp = apply_percent(hp, caster_level, target_level).max(1);
            let u = self.um(target);
            u.set(stat::MAXHP, hp);
            u.set(stat::HITPOINTS, hp);
            u.set(stat::LEVEL, caster_level);
        }
        self.apply_summon_buffs(caster, target, skill_id, level, 0);
        // Apply the revived monster's stats and ownership.
        self.assign_minion_owner(target, Some(caster), false, false);
        self.set_owner_guid_and_type(target, caster);
        self.remove_kind(target, EVENT_AI_THINK);
        let frame = self.now() + 0xF;
        self.set_event_kind(target, EVENT_AI_THINK, frame, 0, 0);
        // Join the player side without changing the spawn count.
        self.set_alignment(target, 1, false);
        self.st.combat.summon.switch_ai.remove(&target);
        self.st.combat.summon.set_flag(target, uflag::ISREVIVE, true);
        self.set_state(target, STATE_REVIVE, true);
        let life = self.skill_calc_value(caster, row.calc[1], skill_id, level);
        if life > 0 {
            self.init_umods(target, 0x15, false);
            let frame = self.now().wrapping_add(life as u32);
            self.set_event_kind(target, EVENT_UMOD, frame, 0, 0);
        }
        let calc = self.skill_calc_value(caster, row.petmax, skill_id, level);
        self.resummon_pet(caster, Some(target), pet_type, calc);
        self.create_player_node(caster, target);
        crate::monster::live::refresh_monster_collision(self.st, target);
        let frame = self.now();
        self.nec_log(NecEvent::Revive { frame, owner: caster, unit: target, hp });
        true
    }

    /// Detonate the selected corpse.
    pub(super) fn corpse_explosion(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(corpse) = self.nec_corpse_target(caster) else { return false };
        if !self.is_selectable_corpse(corpse) {
            return false;
        }
        self.set_state(corpse, STATE_CORPSE_NODRAW, true);
        self.detonate_corpse(caster, corpse, skill_id, level, row, 0)
    }

    /// A killed event runs before the dying monster becomes a selectable corpse.
    pub(super) fn detonate_corpse(&mut self, caster: UnitId, corpse: UnitId, skill_id: i32, level: i32, row: &SkillRow, result_flags: u16) -> bool {
        let mut life = self.u(corpse).stat(stat::MAXHP);
        let target_level = self.u(corpse).stat(stat::LEVEL);
        if self.u(corpse).kind == UNIT_MONSTER {
            let scaled = crate::monster::live::level_scaled(self.st.class_rules(corpse), self.st.rules.multiplayer, target_level, 1);
            life = (scaled.min_hp + scaled.max_hp) << 7;
        }
        let at = self.u(corpse).pos;
        let range = self.skill_calc_value(caster, row.aurarangecalc, skill_id, level);
        let (phys_range, elem_range) = (range / 2, (range + 1) / 2);
        let calc = [0, 1, 2].map(|k| self.skill_calc_value(caster, row.calc[k], skill_id, level));
        let caster_level = self.u(caster).stat(stat::LEVEL);
        let elemental = row.etype != 0;
        let (total, elem, phys) = corpse_explosion_roll(&mut self.um(corpse).seed, life, calc, caster_level, target_level, elemental);
        let mut damage = Damage::default();
        if elem > 0 || (elemental && calc[2].clamp(0, 100) > 0) {
            let length = self.skill_calc(caster, |c| c.elemental_length(skill_id, level));
            let seed = &mut self.um(caster).seed;
            skill_cast::append_damage(&mut damage, seed, row.etype, elem, length);
        }
        damage.phys = phys;
        damage.result_flags |= result_flags;
        let frame = self.now();
        self.nec_log(NecEvent::CorpseExplosion { frame, caster, corpse, damage: total, phys });
        if skill_id == i32::from(d2_server_drlg::ragdoll_mod::SKILL_CORPSE_EXPLOSION)
            && d2_server_drlg::ragdoll_mod::is_ragdoll_active()
        {
            d2_server_drlg::ragdoll_mod::record_ragdoll_blast(
                d2_server_drlg::ragdoll_mod::RagdollBlast {
                    origin_x: at.0,
                    origin_y: at.1,
                    skill_id: d2_server_drlg::ragdoll_mod::SKILL_CORPSE_EXPLOSION,
                    radius: elem_range.max(6),
                    exclude_corpse_id: Some(self.u(corpse).guid),
                },
            );
        }
        let flags = if row.aurafilter == 0 { DEFAULT_AREA_FLAGS } else { row.aurafilter as u32 };
        if elem_range <= 0 {
            return true;
        }
        for unit in self.units_in_range(caster, at, elem_range, flags, Some(caster)) {
            if unit == corpse {
                continue;
            }
            let mut hit = damage.clone();
            if distance_squared(at, self.u(unit).pos) > phys_range * phys_range {
                hit.phys = 0;
            }
            self.apply_damage_to_unit(caster, unit, &mut hit, true);
            self.get_hit_calculation(caster, unit, &mut hit);
            let frame = self.now();
            self.log(Event::Hit { frame, attacker: caster, victim: unit, result: hit.result_flags, damage: hit.dmg_total, hit_class: hit.hit_class });
        }
        true
    }

    /// Spawn the central wall and launch two missiles to grow it sideways.
    fn bone_wall(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let at = self.target_or_cursor(caster);
        if at.0 == 0 || at.1 == 0 || self.room_near(caster, at).is_none_or(|room| self.st.map.room_in_town(Some(room))) {
            return false;
        }
        self.st.combat.do_done.insert(caster);
        let (class, summon_mode) = self.summon_class(skill_id);
        if class < 0 {
            return false;
        }
        let pet_type = self.summon_pet_type(skill_id);
        let calc = self.skill_calc_value(caster, row.petmax, skill_id, level);
        let cast = PetCast { owner: caster, class, mode: summon_mode, flags: 9, at, pet_type, skill_calc: calc, function_id: 0 };
        let Some(wall) = self.create_summon(cast) else { return false };
        self.assign_minion_owner(wall, Some(caster), false, true);
        self.init_umods(wall, 0xF, false);
        self.apply_summon_buffs(caster, wall, skill_id, level, 0);
        self.st.ai.add_node(wall, 9);
        let (x, y) = self.u(wall).pos;
        let length = self.skill_calc_value(caster, row.calc[1], skill_id, level) / 2;
        let missile = row.srvmissile[1];
        if length > 1 && missile >= 0 && self.missile_row(missile as usize).is_some() {
            let (cx, cy) = self.u(caster).pos;
            let (mut dx, dy) = (cx - x, cy - y);
            if dx == 0 && dy == 0 {
                dx = 1;
            }
            for aim in [(x - dy, y + dx), (x + dy, y - dx)] {
                let args = MissileArgs { id: missile as usize, skill: skill_id, level, origin: Some((x, y)), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
                // Store the wall GUID and remaining segment count for the growth handler.
                if let Some(guid) = self.creating_missile(caster, &args)
                    && let Some(flight) = self.st.combat.flights.get_mut(&guid)
                {
                    flight.target_xy = (self.st.units[wall as usize].guid as i32, length);
                }
            }
        }
        true
    }

    /// Spawn a summon at a specified cell.
    fn create_summon_at(&mut self, caster: UnitId, at: (i32, i32), skill_id: i32, level: i32) -> Option<UnitId> {
        let (class, summon_mode) = self.summon_class(skill_id);
        if class < 0 || self.in_town_near(caster, at) {
            return None;
        }
        let pet_type = self.summon_pet_type(skill_id);
        let row = self.skill_row(skill_id);
        let calc = self.skill_calc_value(caster, row.petmax, skill_id, level);
        let cast = PetCast { owner: caster, class, mode: summon_mode, flags: 9, at, pet_type, skill_calc: calc, function_id: 0 };
        let summon = self.create_summon(cast)?;
        self.apply_summon_buffs(caster, summon, skill_id, level, 0);
        self.init_umods(summon, 0xF, false);
        self.st.ai.add_node(summon, 9);
        Some(summon)
    }

    /// Build twelve Bone Prison segments around the cursor. The caster owns the first and that
    /// segment owns the rest.
    fn bone_prison(&mut self, caster: UnitId, skill_id: i32, level: i32) -> bool {
        let at = self.target_or_cursor(caster);
        if at.0 == 0 || at.1 == 0 {
            return false;
        }
        self.st.combat.do_done.insert(caster);
        let mut first: Option<UnitId> = None;
        for k in 0..12 {
            let point = (at.0 + BONE_PRISON_DX[k], at.1 + BONE_PRISON_DY[k]);
            let Some(piece) = self.create_summon_at(caster, point, skill_id, level) else { continue };
            match first {
                None => {
                    first = Some(piece);
                    self.assign_minion_owner(piece, Some(caster), false, true);
                }
                Some(head) => {
                    self.assign_minion_owner(piece, Some(head), false, false);
                    self.add_minion_to_list(head, Some(piece));
                }
            }
            self.store_owner(piece, Some(caster));
        }
        true
    }

    /// Make the corpse unselectable and launch a radial pattern of poison missiles.
    fn poison_explosion(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let missile = row.srvmissile[1];
        if missile < 0 || self.missile_row(missile as usize).is_none() {
            return true;
        }
        let Some(corpse) = self.nec_corpse_target(caster) else { return false };
        if !self.is_selectable_corpse(corpse) {
            return false;
        }
        self.set_state(corpse, STATE_CORPSE_NOSELECT, true);
        let at = self.u(corpse).pos;
        self.spawn_radial_pattern(caster, at, missile, skill_id, level, 0, 2, 0);
        true
    }

    // ---- start and do dispatch ----

    /// Dispatch Necromancer skill starts 15 through 21.
    pub(crate) fn nec_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        let target = self.u(player).target;
        match row.srvstfunc {
            15 => self.nec_corpse_target(player).is_some_and(|t| !self.unit_in_town(t) && self.corpse_consumable(t, false)),
            16 => {
                let Some(t) = target else { return false };
                if self.unit_in_town(t) {
                    return false;
                }
                let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
                let mut damage = Damage::default();
                let expansion = i32::from(self.st.rules.expansion);
                damage.result_flags = hit::calculate_hit_check(self, player, t, tohit, 0, expansion);
                if damage.result_flags & 1 != 0 {
                    damage.en_dmg_pct = self.skill_calc_value(player, row.calc[0], skill_id, level);
                    if row.etype > 0 {
                        damage.conv_pct = self.skill_calc_value(player, row.calc[3], skill_id, level);
                        if damage.conv_pct > 0 {
                            damage.conv = row.etype as u8;
                        }
                        self.set_damage_on_event(player, &mut damage, skill_id, level, &row);
                    }
                }
                let src = if row.src_dam == 0 { 0x80 } else { row.src_dam as u8 };
                self.calculate_and_apply_damage(player, t, &mut damage, src);
                true
            }
            17 => self.nec_corpse_target(player).is_some_and(|t| !self.unit_in_town(t) && self.is_selectable_corpse(t)),
            18 => true,
            19 => target.is_some_and(|t| !self.unit_in_town(t)),
            20 => self.ground_item_for_iron_golem(player).is_some(),
            21 => self.nec_corpse_target(player).is_some_and(|t| self.corpse_consumed_check(t)),
            _ => {
                self.unported(player, "skill start function outside the ported sets");
                true
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn nec_do(&mut self, player: UnitId, skill_id: i32, level: i32) {
        self.nec_do_func(player, skill_id, level);
    }

    /// Golems and Bone Wall report placement failure before release costs are applied.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn nec_do_func(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let func = self.skill_row(skill_id).srvdofunc;
        self.nec_do_with_func(player, skill_id, level, func)
    }

    /// Dispatch a specific Necromancer effect function (used by `dispatch_srvdofunc` and charge releases).
    pub(super) fn nec_do_with_func(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill_id);
        match func {
            30 => {
                self.cast_curse_aoe(player, skill_id, level, &row);
            }
            31 => {
                self.raise_skeleton(player, skill_id, level, &row);
            }
            32 => {
                self.st.combat.do_done.insert(player);
                if let Some(target) = self.u(player).target {
                    self.process_combat_queue_entry(player, target);
                }
            }
            55 => {
                self.corpse_explosion(player, skill_id, level, &row);
            }
            56 => return self.summon_servant(player, skill_id, level, &row),
            57 => {
                self.iron_golem(player, skill_id, level);
            }
            58 => {
                self.revive(player, skill_id, level, &row);
            }
            59 => {
                self.cast_corpse_skill(player, skill_id, level, &row);
            }
            60 => return self.bone_wall(player, skill_id, level, &row),
            61 => {
                self.cast_convert_aoe(player, skill_id, level, &row);
            }
            62 => {
                self.bone_prison(player, skill_id, level);
            }
            63 => {
                self.poison_explosion(player, skill_id, level, &row);
            }
            _ => self.unported(player, "Necromancer do function outside 30..=32 and 55..=63"),
        }
        true
    }

    // ---- expire callbacks ----

    /// Remove curse events and restore monster AI before normal expiry, respecting states that
    /// persist through death.
    pub(crate) fn nec_curse_expire(&mut self, unit: UnitId, state: u32) -> bool {
        self.st.combat.sorc.remove_events(unit, 1, state as i32);
        if self.u(unit).kind == UNIT_MONSTER {
            self.attach_ai(unit, 0);
        }
        self.default_expire(unit, state)
    }

    /// Restore hostility, clear the conversion state and detach ownership nodes.
    pub(crate) fn nec_alignment_expire(&mut self, unit: UnitId, state: u32) {
        self.set_alignment(unit, 0, true);
        self.set_state(unit, state, false);
        self.st.ai.remove_node(unit);
    }

    /// Clear the temporary AI target on timer 10.
    pub(crate) fn clear_switch_ai(&mut self, unit: UnitId) {
        self.st.combat.summon.switch_ai.remove(&unit);
    }

    // ---- item events ----

    /// Dispatch Necromancer item events 4, 5, 22, 23, 26 and 27.
    pub(crate) fn nec_event(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> Option<i32> {
        let result = match event.func {
            4 => self.aura_thorns(unit, other, damage, event),
            5 => self.aura_heal_target(unit, other, damage, event),
            22 => self.bone_armor_absorb(unit, damage, event),
            23 => self.blood_golem_life_steal(unit, other, damage, event),
            26 => self.blood_golem_share_damage(unit, damage),
            27 => self.item_slow_target(unit, other),
            _ => return None,
        };
        Some(result)
    }

    /// Heal up to maximum life and return the actual amount added.
    fn add_hitpoints(&mut self, unit: UnitId, amount: i32) -> i32 {
        if amount <= 0 {
            return 0;
        }
        let (mut hp, max) = (self.u(unit).stat(stat::HITPOINTS), self.u(unit).stat(stat::MAXHP));
        let mut added = amount;
        hp = hp.wrapping_add(amount);
        if hp > max {
            added += max - hp;
            hp = max;
        }
        self.um(unit).set(stat::HITPOINTS, hp);
        added
    }

    /// The caster of the list that holds `state` on `unit`.
    fn state_owner(&self, unit: UnitId, state: u32) -> Option<UnitId> {
        let index = self.u(unit).states.by_state(state)?;
        let list = &self.u(unit).states.lists[index];
        let (kind, guid) = (list.owner_type, list.owner_guid);
        self.st.units.iter().find(|u| u.kind == kind && u.guid == guid).map(|u| u.id)
    }

    /// Iron Maiden reflects a share of physical damage based on the cursed unit's type. A hostile
    /// Blood Golem attacker can drain the reflection. Split 20 percent of the drain between the
    /// owner and cursed unit, returning overflow to the owner.
    fn aura_thorns(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if !matches!(self.u(unit).kind, UNIT_PLAYER | UNIT_MONSTER) || self.mode_zero_death(unit) {
            return 0;
        }
        let Some(damage) = damage else { return 0 };
        if damage.phys <= 0 {
            return 0;
        }
        let row = self.skill_row(event.skill);
        let level = if event.level < 0 { 1 } else { event.level };
        if row.auratargetstate < 0 || !self.u(unit).state(row.auratargetstate as u32) {
            return 0;
        }
        let Some(owner) = self.state_owner(unit, row.auratargetstate as u32) else { return 0 };
        let calc = if self.u(unit).kind == UNIT_PLAYER || HitHost::merc_type(self, unit) != 0 {
            if self.u(target).kind == UNIT_PLAYER { row.calc[1] } else { row.calc[2] }
        } else {
            row.calc[0]
        };
        let pct = self.skill_calc_value(owner, calc, event.skill, level);
        let mut back = Damage { phys: apply_percent(damage.phys, pct, 100), result_flags: (row.result_flags as u16) | 0x20, hit_flags: row.hit_flags, hit_class: row.hit_class, ..Damage::default() };
        self.apply_damage_to_unit(target, unit, &mut back, true);
        self.get_hit_calculation(target, unit, &mut back);
        let frame = self.now();
        self.log(Event::Hit { frame, attacker: target, victim: unit, result: back.result_flags, damage: back.dmg_total, hit_class: back.hit_class });
        if !(self.u(target).kind == UNIT_MONSTER && self.u(target).class_id == 0x122) {
            return 1;
        }
        let d = usize::from(self.st.rules.difficulty.min(2));
        let drain = i32::from(self.st.class_rules(target).class.drain[d]);
        if drain <= 0 || AiHost::alignment(self, target) != 0 {
            return 1;
        }
        let leech = if drain != 100 { apply_percent(back.phys, drain, 100) } else { back.phys };
        let owner = self.ai_owner(unit);
        if owner.is_some_and(|o| self.mode_zero_death(o)) || self.mode_zero_death(unit) {
            return 1;
        }
        let mut heal = apply_percent(leech, 0x14, 100);
        if heal <= 0 {
            return 1;
        }
        if let Some(o) = owner {
            heal -= self.add_hitpoints(o, apply_percent(heal, 0x32, 100));
        }
        let taken = self.add_hitpoints(unit, heal);
        if let Some(o) = owner
            && heal - taken > 0
        {
            self.add_hitpoints(o, heal - taken);
        }
        self.set_unit_overlay(unit, 0x97);
        if let Some(o) = owner {
            self.set_unit_overlay(o, 0x97);
        }
        let frame = self.now();
        self.nec_log(NecEvent::ThornsLeech { frame, golem: target, unit, owner, leech, heal });
        1
    }

    /// Life Tap heals the attacker for `calc[0]` percent of physical damage.
    fn aura_heal_target(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        if !matches!(self.u(unit).kind, UNIT_PLAYER | UNIT_MONSTER) || !matches!(self.u(target).kind, UNIT_PLAYER | UNIT_MONSTER) {
            return 0;
        }
        if self.mode_zero_death(target) {
            return 0;
        }
        let Some(damage) = damage else { return 0 };
        if damage.phys <= 0 {
            return 0;
        }
        let row = self.skill_row(event.skill);
        let level = if event.level < 0 { 1 } else { event.level };
        if row.auratargetstate < 0 || !self.u(unit).state(row.auratargetstate as u32) {
            return 0;
        }
        let Some(owner) = self.state_owner(unit, row.auratargetstate as u32) else { return 0 };
        let pct = self.skill_calc_value(owner, row.calc[0], event.skill, level);
        let heal = apply_percent(damage.phys, pct, 100);
        let (mut hp, max) = (self.u(target).stat(stat::HITPOINTS), self.u(target).stat(stat::MAXHP));
        if hp <= 0 || max <= 0 {
            return 0;
        }
        hp = hp.wrapping_add(heal).max(1).min(max);
        self.um(target).set(stat::HITPOINTS, hp);
        if row.prgoverlay > 0 {
            self.set_unit_overlay(target, row.prgoverlay);
        }
        1
    }

    /// Bone Armor absorbs physical damage and updates its gauge in steps of five. Remove the
    /// state when depleted.
    fn bone_armor_absorb(&mut self, unit: UnitId, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Some(damage) = damage else { return 0 };
        let row = self.skill_row(event.skill);
        if row.aurastate < 0 {
            return 0;
        }
        let state = row.aurastate as u32;
        let Some(index) = self.u(unit).states.by_state(state) else { return 0 };
        if row.aurastat[1] < 0 {
            return 0;
        }
        let delta = self.u(unit).states.lists[index].base(row.aurastat[1] as u32);
        if delta <= 0 {
            return 0;
        }
        if row.aurastat[0] < 0 {
            return 0;
        }
        let stat_id = row.aurastat[0] as u32;
        let mut left = self.u(unit).states.lists[index].base(stat_id);
        let mut absorbed = 0;
        if left > 0 {
            let incoming = damage.phys;
            if left <= incoming {
                damage.phys = incoming - left;
                absorbed = left;
                left = 0;
            } else {
                left -= incoming;
                absorbed = incoming;
                damage.phys = 0;
            }
            // Treat the remaining armor as the new stat value.
            self.um(unit).states.lists[index].set_stat(stat_id, left, 0);
            item_events::sync_state_item_events(self.st, unit, [row.aurastat[0]]);
        }
        if left != 0 {
            let value = apply_percent(left, 100, delta);
            let gauge = self.u(unit).states.lists[index].base(STAT_UNSENTPARAM1);
            if (value - gauge).abs() >= 5 {
                self.um(unit).states.lists[index].set_stat(STAT_UNSENTPARAM1, value, 0);
            }
        } else {
            self.set_state(unit, state, false);
            self.remove_stat_list(unit, index);
        }
        let frame = self.now();
        self.nec_log(NecEvent::BoneArmor { frame, unit, absorbed, left });
        1
    }

    /// Distribute Blood Golem life steal.
    fn blood_golem_life_steal(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        let Some(damage) = damage else { return 0 };
        let kind = self.u(target).kind;
        if !matches!(kind, UNIT_PLAYER | UNIT_MONSTER) {
            return 0;
        }
        let mut pct = 100;
        if kind == UNIT_MONSTER {
            let d = usize::from(self.st.rules.difficulty.min(2));
            pct = i32::from(self.st.class_rules(target).class.drain[d]);
            if pct <= 0 {
                return 0;
            }
        }
        if AiHost::alignment(self, target) != 0 {
            return 0;
        }
        let mut leech = damage.phys;
        if pct != 100 {
            leech = apply_percent(leech, pct, 100);
        }
        leech = leech.min(self.u(target).stat(stat::HITPOINTS));
        let owner = self.ai_owner(unit);
        if owner.is_some_and(|o| self.mode_zero_death(o)) || self.mode_zero_death(unit) {
            return 0;
        }
        // Apply diminishing returns to the first parameter pair at positive levels.
        let row = self.skill_row(event.skill);
        let steal = if event.level <= 0 { 0 } else { super::skills::diminishing(event.level, row.param[0], row.param[1]) };
        if steal <= 0 {
            return 0;
        }
        leech = apply_percent(leech, steal, 100);
        if leech <= 0 {
            return 0;
        }
        // The owner's share uses the third parameter.
        let share = row.param[2];
        if let Some(o) = owner
            && share > 0
        {
            let to_owner = apply_percent(leech, share, 100);
            leech -= self.add_hitpoints(o, to_owner);
        }
        leech -= self.add_hitpoints(unit, leech);
        if let Some(o) = owner
            && leech > 0
        {
            self.add_hitpoints(o, leech);
        }
        self.set_unit_overlay(unit, 0x97);
        // Show the overlay on the owner when its share is positive.
        if let Some(o) = owner
            && share > 0
        {
            self.set_unit_overlay(o, 0x97);
        }
        1
    }

    /// Transfer `param[3]` percent of Blood Golem damage to the owner, leaving at least one life.
    fn blood_golem_share_damage(&mut self, unit: UnitId, damage: Option<&mut Damage>) -> i32 {
        let Some(damage) = damage else { return 0 };
        if self.u(unit).kind != UNIT_MONSTER || damage.dmg_total <= 0 {
            return 0;
        }
        let Some(owner) = self.ai_owner(unit) else { return 0 };
        if self.mode_zero_death(owner) || (self.u(owner).kind == UNIT_PLAYER && self.u(owner).god_mode) {
            return 0;
        }
        let hp = self.u(owner).stat(stat::HITPOINTS);
        if hp < 0x100 {
            return 0;
        }
        let Some(skill) = self.st.class_rules(unit).class.skills.first().copied().filter(|&s| s >= 0) else { return 0 };
        let param = self.skill_row(i32::from(skill)).param[3];
        let leech = apply_percent(damage.dmg_total, param, 100);
        self.um(owner).set(stat::HITPOINTS, (hp - leech).max(0x100));
        damage.dmg_total = (damage.dmg_total - leech).max(0);
        1
    }

    /// Clay Golem slows for 750 frames, capped at 50 for players, champions and uniques and 90 for
    /// other monsters.
    fn item_slow_target(&mut self, unit: UnitId, other: Other) -> i32 {
        let Other::Unit(target) = other else { return 0 };
        let mut slow = self.u(unit).stat(STAT_ITEM_SLOW);
        if slow == 0 {
            return 0;
        }
        match self.u(target).kind {
            UNIT_PLAYER => slow = slow.min(0x32),
            UNIT_MONSTER => {
                let cap = if self.check_monster_type(target, 0xC) { 0x32 } else { 0x5A };
                slow = slow.min(cap);
            }
            _ => return 0,
        }
        let args = StateArgs {
            unit,
            target,
            skill: 0,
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
}

/// Subtract both half-sizes from each axis distance, flooring at zero. Weight the longer axis
/// fully and the shorter by half.
pub(crate) fn missile_collision_distance(at: (i32, i32), size: i32, to: (i32, i32), target_size: i32) -> i32 {
    let adjust = -(target_size / 2) - size / 2;
    let dx = ((to.0 - at.0).abs() + adjust).max(0);
    let dy = ((to.1 - at.1).abs() + adjust).max(0);
    if dx <= dy { (dx + dy * 2) / 2 } else { (dy + dx * 2) / 2 }
}
