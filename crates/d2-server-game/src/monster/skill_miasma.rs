//! Native Miasma projectiles, links and cloud damage. Enhanced Entropy enters
//! through the cloud's Range and Radius formulas at creation.

use super::*;
use skill_sor::{distance_to_xy, missile_args};

pub(super) const CHAINS: i32 = 399;
const BOLT: usize = 697;
const BOLT_CLOUD: usize = 705;
const CHAIN_MAKER: usize = 711;
const CHAIN: usize = 712;
const LINK_MAKER: usize = 713;
const LINK: usize = 696;
const HOSTILE_TARGETS: u32 = 0x8583;

/// Other skills also use link makers. Only claim the Miasma rows.
pub(super) fn handles(id: usize, function: i32) -> bool {
    matches!((id, function), (BOLT_CLOUD | LINK, 41) | (CHAIN_MAKER | LINK_MAKER, 43) | (CHAIN, 45))
}

impl Ctx<'_> {
    /// Do 167 starts one chain. Count both travelling and attached links
    /// towards the limit, replacing the oldest when the cast succeeds.
    pub(super) fn miasma_chains(&mut self, owner: UnitId, level: i32) -> bool {
        let maker = self.skill_row(CHAINS).srvmissile[1];
        let Some(row) = self.missile_row(maker as usize) else { return false };
        let aim = self.target_or_cursor(owner);
        if aim.0 == 0 || aim.1 == 0 || aim == self.u(owner).pos {
            return false;
        }
        let length = self.eval_missile_calc(owner, None, row.srv_calc1, &row, level);
        if distance_to_xy(self.u(owner).pos, aim) > length {
            return false;
        }
        let limit = self.eval_missile_calc(owner, None, row.clt_calc1, &row, level);
        let args = missile_args(maker, CHAINS, level, None, aim);
        let Some(guid) = self.creating_missile(owner, &args) else { return false };
        self.st.combat.do_done.insert(owner);
        self.limit_skill_missiles(owner, CHAINS, guid, limit);
        true
    }

    /// Hit 41 retains ordinary direct damage. The Bolt's delayed maker uses
    /// the shared do 37 handler, while Chains makes a link at the impact point.
    pub(super) fn miasma_hit(&mut self, flight: &Flight, row: &MissileRow, target: Option<UnitId>) -> Option<u32> {
        if !matches!(flight.missile, BOLT | CHAIN) {
            return None;
        }
        let owner = flight.owner;
        if !self.missile_owner_present(owner) {
            return Some(1);
        }
        if let Some(t) = target
            && (registered_actor(self.st, t).is_none() || !self.check_target_flags(owner, t, HOSTILE_TARGETS))
        {
            return Some(4);
        }
        let at = cell(flight.fixed);
        // A chain cut by a barrier didn't reach its attachment point.
        if flight.missile == CHAIN && target.is_none() && row.param[2] > 0 && at != flight.sp1 {
            return Some(1);
        }
        let maker = row.hit_sub_missile[0];
        if maker >= 0 {
            self.create_missile_at_target(owner, maker, flight.skill, flight.level, at);
        }
        Some(3)
    }

    /// The final waypoint can contain a unit. Check for contact before
    /// resolving an empty point as a position-only attachment.
    pub(super) fn finish_miasma_chain(&mut self, guid: u32, flight: Flight, row: &MissileRow) {
        let at = cell(flight.fixed);
        self.st.combat.flights.insert(guid, flight);
        let candidate = self.missile_candidate(guid, row, at);
        if let Some(target) = candidate {
            let (result, landed) = self.hits(guid, Some(target), false);
            if result == 2 {
                return self.retire(guid, at, Retire::Hit { target, landed });
            }
        }
        self.hits(guid, None, true);
        self.retire(guid, at, Retire::Expired);
    }

    pub(super) fn miasma_step(&mut self, guid: u32, flight: &mut Flight, row: &MissileRow) {
        let at = cell(flight.fixed);
        let Some(owner) = missile_owner(self.st, flight.owner) else {
            return self.retire(guid, at, Retire::Expired);
        };
        let source = owner.pos;
        // Link makers store length and the stop-at-target flag in target_xy.
        // The source moves, the other end stays fixed.
        let length = flight.target_xy.0;
        if length > 0 && distance_to_xy(source, at) > length {
            return self.retire(guid, at, Retire::Expired);
        }
        match row.srv_do_func {
            43 => {
                let id = row.sub_missile[0];
                if id < 0 || Self::elapsed(flight) != 0 {
                    return;
                }
                let length = self.eval_missile_calc(flight.owner, None, row.srv_calc1, row, flight.level);
                let origin = if row.param[1] > 0 { at } else { source };
                let aim = flight.sp1;
                if distance_to_xy(source, aim) > length {
                    return;
                }
                let args = missile_args(id, flight.skill, flight.level, Some(origin), aim);
                if let Some(child) = self.creating_missile(flight.owner, &args)
                    && let Some(f) = self.st.combat.flights.get_mut(&child)
                {
                    f.target_xy = (length, row.param[3]);
                }
            }
            // End at the cast point instead of continuing along the same
            // heading for the entire skill duration.
            45 => {
                if flight.target_xy.1 > 0 && flight.path.is_none()
                    && let Some(f) = self.st.combat.flights.get_mut(&guid)
                {
                    f.path = Some((vec![flight.sp1], 0));
                }
            }
            41 => self.miasma_pulse(guid, flight, row, source, at),
            _ => unreachable!(),
        }
    }

    fn miasma_pulse(&mut self, guid: u32, flight: &mut Flight, row: &MissileRow, source: (i32, i32), at: (i32, i32)) {
        if flight.radius <= 0 || Self::elapsed(flight) % row.next_delay.max(1) != 0 {
            return;
        }
        let anchor = if row.param[0] > 0 { source } else { at };
        self.area_missile_pulse(guid, flight, row, anchor);
    }

    pub(super) fn area_missile_pulse(&mut self, guid: u32, flight: &mut Flight, row: &MissileRow, anchor: (i32, i32)) {
        let at = cell(flight.fixed);
        // Roll once on the missile, before enumerating victims. Defenses can
        // change the damage independently for each eligible target.
        let mut damage = self.missile_set_damage(flight, None);
        if let Some(f) = self.st.combat.flights.get_mut(&guid) {
            f.seed = flight.seed.clone();
        }
        damage.result_flags |= row.result_flags as u16;
        damage.hit_flags |= row.hit_flags as i32;
        damage.hit_class = row.hit_class;
        let owner = flight.owner;
        let reach = (at.0 - anchor.0).abs() + (at.1 - anchor.1).abs() + flight.radius;
        self.apply_area_effect(owner, at, reach, HOSTILE_TARGETS, false, |ctx, target| {
            if anchor != at && !on_link(anchor, at, ctx.u(target).pos, flight.radius) {
                return false;
            }
            if row.next_hit && row.next_delay > 0 && !ctx.mark_native_hit(flight.skill, target, row.next_delay) {
                return false;
            }
            ctx.apply_damage_to_target(owner, target, &mut damage.clone());
            true
        });
    }
}

/// Squared distance to a finite segment, including round ends. Compare
/// before division so narrow diagonal links have symmetric boundaries.
fn on_link(a: (i32, i32), b: (i32, i32), p: (i32, i32), radius: i32) -> bool {
    let (dx, dy) = (i64::from(b.0 - a.0), i64::from(b.1 - a.1));
    let (x, y) = (i64::from(p.0 - a.0), i64::from(p.1 - a.1));
    let r2 = i64::from(radius).pow(2);
    let len2 = dx * dx + dy * dy;
    let dot = dx * x + dy * y;
    if dot <= 0 {
        x * x + y * y <= r2
    } else if dot >= len2 {
        (x - dx).pow(2) + (y - dy).pow(2) <= r2
    } else {
        (dx * y - dy * x).pow(2) <= r2 * len2
    }
}

#[test]
fn miasma_link_includes_round_ends_and_has_no_extension_past_them() {
    let (a, b) = ((10, 10), (20, 20));
    for (a, b) in [(a, b), (b, a)] {
        assert!(on_link(a, b, (10, 8), 2));
        assert!(!on_link(a, b, (10, 7), 2));
        assert!(on_link(a, b, (16, 14), 2));
        assert!(!on_link(a, b, (16, 13), 2));
        assert!(!on_link(a, b, (22, 22), 2));
    }
}
