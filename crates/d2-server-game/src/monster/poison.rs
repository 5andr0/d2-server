//! Poison application, life regeneration and kill attribution.

use super::*;
use crate::monster::live::{EVENT_REMOVE_STATE, EVENT_STAT_REGEN};
use crate::monster::ai::AiHost;
use crate::monster::states::{Expire, StatList};
use crate::monster::unit_queue::QueuedMsg;

/// Poison state ID.
pub(crate) const STATE_POISON: u32 = 2;
/// Fallback state for identifying the killer when the poison list is absent.
pub(crate) const STATE_POISON_SEARCH2: u32 = 0x3e;
/// State that prevents healing.
pub(crate) const STATE_PREVENTHEAL: u32 = 52;
/// State flag that suppresses base life regeneration.
pub(crate) const FLAG_LIFE: u32 = 0x20;
const STAT_HPREGEN: u32 = stat::HPREGEN;

/// What the poison code did, for assertions next to the wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PoisonEvent {
    /// A new poison list (`created`) or a stronger/equal hit that refreshed it.
    Apply { frame: u32, victim: UnitId, rate: i32, until: i32, created: bool },
    /// A weaker hit left the list alone.
    Weaker { frame: u32, victim: UnitId, rate: i32 },
    /// The regen tick brought the unit to 0 and killed it (`killer` from the poison list).
    Kill { frame: u32, victim: UnitId, killer: Option<UnitId> },
}

impl Ctx<'_> {
    /// Attach negative regeneration to the attacker-owned poison list and restart monster
    /// regeneration next frame. Only equal or stronger poison replaces the rate and refreshes the
    /// timeout.
    pub(crate) fn apply_poison(&mut self, attacker: Option<UnitId>, rate: i32, frames: i32, victim: UnitId) {
        if !(frames > 0 && rate > 0) || (self.u(victim).kind == UNIT_PLAYER && self.u(victim).god_mode) {
            return;
        }
        let now = self.now();
        if self.u(victim).kind == UNIT_MONSTER {
            self.remove_kind(victim, EVENT_STAT_REGEN);
            self.set_event_kind(victim, EVENT_STAT_REGEN, now + 1, 0, 0);
        }
        let end = (now as i32).wrapping_add(frames);
        match self.u(victim).states.by_state(STATE_POISON) {
            None => {
                self.set_state(victim, STATE_POISON, true);
                // Use type 6 and GUID -1 when there is no attacker.
                let (owner_type, owner_guid) = match attacker {
                    Some(a) => (self.u(a).kind, self.u(a).guid),
                    None => (6, u32::MAX),
                };
                let mut list = StatList::new(2, end, owner_type, owner_guid);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, end as u32, 0, 0);
                list.set_stat(STAT_HPREGEN, -rate, 0);
                list.state = STATE_POISON;
                list.expire = Expire::Default;
                self.um(victim).states.attach(list);
                self.poison_log(PoisonEvent::Apply { frame: now, victim, rate, until: end, created: true });
            }
            Some(index) => {
                let cur = self.u(victim).states.lists[index].base(STAT_HPREGEN);
                if !(-rate == cur || rate > -cur) {
                    self.poison_log(PoisonEvent::Weaker { frame: now, victim, rate });
                    return;
                }
                let list = &mut self.um(victim).states.lists[index];
                list.set_timeout(end);
                self.set_event_kind(victim, EVENT_REMOVE_STATE, end as u32, 0, 0);
                // Replace the previous rate instead of adding to it.
                let list = &mut self.um(victim).states.lists[index];
                list.set_stat(STAT_HPREGEN, -rate, 0);
                self.poison_log(PoisonEvent::Apply { frame: now, victim, rate, until: end, created: false });
            }
        }
    }

    /// Check whether any active state carries the specified flag.
    fn has_state_flag(&self, unit: UnitId, bit: u32) -> bool {
        let u = self.u(unit);
        (0..0x100).any(|s| u.states.get(s) && self.st.rules.states.flag(s, bit))
    }

    /// Tick net regeneration each frame until it stops or life is full. Life states suppress base
    /// regeneration and healing prevention stops positive ticks. Skip lethal drain in town or
    /// outside a room. Credit the poison or fallback list's owner and defer death during
    /// uninterruptible actions.
    pub(crate) fn regen_and_poison_decreaser(&mut self, unit: UnitId) {
        let mut regen = self.u(unit).stat(STAT_HPREGEN);
        if self.has_state_flag(unit, FLAG_LIFE) {
            regen = regen.wrapping_sub(self.u(unit).base_stats().get(&STAT_HPREGEN).copied().unwrap_or(0));
        }
        if self.u(unit).state(STATE_PREVENTHEAL) && regen >= 0 {
            return;
        }
        if self.u(unit).kind == UNIT_PLAYER && self.u(unit).god_mode && regen < 0 {
            return;
        }
        let frame = self.now() + 1;
        self.set_event_kind(unit, EVENT_STAT_REGEN, frame, 0, 0);
        if regen == 0 {
            self.remove_kind(unit, EVENT_STAT_REGEN);
            return;
        }
        let mut hp = self.u(unit).stat(stat::HITPOINTS);
        let max = self.u(unit).stat(stat::MAXHP);
        if regen < 0 && hp < 0x100 {
            match self.u(unit).room {
                Some(room) if !self.room_in_town(room) => {}
                _ => return,
            }
        }
        hp = hp.wrapping_add(regen);
        if hp > max {
            self.remove_kind(unit, EVENT_STAT_REGEN);
            hp = max;
        }
        if hp < 1 {
            hp = 0;
        }
        let u = self.um(unit);
        u.set(stat::HITPOINTS, hp);
        let previous = u.stat(stat::LAST_SENT_HP_PCT) as u8;
        let now = u.hp128();
        if (i32::from(previous) - i32::from(now)).abs() > 4 {
            let (unit_type, guid) = (u.kind as u8, u.guid);
            u.queue.push(QueuedMsg::Health { unit_type, guid, hp128: now });
            u.link_for_update();
            u.set(stat::LAST_SENT_HP_PCT, i32::from(now));
        }
        let m = self.u(unit).mode;
        if hp != 0 || m == mode::DEATH || m == mode::DEAD {
            return;
        }
        let list = [STATE_POISON, STATE_POISON_SEARCH2].into_iter().find_map(|s| self.u(unit).states.by_state(s));
        self.um(unit).last_hit_class = 0;
        let killer = list.and_then(|index| {
            let l = &self.u(unit).states.lists[index];
            let (kind, guid) = (l.owner_type, l.owner_guid);
            let freed = &self.st.combat.summon.freed;
            self.st.units.iter().position(|u| u.kind == kind && u.guid == guid && !freed.contains(&u.id)).map(|i| i as UnitId)
        });
        if self.u(unit).state(STATE_UNINTERRUPTABLE) {
            self.set_state(unit, STATE_DEATH_DELAY, true);
            return;
        }
        let frame = self.now();
        self.poison_log(PoisonEvent::Kill { frame, victim: unit, killer });
        if self.u(unit).kind == UNIT_MONSTER {
            self.kill_monster_by(unit, killer, true);
        }
        use super::skill_sor::Other;
        if let Some(killer) = killer {
            self.dispatch_sorc_events(10, unit, Other::Unit(killer), None);
            self.dispatch_sorc_events(9, killer, Other::Unit(unit), None);
        }
    }

    fn poison_log(&mut self, event: PoisonEvent) {
        self.st.combat.summon.poison_log.push(event);
    }
}
