//! Native ground sigils and Abyss. The cast owns mana and cooldowns. Each
//! stationary missile owns its pulse timer and its own random stream.
//!
//! The first pulse uses elapsed frame zero. The limit is per owner and skill.
//! These timing and replacement rules follow other area missiles. The exact
//! Death threshold boundary and the helper's lower-level damage scaling are
//! unverified. The helper shares the corpse explosion roll and split.

use super::skill_nec::CurseArgs;
use super::skill_sor::UnitEvent;
use super::summon::montype;
use super::*;
use crate::monster::ai::AiHost;
use crate::monster::tables::flag;

const LETHARGY: i32 = 393;
const RANCOR: i32 = 396;
pub(super) const DEATH: i32 = 400;
pub(super) const ABYSS: i32 = 402;
const DEATH_EXPLOSION: i32 = 403;
const INSTALL: i32 = 14;

pub(super) fn is_sigil(skill: i32) -> bool {
    matches!(skill, LETHARGY | RANCOR | DEATH)
}

pub(super) fn handles(skill: i32, func: i32) -> bool {
    (func == 14 && is_sigil(skill)) || (func == 39 && skill == ABYSS)
}

impl Ctx<'_> {
    /// Do 157 selects A, B or C through the progression formula. The missile
    /// IDs are not consecutive. Replace an earlier cast only after placement.
    pub(super) fn cast_sigil(&mut self, owner: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        let variant = self.skill_calc_value(owner, row.prgcalc[0], skill, level);
        if !(1..=3).contains(&variant) || level <= 0 {
            return false;
        }
        let id = row.srvmissile[variant as usize];
        let Some(at) = self.check_missile_collision(owner, id) else { return false };
        if self.in_town_near(owner, at) {
            return false;
        }
        let Some(guid) = self.create_missile_at_target(owner, id, skill, level, at) else { return false };
        self.st.combat.do_done.insert(owner);
        let limit = self.skill_calc_value(owner, row.calc[2], skill, level);
        self.limit_skill_missiles(owner, skill, guid, limit);
        true
    }

    pub(super) fn sigil_step(&mut self, guid: u32, flight: &mut Flight, missile: &MissileRow) {
        let at = cell(flight.fixed);
        if !self.missile_owner_present(flight.owner) || flight.level <= 0 {
            return self.retire(guid, at, Retire::Expired);
        }
        if Self::elapsed(flight) % missile.param[0].max(1) != 0 {
            return;
        }
        if missile.srv_do_func == 39 {
            // Hit 11 creates the one-frame collapse. Both use the native
            // radius and damage formulas. Pull displacement is unverified.
            if flight.radius > 0 {
                self.area_missile_pulse(guid, flight, missile, at);
            }
            return;
        }
        let (caster, skill, level) = (flight.owner, flight.skill, flight.level);
        let row = self.skill_row(skill);
        let func = missile.param[1];
        if !matches!((func, skill), (30, LETHARGY | DEATH) | (61, RANCOR)) || row.auratargetstate < 0 {
            return;
        }
        let range = self.skill_calc_value(caster, row.aurarangecalc, skill, level);
        let mut duration = self.skill_calc_value(caster, row.auralencalc, skill, level);
        if func == 61 {
            duration = self.curse_divisor(duration);
        }
        if duration <= 0 {
            return;
        }
        let (stats, values, anim) = self.curse_stats(caster, skill, level, &row, 0);
        let args = CurseArgs {
            caster, skill, level, duration, register: false, anim, stats, values,
            state: row.auratargetstate as u32, events: row.auraevent, funcs: row.auraeventfunc,
        };
        let mut seed = flight.seed.clone();
        self.apply_area_effect(caster, at, range, row.aurafilter as u32, false, |ctx, target| {
            let existing = ctx.u(target).states.by_state(args.state);
            let refresh = existing.is_some_and(|i| ctx.u(target).states.lists[i].skill_level == level);
            if skill == RANCOR {
                if !ctx.validate_attackable_target(caster, target) {
                    return false;
                }
                if let Some(index) = existing {
                    let list = &ctx.u(target).states.lists[index];
                    if list.skill_level > level {
                        return false;
                    }
                    if list.base(skill_druid::STAT_UNSENTPARAM1) != guid as i32 {
                        if list.expire == Expire::NecConvert {
                            ctx.clear_switch_ai(target);
                        }
                        ctx.remove_stat_list(target, index);
                    }
                }
                ctx.update_state_group(target, row.auratargetstate, false);
            }
            if !ctx.apply_curse_to_unit(target, &args) {
                return false;
            }
            if skill == RANCOR {
                ctx.rancor_ai(target, guid, &args, &row, &mut seed);
            } else if skill == DEATH && !refresh && row.auraevent4 == Some((INSTALL, 34)) {
                let event = UnitEvent { kind: INSTALL as u8, skill, level, func: 34, queue: 1, owner: row.auratargetstate };
                ctx.sigil_event(target, None, event);
            }
            true
        });
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = seed;
        }
    }

    /// The stat bonuses apply independently of the AI roll. A refresh extends
    /// the first result for the cast, including a failed roll.
    fn rancor_ai(&mut self, target: UnitId, guid: u32, args: &CurseArgs, row: &SkillRow, seed: &mut Seed) {
        let Some(index) = self.u(target).states.by_state(args.state) else { return };
        let list = &self.u(target).states.lists[index];
        let converted = list.expire == Expire::NecConvert;
        let same_cast = list.base(skill_druid::STAT_UNSENTPARAM1) == guid as i32;
        if !same_cast {
            self.um(target).states.lists[index].set_stat(skill_druid::STAT_UNSENTPARAM1, guid as i32, 0);
            if AiHost::alignment(self, target) != 0 || !self.can_switch_ai(target, 11) {
                return;
            }
            let chance = self.skill_calc_value(args.caster, row.calc[0], RANCOR, args.level);
            if seed.draw() % 100 >= chance.clamp(0, 100) as u32 {
                return;
            }
            self.um(target).states.lists[index].expire = Expire::NecConvert;
        } else if !converted {
            return;
        }
        self.confuse_target(target, args.duration);
    }

    /// Events 1 and 2 run after mitigation but before subtraction. Increase
    /// the pending hit to lethal so the usual kill and credit path runs once.
    pub(super) fn sigil_event(&mut self, target: UnitId, damage: Option<&mut Damage>, event: UnitEvent) -> i32 {
        if event.queue != 1 || self.u(target).kind != UNIT_MONSTER {
            return 0;
        }
        let row = self.skill_row(DEATH);
        let Some(index) = self.u(target).states.by_state(event.owner as u32) else { return 0 };
        let list = &self.u(target).states.lists[index];
        if event.owner != row.auratargetstate || list.skill != DEATH as u32 {
            return 0;
        }
        let Some(caster) = self.find_unit(list.owner_type, list.owner_guid) else { return 0 };
        if !self.missile_owner_present(caster) {
            return 0;
        }
        if event.func == 33 {
            let skill = row.sumskill[0];
            let helper = self.skill_row(skill);
            if skill != DEATH_EXPLOSION || helper.srvdofunc != 153 {
                return 0;
            }
            let level = self.skill_calc_value(caster, row.sumskcalc[0], DEATH, event.level);
            self.remove_stat_list(target, index);
            return i32::from(self.detonate_corpse(caster, target, skill, level, &helper, 1 | helper.result_flags as u16));
        }
        if self.mode_zero_death(target) || !self.st.class_rules(target).class.flag(flag::KILLABLE)
            || !self.can_attack_target(caster, target)
        {
            return 0;
        }
        let elite = self.check_monster_type(target, montype::CHAMPION | montype::UNIQUE | montype::SUPERUNIQUE);
        let percent = self.skill_calc_value(caster, row.calc[usize::from(elite)], DEATH, event.level);
        let hp = self.u(target).stat(stat::HITPOINTS);
        let pending = damage.as_ref().map_or(0, |hit| hit.dmg_total);
        let threshold = apply_percent(self.u(target).stat(stat::MAXHP), percent, 100);
        if hp <= pending || hp.saturating_sub(pending) > threshold {
            return 0;
        }
        if let Some(hit) = damage {
            hit.dmg_total = hp;
        } else {
            // Installation has no incoming hit. Submit the remaining life as
            // final damage without re-entering the damaged-in-melee event.
            let mut fatal = Damage { dmg_total: hp, ..Damage::default() };
            self.apply_damage_to_unit(caster, target, &mut fatal, false);
            self.get_hit_calculation(caster, target, &mut fatal);
        }
        1
    }
}
