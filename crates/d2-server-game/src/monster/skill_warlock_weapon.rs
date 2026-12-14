//! Native weapon skills share the ordinary melee queue, missile collision and
//! damage events. Copies carry their own damage percentage through impact.

use super::*;

const ECHO: i32 = 388;
const WARP: i32 = 390;
const CLEAVE: i32 = 391;
const MIRROR: i32 = 392;

pub(super) fn handles(skill: i32, func: i32) -> bool {
    matches!((skill, func), (CLEAVE, 164) | (ECHO | WARP | MIRROR, 166))
}

pub(super) fn sequence(skill: i32, row: &SkillRow) -> bool {
    matches!((skill, row.seqnum), (CLEAVE, 24) | (MIRROR, 25))
}

/// Both swings have a single action. Count elapsed sequence rows, including
/// holds of the same displayed frame, independently of the basic attack.
pub(super) fn sequence_timing(skill: i32, weapon_class: u32) -> AnimRecord {
    let index = crate::monster::sequences::weapon_anim_index(weapon_class).unwrap_or(0);
    let (frames, action) = match (skill, index) {
        (CLEAVE, 1 | 3) => (16, 9),
        (CLEAVE, 2) => (20, 10),
        (CLEAVE, 4) => (18, 10),
        (CLEAVE, 7) => (22, 10),
        (CLEAVE, _) => (19, 12),
        (MIRROR, 1 | 3 | 8..=11) => (16, 10),
        (MIRROR, 2) => (21, 11),
        (MIRROR, 4) => (19, 12),
        (MIRROR, 5 | 6) => (18, 11),
        (MIRROR, 7) => (17, 8),
        (MIRROR, _) => (17, 12),
        _ => unreachable!("only Cleave and Mirrored Blades use weapon sequences"),
    };
    let mut record = AnimRecord::default_record();
    record.frames = frames;
    record.flags[action] = 1;
    record
}

pub(super) fn echo_missile(skill: i32, row: &MissileRow) -> bool {
    skill == ECHO && row.srv_do_func == 44 && row.srv_hit_func == 34
}

#[derive(Clone, Debug)]
pub(super) struct WeaponCopy {
    percent: i32,
    /// Echoes with separate cast IDs must not consume one another's contacts.
    contacts: Option<BTreeSet<UnitId>>,
    returning: bool,
}

impl Flight {
    pub(super) fn separate_contacts(&self) -> bool {
        self.weapon_copy.as_ref().is_some_and(|copy| copy.contacts.is_some())
    }

    pub(super) fn recent_contact(&self, unit: &Unit) -> bool {
        match self.weapon_copy.as_ref().and_then(|copy| copy.contacts.as_ref()) {
            Some(contacts) => contacts.contains(&unit.id),
            None => unit.state(STATE_JUSTHIT),
        }
    }

    pub(super) fn record_echo_contact(&mut self, target: UnitId) -> bool {
        self.weapon_copy.as_mut().and_then(|copy| copy.contacts.as_mut()).is_some_and(|set| set.insert(target))
    }
}

/// Center the permitted fraction of a turn on the cast direction.
pub(super) fn inside_arc(origin: (i32, i32), aim: (i32, i32), point: (i32, i32), slices: i32, total: i32) -> bool {
    if slices <= 0 || total <= 0 || aim == origin {
        return false;
    }
    let delta = |p: (i32, i32)| (f64::from(p.0 - origin.0), f64::from(p.1 - origin.1));
    let ((x, y), (a, b)) = (delta(aim), delta(point));
    let angle = (x * b - y * a).abs().atan2(x * a + y * b);
    angle * f64::from(total) <= std::f64::consts::PI * f64::from(slices)
}

fn scale_hit(hit: &mut Damage, percent: i32) {
    for field in [&mut hit.phys, &mut hit.mag, &mut hit.fire, &mut hit.ltng, &mut hit.cold, &mut hit.pois, &mut hit.burn] {
        *field = apply_percent(*field, percent, 100);
    }
}

impl Ctx<'_> {
    pub(in crate::monster::live) fn warlock_melee_skill(&self, skill: i32) -> bool {
        self.st.rules.native_d2r && matches!(skill, CLEAVE | MIRROR) && sequence(skill, &self.skill_row(skill))
    }

    pub(super) fn has_warlock_weapon(&self, player: UnitId, skill: i32, row: &SkillRow) -> bool {
        let Some(arms) = self.st.combat.arms.get(&player) else { return false };
        let guid = self.weapon_guid_for_skill(player, Some(skill), 0);
        arms.weapon.iter().chain(&arms.other).any(|w| {
            Some(w.guid) == guid && !w.broken && w.profile.is_a(row.itypea1) && !w.profile.is_a(ITYPE_MISSILE_POTION)
        })
    }

    pub(super) fn warlock_weapon_start(&mut self, player: UnitId, skill: i32, row: &SkillRow) -> bool {
        if !self.has_warlock_weapon(player, skill, row) {
            return false;
        }
        if skill == CLEAVE {
            let aim = self.target_or_cursor(player);
            return aim.0 != 0 && aim.1 != 0 && aim != self.u(player).pos;
        }
        // Coordinate casts may select an enemy occupying the requested cell.
        if self.u(player).target.is_none() {
            let aim = self.target_or_cursor(player);
            let target = self.st.units.iter().rev().find(|u| {
                u.id != player && matches!(u.kind, UNIT_MONSTER | UNIT_PLAYER) && self.targetable(u)
                    && overlaps(aim, u.pos, size_x(self.st, u)) && HitHost::can_attack(self, player, u.id)
            }).map(|u| u.id);
            self.um(player).target = target;
        }
        let Some(target) = self.u(player).target else { return false };
        if !self.check_target_flags(player, target, 0x8583) {
            return false;
        }
        if self.st.combat.arms[&player].drawn_bow().is_some() {
            self.check_throwable_ammo(player)
        } else {
            HitHost::in_melee_range(self, player, target, 1)
        }
    }

    pub(super) fn warlock_weapon_attack(&mut self, player: UnitId, skill: i32, level: i32) -> bool {
        let row = self.skill_row(skill);
        if level <= 0 || self.u(player).kind != UNIT_PLAYER || self.mode_zero_death(player)
            || self.unit_in_town(player) || !self.has_warlock_weapon(player, skill, &row)
        {
            return false;
        }
        let aim = self.target_or_cursor(player);
        if aim.0 == 0 || aim.1 == 0 || aim == self.u(player).pos && matches!(skill, ECHO | WARP) {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let count = self.skill_calc_value(player, row.calc[4], skill, level);
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill, level));
        let bonus = self.skill_calc_value(player, row.calc[0], skill, level);
        if skill == CLEAVE {
            let origin = self.u(player).pos;
            let total = self.skill_calc_value(player, row.calc[5], skill, level);
            let reach = self.melee_range_plus_four(player);
            self.apply_area_effect(player, origin, reach, row.aurafilter as u32, false, |ctx, victim| {
                if !inside_arc(origin, aim, ctx.u(victim).pos, count, total) {
                    return false;
                }
                ctx.warlock_swing(player, victim, skill, tohit, bonus, None)
            });
            return true;
        }
        let percent = if skill == WARP { 100 } else { self.skill_calc_value(player, row.calc[5], skill, level) };
        let mut missile = row.srvmissile[1];
        if skill == MIRROR {
            let Some(victim) = self.u(player).target else { return false };
            if !self.check_target_flags(player, victim, 0x8583) {
                return false;
            }
            let arms = &self.st.combat.arms[&player];
            if arms.drawn_bow().is_none() {
                for index in 0..count {
                    let copy = (index > 0 || row.param[10] == 0).then_some((level, percent));
                    if !self.warlock_swing(player, victim, skill, tohit, bonus, copy) {
                        break;
                    }
                }
                return true;
            }
            missile = (if arms.weapon_anim_class == 7 { missile::BOLT } else { missile::ARROW }) as i32;
        }
        if missile < 0 || self.missile_row(missile as usize).is_none() {
            return false;
        }
        let mut launched = false;
        for index in 0..count {
            let Some(guid) = self.creating_a_missile(player, missile as usize, skill, level, skill == MIRROR && index == 0)
                else { break };
            launched = true;
            let Some(flight) = self.st.combat.flights.get_mut(&guid) else { continue };
            flight.tohit = tohit;
            *flight.stats.entry(cstat::DAMAGEPERCENT).or_default() += bonus;
            if skill == WARP {
                // End at the cast point even when the final step would overshoot.
                flight.path = Some((vec![aim], 0));
            } else if index > 0 || row.param[10] == 0 {
                flight.weapon_copy = Some(Box::new(WeaponCopy {
                    percent, contacts: (skill == ECHO && row.param[11] != 0).then(BTreeSet::new), returning: false,
                }));
            }
        }
        launched
    }

    fn warlock_swing(&mut self, player: UnitId, victim: UnitId, skill: i32, tohit: i32, bonus: i32, copy: Option<(i32, i32)>) -> bool {
        let row = self.skill_row(skill);
        if self.mode_zero_death(player) || self.mode_zero_death(victim)
            || !self.has_warlock_weapon(player, skill, &row)
            || !HitHost::in_melee_range(self, player, victim, 1)
        {
            return false;
        }
        let expansion = i32::from(self.st.rules.expansion);
        let result_flags = hit::calculate_hit_check(self, player, victim, tohit, 0, expansion);
        let mut hit = Damage { result_flags, en_dmg_pct: bonus, ..Damage::default() };
        if result_flags & 1 != 0 && let Some((level, percent)) = copy {
            damage::calculate_offensive_damage(self, player, victim, &mut hit, 0, row.src_dam as u8);
            // The queue still owns resistance and on-hit events. Skip its second offensive roll.
            hit.hit_flags |= 2;
            scale_hit(&mut hit, percent);
            hit.extra = self.mirror_divisor(player, victim, level, false);
        }
        self.calculate_and_apply_damage(player, victim, &mut hit, row.src_dam as u8);
        self.process_combat_queue_entry(player, victim);
        true
    }

    fn mirror_divisor(&mut self, player: UnitId, victim: UnitId, level: i32, ranged: bool) -> u16 {
        let slot = if self.u(victim).kind == UNIT_PLAYER { 8 } else if ranged { 7 } else { 6 };
        let calc = self.skill_row(MIRROR).calc[slot];
        u16::try_from(self.skill_calc_value(player, calc, MIRROR, level)).unwrap_or_default()
    }

    pub(super) fn weapon_copy_hit(&mut self, flight: &Flight, target: UnitId, hit: &mut Damage) {
        let Some(copy) = &flight.weapon_copy else { return };
        scale_hit(hit, copy.percent);
        if flight.skill == MIRROR {
            hit.extra = self.mirror_divisor(flight.owner, target, flight.level, true);
        } else if flight.skill == ECHO {
            // The special missile suppresses the ordinary missile damage event.
            self.dispatch_sorc_events(15, flight.owner, skill_sor::Other::Unit(target), Some(hit));
        }
    }

    pub(super) fn warlock_weapon_impact(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> Option<u32> {
        let owner = flight.owner;
        if missile_owner(self.st, owner).is_none() {
            return Some(1);
        }
        if echo_missile(flight.skill, row) {
            if target.is_some() {
                return Some(2);
            }
            // Treat the end of the outward range as the turn. Retrace the launch
            // vector once, with an independent contact list on the return leg.
            let stored = self.st.combat.flights.get_mut(&guid)?;
            if stored.remaining <= 0 && let Some(copy) = stored.weapon_copy.as_mut() && !copy.returning {
                copy.returning = true;
                if let Some(contacts) = &mut copy.contacts {
                    contacts.clear();
                }
                stored.direction = (-stored.direction.0, -stored.direction.1);
                stored.remaining = stored.total;
                stored.last_contact = Some(owner);
                return Some(4);
            }
            return Some(1);
        }
        if flight.skill != WARP || row.srv_hit_func != 42 {
            return None;
        }
        let at = cell(flight.fixed);
        if self.u(owner).kind != UNIT_PLAYER
            || self.mode_zero_death(owner)
            || self.unit_in_town(owner)
            || flight.room.map_or_else(|| self.in_town_near(owner, at), |room| self.effect_room_in_town(room as u32))
        {
            return Some(1);
        }
        let skill = self.skill_row(WARP);
        let radius = if row.hit_par1 > 0 { row.hit_par1 } else {
            self.skill_calc_value(owner, skill.aurarangecalc, WARP, flight.level)
        };
        let mut hit = self.missile_set_damage(&mut flight.clone(), None);
        hit.result_flags |= row.result_flags as u16;
        hit.hit_flags |= row.hit_flags as i32;
        self.teleport_to(owner, at);
        self.apply_area_damage(owner, at, radius, &hit);
        Some(1)
    }
}
