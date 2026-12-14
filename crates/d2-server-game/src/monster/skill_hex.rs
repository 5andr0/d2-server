//! Native Warlock enchantments, Psychic Ward and Eldritch Blast.
//! Levitation Mastery uses the ordinary passive skill and weapon type layers.

use super::skill_sor::{Other, UnitEvent};
use super::*;
use crate::monster::ai::AiHost;
use crate::monster::hit::StateArgs;

pub(crate) const LEVITATE: i32 = 383;
pub(super) const ELDRITCH_BLAST: i32 = 384;
const BANE: i32 = 385;
pub(in crate::monster::live) const SIPHON: i32 = 386;
const PSYCHIC_WARD: i32 = 387;
const PURGE: i32 = 389;
const PURGE_EXPLOSION: i32 = 404;

pub(super) fn is_hex(skill: i32) -> bool {
    matches!(skill, BANE | SIPHON | PURGE)
}

pub(in crate::monster::live) fn siphon_state(st: &State) -> Option<u32> {
    st.combat.rules.as_ref().and_then(|r| r.skills.get(SIPHON as usize))
        .filter(|row| row.aurastate > 0).map(|row| row.aurastate as u32)
}

impl Ctx<'_> {
    pub(super) fn hex_event(&mut self, unit: UnitId, other: Other, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        if event.queue != 1 || !self.u(unit).state(event.owner as u32) {
            return 0;
        }
        let applied = match (event.func, event.skill, other) {
            (36, BANE | SIPHON | PURGE, Other::Unit(target)) => {
                // Melee attack events also fire for a miss. Explicit hex triggers can
                // arrive independently of a damage record.
                (event.kind == 15 || damage.is_some_and(|d| d.result_flags & 1 != 0))
                    && self.apply_hex(unit, target, event.skill, event.level)
            }
            (39, PURGE_EXPLOSION, Other::Unit(_)) => self.purge_explosion(unit, event),
            (40, PSYCHIC_WARD, _) => damage.is_some_and(|d| self.absorb_ward(unit, d, event)),
            (37, PSYCHIC_WARD, Other::Unit(attacker)) if !self.mode_zero_death(attacker) => {
                let row = self.skill_row(PSYCHIC_WARD);
                let frames = self.skill_calc_value(unit, row.calc[0], PSYCHIC_WARD, event.level);
                self.apply_stun(unit, frames, attacker);
                true
            }
            _ => false,
        };
        i32::from(applied)
    }

    /// The ward holds fixed-point life. Only immediate damage consumes the
    /// pool. Poison and burning fields are rates, not damage for this hit.
    fn absorb_ward(&mut self, unit: UnitId, damage: &mut Damage, event: UnitEvent) -> bool {
        let state = event.owner as u32;
        let Some(index) = self.u(unit).states.by_state(state) else { return false };
        let stat = self.skill_row(PSYCHIC_WARD).aurastat[0] as u32;
        let pool = self.u(unit).states.lists[index].base(stat);
        let mut left = pool;
        for field in [&mut damage.phys, &mut damage.fire, &mut damage.cold, &mut damage.ltng, &mut damage.mag] {
            if left <= 0 {
                break;
            }
            if *field > 0 {
                left = skill_druid::absorb_field(field, left);
            }
        }
        if left == pool {
            return false;
        }
        if left == 0 {
            self.remove_stat_list(unit, index);
        } else {
            self.um(unit).states.lists[index].set_stat(stat, left, 0);
            self.toggle_gfx(unit, state);
        }
        true
    }

    /// Caster bonuses and target penalties occupy separate, exclusive groups.
    /// Refreshing an existing Purge must not replenish spent explosions.
    fn apply_hex(&mut self, unit: UnitId, target: UnitId, skill: i32, level: i32) -> bool {
        if self.mode_zero_death(target) || self.unit_in_town(target) || !self.can_attack_target(unit, target) {
            return false;
        }
        let row = self.skill_row(skill);
        let state = row.auratargetstate as u32;
        let duration = self.skill_calc_value(unit, row.calc[0], skill, level);
        if duration <= 0 || !self.st.rules.states.valid(state) {
            return false;
        }
        let refresh = self.u(target).states.by_state(state).is_some_and(|i| {
            let list = &self.u(target).states.lists[i];
            list.skill == skill as u32 && list.skill_level == level
        });
        if !refresh {
            self.update_state_group(target, row.auratargetstate, false);
        }
        let args = StateArgs {
            unit, target, skill: skill as u32, skill_level: level, duration_frames: duration,
            stat: u32::MAX, skill_calc: 0, state,
        };
        let Some(index) = self.set_state_with_expiry_list(args, Expire::Default) else { return false };
        if refresh {
            return true;
        }
        for (&stat, &calc) in row.aurastat.iter().zip(&row.aurastatcalc) {
            if stat >= 0 {
                let value = self.skill_calc_value(unit, calc, skill, level);
                self.um(target).states.lists[index].set_stat(stat as u32, value, 0);
            }
        }
        if skill == PURGE && row.param[0] == 39 {
            let charges = self.skill_calc_value(unit, row.calc[2], skill, level);
            self.um(target).states.lists[index].set_stat(skill_druid::STAT_UNSENTPARAM1, charges, 0);
            // Damage received in melee or from a missile can set off the mark.
            for kind in [1, 2] {
                self.st.combat.sorc.add_event(target, UnitEvent {
                    kind, skill: PURGE_EXPLOSION, level, func: row.param[0], queue: 1, owner: row.auratargetstate,
                });
            }
        }
        true
    }

    /// The explosion is a helper. Its damage, chance and radius all belong
    /// to the Purge that marked the target. A zero charge count is unlimited.
    fn purge_explosion(&mut self, target: UnitId, event: UnitEvent) -> bool {
        let Some(index) = self.u(target).states.by_state(event.owner as u32) else { return false };
        let list = &self.u(target).states.lists[index];
        let Some(caster) = self.find_unit(list.owner_type, list.owner_guid) else { return false };
        let charges = list.base(skill_druid::STAT_UNSENTPARAM1);
        let row = self.skill_row(PURGE);
        let chance = self.skill_calc_value(caster, row.calc[1], PURGE, event.level);
        if self.um(caster).seed.draw() % 100 >= chance.max(0) as u32 {
            return false;
        }
        if charges == 1 {
            self.remove_stat_list(target, index);
        } else if charges > 1 {
            self.um(target).states.lists[index].set_stat(skill_druid::STAT_UNSENTPARAM1, charges - 1, 0);
        }
        let radius = self.skill_calc_value(caster, row.aurarangecalc, PURGE, event.level);
        // Purge's result flags suppress on-hit callbacks for the explosion itself.
        let mut damage = Damage { result_flags: 1 | row.result_flags as u16, hit_flags: row.hit_flags, ..Damage::default() };
        self.set_damage_on_event(caster, &mut damage, PURGE, event.level, &row);
        if row.srvoverlay > 0 {
            self.set_unit_overlay(target, row.srvoverlay);
        }
        self.apply_area_damage(caster, self.u(target).pos, radius, &damage)
    }

    /// The periodic start handler owns the timed list. A pulse only acts on
    /// enemies already carrying a hex, even after the caster changes weapons.
    pub(super) fn eldritch_blast(&mut self, caster: UnitId, level: i32) -> bool {
        let row = self.skill_row(ELDRITCH_BLAST);
        if !self.u(caster).state(row.aurastate as u32) || self.mode_zero_death(caster) || self.unit_in_town(caster) {
            return false;
        }
        let radius = self.skill_calc_value(caster, row.aurarangecalc, ELDRITCH_BLAST, level);
        let life = self.skill_calc_value(caster, row.calc[0], ELDRITCH_BLAST, level);
        let mana = self.skill_calc_value(caster, row.calc[1], ELDRITCH_BLAST, level);
        self.apply_area_effect(caster, (0, 0), radius, 0x8583, false, |ctx, target| {
            let Some(list) = ctx.u(target).states.lists.iter().find(|list| {
                is_hex(list.skill as i32) && ctx.skill_row(list.skill as i32).auratargetstate as u32 == list.state
            }) else { return false };
            let Some(owner) = ctx.find_unit(list.owner_type, list.owner_guid) else { return false };
            let (skill, hex_level) = (list.skill as i32, list.skill_level);
            ctx.apply_hex(owner, target, skill, hex_level);
            let mut damage = Damage { result_flags: 1 | row.result_flags as u16, hit_flags: row.hit_flags, ..Damage::default() };
            ctx.set_damage_on_event(caster, &mut damage, ELDRITCH_BLAST, level, &row);
            let hp = ctx.u(target).stat(stat::HITPOINTS);
            ctx.apply_damage_to_target(caster, target, &mut damage);
            let dealt = damage.dmg_total.min(hp);
            if dealt > 0 {
                ctx.apply_healing(caster, apply_percent(dealt, life, 100));
                ctx.apply_mana(caster, apply_percent(dealt, mana, 100));
                if row.srvoverlay > 0 {
                    ctx.set_unit_overlay(target, row.srvoverlay);
                }
            }
            true
        });
        true
    }
}

#[cfg(test)]
#[path = "skill_hex_tests.rs"]
mod tests;
