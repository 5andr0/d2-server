//! Paladin strikes, Charge movement, aura pulses, conversion, healing and missile effects.

use super::aura::{AuraArg, list_stat};
use super::skill_sor::{STAT_MODIFIER_LEVEL, STAT_MODIFIER_SKILL};
use super::*;
use crate::monster::damage::{DamageHost, calculate_physical_damage};
use crate::monster::live::{EVENT_REMOVE_STATE, STATE_SHATTER, with_dynamic_path};
use crate::monster::states::{Expire, StatList};

#[cfg(test)]
#[path = "delayed_hit_tests.rs"]
mod delayed_hit;

/// Charge movement state.
const STATE_SKILL_MOVE: u32 = 18;
/// The overlay Charge sets on the unit it hit (do 67).
const OVERLAY_CHARGE_HIT: i32 = 0x93;
/// Redeemed corpse state.
const STATE_REDEEMED: u32 = 99;
/// Holy Shield adds shield damage to Smite.
const STATE_HOLYSHIELD: u32 = 101;
/// State holding pre-conversion values.
const STATE_CONVERSION_SAVE: u32 = 109;
/// Level and maximum life saved during conversion.
const STAT_CONVERSION_LEVEL: u32 = 176;
const STAT_CONVERSION_MAXHP: u32 = 177;
/// Movement and attack rate stats.
const STAT_VELOCITYPERCENT: u32 = 67;
/// Unit level stat.
const STAT_LEVEL: u32 = 12;
/// Magic damage bounds.
const STAT_MAGICMINDAM: u32 = 52;
const STAT_MAGICMAXDAM: u32 = 53;
/// Primary and secondary weapon damage bounds.
const STAT_MINDAMAGE: u32 = 21;
const STAT_MAXDAMAGE: u32 = 22;
const STAT_SEC_MINDAMAGE: u32 = 23;
const STAT_SEC_MAXDAMAGE: u32 = 24;
/// Sentinel for a missing Charge target in Param1.
const NO_TARGET: i32 = 6;
/// Any-shield item type.
const ITYPE_ANY_SHIELD: i32 = crate::item::tables::item_type::ANY_SHIELD;

/// The per-area Paladin state.
#[derive(Clone, Debug, Default)]
pub(crate) struct PalState {
    /// Alignment overrides for converted units.
    pub(crate) alignment: BTreeMap<UnitId, i32>,
    /// Corpses made untargetable by Redemption.
    pub(crate) unselectable: BTreeSet<UnitId>,
    /// Flags and four parameters persist on each unit's skill between animation events.
    pub(crate) skills: BTreeMap<(UnitId, i32), SkillVars>,
    /// What the Paladin code did, for assertions next to the wire.
    pub(crate) log: Vec<PalEvent>,
}

/// Stored skill flags and parameters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SkillVars {
    pub(crate) flags: u32,
    pub(crate) params: [i32; 4],
}

/// What the Paladin code did, for assertions next to the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PalEvent {
    /// Skill stop message queued.
    Stop { frame: u32, unit: UnitId, skill: i32 },
    /// A start (`st`) or do function returned.
    Skill { frame: u32, unit: UnitId, skill: i32, func: i32, ok: bool },
    /// An aura pulse: the units the area callback counted and the stats the outer argument applied.
    Aura { frame: u32, caster: UnitId, skill: i32, hits: i32, applied: i32 },
    /// Cell reached after one Charge step.
    ChargeStep { frame: u32, unit: UnitId, pos: (i32, i32), moving: bool },
    /// A melee strike's hit check (Sacrifice, Smite, Charge, Vengeance, Conversion).
    Strike { frame: u32, unit: UnitId, skill: i32, target: UnitId, result: u16 },
    /// Vengeance's rolled elements and hit class.
    Vengeance { frame: u32, unit: UnitId, fire: i32, cold: i32, ltng: i32, hit_class: i32 },
    /// Hit function 7: the heal amount on the target.
    Heal { frame: u32, guid: u32, target: UnitId, amount: i32 },
    /// Holy Freeze's 20 percent shatter roll on a target.
    Shatter { frame: u32, target: UnitId, on: bool },
    /// Conversion's roll and the converted target.
    Convert { frame: u32, caster: UnitId, target: UnitId, converted: bool },
    /// Redemption consumed a corpse.
    Redeem { frame: u32, caster: UnitId, corpse: UnitId },
    /// Blessed Hammer's circular path.
    Spiral { frame: u32, guid: u32, points: usize },
    /// Hit function 22: the sub-missiles spawned in the area.
    SubMissiles { frame: u32, guid: u32, count: i32 },
}

/// Wrap sine lookups at 512 entries. Cosine is a quarter turn ahead.
pub(crate) fn sin_cos(index: u32) -> (f32, f32) {
    (super::fog_sin::sin(index), super::fog_sin::cos(index))
}

/// Grow the fixed-point radius by 0x2580 and angle index by 0x10 per step. Truncate each product
/// before adding it to the unsigned origin. Keep only cell changes until 77 waypoints.
pub(crate) fn build_circular_path(fixed: (u32, u32)) -> Vec<(i32, i32)> {
    let (base_x, base_y) = fixed;
    let (mut angle, mut radius) = (0u32, 0i32);
    let (mut last_x, mut last_y) = (base_x, base_y);
    let mut points = Vec::with_capacity(0x4D);
    while points.len() < 0x4D {
        radius += 0x2580;
        angle = angle.wrapping_add(0x10);
        let (sin, cos) = sin_cos(angle);
        let x = base_x.wrapping_add((f64::from(cos) * f64::from(radius as f32)) as i64 as i32 as u32);
        let y = base_y.wrapping_add((f64::from(sin) * f64::from(radius as f32)) as i64 as i32 as u32);
        if (x >> 16) as u16 != (last_x >> 16) as u16 || y >> 16 != last_y >> 16 {
            points.push((i32::from((x >> 16) as u16), i32::from((y >> 16) as u16)));
            (last_x, last_y) = (x, y);
        }
    }
    points
}

/// Advance toward the waypoint centre, snapping on the final step. Trace collisions before
/// skipping reached waypoints and aiming at the next. Return motion and whether the path ended.
pub(super) fn path_step(mask_at: impl FnMut(i32, i32) -> Option<u16>, flight: &mut Flight) -> (Motion, bool) {
    let Some((points, index)) = flight.path.as_mut() else { return (Motion::Clear, true) };
    let count = points.len();
    if count == 0 || flight.velocity == 0 || *index >= count {
        return (Motion::Clear, true);
    }
    let scale = flight.velocity.wrapping_mul(0x400) >> 6;
    let mut velocity = (flight.direction.0.wrapping_mul(scale) >> 12, flight.direction.1.wrapping_mul(scale) >> 12);
    if velocity == (0, 0) {
        return (Motion::Clear, true);
    }
    let target = center(points[*index]);
    let dx = target.0.wrapping_sub(flight.fixed.0) as i32;
    let dy = target.1.wrapping_sub(flight.fixed.1) as i32;
    let max = velocity.0.wrapping_abs().max(velocity.1.wrapping_abs());
    let snapped = dx.wrapping_abs() <= max && dy.wrapping_abs() <= max;
    if snapped {
        velocity = (dx, dy);
    }
    let motion = trace_step(mask_at, &mut flight.fixed, &mut flight.saved, velocity);
    if motion != Motion::Clear {
        *index = count;
        return (motion, true);
    }
    if snapped {
        *index += 1;
    }
    if *index < count {
        let mut target = center(points[*index]);
        while target == flight.fixed {
            if *index >= count - 1 {
                *index = count;
                flight.direction = (0, 0);
                return (Motion::Clear, true);
            }
            *index += 1;
            target = center(points[*index]);
        }
        let (vector, _) = crate::path::calc_direction_vector([flight.fixed.0, flight.fixed.1], [target.0, target.1]);
        flight.direction = (vector[0], vector[1]);
    }
    (Motion::Clear, *index >= count)
}

/// Apply minimum bounds in fixed point before rolling damage.
pub(crate) fn roll_random_damage(min: i32, max: i32, seed: &mut Seed) -> i32 {
    let mut min = min.wrapping_mul(0x100);
    let mut max = max.wrapping_mul(0x100);
    if min < 1 {
        min = 0x100;
    }
    if max <= min {
        max = min + 0x100;
    }
    let range = max - min;
    if range <= 0 {
        return min;
    }
    seed.draw_below(range) as i32 + min
}

/// Return -1 only for a nonempty sequence whose first row has no event. Later rows never affect
/// the default attack index of 7.
pub(crate) fn attack_frame_index(rows: Option<&[crate::monster::sequences::SeqRow]>) -> i32 {
    match rows {
        Some(rows) if !rows.is_empty() && rows[0].event == 0 => -1,
        _ => 7,
    }
}

impl Ctx<'_> {
    /// These attacks validate the selected unit when the mode starts. Charge
    /// and Zeal then keep their own target identities across movement or hits.
    pub(in crate::monster::live) fn classic_paladin_melee(&self, skill: i32) -> bool {
        if self.st.rules.native_d2r {
            return false;
        }
        // Sacrifice, Smite, Zeal, Charge, Vengeance and Conversion by their start and do handlers.
        let row = self.skill_row(skill);
        row.range != 2 && matches!((row.srvstfunc, row.srvdofunc), (29, 64) | (0, 150) | (37, 13) | (31, 67) | (35, 2) | (32, 79))
    }

    /// The unit's active state list from a Holy Shield skill (start 36); state 101 without a skill table.
    fn holy_shield_list(&self, unit: UnitId) -> Option<usize> {
        let u = self.u(unit);
        let Some(skills) = self.combat_rules().map(|r| &r.skills).filter(|s| !s.is_empty()) else {
            return u.states.by_state(STATE_HOLYSHIELD).filter(|_| u.state(STATE_HOLYSHIELD));
        };
        u.states.lists.iter().position(|list| {
            let source = if list.skill != 0 { list.skill as i32 } else { list.base(STAT_MODIFIER_SKILL) };
            u.state(list.state) && usize::try_from(source).ok().and_then(|id| skills.get(id))
                .is_some_and(|row| row.srvstfunc == 36 && row.aurastate == list.state as i32)
        })
    }

    pub(super) fn has_holy_shield(&self, unit: UnitId) -> bool {
        if self.combat_rules().is_none_or(|r| r.skills.is_empty()) {
            return self.u(unit).state(STATE_HOLYSHIELD);
        }
        self.holy_shield_list(unit).is_some()
    }

    fn pal_release_target(&mut self, unit: UnitId) -> Option<UnitId> {
        if !self.st.rules.native_d2r && self.u(unit).kind == UNIT_PLAYER {
            self.get_target_ex(unit)
        } else {
            self.u(unit).target
        }
    }

    fn pal_log(&mut self, event: PalEvent) {
        self.st.combat.pal.log.push(event);
    }

    fn pal_vars(&self, unit: UnitId, skill: i32) -> SkillVars {
        self.st.combat.pal.skills.get(&(unit, skill)).copied().unwrap_or_default()
    }

    fn pal_vars_mut(&mut self, unit: UnitId, skill: i32) -> &mut SkillVars {
        self.st.combat.pal.skills.entry((unit, skill)).or_default()
    }

    fn pal_calc(&mut self, unit: UnitId, offset: i32, skill: i32, level: i32) -> i32 {
        self.skill_calc_value(unit, offset, skill, level)
    }

    fn pal_valid_state(&self, state: i32) -> bool {
        state >= 0 && self.st.rules.states.valid(state as u32)
    }

    /// Holy Shield adds its first calculation to armor percent when a shield is equipped and the
    /// state records a valid skill and level.
    pub(crate) fn holy_shield_defense_percent(&mut self, unit: UnitId) -> i32 {
        let Some(index) = self.holy_shield_list(unit) else { return 0 };
        let list = &self.u(unit).states.lists[index];
        let (skill, level) = (list.base(STAT_MODIFIER_SKILL), list.base(STAT_MODIFIER_LEVEL));
        if skill <= 0 || level <= 0 {
            return 0;
        }
        let Some(row) = self.combat_rules().and_then(|r| r.skills.get(skill as usize)).copied() else { return 0 };
        if self.pal_shield(unit).is_none() {
            return 0;
        }
        self.skill_calc_value(unit, row.calc[0], skill, level)
    }

    /// Look for a non-broken, non-disabled shield, checking the right arm before the left.
    pub(super) fn pal_shield(&self, player: UnitId) -> Option<Equipped> {
        if let Some(gear) = self.gear_of(player) {
            let item = gear.equipped_shield()?;
            return self
                .st
                .combat
                .arms
                .get(&player)
                .and_then(|arms| [arms.weapon.as_ref(), arms.other.as_ref()].into_iter().flatten().find(|e| e.guid == item.guid && e.usable()))
                .cloned()
                .or_else(|| super::item_bridge::equipped_of(gear.tables, item));
        }
        let arms = self.st.combat.arms.get(&player)?;
        [arms.weapon.as_ref(), arms.other.as_ref()]
            .into_iter()
            .flatten()
            .find(|item| item.usable() && item.profile.is_a(ITYPE_ANY_SHIELD))
            .cloned()
    }

    /// Adjust the unit's own stat list by the change in total value.
    fn pal_set_current(&mut self, unit: UnitId, id: u32, value: i32) {
        let current = self.u(unit).stat(id);
        let base = self.u(unit).base_stats().get(&id).copied().unwrap_or(0);
        self.um(unit).set(id, base.wrapping_add(value.wrapping_sub(current)));
    }

    /// Find the queued strike against the target.
    fn pal_combat_entry(&mut self, attacker: UnitId, target: UnitId) -> Option<&mut Damage> {
        self.um(attacker).combat_queue.iter_mut().find(|e| e.target == target).map(|e| &mut e.damage)
    }

    /// Queue the skill stop and record the Paladin event.
    fn pal_queue_0xa5(&mut self, unit: UnitId, skill: i32) {
        self.unit_queue_0xa5(unit, skill);
        let frame = self.now();
        self.pal_log(PalEvent::Stop { frame, unit, skill });
    }

    /// Restart the player's animation timers at a specified frame.
    fn setup_anim_events_from_frame(&mut self, player: UnitId, frame: i32) {
        self.remove_kind(player, EVENT_MODE_CHANGE);
        self.remove_kind(player, EVENT_END_ANIM);
        let now = self.now();
        let mut state = self.u(player).anim.clone();
        let mut armed = Vec::new();
        anim::setup_anim_timer_events_from_frame(&mut state, now, frame, |kind, frame, a1, a2| armed.push((kind, frame, a1, a2)));
        self.um(player).anim = state;
        for (kind, frame, a1, a2) in armed {
            self.set_event_kind(player, kind, frame, a1, a2);
        }
    }

    /// Use `calc[3]` as the conversion percentage for elemental strikes.
    fn pal_conversion(&mut self, unit: UnitId, damage: &mut Damage, row: &SkillRow, skill: i32, level: i32) {
        if row.etype > 0 {
            damage.conv_pct = self.pal_calc(unit, row.calc[3], skill, level);
            if damage.conv_pct > 0 {
                damage.conv = row.etype as u8;
            }
        }
    }

    fn pal_hit_check(&mut self, unit: UnitId, target: UnitId, tohit: i32) -> u16 {
        let expansion = i32::from(self.st.rules.expansion);
        hit::calculate_hit_check(self, unit, target, tohit, 0, expansion)
    }

    // ---- start functions ----

    /// Dispatch Paladin skill starts. Start 32 shares the Barbarian strike handler.
    pub(super) fn pal_start(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match row.srvstfunc {
            29 => self.sacrifice_start(player, skill_id, level, &row),
            31 => self.charge_start(player, skill_id, &row),
            35 => self.vengeance_start(player, skill_id, level, &row),
            // Holy Shield requires an equipped shield.
            36 => self.pal_shield(player).is_some(),
            37 => self.multi_strike_start(player, skill_id, level, &row),
            _ => true,
        };
        let frame = self.now();
        self.pal_log(PalEvent::Skill { frame, unit: player, skill: skill_id, func: row.srvstfunc, ok });
        ok
    }

    /// Sacrifice checks melee reach and accuracy before applying weapon damage, conversion and
    /// event damage.
    fn sacrifice_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else { return false };
        if !HitHost::in_melee_range(self, player, target, 0) {
            return false;
        }
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let mut damage = Damage { result_flags: self.pal_hit_check(player, target, tohit), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            let pct = self.pal_calc(player, row.calc[0], skill_id, level);
            damage.phys = calculate_physical_damage(self, player, true, None, 0, 0, pct, 0, row.src_dam as u8) as i32;
            self.pal_conversion(player, &mut damage, row, skill_id, level);
            self.set_damage_on_event(player, &mut damage, skill_id, level, row);
            damage.result_flags |= row.result_flags as u16;
            damage.hit_flags = row.hit_flags | 1;
        }
        let frame = self.now();
        self.pal_log(PalEvent::Strike { frame, unit: player, skill: skill_id, target, result: damage.result_flags });
        self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
        true
    }

    /// Force a normal attack in reach. Otherwise store the
    /// target or empty sentinel and build an area path toward the target or cast point. Scale run
    /// speed by the skill bonus plus at least 50 percent.
    fn charge_start(&mut self, player: UnitId, skill_id: i32, row: &SkillRow) -> bool {
        let target = self.u(player).target;
        let monster = self.u(player).kind == UNIT_MONSTER;
        if monster && self.u(player).path.dynamic.is_none() {
            return false;
        }
        if let Some(t) = target
            && HitHost::in_melee_range(self, player, t, 0)
        {
            if !monster {
                return self.force_attack_target(player, t);
            }
            // Clear combat and the active skill before attacking. Base classes 0xD3 and 0x49 use
            // Attack2.
            self.change_anim_mode(player, mode::NEUTRAL);
            self.st.combat.current_skill.remove(&player);
            let base = self.st.class_rules(player).class.base_id;
            let anim = if base == 0x49 || base == 0xD3 { mode::ATTACK2 } else { mode::ATTACK1 };
            let change = crate::monster::ai::ModeChange { target: Some(t), ..crate::monster::ai::init_mode_change(anim) };
            return self.lifecycle_transition(player, change, true) != 0;
        }
        let (kind, guid) = match target {
            Some(t) if !self.u(t).state(STATE_UNINTERRUPTABLE) => (self.u(t).kind as i32, self.u(t).guid as i32),
            _ => (NO_TARGET, 0),
        };
        let mut param4 = 7;
        let base = if monster {
            // Use fixed-point run speed and reset path distance to 20. Class 0xD3 retains Param4
            // of 0xF.
            let class = self.st.class_rules(player).class.clone();
            if class.id == 0xD3 {
                param4 = 0xF;
            }
            let path = self.um(player).path.dynamic.as_mut().expect("monster path");
            path.prev_target = [0, 0];
            path.overwrite_dist_and_max(0x14);
            i32::from(class.run) << 8
        } else {
            let class = self.u(player).class;
            self.combat_rules().and_then(|r| r.classes.get(class as usize)).map_or(0x100, |c| c.run_velocity << 8)
        };
        let percent = self.u(player).stat(STAT_VELOCITYPERCENT).max(0x32);
        let velocity = apply_percent(base, row.param[0] + percent, 100);
        if !monster {
            self.begin_player_combat_path(player);
            // Use the targeted unit or the point selected when the cast began.
            let cursor = self.target_or_cursor(player);
            let target_ref = target.map(|t| TargetRef { kind: if self.u(t).kind == UNIT_PLAYER { UnitKind::Player } else { UnitKind::Monster }, id: t });
            let path = self.um(player).path.dynamic.as_mut().expect("charge path");
            if target_ref.is_none() {
                path.set_sp1(cursor.0 as u16, cursor.1 as u16);
            }
            path.set_target(target_ref);
        }
        self.um(player).path.dynamic.as_mut().expect("charge path").set_velocities(velocity);
        with_dynamic_path(self.st, player, |path, env| path.calculate_path(env, false));
        *self.pal_vars_mut(player, skill_id) = SkillVars { flags: 0x1001, params: [kind, guid, 0, param4] };
        self.set_state(player, STATE_SKILL_MOVE, true);
        true
    }

    /// Advance Charge each frame. Finishing the path triggers the effect even without an
    /// animation marker.
    pub(super) fn charge_movement(&mut self, player: UnitId) -> bool {
        let Some(skill) = self.st.combat.current_skill.get(&player).copied() else { return false };
        let vars = self.pal_vars(player, skill);
        if vars.flags & 1 == 0 || self.u(player).path.dynamic.is_none() || !self.st.combat.knockback.contains(&player) {
            return false;
        }
        // Drop a vanished path target before a replan. The stored identity
        // still determines where the replacement search starts at path end.
        if !self.st.rules.native_d2r {
            let _ = self.get_target_ex(player);
        }
        let moving = with_dynamic_path(self.st, player, |path, env| path.advance_unit_along_path(env, 0x400));
        let frame = self.now();
        let pos = self.u(player).pos;
        self.pal_log(PalEvent::ChargeStep { frame, unit: player, pos, moving });
        if moving {
            return false;
        }
        self.pal_vars_mut(player, skill).flags |= 2;
        true
    }

    /// Split one Vengeance damage roll into fire, cold and lightning shares with separate mastery
    /// bonuses. Cycle the hit class through 0x20, 0x30 and 0x40.
    fn vengeance_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.u(player).target else { return false };
        let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
        let mut damage = Damage { result_flags: self.pal_hit_check(player, target, tohit), ..Damage::default() };
        if damage.result_flags & 1 != 0 {
            damage.phys = calculate_physical_damage(self, player, true, None, 0, 0, 0, 0, row.src_dam as u8) as i32;
            damage.hit_flags = 1 | row.hit_flags;
            damage.result_flags |= row.result_flags as u16;
            let (min_id, max_id) = if DamageHost::active_weapon(self, player).is_some() && DamageHost::weapon_handedness(self, player) == 2 {
                (STAT_SEC_MINDAMAGE, STAT_SEC_MAXDAMAGE)
            } else {
                (STAT_MINDAMAGE, STAT_MAXDAMAGE)
            };
            let (mut min, mut max) = (self.u(player).stat(min_id), self.u(player).stat(max_id));
            if DamageHost::active_weapon(self, player).is_none() {
                min = min.max(1);
                if max <= 1 {
                    max = 2;
                }
            }
            let rand = roll_random_damage(min, max, &mut self.um(player).seed);
            let element = |ctx: &mut Self, offset: i32, mastery: u32| {
                let mut pct = ctx.pal_calc(player, offset, skill_id, level);
                if pct != 0 {
                    let bonus = ctx.u(player).stat(mastery);
                    if bonus != 0 {
                        pct += apply_percent(pct, bonus, 100);
                    }
                }
                apply_percent(rand, pct, 100)
            };
            damage.fire += element(self, row.calc[0], cstat::PASSIVE_FIRE_MASTERY);
            damage.cold += element(self, row.calc[1], cstat::PASSIVE_COLD_MASTERY);
            damage.ltng += element(self, row.calc[2], cstat::PASSIVE_LTNG_MASTERY);
            damage.cold_len += self.skill_calc(player, |c| c.elemental_length(skill_id, level));
            let param = self.pal_vars(player, skill_id).params[0];
            match param {
                0 => damage.hit_class = 0x20,
                1 => damage.hit_class = 0x30,
                2 => damage.hit_class = 0x40,
                _ => {}
            }
            self.pal_vars_mut(player, skill_id).params[0] = (param + 1) % 3;
            let frame = self.now();
            let (fire, cold, ltng, hit_class) = (damage.fire, damage.cold, damage.ltng, damage.hit_class);
            self.pal_log(PalEvent::Vengeance { frame, unit: player, fire, cold, ltng, hit_class });
        }
        let frame = self.now();
        self.pal_log(PalEvent::Strike { frame, unit: player, skill: skill_id, target, result: damage.result_flags });
        self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
        true
    }

    /// Zeal stores hit count, type and GUID for the repeated strikes. If needed, search within
    /// melee range plus four cells.
    fn multi_strike_start(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        // A current skill is required before searching.
        if !self.st.combat.current_skill.contains_key(&player) {
            return false;
        }
        let range = HitHost::melee_range(self, player) + 4;
        let target = self.u(player).target.or_else(|| self.find_next_unit_in_area(player, (0, 0), range, u32::MAX).0);
        let Some(target) = target else {
            // Clear only the hit count and retain the target.
            self.st.combat.skill_params.entry(player).or_default()[0] = 0;
            return false;
        };
        let hits = self.pal_calc(player, row.calc[0], skill_id, level);
        let (kind, guid) = (self.u(target).kind as i32, self.u(target).guid as i32);
        self.st.combat.skill_params.insert(player, [hits, kind, guid]);
        true
    }

    // ---- do functions ----

    /// Dispatch Paladin skill effects 64 through 67, 73, 79 through 82 and 150.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn pal_do(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let func = self.skill_row(skill_id).srvdofunc;
        self.pal_do_func(player, skill_id, level, func)
    }

    /// Dispatch a specific Paladin effect function (used by `dispatch_srvdofunc` and charge releases).
    pub(super) fn pal_do_func(&mut self, player: UnitId, skill_id: i32, level: i32, func: i32) -> bool {
        let row = self.skill_row(skill_id);
        let ok = match func {
            64 => self.sacrifice(player, skill_id, level, &row),
            65 => self.prayer(player, skill_id, level, &row),
            66 => self.offensive_aura(player, skill_id, level, &row, false),
            67 => self.charge(player, skill_id, level, &row),
            73 => self.blessed_hammer(player, skill_id, level),
            79 => self.conversion(player, skill_id, level, &row),
            80 => self.fist_of_the_heavens(player, skill_id, level),
            81 => self.offensive_aura(player, skill_id, level, &row, true),
            82 => self.redemption(player, skill_id, level, &row),
            150 => self.smite(player, skill_id, level, &row),
            _ => false,
        };
        let frame = self.now();
        self.pal_log(PalEvent::Skill { frame, unit: player, skill: skill_id, func, ok });
        ok
    }

    /// Before resolving Sacrifice, return `calc[1]` percent of queued physical damage to the
    /// caster, capped by the target's remaining life before scaling.
    fn sacrifice(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.pal_release_target(player) else { return false };
        let Some(hit) = self.pal_combat_entry(player, target).map(|d| d.phys) else { return true };
        let life = self.u(target).stat(stat::HITPOINTS);
        let pct = self.pal_calc(player, row.calc[1], skill_id, level);
        let mut damage = Damage { hit_flags: 0x1000, ..Damage::default() };
        damage.phys = apply_percent(life.min(hit), pct, 100);
        damage.dmg_total = damage.phys;
        self.apply_damage_to_unit(player, player, &mut damage, false);
        self.get_hit_calculation(player, player, &mut damage);
        self.process_combat_queue_entry(player, target);
        true
    }

    /// Smite requires melee reach. Monsters roll using Attack2 stats. Players require a shield
    /// and always hit, adding Holy Shield damage when active. Both apply stun and hit class 0x65.
    fn smite(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let Some(target) = self.pal_release_target(player) else { return false };
        if !HitHost::in_melee_range(self, player, target, 0) {
            return false;
        }
        let mut damage = Damage::default();
        if self.u(player).kind != UNIT_PLAYER {
            self.recalculate_combat_stats(player, mode::ATTACK2);
            damage.stun_len = self.pal_calc(player, row.calc[1], skill_id, level);
            damage.result_flags = self.pal_hit_check(player, target, 0);
        } else {
            let Some(shield) = self.pal_shield(player) else { return false };
            let (mut min, mut max) = (shield.profile.min_dam << 8, shield.profile.max_dam << 8);
            if let Some(index) = self.holy_shield_list(player) {
                let list = &self.u(player).states.lists[index];
                let (skill, lvl) = (list.skill as i32, list.skill_level);
                // A shield rules out the two-handed weapon damage branch.
                let (weapon_min, weapon_max) = (self.u(player).stat(stat::MINDAMAGE), self.u(player).stat(stat::MAXDAMAGE));
                min += self.skill_calc(player, |c| c.calc_min_damage_with(skill, lvl, Some(weapon_min)));
                max += self.skill_calc(player, |c| c.calc_max_damage_with(skill, lvl, Some(weapon_max)));
            }
            let pct = self.pal_calc(player, row.calc[0], skill_id, level);
            damage.phys = calculate_physical_damage(self, player, false, Some(shield.guid), min, max, pct, 0, 0x80) as i32;
            let stun = self.pal_calc(player, row.calc[1], skill_id, level);
            self.pal_conversion(player, &mut damage, row, skill_id, level);
            self.set_damage_on_event(player, &mut damage, skill_id, level, row);
            damage.hit_flags = 2;
            damage.stun_len = stun;
            damage.result_flags = self.pal_hit_check(player, target, 0) | 1;
        }
        if damage.result_flags & 1 != 0 {
            damage.result_flags |= row.result_flags as u16;
            damage.hit_flags |= row.hit_flags;
        }
        damage.hit_class = 0x65;
        let frame = self.now();
        self.pal_log(PalEvent::Strike { frame, unit: player, skill: skill_id, target, result: damage.result_flags });
        self.calculate_and_apply_damage(player, target, &mut damage, 0x80);
        self.process_combat_queue_entry(player, target);
        true
    }

    /// Frames until the next periodic aura pulse.
    fn aura_delay(&mut self, unit: UnitId, row: &SkillRow, skill: i32, level: i32) -> i32 {
        self.calc_per_delay_interval(unit, row, skill, level) + 1 - self.now() as i32
    }

    /// do 65 `Prayer` (the defensive auras): the `aurastat` pairs (calculated when the caster is
    /// not a player or has the mana), the caster's `aurastate` (`passivestate` as the list to
    /// remove); with mana above the cost and no `passivestate`, the nonzero `passivestat`
    /// values replace those stats on the caster's list; then `auratargetstate` on the units within
    /// `aurarangecalc` through `aurafilter` (no-aura monsters skipped). Mana with the applied count.
    fn prayer(&mut self, unit: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let cost = skills::mana_cost(row, level);
        let mana = self.u(unit).stat(cstat::MANA);
        let mut arg = AuraArg { skill: skill_id, level, delay: self.aura_delay(unit, row, skill_id, level), ..AuraArg::default() };
        if row.passivestate > 0 {
            arg.flag = row.passivestate;
        }
        if self.u(unit).kind != UNIT_PLAYER || mana >= cost {
            for i in 0..6 {
                let stat = row.aurastat[i];
                if stat < 0 {
                    break;
                }
                arg.stats[i] = stat;
                arg.calcs[i] = self.pal_calc(unit, row.aurastatcalc[i], skill_id, level);
            }
        }
        if row.aurastate > 0 && self.pal_valid_state(row.aurastate) {
            arg.state = row.aurastate;
            self.apply_aura_state_to_target(unit, unit, &mut arg);
            if let Some(index) = arg.list
                && mana > cost
                && row.passivestate <= 0
            {
                let count = self.st.rules.states.stats.len() as i32;
                for i in 0..row.passivestat.len() {
                    let stat = row.passivestat[i];
                    let value = self.pal_calc(unit, row.passivecalc[i], skill_id, level);
                    if value != 0 && stat > 0 && stat < count {
                        let list = &mut self.um(unit).states.lists[index];
                        list.set_stat(stat as u32, value, 0);
                    }
                }
                item_events::sync_state_item_events(self.st, unit, row.passivestat);
            }
        }
        if !self.pal_valid_state(row.auratargetstate) {
            return true;
        }
        arg.state = row.auratargetstate;
        let range = self.pal_calc(unit, row.aurarangecalc, skill_id, level);
        let hits = self.apply_area_effect(unit, (0, 0), range, row.aurafilter as u32, true, |ctx, target| {
            ctx.apply_aura_state_to_target(unit, target, &mut arg)
        });
        let frame = self.now();
        self.pal_log(PalEvent::Aura { frame, caster: unit, skill: skill_id, hits, applied: arg.applied });
        self.aura_mana(unit, cost, arg.applied);
        true
    }

    /// Apply caster passives even in town. Outside town, copy affordable aura stats and damage to
    /// each eligible target. Holy Freeze skips monsters with nonnegative cold effect and rolls
    /// shatter on the target seed. Copies leave the outer application count unchanged.
    fn offensive_aura(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow, freeze: bool) -> bool {
        if !self.pal_valid_state(row.aurastate) {
            return false;
        }
        let cost = skills::mana_cost(row, level);
        let mana = self.u(caster).stat(cstat::MANA);
        let delay = self.aura_delay(caster, row, skill_id, level);
        let mut own = AuraArg { skill: skill_id, level, delay, state: row.aurastate, ..AuraArg::default() };
        if freeze {
            own.expire = Some(Expire::Freeze);
        }
        for i in 0..5 {
            own.stats[i] = row.passivestat[i];
            if self.u(caster).kind != UNIT_PLAYER || mana >= cost {
                own.calcs[i] = self.pal_calc(caster, row.passivecalc[i], skill_id, level);
            }
        }
        self.apply_aura_state_to_target(caster, caster, &mut own);
        if self.unit_in_town(caster) {
            return true;
        }
        let mut arg = AuraArg { skill: skill_id, level, delay, state: row.auratargetstate, ..AuraArg::default() };
        if self.pal_valid_state(row.auratargetstate) {
            for i in 0..6 {
                arg.stats[i] = row.aurastat[i];
                if mana >= cost {
                    arg.calcs[i] = self.pal_calc(caster, row.aurastatcalc[i], skill_id, level);
                    if arg.calcs[i] != 0 {
                        arg.flag = 1;
                    }
                }
            }
        }
        let mut damage = Damage::default();
        if self.set_damage_on_event(caster, &mut damage, skill_id, level, row) != 0 {
            damage.hit_class |= 0xd;
            if row.hit_class != 0 {
                damage.hit_class = row.hit_class;
            }
            damage.result_flags |= row.result_flags as u16 | 0x20;
            damage.hit_flags |= row.hit_flags;
            arg.damage = Some(damage);
        }
        let range = self.pal_calc(caster, row.aurarangecalc, skill_id, level);
        let difficulty = usize::from(self.st.rules.difficulty).min(2);
        let hits = self.apply_area_effect(caster, (0, 0), range, row.aurafilter as u32, false, |ctx, target| {
            if freeze && ctx.u(target).kind == UNIT_MONSTER && ctx.st.class_rules(target).class.cold_effect[difficulty] >= 0 {
                return false;
            }
            if arg.flag != 0 {
                let mut copy = AuraArg { skill: arg.skill, level: arg.level, delay: arg.delay, state: arg.state, stats: arg.stats, calcs: arg.calcs, ..AuraArg::default() };
                ctx.apply_aura_state_to_target(caster, target, &mut copy);
            }
            if let Some(damage) = arg.damage.as_ref() {
                let mut damage = damage.clone();
                ctx.apply_damage_to_unit(caster, target, &mut damage, true);
                ctx.get_hit_calculation(caster, target, &mut damage);
                let frame = ctx.now();
                ctx.log(Event::Hit { frame, attacker: caster, victim: target, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
            }
            if freeze {
                let on = ctx.um(target).seed.draw() % 100 < 0x14;
                ctx.set_state(target, STATE_SHATTER, on);
                let frame = ctx.now();
                ctx.pal_log(PalEvent::Shatter { frame, target, on });
            }
            true
        });
        let frame = self.now();
        self.pal_log(PalEvent::Aura { frame, caster, skill: skill_id, hits, applied: arg.applied });
        self.aura_mana(caster, cost, arg.applied);
        true
    }

    /// Handle Holy Freeze expiry.
    pub(crate) fn on_freeze_expire(&mut self, unit: UnitId, state: u32) {
        // Expiry already handled states that persist through death.
        self.set_state(unit, state, false);
        if !self.mode_zero_death(unit) {
            self.set_state(unit, STATE_SHATTER, false);
        }
    }

    /// do 67 `Charge` (the per-frame step while skill flag 1 is set, then the strike).
    fn charge(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        let attack = attack_frame_index(self.u(player).anim.seq.as_ref().map(|s| s.rows));
        let vars = self.pal_vars(player, skill_id);
        let [kind, guid, _, _] = vars.params;
        let mut target = if kind != NO_TARGET {
            self.st.actor_by_guid(kind as u32, guid as u32).map(|u| u.id)
        } else {
            None
        };
        let monster = self.u(player).kind == UNIT_MONSTER;
        let now = self.now();
        if vars.flags & 1 != 0 {
            let range = if monster && vars.flags & 2 != 0 { 3 } else { 0 };
            if let Some(t) = target
                && HitHost::in_melee_range(self, player, t, range)
            {
                self.pal_vars_mut(player, skill_id).flags = 0;
                self.setup_anim_events_from_frame(player, attack + 1);
                self.pal_queue_0xa5(player, skill_id);
                return true;
            }
            if vars.flags & 2 != 0 {
                self.pal_vars_mut(player, skill_id).flags = 0;
                self.pal_queue_0xa5(player, skill_id);
                match self.find_next_unit_in_area(player, (0, 0), 3, guid as u32).0 {
                    Some(t) if HitHost::in_melee_range(self, player, t, 0) => {
                        let (k, g) = (self.u(t).kind as i32, self.u(t).guid as i32);
                        let p = &mut self.pal_vars_mut(player, skill_id).params;
                        p[0] = k;
                        p[1] = g;
                    }
                    _ => {
                        self.remove_kind(player, EVENT_END_ANIM);
                        self.set_event_kind(player, EVENT_END_ANIM, now + 1, 0, 0);
                        return false;
                    }
                }
            } else {
                let start = (self.u(player).anim.gfx_frame >> 8) as u32;
                if now.wrapping_sub(start) >= attack as u32 {
                    self.setup_anim_events_from_frame(player, 0);
                    self.pal_vars_mut(player, skill_id).flags = 1;
                }
                self.remove_kind(player, EVENT_MODE_CHANGE);
                self.set_event_kind(player, EVENT_MODE_CHANGE, now + 1, 1, 0);
                self.st.combat.do_done.remove(&player);
            }
            return true;
        }
        {
            let v = self.pal_vars_mut(player, skill_id);
            v.flags = 0;
            v.params[0] = 0;
            v.params[1] = 0;
        }
        self.pal_queue_0xa5(player, skill_id);
        self.setup_anim_events_from_frame(player, attack);
        self.st.combat.do_done.insert(player);
        if target.is_none() {
            target = self.find_next_unit_in_area(player, (0, 0), 3, u32::MAX).0;
            if target.is_none() {
                self.remove_kind(player, EVENT_END_ANIM);
                self.set_event_kind(player, EVENT_END_ANIM, now + 1, 0, 0);
                return false;
            }
        }
        let target = target.expect("charge target");
        let range = if monster { 3 } else { 0 };
        if HitHost::in_melee_range(self, player, target, range) && !self.mode_zero_death(player) {
            let mut damage = Damage::default();
            damage.result_flags = if monster {
                9
            } else {
                let tohit = self.skill_calc(player, |c| c.calc_to_hit(skill_id, level));
                self.pal_hit_check(player, target, tohit) | 8
            };
            damage.en_dmg_pct = self.pal_calc(player, row.calc[0], skill_id, level);
            self.pal_conversion(player, &mut damage, row, skill_id, level);
            self.set_damage_on_event(player, &mut damage, skill_id, level, row);
            if monster {
                // Recalculate Skill1 for class 0x49, Attack2 for 0xD3 and 0x1B4, otherwise
                // Attack1.
                let anim = match self.st.class_rules(player).class.id {
                    0x49 => mode::SKILL1,
                    0xD3 | 0x1B4 => mode::ATTACK2,
                    _ => mode::ATTACK1,
                };
                self.recalculate_combat_stats(player, anim);
            }
            damage.hit_class = 0x70;
            let frame = self.now();
            self.pal_log(PalEvent::Strike { frame, unit: player, skill: skill_id, target, result: damage.result_flags });
            self.calculate_and_apply_damage(player, target, &mut damage, row.src_dam as u8);
            self.process_combat_queue_entry(player, target);
            self.set_unit_overlay(target, OVERLAY_CHARGE_HIT);
        }
        true
    }

    /// Launch Blessed Hammer on a circular path and add the Concentration bonus to magic damage.
    fn blessed_hammer(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let missile = self.charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let aim = self.target_or_cursor(player);
        if aim == (0, 0) {
            return false;
        }
        self.st.combat.do_done.insert(player);
        let args = MissileArgs { id: missile as usize, skill: skill_id, level, origin: None, aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
        let Some(guid) = self.creating_missile(player, &args) else { return false };
        let bonus = self.concentration_bonus(player, skill_id);
        let frame = self.now();
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return true };
        let points = build_circular_path(flight.fixed);
        let count = points.len();
        flight.path = Some((points, 0));
        if bonus != 0 {
            for id in [STAT_MAGICMINDAM, STAT_MAGICMAXDAM] {
                let value = flight.stat(id);
                flight.stats.insert(id, apply_percent(value, bonus + 100, 100));
            }
        }
        self.pal_log(PalEvent::Spiral { frame, guid, points: count });
        true
    }

    /// Scale the active Concentration damage percentage by `param[0] / 8`.
    fn concentration_bonus(&self, unit: UnitId, skill: i32) -> i32 {
        if !self.u(unit).state(STATE_CONCENTRATION) {
            return 0;
        }
        let Some(index) = self.u(unit).states.by_state(STATE_CONCENTRATION) else { return 0 };
        let pct = list_stat(&self.u(unit).states.lists[index], cstat::DAMAGEPERCENT);
        pct.wrapping_mul(self.skill_row(skill).param[0]) / 8
    }

    /// On a successful conversion, assign the monster to the caster temporarily, clear targeting
    /// and remove aura lists. Save level and life before scaling stronger targets down. Otherwise
    /// resolve the queued strike.
    fn conversion(&mut self, player: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        self.st.combat.do_done.insert(player);
        let Some(target) = self.pal_release_target(player) else { return false };
        let convert = self.pal_combat_entry(player, target).is_some() && self.can_convert_target(player, target, skill_id, level, row);
        let frame = self.now();
        self.pal_log(PalEvent::Convert { frame, caster: player, target, converted: convert && self.pal_valid_state(row.auratargetstate) });
        if !(self.pal_valid_state(row.auratargetstate) && convert) {
            self.process_combat_queue_entry(player, target);
            return true;
        }
        let now = self.now() as i32;
        let expiry = (self.pal_calc(player, row.auralencalc, skill_id, level) + now).max(now + 1);
        let state = row.auratargetstate as u32;
        let index = match self.u(target).states.by_state(state) {
            Some(index) => index,
            None => {
                let (kind, guid) = (self.u(player).kind, self.u(player).guid);
                let mut list = StatList::new(0x802, expiry, kind, guid);
                list.state = state;
                list.expire = Expire::Conversion;
                self.um(target).states.attach(list);
                self.set_state(target, state, true);
                self.u(target).states.by_state(state).expect("conversion list")
            }
        };
        self.um(target).states.lists[index].set_timeout(expiry);
        self.set_event_kind(target, EVENT_REMOVE_STATE, expiry as u32, 0, 0);
        // Release minions and join the caster's side and unit group.
        self.free_monster_minions(target);
        crate::monster::live::quest_hooks::set_conversion(self.st, target, true, true);
        self.create_player_node(player, target);
        self.um(player).target = None;
        while let Some(index) = self.u(target).states.by_flags(8) {
            self.remove_stat_list(target, index);
        }
        let target_level = self.u(target).stat(STAT_LEVEL);
        let caster_level = self.u(player).stat(STAT_LEVEL);
        if !(target_level != 0 && caster_level < target_level) || self.u(target).states.by_state(STATE_CONVERSION_SAVE).is_some() {
            return true;
        }
        let (kind, guid) = (self.u(target).kind, self.u(target).guid);
        let mut save = StatList::new(0, 0, kind, guid);
        save.state = STATE_CONVERSION_SAVE;
        let hp = self.u(target).stat(stat::HITPOINTS);
        let max = self.u(target).stat(stat::MAXHP);
        save.set_stat(STAT_CONVERSION_LEVEL, target_level, 0);
        save.set_stat(STAT_CONVERSION_MAXHP, max >> 8, 0);
        self.um(target).states.attach(save);
        let (cur, scaled_max) = conversion_scaled_life(hp, max, caster_level, target_level);
        self.pal_set_current(target, STAT_LEVEL, caster_level);
        self.pal_set_current(target, stat::HITPOINTS, cur);
        self.pal_set_current(target, stat::MAXHP, scaled_max);
        true
    }

    /// Roll on the caster's seed only for hostile non-hirelings eligible for AI state 0xB.
    fn can_convert_target(&mut self, caster: UnitId, target: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if self.u(target).kind != UNIT_MONSTER || self.is_hireling_unit(target) {
            return false;
        }
        if self.st.combat.pal.alignment.get(&target).copied().unwrap_or_else(|| i32::from(self.st.class_rules(target).class.align)) != 0 {
            return false;
        }
        if !self.can_switch_ai(target, 0xB) {
            return false;
        }
        let chance = self.pal_calc(caster, row.calc[0], skill_id, level);
        ((self.um(caster).seed.draw() % 100) as i32) < chance
    }

    /// Whether the monster is a hireling.
    fn is_hireling_unit(&self, unit: UnitId) -> bool {
        self.is_hireling(unit)
    }

    /// Restore the monster after the conversion list has detached.
    pub(crate) fn on_conversion_expire(&mut self, unit: UnitId, list: &StatList) {
        self.set_state(unit, list.state, false);
        crate::monster::live::quest_hooks::set_conversion(self.st, unit, false, true);
        self.free_unit_nodes(unit);
        let Some(index) = self.u(unit).states.by_state(STATE_CONVERSION_SAVE) else { return };
        let save = &self.u(unit).states.lists[index];
        let (level, max_hp) = (list_stat(save, STAT_CONVERSION_LEVEL), list_stat(save, STAT_CONVERSION_MAXHP));
        let txt_max = self.u(unit).stat(stat::MAXHP) >> 8;
        let cur = self.u(unit).stat(stat::HITPOINTS) >> 8;
        let restored = if txt_max != 0 { apply_percent(max_hp, cur, txt_max) } else { 1 };
        self.pal_set_current(unit, STAT_LEVEL, level);
        self.pal_set_current(unit, stat::HITPOINTS, restored << 8);
        self.pal_set_current(unit, stat::MAXHP, max_hp);
        if let Some(index) = self.u(unit).states.by_state(STATE_CONVERSION_SAVE) {
            self.remove_stat_list(unit, index);
        }
        while let Some(index) = self.u(unit).states.by_flags(8) {
            self.remove_stat_list(unit, index);
        }
    }

    /// Place Fist of the Heavens at the target cell and store its type and GUID for hit 22.
    fn fist_of_the_heavens(&mut self, player: UnitId, skill_id: i32, level: i32) -> bool {
        let missile = self.charge_up_missile(player, skill_id);
        if missile <= 0 {
            return false;
        }
        let Some(target) = self.pal_release_target(player) else { return false };
        let at = self.u(target).pos;
        let args = MissileArgs { id: missile as usize, skill: skill_id, level, origin: Some(at), aim: at, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
        let Some(guid) = self.creating_missile(player, &args) else { return false };
        let (kind, tguid) = (self.u(target).kind as i32, self.u(target).guid as i32);
        if let Some(flight) = self.st.combat.flights.get_mut(&guid) {
            flight.target_xy = (kind, tguid);
        }
        // srvoverlay from 0 to below the Overlay.txt count on the target.
        let row = self.skill_row(skill_id);
        if row.srvoverlay >= 0 {
            self.set_unit_overlay(target, row.srvoverlay);
        }
        true
    }

    /// Redemption grants passives in town. Outside town, roll separately for eligible corpses.
    /// Restore life and mana up to their maxima and prevent redeemed corpses from being used
    /// again.
    fn redemption(&mut self, caster: UnitId, skill_id: i32, level: i32, row: &SkillRow) -> bool {
        if !self.pal_valid_state(row.aurastate) {
            return false;
        }
        let cost = skills::mana_cost(row, level);
        let mana = self.u(caster).stat(cstat::MANA);
        let delay = self.aura_delay(caster, row, skill_id, level);
        let mut own = AuraArg { skill: skill_id, level, delay, state: row.aurastate, ..AuraArg::default() };
        for i in 0..5 {
            own.stats[i] = row.passivestat[i];
            if row.passivestat[i] >= 0 && (self.u(caster).kind != UNIT_PLAYER || mana >= cost) {
                own.calcs[i] = self.pal_calc(caster, row.passivecalc[i], skill_id, level);
            }
        }
        self.apply_aura_state_to_target(caster, caster, &mut own);
        if self.unit_in_town(caster) {
            return true;
        }
        let range = self.pal_calc(caster, row.aurarangecalc, skill_id, level);
        // Count successful redemptions from zero on each pulse.
        let mut redeemed = 0;
        let hits = self.apply_area_effect(caster, (0, 0), range, row.aurafilter as u32, true, |ctx, corpse| {
            if !ctx.is_redeemable_corpse(corpse) {
                return false;
            }
            let chance = ctx.pal_calc(caster, row.calc[0], skill_id, level);
            if (ctx.um(caster).seed.draw() % 100) as i32 >= chance {
                return false;
            }
            let life = ctx.pal_calc(caster, row.calc[1], skill_id, level);
            let hp = (ctx.u(caster).stat(stat::HITPOINTS) + life * 0x100).min(ctx.u(caster).stat(stat::MAXHP));
            ctx.pal_set_current(caster, stat::HITPOINTS, hp);
            let gain = ctx.pal_calc(caster, row.calc[2], skill_id, level);
            let mana = (ctx.u(caster).stat(cstat::MANA) + gain * 0x100).min(ctx.u(caster).stat(cstat::MAXMANA));
            ctx.pal_set_current(caster, cstat::MANA, mana);
            ctx.set_state(corpse, STATE_REDEEMED, true);
            ctx.st.combat.pal.unselectable.insert(corpse);
            redeemed += 1;
            let frame = ctx.now();
            ctx.pal_log(PalEvent::Redeem { frame, caster, corpse });
            true
        });
        let frame = self.now();
        self.pal_log(PalEvent::Aura { frame, caster, skill: skill_id, hits, applied: redeemed });
        self.aura_mana(caster, cost, redeemed);
        true
    }

    /// Require a dead, selectable monster with no `udead` state and intact selection flags.
    pub(super) fn is_redeemable_corpse(&self, unit: UnitId) -> bool {
        self.selectable_corpse(unit) && !self.st.combat.pal.unselectable.contains(&unit)
    }

    // ---- missile functions ----

    /// Hit 7 heals eligible pets and party members up to maximum life. Fall back to missile
    /// damage for a nonpositive healing roll. Otherwise `HitPar2` determines passage by target
    /// type.
    pub(super) fn heal_target(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let Some(target) = target else { return 1 };
        let owner = flight.owner;
        let (skill_id, level) = (flight.skill, flight.level);
        let native = self.st.rules.native_d2r && row.native;
        if row.hit_par1 != 0 && (!native || registered_actor(self.st, owner).is_some())
            && (self.skill_target_alignment(owner, target, skill_id) || self.can_use_skill_on_target(owner, target, skill_id))
        {
            let skill = self.skill_row(skill_id);
            let min = self.pal_calc(owner, skill.calc[0], skill_id, level) << 8;
            let max = self.pal_calc(owner, skill.calc[1], skill_id, level) << 8;
            let Some(f) = self.st.combat.flights.get_mut(&guid) else { return 1 };
            let mut heal = f.seed.draw_below(max - min) as i32 + min;
            if heal <= 0 {
                let (lo, hi) = (f.stat(STAT_MINDAMAGE), f.stat(STAT_MAXDAMAGE));
                heal = if lo <= 0 || hi <= 0 {
                    0
                } else {
                    let (lo, hi) = if hi < lo { (hi, lo) } else { (lo, hi) };
                    f.seed.draw_below(hi - lo) as i32 + lo
                };
            }
            let hp = (self.u(target).stat(stat::HITPOINTS) + heal).min(self.u(target).stat(stat::MAXHP));
            self.pal_set_current(target, stat::HITPOINTS, hp);
            if row.prog_overlay > 0 {
                self.st.combat.overlays.insert(target, row.prog_overlay as u16);
            }
            let frame = self.now();
            self.pal_log(PalEvent::Heal { frame, guid, target, amount: heal });
            return u32::from(!native || matches!(row.hit_par3, 1 | 3));
        }
        if native {
            // Damage and retirement are independent. Off-type contacts only
            // enter the damage callback when there is a positive fallback.
            return if self.bolt_matches(target, row.hit_par2) {
                2 | u32::from(matches!(row.hit_par3, 2 | 3))
            } else if row.d_param[0] > 0 && matches!(self.u(target).kind, UNIT_PLAYER | UNIT_MONSTER) {
                2
            } else {
                4
            };
        }
        match self.u(target).kind {
            UNIT_PLAYER if row.hit_par2 == 0 => 3,
            UNIT_MONSTER => match row.hit_par2 {
                0 => 3,
                2 if HitHost::is_demon(self, target) => 3,
                2 => 4,
                _ if HitHost::is_undead(self, target) => 3,
                _ => 4,
            },
            _ => 4,
        }
    }

    fn bolt_matches(&self, target: UnitId, kind: i32) -> bool {
        match self.u(target).kind {
            UNIT_PLAYER => kind == 0,
            UNIT_MONSTER => kind == 0
                || matches!(kind, 1 | 3) && HitHost::is_undead(self, target)
                || matches!(kind, 2 | 3) && HitHost::is_demon(self, target),
            _ => false,
        }
    }

    /// The two native healing bolts replace magic damage with a fresh roll
    /// on the flight. Other assembled components and hit flags survive.
    pub(super) fn bolt_damage(&mut self, flight: &mut Flight, row: &MissileRow, target: UnitId, damage: &mut Damage) {
        self.roll_missile_component(flight, row, Some(target), damage);
        if row.d_param[0] >= 0 && !self.bolt_matches(target, row.hit_par2) {
            damage.mag = apply_percent(damage.mag, row.d_param[0], 100);
        }
    }

    /// Check the own-pet targeting flag and the target's owner.
    fn skill_target_alignment(&self, owner: UnitId, target: UnitId, skill: i32) -> bool {
        if !(self.u(owner).kind == UNIT_PLAYER || self.u(target).kind == UNIT_MONSTER) {
            return false;
        }
        if (self.skill_row(skill).flags >> 24) & 2 == 0 {
            return false;
        }
        self.healing_pet_owner(target) == Some(owner)
    }

    /// Check the party targeting flag and membership of the player or pet owner.
    fn can_use_skill_on_target(&self, owner: UnitId, target: UnitId, skill: i32) -> bool {
        if self.u(owner).kind != UNIT_PLAYER || (self.skill_row(skill).flags >> 24) & 4 == 0 {
            return false;
        }
        let player = match self.u(target).kind {
            UNIT_PLAYER => target,
            UNIT_MONSTER => match self.healing_pet_owner(target) {
                Some(p) => p,
                None => return false,
            },
            _ => return false,
        };
        let party = |id: UnitId| self.st.combat.parties.get(&id).copied().unwrap_or(0xFFFF);
        party(owner) != 0xFFFF && party(owner) == party(player)
    }

    /// Native targeting follows the direct AI owner of a pet, including a
    /// non-hireling summon. A removed player's retained slot is not a party member.
    fn healing_pet_owner(&self, unit: UnitId) -> Option<UnitId> {
        if self.st.rules.native_d2r {
            let owner = self.ai_owner(unit)?;
            return registered_actor(self.st, owner).filter(|u| u.kind == UNIT_PLAYER).map(|u| u.id);
        }
        self.hireling_owner(unit)
    }

    /// Find the player who owns this hireling.
    fn hireling_owner(&self, unit: UnitId) -> Option<UnitId> {
        let guid = self.u(unit).guid;
        let loot = self.st.loot.as_ref()?;
        let client = loot.inventories.iter().find(|i| i.hireling == Some(guid))?.client;
        self.st.units.iter().find(|u| u.client == Some(client)).map(|u| u.id)
    }

    /// Hit 22 damages the stored target first, then launches sub-missiles toward nearby eligible
    /// units. Fall back to skill calculations for radius and count and to 0xa683 for the filter.
    pub(super) fn spawn_sub_missile_invert_frame_in_area(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        let owner = flight.owner;
        if sub < 0 || !self.missile_owner_present(owner) {
            return 1;
        }
        let (skill_id, level) = (flight.skill, flight.level);
        let Some(&skill) = self.combat_rules().and_then(|r| r.skills.get(skill_id as usize)) else { return 1 };
        // Resolve the stored pair among registered actors, including those that died in flight.
        // A retained slot must not hide a later admission with the same identity.
        let Some(target) = self.st.units.iter().find(|u| {
            (u.kind as i32, u.guid as i32) == flight.target_xy && self.missile_owner_present(u.id)
        }) else { return 0 };
        let target = target.id;
        let at = cell(flight.fixed);
        let mut radius = row.hit_par1;
        if radius <= 0 {
            radius = self.pal_calc(owner, skill.aurarangecalc, skill_id, level).max(1);
        }
        let mut most = row.hit_par2;
        if most <= 0 {
            most = self.pal_calc(owner, skill.calc[3], skill_id, level).max(1);
        }
        let mut flight = flight.clone();
        let mut damage = self.missile_set_damage(&mut flight, Some(target));
        self.hit_with_armor_reduction(owner, target, &mut damage, row, &mut flight);
        let frame = self.now();
        self.log(Event::Hit { frame, attacker: owner, victim: target, result: damage.result_flags, damage: damage.dmg_total, hit_class: damage.hit_class });
        if self.st.combat.flights.contains_key(&guid) {
            self.st.combat.flights.insert(guid, flight);
        }
        let filter = if skill.aurafilter != 0 { skill.aurafilter as u32 } else { 0xa683 };
        let mut count = 0;
        self.apply_area_effect(owner, at, radius, filter, false, |ctx, unit| {
            if (most > 0 && count >= most) || !ctx.missile_owner_present(unit) {
                return false;
            }
            let aim = ctx.u(unit).pos;
            let args = MissileArgs { id: sub as usize, skill: skill_id, level, origin: Some(at), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
            ctx.creating_missile(owner, &args);
            count += 1;
            true
        });
        let frame = self.now();
        self.pal_log(PalEvent::SubMissiles { frame, guid, count });
        1
    }

    /// Classic hammers reroll their selected component even against ordinary targets.
    /// Both creature bonuses use that same roll.
    pub(super) fn elemental_bonus_vs_undead_demon(&mut self, flight: &mut Flight, row: &MissileRow, target: UnitId, damage: &mut Damage) {
        if !self.st.rules.native_d2r && !row.native {
            self.roll_missile_component(flight, row, Some(target), damage);
        }
        let value = element_value(damage, row.etype);
        if row.d_param[0] > 0 && HitHost::is_undead(self, target) {
            skill_cast::add_elemental_bonus(damage, row.etype, apply_percent(value, row.d_param[0], 100));
        }
        if row.d_param[1] > 0 && HitHost::is_demon(self, target) {
            skill_cast::add_elemental_bonus(damage, row.etype, apply_percent(value, row.d_param[1], 100));
        }
    }
}

/// Select the damage field for the missile's element.
fn element_value(damage: &Damage, etype: i32) -> i32 {
    match etype {
        0 => damage.phys,
        1 => damage.fire,
        2 => damage.ltng,
        3 => damage.mag,
        4 | 12 => damage.cold,
        5 => damage.pois,
        6 => damage.life_leech,
        7 => damage.mana_leech,
        8 => damage.stam_leech,
        9 => damage.stun_len,
        11 => damage.burn,
        _ => 0,
    }
}

/// Conversion's life scaling: the current and maximum life (`>> 8`) at `caster / target` level
/// percent, `<< 8`; the maximum at least 1; the current at least 1 and at most the maximum.
pub(crate) fn conversion_scaled_life(hp: i32, max: i32, caster_level: i32, target_level: i32) -> (i32, i32) {
    let cur = apply_percent(hp >> 8, caster_level, target_level) * 0x100;
    let scaled_max = (apply_percent(max >> 8, caster_level, target_level) * 0x100).max(1);
    let floor = cur.max(1);
    let final_hp = if floor < scaled_max { cur.max(1) } else { scaled_max };
    (final_hp, scaled_max)
}

#[cfg(test)]
mod class_gate_tests {
    use crate::monster::live::combat::{CombatRules, SkillRow};
    use crate::monster::live_tests::kill_award_area;

    const STOCK: [(i32, i32, i32); 6] = [(96, 29, 64), (97, 0, 150), (106, 37, 13), (107, 31, 67), (111, 35, 2), (116, 32, 79)];

    #[test]
    fn holy_shield_comes_from_the_skill_table() {
        use super::{STAT_MODIFIER_SKILL, STATE_HOLYSHIELD};
        use crate::monster::states::{StatList, StateRules};
        for (srvstfunc, shielded) in [(36, true), (30, false)] {
            let mut area = kill_award_area();
            let mut list = StatList::new(0, 0, 0, 10);
            list.state = STATE_HOLYSHIELD;
            list.set_stat(STAT_MODIFIER_SKILL, 1, 0);
            let rules = StateRules { flags: vec![0; 256], ..Default::default() };
            area.st.units[0].states.attach(list);
            area.st.units[0].states.set(&rules, STATE_HOLYSHIELD, true);
            let row = SkillRow { srvstfunc, aurastate: STATE_HOLYSHIELD as i32, ..Default::default() };
            area.st.combat.rules = Some(CombatRules { skills: vec![SkillRow::default(), row].into(), ..Default::default() });
            assert_eq!(area.with_ctx(|ctx| ctx.has_holy_shield(0)), shielded, "start function {srvstfunc}");
        }
    }

    #[test]
    fn stock_paladin_melee_ids_follow_native_d2r_flag() {
        for (native_d2r, classic) in [(true, false), (false, true)] {
            let mut area = kill_award_area();
            area.st.rules.native_d2r = native_d2r;
            let mut skills = vec![SkillRow::default(); 395];
            for (id, srvstfunc, srvdofunc) in STOCK {
                skills[id as usize] = SkillRow { range: 1, srvstfunc, srvdofunc, ..Default::default() };
            }
            // A reassigned ranged row keeping a stock handler pair must not enter the melee path.
            skills[112] = SkillRow { range: 2, srvstfunc: 35, srvdofunc: 2, ..Default::default() };
            area.st.combat.rules = Some(CombatRules { skills: skills.into(), ..Default::default() });
            area.with_ctx(|ctx| {
                for (skill, ..) in STOCK {
                    assert_eq!(ctx.classic_paladin_melee(skill), classic, "skill {skill}");
                }
                // Rows without a stock strike handler pair never take the classic strike path.
                assert!([0, 101, 112, 357, 394].iter().all(|&skill| !ctx.classic_paladin_melee(skill)));
            });
        }
    }
}
