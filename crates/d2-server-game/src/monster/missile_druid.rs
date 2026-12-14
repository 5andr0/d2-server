//! Druid missile flight, hit and damage effects.
//!
//! Flight effects run before ordinary movement. Hit effects can create secondary missiles, while
//! damage effects adjust stun, poison, overlays and knockback.

use super::*;
use skill_druid::{DruidEvent, MONSTATS2_LARGE, MONSTATS2_SMALL, knockback_chance, volcano_offset};

#[cfg(test)]
#[path = "rabies_tests.rs"]
mod rabies_tests;

/// The do functions this module runs before the basic flight.
pub(crate) const DRUID_PORTED_DO: [i32; 5] = [23, 25, 27, 28, 30];

/// Skill range grows by the second parameter per level above one. Level zero has no range.
pub(crate) fn skill_range(row: &SkillRow, level: i32) -> i32 {
    if level <= 0 {
        return 0;
    }
    (level - 1) * row.param[1] + row.param[0]
}

fn args(id: i32, flight: &Flight, origin: (i32, i32), aim: (i32, i32)) -> MissileArgs {
    MissileArgs {
        id: id as usize,
        skill: flight.skill,
        level: flight.level,
        origin: Some(origin),
        aim,
        activate: None,
        flag2: false,
        quantity: -1,
        velocity: None,
        frames: None,
        sub_loop: None,
    }
}

impl Ctx<'_> {
    /// The Druid do functions before the basic flight.
    pub(super) fn druid_missile_do(&mut self, guid: u32, row: &MissileRow) {
        match row.srv_do_func {
            23 => self.sub_missile_trail(guid, row),
            25 => self.eruption_center(guid, row),
            27 => self.tornado_tick(guid, row),
            28 => self.volcano_tick(guid, row),
            30 => self.rabies_plague(guid, row),
            _ => {}
        }
    }

    /// The radius `param` (missile column), else the skill's `aurarangecalc` (at least 1).
    fn param_or_aura_range(&mut self, flight: &Flight, param: i32) -> i32 {
        if param > 0 {
            return param;
        }
        let calc = self.skill_row(flight.skill).aurarangecalc;
        self.skill_calc_value(flight.owner, calc, flight.skill, flight.level).max(1)
    }

    /// The period `param`, else the skill's `calc[3]` (at least 1).
    fn param_or_calc3(&mut self, flight: &Flight, param: i32) -> i32 {
        if param > 0 {
            return param;
        }
        let calc = self.skill_row(flight.skill).calc[3];
        self.skill_calc_value(flight.owner, calc, flight.skill, flight.level).max(1)
    }

    /// Flight 23 leaves a Molten Boulder fire trail on each change of cell.
    fn sub_missile_trail(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        if row.sub_missile[0] < 0 || !flight.moved {
            return;
        }
        let at = cell(flight.fixed);
        let mut a = args(row.sub_missile[0], &flight, at, at);
        if row.param[0] > 0 {
            a.sub_loop = Some(row.param[0]);
        }
        self.creating_missile(flight.owner, &a);
    }

    /// Flight 25 scatters Fissure eruptions using the skill's radius and period.
    fn eruption_center(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let skill = self.skill_row(flight.skill);
        let radius = self.skill_calc_value(flight.owner, skill.calc[0], flight.skill, flight.level);
        let period = self.skill_calc_value(flight.owner, skill.calc[1], flight.skill, flight.level);
        self.spawn_periodic_random(guid, radius, row.sub_missile[0], 0x45, period);
    }

    /// Flight 27 rolls once per pulse before checking the missile's room or owner.
    /// Contact damage still runs separately during ordinary movement.
    fn tornado_tick(&mut self, guid: u32, row: &MissileRow) {
        let Some(mut flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let Some(filter) = self.combat_rules().and_then(|r| r.skills.get(flight.skill as usize)).map(|s| s.aurafilter) else { return };
        let interval = self.param_or_calc3(&flight, row.param[0]);
        if Self::elapsed(&flight) % interval != 0 {
            return;
        }
        let mut damage = self.missile_set_damage(&mut flight, None);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed.clone();
        }
        let radius = self.param_or_aura_range(&flight, row.param[1]);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        self.apply_area_damage_from(aura::AreaSource::Missile(guid), radius, &damage, filter as u32);
    }

    /// A child starts at the parent's current cell if the owner's room or a neighbor
    /// contains it. The aim can lie outside those rooms.
    fn druid_child_origin(&self, flight: &Flight) -> Option<(i32, i32)> {
        let room = self.u(flight.owner).room?;
        let at = cell(flight.fixed);
        self.nearby_missile_room(room as usize, at)?;
        Some(at)
    }

    /// Flight 28 launches Volcano projectiles periodically within the configured frame window.
    fn volcano_tick(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        if row.sub_missile[0] < 0 || !self.missile_owner_present(flight.owner) {
            return;
        }
        let radius = self.param_or_aura_range(&flight, row.param[1]);
        let period = self.param_or_calc3(&flight, row.param[0]);
        let elapsed = Self::elapsed(&flight);
        if !(row.param[2] < elapsed && elapsed < row.param[3] && elapsed % period == 0) {
            return;
        }
        // A distant caster still advances the controller's scatter sequence.
        let (seed, (dx, dy)) = volcano_offset(flight.target_xy.0, radius);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.0 = seed.low() as i32;
            f.seed = seed;
        }
        let Some(at) = self.druid_child_origin(&flight) else { return };
        let a = args(row.sub_missile[0], &flight, at, (at.0 + dx, at.1 + dy));
        self.creating_missile_with(flight.owner, &a, |ctx, child| {
            ctx.set_missile_distance_frames(child, at, a.aim);
        });
    }

    /// An active plague needs both units registered. Only the infected owner must be alive.
    fn rabies_units(&self, flight: &Flight) -> Option<(UnitId, UnitId)> {
        let owner = flight.owner;
        if flight.remaining < 0 || !self.missile_owner_present(owner) || self.mode_zero_death(owner) {
            return None;
        }
        let caster = self.st.units.iter().find(|u| {
            (u.kind as i32, u.guid as i32) == flight.target_xy && self.missile_owner_present(u.id)
        })?;
        Some((owner, caster.id))
    }

    /// Flight 30 follows the infected unit and periodically emits Rabies missiles owned by the
    /// original caster.
    fn rabies_plague(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let Some((owner, caster)) = self.rabies_units(&flight) else {
            self.hits(guid, None, true);
            self.retire(guid, cell(flight.fixed), Retire::Expired);
            return;
        };
        // Keep the plague on the infected unit's cell.
        self.update_path_to_owner(guid);
        let pos = self.u(owner).pos;
        let every = row.param[0].max(1);
        if Self::elapsed(&flight) % every != 0 || row.sub_missile[0] < 0 {
            return;
        }
        let spread = row.param[1];
        let width = 2 * spread + 1;
        let dx = self.um(caster).seed.draw_below(width) as i32 - spread;
        let dy = self.um(caster).seed.draw_below(width) as i32 - spread;
        let mut a = args(row.sub_missile[0], &flight, pos, (pos.0 + dx, pos.1 + dy));
        a.flag2 = true;
        let Some(new) = self.creating_missile(caster, &a) else { return };
        let state = self.skill_row(flight.skill).auratargetstate;
        if state > 0
            && let Some(index) = self.u(owner).states.by_state(state as u32)
        {
            let timeout = self.u(owner).states.lists[index].timeout;
            if let Some(f) = self.st.combat.flights.get_mut(&new) {
                f.target_xy.0 = timeout;
            }
        }
    }

    // ---- hit functions ----

    /// The Druid hit functions; `None` outside them.
    pub(super) fn druid_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        match row.srv_hit_func {
            47 => Some(self.area_damage_large_and_radial(guid, &flight, &row, target)),
            48 => Some(self.sub_missile_at_direction_point(&flight, &row)),
            51 => Some(self.up_to_three_sub_missiles(&flight, &row)),
            53 => Some(self.druid_aura_with_missile(&flight, target)),
            56 => Some(self.area_damage_and_sub_missile(guid, &flight, &row)),
            _ => None,
        }
    }

    /// Hit 47 stops on a non-large target. Otherwise Molten Boulder deals area damage and emits a
    /// radial burst using the radius as lifetime and the second hit parameter as stride.
    fn area_damage_large_and_radial(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        if let Some(t) = target {
            let large = self.u(t).kind == UNIT_MONSTER && self.st.class_rules(t).class.flag2(MONSTATS2_LARGE);
            if !large {
                return 2;
            }
        }
        let mut flight = flight.clone();
        let mut damage = self.missile_set_damage(&mut flight, target);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed.clone();
        }
        let radius = self.param_or_aura_range(&flight, row.hit_par1);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let at = cell(flight.fixed);
        let result = if self.apply_area_damage(flight.owner, at, radius, &damage) { 1 } else { 3 };
        if row.hit_sub_missile[0] >= 0 {
            self.spawn_radial_pattern18(&flight, row.hit_sub_missile[0] as usize, radius, row.hit_par2.max(1));
        }
        result
    }

    /// Hit 48 launches a child from this cell toward the path target.
    fn sub_missile_at_direction_point(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        if row.hit_sub_missile[0] < 0 {
            return 1;
        }
        let at = cell(flight.fixed);
        let aim = (i32::from(flight.sp1.0 as u16), i32::from(flight.sp1.1 as u16));
        let a = args(row.hit_sub_missile[0], flight, at, aim);
        self.creating_missile(flight.owner, &a);
        1
    }

    /// Hit 51 creates up to three configured children at the missile.
    fn up_to_three_sub_missiles(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        if row.hit_sub_missile[0] < 0 || !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let Some(at) = self.druid_child_origin(flight) else { return 1 };
        for id in row.hit_sub_missile[..3].iter().copied().filter(|&id| id >= 0) {
            let a = args(id, flight, at, at);
            self.creating_missile(flight.owner, &a);
        }
        1
    }

    /// Hit 53 spreads Rabies only with at least ten frames left and no more than the owner's
    /// elemental duration.
    fn druid_aura_with_missile(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        let Some(target) = target else { return 1 };
        if !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let duration = flight.target_xy.0 - self.now() as i32;
        if duration < 10 {
            return 1;
        }
        let (skill, level, owner) = (flight.skill, flight.level, flight.owner);
        let cap = self.skill_calc(owner, |c| c.elemental_length(skill, level));
        if duration > cap {
            return 1;
        }
        self.apply_aura_with_missile(owner, target, duration, skill, level);
        2
    }

    /// Hit 56 deals area damage without a primary target and spawns a child. Use the aura radius if
    /// the first hit parameter is unset.
    fn area_damage_and_sub_missile(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        if !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let mut flight = flight.clone();
        let mut damage = self.missile_set_damage(&mut flight, None);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed.clone();
        }
        let radius = self.param_or_aura_range(&flight, row.hit_par1);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let at = cell(flight.fixed);
        self.apply_area_damage(flight.owner, at, radius, &damage);
        if row.hit_sub_missile[0] >= 0 {
            self.create_missile_at_target(flight.owner, row.hit_sub_missile[0], flight.skill, flight.level, at);
        }
        1
    }

    // ---- damage functions ----

    /// Apply Druid modifiers after calculating damage. Return false for other damage functions.
    pub(super) fn druid_damage_function(&mut self, flight: &mut Flight, row: &MissileRow, damage: &mut Damage, target: Option<UnitId>) -> bool {
        match row.srv_dmg_func {
            7 => {
                // Use the first damage parameter for stun duration, falling back to skill range.
                let len = if row.d_param[0] > 0 { row.d_param[0] } else { skill_range(&self.skill_row(flight.skill), flight.level) };
                damage.stun_len = len;
                damage.hit_class = 0x60;
            }
            // Apply the skill's progress overlay to the target.
            8 => {
                if let Some(t) = target
                    && row.prog_overlay > 0
                {
                    self.st.combat.overlays.insert(t, row.prog_overlay as u16);
                }
            }
            9 => {
                // Fall back to the second skill parameter for stun duration.
                damage.stun_len = if row.d_param[0] > 0 { row.d_param[0] } else { self.skill_row(flight.skill).param[1] };
                damage.hit_class = 0x60;
            }
            11 => {
                // Limit poison to the remaining duration. Reject durations shorter than ten frames
                // or longer than the owner's elemental duration.
                let delta = flight.target_xy.0 - self.now() as i32;
                let (skill, level, owner) = (flight.skill, flight.level, flight.owner);
                let cap = if target.is_some() && delta >= 10 { self.skill_calc(owner, |c| c.elemental_length(skill, level)) } else { -1 };
                if target.is_some() && delta >= 10 && delta <= cap {
                    damage.pois_len = delta;
                } else {
                    damage.pois = 0;
                    damage.pois_len = 0;
                }
            }
            14 => {
                // Roll knockback on the missile seed using the target's kind and size.
                let Some(t) = target else { return true };
                let kind = self.u(t).kind;
                let chance = match kind {
                    UNIT_PLAYER => knockback_chance(true, false, false, row.d_param[0], row.d_param[1]),
                    UNIT_MONSTER => {
                        let class = &self.st.class_rules(t).class;
                        let (small, large) = (class.flag2(MONSTATS2_SMALL), class.flag2(MONSTATS2_LARGE));
                        knockback_chance(false, small, large, row.d_param[0], row.d_param[1])
                    }
                    _ => 0,
                };
                let landed = chance > 0 && (flight.seed.draw_below(100) as i32) < chance;
                if landed {
                    damage.result_flags |= 8;
                }
                let frame = self.now();
                self.druid_log(DruidEvent::Knockback { frame, chance, landed });
            }
            _ => return false,
        }
        true
    }
}
