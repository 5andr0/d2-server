//! Guided Arrow steering and retargeting, Immolation Arrow fire patterns and Lightning Fury
//! sub-missiles.

use super::*;

/// Missile events recorded alongside packet output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum AmaEvent {
    /// New 12-bit direction after guided steering.
    Steer { frame: u32, guid: u32, target: UnitId, distance: i32, direction: (i32, i32) },
    /// Target unit or point, target flags, range and path update status.
    Retarget { frame: u32, guid: u32, target: Option<UnitId>, point: (i32, i32), target_x: i32, range: i32, recalc: bool },
    /// Cells that received fire sub-missiles on hit 9.
    Pattern { frame: u32, guid: u32, missile: i32, cells: Vec<(i32, i32)>, frames: i32 },
    /// Hit 20's sub-missiles at the units in the area.
    AtFrame { frame: u32, guid: u32, targets: Vec<UnitId> },
    /// A hit function's return value.
    HitFn { frame: u32, guid: u32, func: i32, target: Option<UnitId>, result: u32 },
}

/// Wall collision mask.
const COLLIDE_WALL: u16 = 4;

/// Decode the signed cursor offsets. A negative x borrows one from the high half during packing,
/// so the decoded y includes that adjustment.
pub(crate) fn unpack_target_offset(packed: i32) -> (i32, i32) {
    let x = packed as i16 as i32;
    let y = ((packed as u32) >> 16) as i16 as i32;
    (x, y)
}

/// Truncate both deltas to 16 bits before adding x to the shifted y.
pub(crate) fn pack_target_offset(dx: i32, dy: i32) -> i32 {
    (dy as i16 as i32).wrapping_mul(0x10000).wrapping_add(dx as i16 as i32)
}

impl Ctx<'_> {
    fn ama_log(&mut self, event: AmaEvent) {
        self.st.combat.ama_log.push(event);
    }

    /// Aim from the missile's 16.16 position at the target cell centre. Keep the direction if a
    /// delta reaches 100 or a coordinate is zero. At the centre, clear direction and velocity.
    pub(super) fn missile_path_toward(&mut self, guid: u32, to: (i32, i32)) -> Option<(i32, i32)> {
        let f = self.st.combat.flights.get_mut(&guid)?;
        // Save the target before validating the path.
        f.sp1 = to;
        if !f.record_direct_path(&self.st.map) {
            return None;
        }
        let point = center(to);
        if point == f.fixed {
            f.direction = (0, 0);
            f.velocity = 0;
            return Some(f.direction);
        }
        let (vector, _) = crate::path::calc_direction_vector([f.fixed.0, f.fixed.1], [point.0, point.1]);
        f.direction = (vector[0], vector[1]);
        Some(f.direction)
    }

    /// Steer toward the target using collision distance and record [`AmaEvent::Steer`].
    pub(crate) fn guided_steer(&mut self, guid: u32, target: UnitId, distance: i32) {
        let to = self.u(target).pos;
        if let Some(direction) = self.missile_path_toward(guid, to) {
            let frame = self.now();
            self.ama_log(AmaEvent::Steer { frame, guid, target, distance, direction });
        }
    }

    /// The Amazon missile hit functions (9, 10, 20).
    pub(super) fn ama_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        let result = match row.srv_hit_func {
            9 => self.area_damage_with_spawn_pattern(guid, &flight, &row),
            10 => self.pierce_or_explode_on_wall(guid, &flight, &row, target),
            20 => self.spawn_sub_missile_at_frame_in_area(guid, &flight, &row),
            _ => return None,
        };
        let frame = self.now();
        self.ama_log(AmaEvent::HitFn { frame, guid, func: row.srv_hit_func, target, result });
        Some(result)
    }

    /// Hit 10 ends flight in town. Without a unit it also stops on walls or after retargeting.
    /// Flag 1 passes non-targets. Flag 2 allows retargeting at maximum range and flag 4 marks the
    /// second leg.
    fn pierce_or_explode_on_wall(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let here = cell(flight.fixed);
        if self.st.map.room_in_town(flight.room) {
            return 1;
        }
        let flags = flight.target_xy.0;
        if target.is_none() && flags & 4 != 0 {
            return 1;
        }
        // Check the entire missile footprint for walls.
        let collide = self.st.map.block_all_width(flight.room, here.0, here.1, row.size, 0x7FFF);
        if target.is_none() && collide & COLLIDE_WALL != 0 {
            return 1;
        }
        if flags & 1 != 0 {
            if let Some(t) = target
                && Some(t) != self.missile_target(guid)
            {
                return 4;
            }
        } else if flags & 2 != 0 {
            if flight.remaining <= 0 {
                return if self.apply_area_hit_effect(guid, row) { 1 } else { 4 };
            }
            return if flags & 4 != 0 { 3 } else { 4 };
        }
        3
    }

    /// Return true if already retargeted. Otherwise choose the lowest GUID within `Param2` and
    /// reset the target and range.
    fn apply_area_hit_effect(&mut self, guid: u32, row: &MissileRow) -> bool {
        let Some(f) = self.st.combat.flights.get(&guid) else { return true };
        if f.target_xy.0 & 4 != 0 {
            return true;
        }
        let (owner, here) = (f.owner, cell(f.fixed));
        if !self.missile_owner_present(owner) {
            return true;
        }
        let next = self.find_next_unit_in_area(owner, here, row.param[1], u32::MAX).0;
        self.setup_target_and_range(guid, next, row);
        false
    }

    /// Reset both frame counts using the preceding level. Aim at a live unit (flags 5)
    /// or the stored cursor offset (flags 6). Recalculate the path below distance 25.
    fn setup_target_and_range(&mut self, guid: u32, unit: Option<UnitId>, row: &MissileRow) {
        // Ignore targets in death mode.
        let unit = unit.filter(|&u| !self.mode_zero_death(u));
        let Some(f) = self.st.combat.flights.get(&guid) else { return };
        let (here, level, packed) = (cell(f.fixed), f.level, f.target_xy.1);
        let range = if let Some(offset) = row.range_calc {
            let (owner, mut seed) = (f.owner, f.seed.clone());
            let range = self.eval_missile_calc(owner, Some(&mut seed), offset, row, level - 1);
            let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
            f.seed = seed;
            range
        } else {
            row.range + (level - 1) * row.lev_range
        };
        let (point, target_x, distance) = match unit {
            Some(u) => {
                let at = self.u(u).pos;
                (at, 5, super::skill_nec::missile_collision_distance(here, row.size, at, size_x(self.st, self.u(u))))
            }
            None => {
                let (dx, dy) = unpack_target_offset(packed);
                let point = (here.0 + dx, here.1 + dy);
                (point, 6, skill_sor::distance_to_xy(here, point))
            }
        };
        let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
        f.total = range;
        f.remaining = range;
        f.target = unit;
        f.target_xy.0 = target_x;
        let recalc = distance < 0x19 && self.missile_path_toward(guid, point).is_some();
        let frame = self.now();
        self.ama_log(AmaEvent::Retarget { frame, guid, target: unit, point, target_x, range, recalc });
    }

    /// Hit 9 clears cold length and freeze before spawning `HitSubMissile1` for `SHitCalc1`
    /// frames. The fire pattern and elemental damage use separate radii, falling back to the
    /// first two skill calculations.
    fn area_damage_with_spawn_pattern(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let owner = flight.owner;
        let (skill_id, level) = (flight.skill, flight.level);
        let skill = self.skill_row(skill_id);
        let mut flight = flight.clone();
        if row.hit_sub_missile[0] >= 0 {
            flight.stats.insert(cstat::COLDLENGTH, 0);
            flight.stats.insert(STAT_ITEM_FREEZE, 0);
            let mut radius = row.hit_par1;
            if radius <= 0 {
                radius = self.skill_calc_value(owner, skill.calc[0], skill_id, level).max(1);
            }
            let frames = self.eval_missile_calc(owner, Some(&mut flight.seed), row.s_hit_calc1, row, level);
            self.st.combat.flights.insert(guid, flight.clone());
            self.spawn_area_pattern(guid, &flight, radius, row.hit_sub_missile[0], frames);
        }
        let mut radius = row.hit_par2;
        if radius <= 0 {
            radius = self.skill_calc_value(owner, skill.calc[1], skill_id, level).max(1);
        }
        let mut damage = self.calculate_elemental_damage(&mut flight, row);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let at = cell(flight.fixed);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed.clone();
        }
        self.apply_area_damage(owner, at, radius, &damage);
        3
    }

    /// Visit cells in x-major order inside the radius. Spawn only outside town with a clear line
    /// through the wall mask. Keep the owner, skill and level and set flag 0x8000 for positive
    /// frame counts.
    fn spawn_area_pattern(&mut self, guid: u32, flight: &Flight, radius: i32, missile: i32, frames: i32) {
        let frames = frames.max(0);
        let (x0, y0) = cell(flight.fixed);
        let room = flight.room;
        let mut cells = Vec::new();
        if room.is_none() {
            return;
        }
        let r2 = radius * radius;
        for dx in -radius..=radius {
            for dy in -radius..=radius {
                if dx * dx + dy * dy > r2 {
                    continue;
                }
                let (x, y) = (x0 + dx, y0 + dy);
                let mut end = (x + dx, y + dy);
                if crate::path::test_line(&self.st.map, room, (x, y), &mut end, u32::from(COLLIDE_WALL)) {
                    continue;
                }
                let Some(found) = self.st.map.find_better_nearby_room(room, x, y) else { continue };
                if self.st.map.room_in_town(Some(found)) {
                    continue;
                }
                let args = MissileArgs {
                    id: missile as usize,
                    skill: flight.skill,
                    level: flight.level,
                    origin: Some((x, y)),
                    aim: (x, y),
                    activate: None,
                    flag2: false,
                    quantity: -1,
                    velocity: None,
                    frames: (frames > 0).then_some(frames),
                    sub_loop: None,
                };
                if self.creating_missile(flight.owner, &args).is_some() {
                    cells.push((x, y));
                }
            }
        }
        let frame = self.now();
        self.ama_log(AmaEvent::Pattern { frame, guid, missile, cells, frames });
    }

    /// Hit 20 counts eligible attempts toward `sHitPar2` even if a launch fails. Use the skill
    /// calculations when the limit or radius is missing and default to filter 0xa783.
    fn spawn_sub_missile_at_frame_in_area(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        let (skill_id, level) = (flight.skill, flight.level);
        let Some(&skill) = self.combat_rules().and_then(|r| r.skills.get(skill_id as usize)) else { return 1 };
        let owner = flight.owner;
        if !self.missile_owner_present(owner) {
            return 1;
        }
        let at = cell(flight.fixed);
        let mut radius = row.hit_par1;
        if radius <= 0 {
            radius = self.skill_calc_value(owner, skill.aurarangecalc, skill_id, level).max(1);
        }
        let mut most = row.hit_par2;
        if most <= 0 {
            most = self.skill_calc_value(owner, skill.calc[0], skill_id, level).max(1);
        }
        let filter = if skill.aurafilter != 0 { skill.aurafilter as u32 } else { 0xa783 };
        let mut targets = Vec::new();
        self.apply_area_effect(owner, at, radius, filter, true, |ctx, unit| {
            if targets.len() as i32 >= most || !ctx.missile_owner_present(unit) {
                return false;
            }
            let aim = ctx.u(unit).pos;
            let args = MissileArgs { id: sub as usize, skill: skill_id, level, origin: Some(at), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
            ctx.creating_missile(owner, &args);
            targets.push(unit);
            true
        });
        let frame = self.now();
        self.ama_log(AmaEvent::AtFrame { frame, guid, targets });
        3
    }
}

/// Item freeze stat.
const STAT_ITEM_FREEZE: u32 = 134;
