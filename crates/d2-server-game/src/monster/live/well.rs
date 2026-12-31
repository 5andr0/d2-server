//! Healing well effects on players and their pets.
//!
//! Preview the result using client vitals while the world holds the collision map. Apply it after
//! the interaction, before any other change to the player.

use crate::egress::{frame::Game, vitals::PlayerVitals};

use super::{Area, Ctx, UnitId, UNIT_MONSTER, ai::AiHost, combat::cstat, stat};
use crate::world::object_ops::WellHealing;

/// Poison and freeze states.
const STATE_POISON: u32 = 2;
const STATE_FREEZE: u32 = 1;
/// Curable state flag.
const FLAG_CURABLE: u32 = 12;

/// Predicted changes before operating the well.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct WellPreview {
    /// Life below its maximum (applied with `Parm[3]` bit 1).
    life: bool,
    /// Mana below its maximum (applied with `Parm[3]` bit 0).
    mana: bool,
    /// Stamina below its maximum, a poison, freeze or curable list on the player, or a pet
    /// below its maximum life.
    always: bool,
}

impl WellPreview {
    /// Whether this well's effect mask changes the player.
    pub(crate) fn heals(self, heal: WellHealing) -> bool {
        self.life && heal.flags & 2 != 0 || self.mana && heal.flags & 1 != 0 || self.always
    }
}

/// Compare current and maximum values as unsigned 32-bit integers.
fn below(current: i32, max: i32) -> bool {
    (current as u32) < (max as u32)
}

/// Add the configured fraction of the maximum using unsigned 32-bit arithmetic and cap at the
/// maximum.
fn raised(current: i32, max: i32, percent: i32) -> i32 {
    let max = max as u32;
    ((percent as u32).wrapping_mul(max) >> 8).wrapping_add(current as u32).min(max) as i32
}

impl Ctx<'_> {
    /// Collect poison and freeze first, then active curable lists in state order.
    fn well_cures(&self, unit: UnitId) -> Vec<u32> {
        let states = &self.u(unit).states;
        let rules = &self.st.rules.states;
        let curable = (0..rules.flags.len() as u32).filter(|&state| states.get(state) && rules.flag(state, FLAG_CURABLE));
        [STATE_POISON, STATE_FREEZE].into_iter().chain(curable).filter(|&state| states.by_state(state).is_some()).collect()
    }

    /// Remove poison and freeze, then recalculate and free remaining curable lists.
    fn cure(&mut self, unit: UnitId) {
        let count = self.st.rules.states.flags.len() as u32;
        for state in [STATE_POISON, STATE_FREEZE] {
            if let Some(index) = self.u(unit).states.by_state(state) {
                self.remove_stat_list(unit, index);
            }
        }
        for state in 0..count {
            if !self.u(unit).states.get(state) || !self.st.rules.states.flag(state, FLAG_CURABLE) {
                continue;
            }
            if let Some(index) = self.u(unit).states.by_state(state) {
                self.remove_stat_list(unit, index);
            }
        }
    }

    pub(crate) fn cure_harmful_states(&mut self, unit: UnitId) -> bool {
        const STATE_OPENWOUNDS: u32 = 62;
        const STATE_BURNING: u32 = 115;
        let mut cleared = false;
        for state in [STATE_POISON, STATE_FREEZE, STATE_OPENWOUNDS, STATE_BURNING] {
            if let Some(index) = self.u(unit).states.by_state(state) {
                self.remove_stat_list(unit, index);
                cleared = true;
            }
            if self.u(unit).state(state) {
                self.set_state(unit, state, false);
                cleared = true;
            }
        }
        let count = self.st.rules.states.flags.len() as u32;
        for state in 0..count {
            if !self.u(unit).states.get(state) || !self.st.rules.states.flag(state, FLAG_CURABLE) {
                continue;
            }
            if let Some(index) = self.u(unit).states.by_state(state) {
                self.remove_stat_list(unit, index);
                cleared = true;
            }
            if self.u(unit).state(state) {
                self.set_state(unit, state, false);
                cleared = true;
            }
        }
        cleared
    }

    /// Visit the player's pets.
    fn well_pets(&self, player: UnitId) -> Vec<UnitId> {
        AiHost::pets(self, player).into_iter().filter(|&pet| self.u(pet).kind == UNIT_MONSTER).collect()
    }
}

impl Area {
    /// The player of `client` and its vitals.
    fn well_player(&self, game: &Game, client: usize) -> Option<(UnitId, PlayerVitals)> {
        let unit = self.st.units.iter().find(|unit| unit.client == Some(client))?.id;
        Some((unit, game.clients.get(client)?.unit?))
    }

    /// Preview the well's effects, returning `None` if the player is unplaced.
    pub(crate) fn well_preview(&mut self, game: &Game, client: usize) -> Option<WellPreview> {
        let (unit, vitals) = self.well_player(game, client)?;
        let always = below(vitals.stamina, vitals.max_stamina)
            || self.with_ctx(|ctx| {
                !ctx.well_cures(unit).is_empty()
                    || ctx.well_pets(unit).into_iter().any(|pet| ctx.u(pet).stat(stat::HITPOINTS) < ctx.u(pet).stat(stat::MAXHP))
            });
        Some(WellPreview { life: below(vitals.hitpoints, vitals.max_life), mana: below(vitals.mana, vitals.max_mana), always })
    }

    /// Restore life and mana according to bits 1 and 0 of `Parm[3]` and always restore stamina. Add
    /// `Parm[1] * max >> 8` up to each maximum. Clear poison, freeze and curable states, then fully
    /// heal and cleanse pets. Return attribute packets in order.
    pub(crate) fn apply_well_healing(&mut self, game: &mut Game, client: usize, heal: WellHealing) -> Vec<Vec<u8>> {
        let Some((unit, mut vitals)) = self.well_player(game, client) else { return Vec::new() };
        let mut packets = Vec::new();
        let update = |stat: u32, value: i32, packets: &mut Vec<Vec<u8>>| {
            if let Ok(packet) = crate::egress::writers::set_attribute(stat as u16, value as u32) {
                packets.push(packet);
            }
            (stat, value)
        };
        let mut changed = Vec::new();
        if below(vitals.hitpoints, vitals.max_life) && heal.flags & 2 != 0 {
            vitals.hitpoints = raised(vitals.hitpoints, vitals.max_life, heal.percent);
            changed.push(update(stat::HITPOINTS, vitals.hitpoints, &mut packets));
        }
        if below(vitals.mana, vitals.max_mana) && heal.flags & 1 != 0 {
            vitals.mana = raised(vitals.mana, vitals.max_mana, heal.percent);
            changed.push(update(cstat::MANA, vitals.mana, &mut packets));
        }
        if below(vitals.stamina, vitals.max_stamina) {
            vitals.stamina = raised(vitals.stamina, vitals.max_stamina, heal.percent);
            changed.push(update(cstat::STAMINA, vitals.stamina, &mut packets));
        }
        if let Some(target) = game.clients[client].unit.as_mut() {
            *target = vitals;
        }
        self.with_ctx(|ctx| {
            for (stat, value) in changed {
                ctx.um(unit).set(stat, value);
            }
            ctx.cure(unit);
            for pet in ctx.well_pets(unit) {
                let max = ctx.u(pet).stat(stat::MAXHP);
                if ctx.u(pet).stat(stat::HITPOINTS) < max {
                    ctx.um(pet).set(stat::HITPOINTS, max);
                }
                ctx.cure(pet);
            }
        });
        packets
    }
}
