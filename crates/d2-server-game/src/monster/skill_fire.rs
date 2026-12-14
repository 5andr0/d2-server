//! Native Warlock fire skills. The server missile slots are inputs to the cast
//! handlers. None of these casts fires a separate primary projectile.

use super::*;
use crate::monster::defense::stat::FIRERESIST;
use skill_sor::missile_args;

pub(super) const RING: i32 = 394;
pub(super) const WAVE: i32 = 398;
pub(super) const APOCALYPSE: i32 = 401;

const RING_SHOT: usize = 689;
const WAVE_FRONT: usize = 690;
const UNVEILING: usize = 708;
const PENTAGRAM: usize = 722;

pub(super) fn handles_cast(skill: i32, func: i32) -> bool {
    matches!((skill, func), (RING, 154) | (WAVE, 156) | (APOCALYPSE, 123))
}

pub(super) fn wave_handler(skill: i32, id: usize, func: i32) -> bool {
    skill == WAVE && matches!((id, func), (UNVEILING, 42) | (WAVE_FRONT, 38))
}

pub(super) fn uses_next_hit(flight: &Flight) -> bool {
    matches!((flight.skill, flight.missile), (RING, RING_SHOT) | (WAVE, WAVE_FRONT))
}

pub(super) fn ring_missile(flight: &Flight, row: &MissileRow) -> bool {
    flight.skill == RING && flight.missile == RING_SHOT && row.srv_dmg_func == 17
}

pub(super) fn apocalypse_timer(flight: &Flight, row: &MissileRow) -> bool {
    flight.skill == APOCALYPSE && flight.missile == PENTAGRAM && row.srv_hit_func == 23 && row.hit_par1 == 163
}

fn ring_count(count: i32) -> usize {
    (count.clamp(1, 64) as usize).next_power_of_two()
}

impl Ctx<'_> {
    /// Skill ownership, including charges and item grants, is checked by the
    /// caller. Delayed skills retain their cast level after a weapon switch.
    fn fire_caster(&self, caster: UnitId) -> bool {
        missile_owner(self.st, caster).and_then(|u| u.room)
            .is_some_and(|room| !self.st.map.room_in_town(Some(room as usize)))
            && !self.mode_zero_death(caster)
    }

    pub(super) fn cast_fire_skill(&mut self, caster: UnitId, skill: i32, level: i32) -> bool {
        if level <= 0 || !self.fire_caster(caster) {
            return false;
        }
        let row = self.skill_row(skill);
        let id = self.charge_up_missile(caster, skill);
        let Some(missile) = self.missile_row(id as usize) else { return false };
        let at = self.u(caster).pos;
        let ok = match (skill, id as usize) {
            (RING, RING_SHOT) if missile.srv_hit_func == 1 && missile.srv_dmg_func == 17 => {
                let count = ring_count(self.skill_calc_value(caster, row.calc[1], skill, level));
                let mut launched = false;
                for i in (0..64).step_by(64 / count) {
                    let aim = (at.0 + missile_fns::SPREAD_X[i], at.1 + missile_fns::SPREAD_Y[i]);
                    let args = missile_args(id, skill, level, Some(at), aim);
                    launched |= self.creating_missile(caster, &args).is_some();
                }
                launched
            }
            (WAVE, UNVEILING) if missile.srv_do_func == 42 && missile.sub_missile[0] == WAVE_FRONT as i32 => {
                let aim = self.target_or_cursor(caster);
                if aim == at || aim.0 == 0 || aim.1 == 0 {
                    return false;
                }
                let width = self.skill_calc_value(caster, row.calc[0], skill, level);
                let delay = self.skill_calc_value(caster, row.calc[1], skill, level);
                let args = missile_args(id, skill, level, Some(at), aim);
                let Some(guid) = self.creating_missile(caster, &args) else { return false };
                if let Some(f) = self.st.combat.flights.get_mut(&guid) {
                    f.target_xy = (width, delay);
                }
                true
            }
            (APOCALYPSE, PENTAGRAM) if missile.srv_hit_func == 23 && missile.hit_par1 == 163 => {
                let Some(aim) = self.check_missile_collision(caster, id) else { return false };
                !self.in_town_near(caster, aim) && self.create_missile_at_target(caster, id, skill, level, aim).is_some()
            }
            _ => false,
        };
        if ok {
            self.st.combat.do_done.insert(caster);
        }
        ok
    }

    /// Hit 1 resolves the area roll itself, so the frame-dependent damage
    /// calculation belongs here, before each victim's defenses.
    pub(super) fn ring_explosion(&mut self, guid: u32, mut flight: Flight, row: &MissileRow) -> u32 {
        let owner = flight.owner;
        if !self.missile_owner_present(owner) {
            return 1;
        }
        let frame = Self::elapsed(&flight);
        let mut damage = self.calculate_elemental_damage(&mut flight, row);
        let pct = self.eval_missile_frame_calc(owner, Some(&mut flight.seed), row.dmg_calc1, row, flight.level, frame);
        damage.fire = apply_percent(damage.fire, pct, 100);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let radius = if row.hit_par1 > 0 {
            row.hit_par1
        } else {
            self.skill_calc_value(owner, self.skill_row(RING).calc[0], RING, flight.level).max(1)
        };
        self.apply_area_effect(owner, cell(flight.fixed), radius, 0x8583, false, |ctx, target| {
            if row.next_hit && !ctx.mark_native_hit(RING, target, row.next_delay) {
                return false;
            }
            ctx.apply_damage_to_target(owner, target, &mut damage.clone());
            true
        });
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.seed = flight.seed;
        }
        1
    }

    /// Do 42 extends the wall on both sides. Hold each new segment until
    /// the common travel frame, preserving its full moving range.
    pub(super) fn wave_step(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> bool {
        let at = cell(flight.fixed);
        if !self.missile_owner_present(flight.owner) {
            self.retire(guid, at, Retire::Expired);
            return true;
        }
        if flight.missile == WAVE_FRONT {
            if flight.target_xy.0 > 0 {
                if let Some(f) = self.st.combat.flights.get_mut(&guid) {
                    f.target_xy.0 -= 1;
                }
                return true;
            }
            if flight.moved {
                self.wave_ground_fire(flight, row, at);
            }
            return false;
        }
        let (width, delay) = flight.target_xy;
        let (period, step) = (row.param[0], row.param[1]);
        let frame = Self::elapsed(flight);
        if period <= 0 || step <= 0 || width < 0 || flight.remaining <= 0 || row.sub_missile[0] != WAVE_FRONT as i32 {
            self.retire(guid, at, Retire::Expired);
            return true;
        }
        if frame % period == 0 {
            let start = (frame / period).saturating_mul(step);
            let end = start.saturating_add(step).min(width);
            let (dx, dy) = (flight.sp1.0 - at.0, flight.sp1.1 - at.1);
            let (mut sx, mut sy) = (dx, dy);
            skill_cast::normalize_direction_perp(&mut sx, &mut sy);
            let center = (frame == 0).then_some(0);
            let sides = (start + 1..=end).flat_map(|distance| [-distance, distance]);
            for offset in center.into_iter().chain(sides) {
                let origin = (at.0 + offset * sx, at.1 + offset * sy);
                let aim = (origin.0 + dx, origin.1 + dy);
                let args = missile_args(row.sub_missile[0], WAVE, flight.level, Some(origin), aim);
                if let Some(child) = self.creating_missile(flight.owner, &args)
                    && let Some(f) = self.st.combat.flights.get_mut(&child)
                {
                    f.target_xy.0 = delay.saturating_sub(frame + 1).max(0);
                }
            }
            if end == width {
                self.retire(guid, at, Retire::Expired);
                return true;
            }
        }
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.remaining -= 1;
        }
        true
    }

    /// Stationary fire uses its own damage curve and synergy. Its duration
    /// adds to the child's range. Only the static trail has a known placement.
    fn wave_ground_fire(&mut self, flight: &Flight, row: &MissileRow, at: (i32, i32)) {
        let id = row.sub_missile[1];
        let Some(fire) = self.missile_row(id as usize) else { return };
        let Some(calc) = fire.range_calc else { return };
        let range = self.eval_missile_calc(flight.owner, None, calc, &fire, flight.level);
        let mut args = missile_args(id, WAVE, flight.level, Some(at), at);
        args.frames = Some(range.saturating_add(row.param[1]));
        self.creating_missile(flight.owner, &args);
    }

    /// Hit 23 dispatches do 163 at the fixed pentagram, independent of the
    /// caster's current target. The fire penalty belongs to this hit alone.
    pub(super) fn apocalypse_impact(&mut self, flight: &Flight) {
        let owner = flight.owner;
        if flight.missile != PENTAGRAM || !self.fire_caster(owner) {
            return;
        }
        let row = self.skill_row(APOCALYPSE);
        if row.auratargetstate <= 0 || row.aurastat[0] != FIRERESIST as i32 {
            return;
        }
        let penalty = self.skill_calc_value(owner, row.aurastatcalc[0], APOCALYPSE, flight.level);
        let mut shot = flight.clone();
        let mut damage = self.missile_set_damage(&mut shot, None);
        damage.result_flags = 1 | row.result_flags as u16;
        damage.hit_flags |= row.hit_flags;
        self.apply_area_effect(owner, cell(flight.fixed), flight.radius, row.aurafilter as u32, false, |ctx, target| {
            // A real negative stat list keeps the original immunity visible
            // to Sunder, which runs before ordinary attacker pierce.
            let value = ctx.clamp_resist_penalty(target, row.aurastat[0], penalty);
            let mut list = StatList::new(0, 0, ctx.u(owner).kind, ctx.u(owner).guid);
            list.state = row.auratargetstate as u32;
            list.skill = APOCALYPSE as u32;
            list.skill_level = flight.level;
            list.set_stat(FIRERESIST, value, 0);
            ctx.um(target).states.attach(list.clone());
            ctx.apply_damage_to_target(owner, target, &mut damage.clone());
            if let Some(index) = ctx.u(target).states.lists.iter().rposition(|l| *l == list) {
                ctx.um(target).states.lists.remove(index);
            }
            if row.srvoverlay > 0 {
                ctx.set_unit_overlay(target, row.srvoverlay);
            }
            true
        });
    }
}

#[test]
fn ring_count_is_a_bounded_power_of_two() {
    assert_eq!([0, 1, 3, 16, 17, 63, 65].map(ring_count), [1, 1, 4, 16, 32, 64, 64]);
}
