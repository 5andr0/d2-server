//! The damage a dying monster deals and the class change at the end of a death: the death
//! area damage of the `deathDmg` classes, the corpse explosion of the Stygian Doll family and
//! the `SplEndDeath` 1 change into the `minion1` class.

use super::summon::apply_percent_inline;
use super::umod::missile::MONSTER_CORPSE_EXPLODE;
use super::*;
use crate::monster::ai::AiHost;
use crate::monster::defense;
use crate::monster::live::{ai_view, level_scaled};

/// `MonStats.BaseId` of the Stygian Doll family, whose death explodes the corpse.
pub(crate) const BASE_STYGIAN_DOLL: i32 = 0xD4;
/// The farthest collision distance at which a player still takes the death area damage.
const DEATH_AREA_REACH: i32 = 2;
/// The collision mask of the line between a player and the dying monster.
const DEATH_AREA_MASK: u32 = 0x3C01;
/// The radius and the unit-find flags of the doll's corpse explosion.
const DOLL_EXPLOSION_RADIUS: i32 = 5;
const DOLL_EXPLOSION_FLAGS: u32 = 0x581;
/// The doll's minimum damage in percent of its maximum.
const DOLL_MIN_PERCENT: i32 = 60;
/// The skill the corpse explosion missile is created for (Attack).
const SKILL_ATTACK: i32 = 0;

/// The doll's physical damage range before the roll: the maximum is `ce_percent` of the
/// level-scaled maximum hit points, the minimum 60 % of that. Returns `(maximum, minimum)`.
pub(crate) fn doll_explosion_range(max_hp: i32, ce_percent: i32) -> (i32, i32) {
    let max = apply_percent(max_hp, ce_percent, 100);
    (max, apply_percent_inline(max, DOLL_MIN_PERCENT, 100))
}

impl Ctx<'_> {
    /// The death area damage: each player in the dying monster's room that is not Dead,
    /// within collision distance 2 and with a clear line to it (mask 0x3C01), takes 1/32 of
    /// its own hit points as physical damage (result flags 1, plus 4 unless uninterruptable):
    /// the defensive reduction, the damage with the reduction applied, then the hit reaction.
    /// The players are visited in the room's unit list order ([`Self::room_players`]).
    pub(crate) fn death_area_damage(&mut self, unit: UnitId) {
        let Some(room) = self.u(unit).room else { return };
        for target in self.room_players(room) {
            if self.u(target).mode == pmode::DEAD || self.u(target).god_mode {
                continue;
            }
            let (a, b) = (self.u(unit), self.u(target));
            let distance = ai_view::collision_distance(a.pos, size_x(self.st, a), b.pos, size_x(self.st, b));
            if distance > DEATH_AREA_REACH || AiHost::collision_blocks(self, target, unit, DEATH_AREA_MASK) {
                continue;
            }
            let mut damage = Damage { phys: self.u(target).stat(stat::HITPOINTS) >> 5, result_flags: 1, ..Damage::default() };
            if !self.u(target).state(STATE_UNINTERRUPTABLE) {
                damage.result_flags |= 4;
            }
            defense::apply_defensive_reduction(self, unit, target, &mut damage);
            self.apply_damage_to_unit(unit, target, &mut damage, true);
            self.get_hit_calculation(unit, target, &mut damage);
        }
    }

    /// The players of `room` in its unit list order: a unit entering a room is linked at the
    /// head of its list, so the last to enter comes first.
    pub(crate) fn room_players(&self, room: u32) -> Vec<UnitId> {
        let mut players: Vec<&Unit> = self.st.units.iter().filter(|u| u.kind == UNIT_PLAYER && u.room == Some(room)).collect();
        players.sort_by_key(|u| std::cmp::Reverse(u.room_link));
        players.into_iter().map(|u| u.id).collect()
    }

    /// The corpse explosion of a dying Stygian Doll: the corpse explosion missile at the
    /// doll's position (Attack, level 1), then physical damage rolled from the doll's
    /// level-scaled maximum hit points ([`doll_explosion_range`], one draw of the doll's seed,
    /// `(roll + minimum) << 7`) in radius 5 around it (find flags 0x581).
    pub(crate) fn doll_corpse_explosion(&mut self, unit: UnitId) {
        let at = self.u(unit).pos;
        let Some(guid) = self.umod_creating_a_missile(unit, MONSTER_CORPSE_EXPLODE, SKILL_ATTACK, 1, at) else { return };
        let Some(percent) = self.st.combat.rules.as_ref().and_then(|r| r.monskill.umod.ce_damage_percent) else { return };
        let rules = self.st.class_rules(unit);
        let (difficulty, multiplayer) = (rules.difficulty, rules.multiplayer);
        let scaled = level_scaled(rules, multiplayer, self.u(unit).stat(stat::LEVEL), 1);
        let (max, min) = doll_explosion_range(scaled.max_hp, percent[usize::from(difficulty.min(2))]);
        let roll = self.um(unit).seed.draw_below(max.wrapping_sub(min)) as i32;
        let damage = Damage { phys: roll.wrapping_add(min) << 7, ..Damage::default() };
        self.missile_area_damage(guid, at, DOLL_EXPLOSION_RADIUS, &damage, DOLL_EXPLOSION_FLAGS);
    }

    /// `SplEndDeath` 1: with a `minion1` class in range the dead unit turns into that class
    /// (Neutral) and thinks again. False when the class is out of range.
    pub(crate) fn end_death_into_minion(&mut self, unit: UnitId) -> bool {
        let minion = i32::from(self.st.class_rules(unit).class.minion1);
        if minion < 0 || minion > ai_view::monstats_count(self) {
            return false;
        }
        ai_view::transform_monster_class(self, unit, minion, 1);
        self.reschedule_think(unit);
        true
    }
}
