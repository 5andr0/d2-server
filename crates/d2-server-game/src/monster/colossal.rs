//! The native summit fight is shared across acts. A new seat resets a live
//! fight even if the arriving player starts in another town.

use super::*;
use super::summon::uflag;

const TALIC: i32 = 745;
const KORLIC: i32 = 747;
const ESCALATION: u32 = 210;

#[derive(Default)]
pub(crate) struct Encounter {
    // Keep every released statue's unit until a reset, including corpses.
    pub(crate) ancients: [Option<UnitId>; 3],
    pub(crate) living: Vec<UnitId>,
    pub(crate) spirits: Vec<UnitId>,
    pub(crate) heal: [u8; 3],
    pub(crate) survivor: bool,
    pub(crate) summoned: [u8; 3],
    // The AI selects a count at skill start. Only successful spawns count
    // against the cap, and killing a spirit never refunds its slot.
    pub(crate) pending: [u8; 3],
}

impl Ctx<'_> {
    pub(crate) fn colossal_index(&self, unit: UnitId) -> Option<usize> {
        if !self.st.rules.native_d2r {
            return None;
        }
        let u = self.u(unit);
        (u.kind == UNIT_MONSTER && (TALIC..=KORLIC).contains(&u.class_id))
            .then(|| (u.class_id - TALIC) as usize)
    }

    pub(crate) fn register_colossal_ancient(&mut self, unit: UnitId) {
        let Some(index) = self.colossal_index(unit) else { return };
        let summit = &mut self.st.colossal;
        let new = !summit.living.contains(&unit);
        if new {
            summit.ancients[index] = Some(unit);
            summit.living.push(unit);
        }
        self.st.combat.summon.set_flag(unit, uflag::NOTC, new || summit.living.len() > 1);
        if new {
            self.um(unit).set(ESCALATION, 0);
        }
    }

    fn spirit_slots(&self, unit: UnitId, index: usize) -> u8 {
        let cap = self.st.class_rules(unit).ai.aip(5, 2).clamp(0, 255) as u8;
        cap.saturating_sub(self.st.colossal.summoned[index])
    }

    fn record_spirit(&mut self, index: usize, spirit: UnitId) {
        self.st.combat.summon.set_flag(spirit, uflag::NOXP, true);
        self.st.combat.summon.set_flag(spirit, uflag::NOTC, true);
        self.st.colossal.spirits.push(spirit);
        self.st.colossal.summoned[index] += 1;
    }

    /// The escalation attack tries the caster's point before searching up to
    /// four rings. Unlike a timed Nest it creates the spirit in sequence mode.
    pub(crate) fn colossal_spirit(&mut self, unit: UnitId) -> bool {
        let Some(index) = self.colossal_index(unit) else { return false };
        let nest = i32::from(self.st.class_rules(unit).ai.skills[1]);
        if self.u(unit).stat(ESCALATION) <= 0 || !mon_skill::has_skill(self.st, unit, nest)
            || self.spirit_slots(unit, index) == 0
        {
            return false;
        }
        let class = self.mon_summon_spawn(unit, true, nest, 0).class;
        if class < 0 {
            return false;
        }
        let spirit = self.spawn_monster_at_unit(unit, class, mode::SEQUENCE, -1, 0)
            .or_else(|| self.spawn_monster_at_unit(unit, class, mode::SEQUENCE, 4, 0));
        let Some(spirit) = spirit else { return false };
        self.record_spirit(index, spirit);
        true
    }

    /// Death can clear the current skill before the reservation is released.
    /// Use the original Nest parameters even if the caster has since moved.
    fn take_colossal_nest(&mut self, unit: UnitId, index: usize) -> Option<(mon_skill::SummonSpawn, u32, u8)> {
        let count = std::mem::take(&mut self.st.colossal.pending[index]);
        if count == 0 {
            return None;
        }
        let skill = i32::from(self.st.class_rules(unit).ai.skills[1]);
        let [class, x] = self.param(unit, skill);
        let &[y, mode] = self.st.combat.monskill.params34.get(&(unit, skill))?;
        let origin = self.u(unit).room.map(|r| r as usize);
        let room = self.st.map.find_better_nearby_room(origin, x, y)?;
        self.st.map.remove_type(Some(room), x, y, crate::path::PATTERN_SMALL_UNIT, crate::path::COLLIDE_MONSTER);
        Some((mon_skill::SummonSpawn { class, x, y, mode }, room as u32, count))
    }

    /// Only the three bosses install a multi-spawn Nest. Classic nests use
    /// the ordinary single-spawn path.
    pub(super) fn colossal_nest(&mut self, unit: UnitId, index: usize, overlay: i32) -> bool {
        let Some((spawn, room, count)) = self.take_colossal_nest(unit, index) else { return false };
        if spawn.x == 0 || spawn.y == 0 {
            return false;
        }
        let count = count.min(self.spirit_slots(unit, index));
        let mut spawned = false;
        for ring in 1..=count {
            let Some(spirit) = self.spawn_monster_at_room_pos(
                unit, room, (spawn.x, spawn.y), spawn.class, spawn.mode as u32, i32::from(ring), 0,
            ) else { continue };
            self.record_spirit(index, spirit);
            if overlay >= 0 {
                self.set_unit_overlay(spirit, overlay);
            }
            spawned = true;
        }
        spawned
    }

    /// Run before treasure selection. The first two deaths release spirits
    /// and the third one ends the fight with the dying Ancient's own spell.
    pub(crate) fn on_colossal_death(&mut self, unit: UnitId) {
        let Some(index) = self.colossal_index(unit) else { return };
        let Some(position) = self.st.colossal.living.iter().position(|&id| id == unit) else { return };
        // Releasing an uninterruptible cast can enter death inside its own
        // action frame. Retire that cast before starting a separate burst.
        self.take_colossal_nest(unit, index);
        if self.st.colossal.living.len() == 1 {
            for spirit in std::mem::take(&mut self.st.colossal.spirits) {
                if !self.st.combat.summon.freed.contains(&spirit) {
                    self.kill_monster_by(spirit, None, false);
                }
            }
        } else {
            let ai = &self.st.class_rules(unit).ai;
            let burst = ai.aip(5, self.st.rules.difficulty.min(2)).clamp(0, 255) as u8;
            let count = burst.min(self.spirit_slots(unit, index));
            let nest = i32::from(ai.skills[1]);
            if count > 0 && mon_skill::has_skill(self.st, unit, nest) {
                self.colossal_death_nest(unit, nest, index, count);
            }
        }
        self.st.colossal.living.remove(position);
        match self.st.colossal.living.as_slice() {
            [survivor] => {
                self.st.colossal.survivor = true;
                self.st.combat.summon.set_flag(*survivor, uflag::NOTC, false);
            }
            [] => {
                let skill = i32::from(self.st.class_rules(unit).ai.skills[6]);
                let level = self.st.combat.skill_levels.get(&unit).and_then(|levels| levels.get(&skill)).copied();
                if let Some(level) = level {
                    self.colossal_cast(unit, skill, level);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn reset_colossal_fight(&mut self) -> bool {
        if self.st.colossal.living.is_empty() {
            return false;
        }
        for (index, ancient) in self.st.colossal.ancients.into_iter().enumerate() {
            let Some(unit) = ancient.filter(|id| !self.st.combat.summon.freed.contains(id)) else { continue };
            self.take_colossal_nest(unit, index);
            // Discard the action without resolving a deferred kill on join.
            let nest = i32::from(self.st.class_rules(unit).ai.skills[1]);
            if self.st.combat.current_skill.get(&unit) == Some(&nest) {
                self.st.combat.current_skill.remove(&unit);
            }
        }
        let summit = std::mem::take(&mut self.st.colossal);
        for id in summit.ancients.into_iter().flatten().chain(summit.spirits) {
            if !self.st.combat.summon.freed.contains(&id) {
                self.free_monster_with_room_delete(id);
            }
        }
        true
    }
}
