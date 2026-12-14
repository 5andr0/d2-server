//! Shared missile movement, hit effects and damage calculations.
//!
//! Elapsed frames equal total minus remaining frames. Spawn flag 1 supplies an explicit origin. Flag
//! 2 aims relative to the origin and 0x20 aims at an absolute point. Otherwise aim at the origin.

use super::*;

/// Horizontal offsets for 64 directions at radius 30.
pub(crate) const SPREAD_X: [i32; 64] = [
    30, 29, 29, 28, 27, 26, 24, 23, 21, 19, 16, 14, 11, 8, 5, 2, 0, -2, -5, -8, -11, -14, -16, -19, -21, -23, -24, -26, -27, -28, -29,
    -29, -30, -29, -29, -28, -27, -26, -24, -23, -21, -19, -16, -14, -11, -8, -5, -2, 0, 2, 5, 8, 11, 14, 16, 19, 21, 23, 24, 26, 27,
    28, 29, 29,
];

/// Vertical offsets for the same 64 directions.
pub(crate) const SPREAD_Y: [i32; 64] = [
    0, 2, 5, 8, 11, 14, 16, 19, 21, 23, 24, 26, 27, 28, 29, 29, 30, 29, 29, 28, 27, 26, 24, 23, 21, 19, 16, 14, 11, 8, 5, 2, 0, -2, -5,
    -8, -11, -14, -16, -19, -21, -23, -24, -26, -27, -28, -29, -29, -30, -29, -29, -28, -27, -26, -24, -23, -21, -19, -16, -14, -11,
    -8, -5, -2,
];

/// Horizontal and vertical offsets of the 18-point radial pattern.
pub(crate) const RADIAL18_X: [i32; 18] = [2, -2, 0, 0, -3, 0, 3, -1, 1, -1, 2, -4, -3, -1, 0, 1, 3, 4];
pub(crate) const RADIAL18_Y: [i32; 18] = [-2, -2, 2, 5, 3, 3, 3, 2, 1, -1, -1, -2, -2, -3, -4, -3, -3, -2];

/// Element types used to assign damage duration.
const ELEMENT_COLD: i32 = 4;
const ELEMENT_POISON: i32 = 5;
const ELEMENT_STUN: i32 = 9;
const ELEMENT_BURNING: i32 = 11;
const ELEMENT_FREEZE: i32 = 12;
/// Blaze state ID.
const STATE_BLAZE: u32 = 13;

/// The do functions this module runs before the basic flight.
pub(crate) const PORTED_DO: [i32; 6] = [3, 5, 6, 10, 15, 16];

/// Advance the Fire Wall animation in 8.8 fixed point using the remaining flight time.
pub(crate) fn fire_wall_cycle(gfx: &mut i32, seed: &mut Seed, left: i32, sub_start: i32, sub_stop: i32) {
    let frame = *gfx >> 8;
    if frame == sub_start - 1 {
        let offset = seed.draw_below(sub_stop.wrapping_sub(sub_start)) as i32;
        *gfx = offset.wrapping_add(frame) << 8;
    } else if left == sub_start {
        *gfx = (sub_start - 3) * 0x100;
    } else if left < sub_start {
        *gfx = (frame - 2).max(0) << 8;
    }
}

/// Random turns cycle through -1, 0 and 1 for 30 entries, then end with -1 and 1.
const RANDOM_PATH_DELTA: [i32; 32] = {
    let mut t = [0; 32];
    let mut i = 0;
    while i < 30 {
        t[i] = (i % 3) as i32 - 1;
        i += 1;
    }
    t[30] = -1;
    t[31] = 1;
    t
};

/// Random path type 10 takes half the maximum distance in steps. Draw a turn from the missile seed
/// at each step.
pub(crate) fn randomized_path(start: (i32, i32), target: (i32, i32), dist_max: u8, seed: &mut Seed) -> Vec<(i32, i32)> {
    use crate::path::tables::G_PATH_DIRECTION_OFFSETS_X as OFFSETS;
    let steps = u32::from(dist_max >> 1);
    let triplet = crate::path::path_direction_triplet([start.0 as u16, start.1 as u16], [target.0 as u16, target.1 as u16]);
    let (mut x, mut y) = (start.0 as u16, start.1 as u16);
    let mut points = Vec::with_capacity(steps as usize + 1);
    for _ in 0..steps {
        let low = seed.draw();
        let dir = ((RANDOM_PATH_DELTA[(low & 0x1F) as usize] + triplet[0]) & 7) as usize;
        points.push((i32::from(x), i32::from(y)));
        x = x.wrapping_add((OFFSETS[dir * 2] * 2) as u16);
        y = y.wrapping_add((OFFSETS[dir * 2 + 1] * 2) as u16);
    }
    points.push((i32::from(x), i32::from(y)));
    points
}

/// The cell mask gates the collision callback for each missile mode.
pub(crate) fn collide_mask(row: &MissileRow) -> u16 {
    match row.collide_type {
        1 => 0x84,
        2 | 5 => 0x104,
        3 => 0x184,
        6 => 4,
        7 => 0x40,
        8 => 0x185,
        _ => 0,
    }
}

/// Draw x then y from the missile seed, centering each draw on zero with an exclusive upper bound of
/// radius minus one.
pub(crate) fn periodic_random_offsets(x: i32, elapsed: i32, radius: i32) -> (Seed, (i32, i32)) {
    let mut seed = Seed::from_initial(x.wrapping_add(elapsed) as u32);
    let r = radius - 1;
    let dx = seed.draw_below(r * 2) as i32 - r;
    let dy = seed.draw_below(r * 2) as i32 - r;
    (seed, (dx, dy))
}

/// Rotate the stored aim offset for a Frozen Orb nova.
pub(crate) fn nova_turn(target: (i32, i32)) -> (i32, i32) {
    ((target.0 - target.1) / 2, (target.0 + target.1) / 2)
}

/// Advance the Frozen Orb spread index by the second parameter modulo 64.
pub(crate) fn orb_index(target_x: i32, param2: i32) -> (usize, i32) {
    let idx = (target_x % 64).abs();
    (idx as usize, (param2 + idx) % 64)
}

impl Ctx<'_> {
    /// Frames elapsed since launch.
    pub(super) fn elapsed(flight: &Flight) -> i32 {
        flight.total - flight.remaining
    }

    /// Apply skill-specific flight effects before basic movement.
    pub(super) fn missile_do_before(&mut self, guid: u32, row: &MissileRow) {
        match row.srv_do_func {
            3 => self.stationary_cloud(guid),
            5 => self.fire_wall_piece(guid, row),
            6 => self.fire_wall_maker(guid, row),
            10 => self.blizzard_center(guid, row),
            15 => self.frozen_orb(guid, row),
            16 => self.frozen_orb_nova(guid, row),
            20 | 35 => self.ass_missile_do(guid, row),
            13 => self.bone_wall_maker(guid),
            7 => self.guided_missile(guid, row),
            23 | 25 | 27 | 28 | 30 => self.druid_missile_do(guid, row),
            _ => self.extra_missile_do(guid, row),
        }
    }

    /// Record unsupported creation effects separately from basic flight.
    pub(super) fn missile_do_created(&mut self, owner: UnitId, row: &MissileRow) {
        match row.srv_do_func {
            0..=2 => {}
            d if PORTED_DO.contains(&d)
                || missile_druid::DRUID_PORTED_DO.contains(&d)
                || skill_ass::ASS_PORTED_DO.contains(&d)
                || skill_nec::NEC_PORTED_DO.contains(&d)
                || missile_extra::EXTRA_PORTED_DO.contains(&d) => {}
            _ => self.unported(owner, "missile server do function outside the ported set"),
        }
    }

    /// Flight 3 marks the cell of a stationary cloud with missile collision before movement.
    fn stationary_cloud(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        if flight.velocity != 0 {
            return;
        }
        let (room, at) = (flight.room, cell(flight.fixed));
        self.st.map.add_width(room, at.0, at.1, 1, COLLIDE_MISSILE);
    }

    /// Flight 5 applies Fire Wall collision across its width and cycles animation according to
    /// remaining frames.
    fn fire_wall_piece(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let (room, at) = (flight.room, cell(flight.fixed));
        self.st.map.add_width(room, at.0, at.1, row.size, COLLIDE_MISSILE);
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return };
        fire_wall_cycle(&mut flight.gfx, &mut flight.seed, flight.remaining, row.sub_start, row.sub_stop);
    }

    /// Cap Charged Bolt, Twister, Tornado and Firestorm at 0x4D frames before assigning a random
    /// path.
    pub(super) fn init_charged_bolt_path(&mut self, guid: u32, index: i32) {
        let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
        cap_path_frames(f);
        let (sp1, frames) = (f.sp1, f.total);
        self.set_random_path(guid, u32::from(sp1.0 as u16).wrapping_add(index as u32), frames, sp1);
    }

    /// Seed a type-10 path and set both distances from the low byte.
    pub(crate) fn set_random_path(&mut self, guid: u32, init: u32, dist: i32, aim: (i32, i32)) {
        let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
        let start = cell(f.fixed);
        f.seed = Seed::from_initial(init);
        let points = randomized_path(start, aim, (dist as u8).min(0x4D), &mut f.seed);
        f.path = Some((points, 0));
    }

    /// Aim a random path at the stored point, using its x coordinate as seed and limiting total
    /// distance to 255.
    pub(crate) fn set_path_from_total_frames(&mut self, guid: u32) {
        let Some(f) = self.st.combat.flights.get(&guid) else { return };
        let (sp1, dist) = (f.sp1, f.total.min(0xFF));
        self.set_random_path(guid, u32::from(sp1.0 as u16), dist, sp1);
    }

    /// Move the missile onto its owner's cell and update its room.
    pub(crate) fn update_path_to_owner(&mut self, guid: u32) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let owner = self.u(flight.owner);
        let to = owner.pos;
        // Relocation compares the supplied owner room before looking up the destination.
        // Standalone areas share one collision grid across their logical rooms.
        let owner_room = owner.room.map(|room| if !self.st.map_rooms && self.st.map.rooms.len() == 1 { 0 } else { room as usize });
        let here = cell(flight.fixed);
        let room = self.st.map.find_better_nearby_room(flight.room, to.0, to.1);
        let Some(f) = self.st.combat.flights.get_mut(&guid) else { return };
        f.check_room |= f.room != owner_room;
        f.fixed = center(to);
        f.moved = here != to;
        if room.is_some() {
            f.room = room;
        }
        f.path = None;
    }

    /// Start the star at offset (14, -14), then visit up to seven rings of four column pairs.
    pub(crate) fn create_missile_star(&mut self, owner: UnitId, count: i32, missile: i32, skill: i32, level: i32, origin: (i32, i32), path: bool) {
        if (count - 1) / 5 > 7 {
            self.unported(owner, "SkillsCreateMissileStar count above the ring table (reference halt)");
            return;
        }
        self.emit_missile_star(owner, count, missile, skill, level, origin, path);
    }

    /// Each ring emits pairs while the count is positive and always emits
    /// its last spoke. A negative remainder still visits the remaining rings.
    pub(super) fn emit_missile_star(&mut self, owner: UnitId, count: i32, missile: i32, skill: i32, level: i32, origin: (i32, i32), path: bool) {
        const STAR1: [i32; 8] = [0x14, -0x14, 0, 0, 0xE, -0xE, -0xE, 0xE];
        const STAR2: [i32; 8] = [0, 0, 0x14, -0x14, 0xE, 0xE, -0xE, -0xE];
        const OFF1: [i32; 7] = [8, 2, 0xB, 4, 0xD, 6, 9];
        const OFF2: [i32; 4] = [-1, -1, 1, 1];
        const OFF3: [i32; 7] = [0x12, 0x14, 0x11, 0x14, 0xF, 0x13, 0x12];
        const OFF4: [i32; 4] = [-1, 1, 1, -1];
        let make = |ctx: &mut Self, dx: i32, dy: i32| {
            let aim = (origin.0 + dx, origin.1 + dy);
            let args = skill_sor::missile_args(missile, skill, level, Some(origin), aim);
            if path {
                ctx.creating_missile_with(owner, &args, |ctx, guid| ctx.set_path_from_total_frames(guid));
            } else {
                ctx.creating_missile(owner, &args);
            }
        };
        make(self, 0xE, -0xE);
        let mut remaining = count - 1;
        let mut row = 0;
        while row < 7 && remaining != 0 {
            let mut col = 0;
            while col < 4 && remaining > 0 {
                make(self, OFF4[col] * OFF3[row], OFF2[col] * OFF1[row]);
                make(self, OFF4[col] * OFF1[row], OFF2[col] * OFF3[row]);
                remaining -= 2;
                col += 1;
            }
            make(self, STAR1[row], STAR2[row]);
            remaining -= 1;
            row += 1;
        }
    }

    /// Hit 38 emits a star at the missile with the original owner, skill and level.
    fn spawn_missile_star_pattern(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        if row.hit_sub_missile[0] < 0 {
            return 1;
        }
        let mut count = (flight.level - 1) * row.hit_par2 + row.hit_par1;
        if count <= 0 {
            let calc = self.skill_row(flight.skill).calc[3];
            count = self.skill_calc_value(flight.owner, calc, flight.skill, flight.level).max(1);
        }
        self.create_missile_star(flight.owner, count, row.hit_sub_missile[0], flight.skill, flight.level, cell(flight.fixed), true);
        1
    }

    /// Hit 45 emits a fixed-size star with an optional random path based on total frames.
    fn spawn_fixed_missile_star(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        if row.hit_sub_missile[0] < 0 || row.hit_par1 <= 0 {
            return 1;
        }
        self.create_missile_star(flight.owner, row.hit_par1, row.hit_sub_missile[0], flight.skill, flight.level, cell(flight.fixed), row.hit_par2 != 0);
        1
    }

    /// Flights 6 and 12 require the original owner even before the first cell change.
    pub(super) fn fire_wall_maker(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let at = cell(flight.fixed);
        if row.sub_missile[0] < 0 || !self.missile_owner_present(flight.owner) {
            return self.retire(guid, at, Retire::Expired);
        }
        if flight.moved {
            let args = skill_sor::missile_args(row.sub_missile[0], flight.skill, flight.level, Some(at), at);
            self.creating_missile(flight.owner, &args);
        }
    }

    /// Flight 10 uses the first two skill calculations for Blizzard radius and period.
    fn blizzard_center(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid).cloned() else { return };
        let skill = self.skill_row(flight.skill);
        let radius = self.skill_calc_value(flight.owner, skill.calc[0], flight.skill, flight.level);
        let period = self.skill_calc_value(flight.owner, skill.calc[1], flight.skill, flight.level);
        self.spawn_periodic_random(guid, radius, row.sub_missile[0], 5, period);
    }

    pub(super) fn missile_owner_present(&self, owner: UnitId) -> bool {
        missile_owner(self.st, owner).is_some()
    }

    /// Losing the tracked unit clears only the path's unit reference. The aim and
    /// targeting flags survive, and each callback decides how to handle death.
    pub(super) fn missile_target(&mut self, guid: u32) -> Option<UnitId> {
        let target = self.st.combat.flights.get(&guid)?.target?;
        if registered_actor(self.st, target).is_none() {
            self.st.combat.flights.get_mut(&guid)?.target = None;
            return None;
        }
        Some(target)
    }

    /// A due controller with an owner and a room rolls both offsets, even if placement fails.
    pub(super) fn spawn_periodic_random(&mut self, guid: u32, radius: i32, id: i32, collision: u16, period: i32) -> Option<u32> {
        if period == 0 {
            return None;
        }
        let flight = self.st.combat.flights.get(&guid)?;
        let elapsed = Self::elapsed(flight);
        if elapsed % period != 0 || !self.missile_owner_present(flight.owner) {
            return None;
        }
        let room = flight.room?;
        self.st.map.rooms.get(room)?;
        let (owner, skill, level) = (flight.owner, flight.skill, flight.level);
        let at = cell(flight.fixed);
        let (seed, (dx, dy)) = periodic_random_offsets(at.0, elapsed, radius);
        self.st.combat.flights.get_mut(&guid)?.seed = seed;
        let spawn = (at.0 + dx, at.1 + dy);
        // Check collision from the controller, then search again from the original
        // owner's current room before creation can allocate a GUID or draw a seed.
        let cell_room = self.nearby_missile_room(room, spawn)?;
        if self.st.map.cell_mask_or_blocked(Some(cell_room), spawn.0, spawn.1, collision) != 0 || id < 0 {
            return None;
        }
        let owner_room = self.u(owner).room? as usize;
        // Standalone areas share one collision grid across their logical rooms.
        let owner_room = if !self.st.map_rooms && self.st.map.rooms.len() == 1 { 0 } else { owner_room };
        self.nearby_missile_room(owner_room, spawn)?;
        let args = skill_sor::missile_args(id, skill, level, Some(spawn), spawn);
        self.creating_missile(owner, &args)
    }

    /// Flight 15 ends without an impact on owner loss. A distant owner still advances the
    /// spread on schedule, even when the shard cannot be placed.
    fn frozen_orb(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get(&guid) else { return };
        let at = cell(flight.fixed);
        if row.sub_missile[0] < 0 || !self.missile_owner_present(flight.owner) {
            return self.retire(guid, at, Retire::Expired);
        }
        let interval = row.param[0].max(1);
        if Self::elapsed(flight) % interval > 0 {
            return;
        }
        let (idx, next) = orb_index(flight.target_xy.0, row.param[1]);
        let aim = (at.0 + SPREAD_X[idx], at.1 + SPREAD_Y[idx]);
        let owner = flight.owner;
        let args = skill_sor::missile_args(row.sub_missile[0], flight.skill, flight.level, Some(at), aim);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.target_xy.0 = next;
        }
        self.creating_missile(owner, &args);
    }

    /// Flight 16 periodically rotates the aim by half the difference and half the sum of the target
    /// offsets during its initial phase.
    fn frozen_orb_nova(&mut self, guid: u32, row: &MissileRow) {
        let Some(flight) = self.st.combat.flights.get_mut(&guid) else { return };
        let frequency = row.param[1].max(1);
        let elapsed = flight.total - flight.remaining;
        if !(elapsed < row.param[0] && elapsed % frequency == 0) {
            return;
        }
        let offset = nova_turn(flight.target_xy);
        let at = cell(flight.fixed);
        flight.target_xy = offset;
        // The waypoint is cell-relative, but the turn starts at the exact flight position.
        self.missile_path_toward(guid, (at.0 + offset.0, at.1 + offset.1));
    }

    /// The hit functions of this module; `None` outside them.
    pub(super) fn sorc_hit_function(&mut self, guid: u32, target: Option<UnitId>) -> Option<u32> {
        let flight = self.st.combat.flights.get(&guid)?.clone();
        let row = self.missile_row(flight.missile)?;
        match row.srv_hit_func {
            8 => Some(self.block_self_hit_by_state(&flight, target)),
            12 => Some(self.chain_pierce_with_bounce(&flight, &row, target)),
            13 => Some(self.area_damage_with_duration(guid, &flight, &row)),
            14 => Some(self.area_damage_and_radial_burst(guid, &flight, &row, target)),
            29 => Some(self.spread_on_first_frame(&flight, &row)),
            38 => Some(self.spawn_missile_star_pattern(&flight, &row)),
            45 => Some(self.spawn_fixed_missile_star(&flight, &row)),
            // The colossal axe keeps its direct hit in addition to the bolt star.
            60 if self.st.rules.native_d2r && row.native => {
                if self.missile_owner_present(flight.owner) {
                    self.spawn_missile_star_pattern(&flight, &row);
                }
                Some(3)
            }
            _ => self.druid_hit_function(guid, target),
        }
    }

    /// Hit 8 prevents a Blaze owner from hitting themselves while the state is active.
    fn block_self_hit_by_state(&mut self, flight: &Flight, target: Option<UnitId>) -> u32 {
        match target {
            Some(t) if t == flight.owner && self.u(t).state(STATE_BLAZE) => 0,
            _ => 2,
        }
    }

    /// The radius of hits 12 to 14: `sHitPar1`, else the skill's `aurarangecalc` (at least 1).
    fn hit_radius(&mut self, flight: &Flight, row: &MissileRow) -> i32 {
        if row.hit_par1 > 0 {
            return row.hit_par1;
        }
        let calc = self.skill_row(flight.skill).aurarangecalc;
        self.skill_calc_value(flight.owner, calc, flight.skill, flight.level).max(1)
    }

    /// Hit 12 chains to the next nearby unit in GUID order while more than one bounce remains.
    fn chain_pierce_with_bounce(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        let Some(target) = target else { return 3 };
        let chain = flight.target_xy.0;
        if chain <= 1 || !self.missile_owner_present(flight.owner) {
            return 3;
        }
        let at = cell(flight.fixed);
        let radius = self.hit_radius(flight, row);
        let after = self.u(target).guid;
        // Exclude recently hit units before choosing the next GUID.
        let next = self.next_area_target_by_guid(flight.owner, at, radius, 0x88583, after);
        let Some(next) = next.filter(|&n| n != target) else { return 3 };
        let aim = self.u(next).pos;
        let args = MissileArgs { id: flight.missile, skill: flight.skill, level: flight.level, origin: Some(at), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
        if let Some(guid) = self.creating_missile(flight.owner, &args)
            && let Some(f) = self.st.combat.flights.get_mut(&guid)
        {
            f.target_xy.0 = chain - 1;
        }
        3
    }

    /// Hit 13 applies area damage with an elemental duration from the second hit parameter or aura
    /// duration.
    fn area_damage_with_duration(&mut self, guid: u32, flight: &Flight, row: &MissileRow) -> u32 {
        let radius = self.hit_radius(flight, row);
        let duration = if row.hit_par2 > 0 {
            row.hit_par2
        } else {
            let calc = self.skill_row(flight.skill).auralencalc;
            self.skill_calc_value(flight.owner, calc, flight.skill, flight.level)
        };
        let mut flight = flight.clone();
        let mut damage = self.calculate_elemental_damage(&mut flight, row);
        if duration > 0 {
            set_damage_by_element_type(&mut damage, row.etype, duration);
        }
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        let at = cell(flight.fixed);
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed.clone();
        }
        if self.apply_area_damage(flight.owner, at, radius, &damage) { 1 } else { 3 }
    }

    /// Hit 14 deals area damage before a radial burst. Use bolt speed as lifetime and the second hit
    /// parameter as stride.
    fn area_damage_and_radial_burst(&mut self, guid: u32, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> u32 {
        if !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let radius = self.hit_radius(flight, row);
        let mut flight = flight.clone();
        let mut damage = self.missile_set_damage(&mut flight, target);
        damage.hit_flags |= row.hit_flags as i32;
        damage.result_flags |= row.result_flags as u16;
        if let Some(stored) = self.st.combat.flights.get_mut(&guid) {
            stored.seed = flight.seed.clone();
        }
        let at = cell(flight.fixed);
        // The area effect succeeds even with no victims. Never request a second direct hit.
        self.apply_area_damage(flight.owner, at, radius, &damage);
        let sub = row.hit_sub_missile[0];
        if sub >= 0 {
            let lifetime = bolt_speed(&self.skill_row(flight.skill), flight.level);
            self.spawn_radial_pattern18(&flight, sub as usize, lifetime, row.hit_par2.max(1));
        }
        1
    }

    /// Place the center missile and every selected offset in the 18-point radial pattern. Flag
    /// 0x8001 supplies an explicit lifetime.
    pub(super) fn spawn_radial_pattern18(&mut self, flight: &Flight, id: usize, lifetime: i32, stride: i32) {
        let at = cell(flight.fixed);
        for k in (0..18).step_by(stride.max(1) as usize) {
            let spawn = (at.0 + RADIAL18_X[k], at.1 + RADIAL18_Y[k]);
            let args = MissileArgs {
                id,
                skill: flight.skill,
                level: flight.level,
                origin: Some(spawn),
                aim: spawn,
                activate: None,
                flag2: false,
                quantity: -1,
                velocity: None,
                frames: (lifetime > 0).then_some(lifetime),
                sub_loop: None,
            };
            self.creating_missile(flight.owner, &args);
        }
    }

    /// Hit 29 fires the spread only when no flight frames remain.
    fn spread_on_first_frame(&mut self, flight: &Flight, row: &MissileRow) -> u32 {
        let sub = row.hit_sub_missile[0];
        if sub < 0 {
            return 1;
        }
        if flight.remaining != 0 {
            return 2;
        }
        if !self.missile_owner_present(flight.owner) {
            return 1;
        }
        let at = cell(flight.fixed);
        for k in (0..64).step_by(row.hit_par1.max(1) as usize) {
            let offset = (SPREAD_X[k], SPREAD_Y[k]);
            let aim = (at.0 + offset.0, at.1 + offset.1);
            let args = MissileArgs { id: sub as usize, skill: flight.skill, level: flight.level, origin: Some(at), aim, activate: None, flag2: false, quantity: -1, velocity: None, frames: None, sub_loop: None };
            if let Some(guid) = self.creating_missile(flight.owner, &args)
                && let Some(f) = self.st.combat.flights.get_mut(&guid)
            {
                f.target_xy = offset;
            }
        }
        3
    }
}

/// Assign the duration to the missile's damage element.
pub(crate) fn set_damage_by_element_type(damage: &mut Damage, element: i32, duration: i32) {
    match element {
        ELEMENT_COLD => damage.cold_len = duration,
        ELEMENT_POISON => damage.pois_len = duration,
        ELEMENT_STUN => damage.stun_len = duration,
        ELEMENT_BURNING => damage.burn_len = duration,
        ELEMENT_FREEZE => damage.frz_len = duration,
        _ => {}
    }
}

/// Bolt speed starts at the third parameter and increases by the fourth per level above one.
/// Nonpositive levels give zero.
pub(crate) fn bolt_speed(row: &SkillRow, level: i32) -> i32 {
    if level <= 0 {
        return 0;
    }
    (level - 1) * row.param[3] + row.param[2]
}

/// Cap total and remaining frames at 0x4D.
pub(super) fn cap_path_frames(f: &mut Flight) {
    if f.total >= 0x4E {
        f.total = 0x4D;
        f.remaining = 0x4D;
    }
}
