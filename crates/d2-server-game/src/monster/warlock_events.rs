//! Native demon rosters persist across room changes. Skill successes are transient
//! combat effects and must never be reconstructed from a roster.

use super::*;
use crate::egress::frame::{STATE_CHANGING_ACT, STATE_IN_GAME};
use crate::monster::live::Area;
use d2_gs::d2r::{Event as NativeEvent, WarlockMinion, WarlockState};
use std::io;

#[derive(Clone, Debug, Default)]
pub(super) struct WarlockEvents {
    /// Monster GUID to arena slot and the skill and rank at creation.
    summons: BTreeMap<u32, (UnitId, i32, i32)>,
    sent: BTreeMap<u32, Vec<WarlockMinion>>,
    serial: u32,
    successes: Vec<(u32, [Option<u32>; 2], Vec<u8>)>,
}

impl Ctx<'_> {
    /// Both a cast and restoration can create a bound demon. Only a cast has a success event.
    pub(crate) fn register_warlock_minion(&mut self, pet: UnitId, skill: i32, level: i32) {
        if self.st.rules.native_d2r && matches!(skill, 373 | 376 | 377 | 382) && self.u(pet).kind == UNIT_MONSTER {
            let guid = self.u(pet).guid;
            self.st.combat.warlock.summons.insert(guid, (pet, skill, level));
        }
    }

    pub(crate) fn warlock_success(&mut self, caster: UnitId, skill: i32, target: Option<UnitId>) {
        if !self.st.rules.native_d2r || !matches!(skill, 379 | 380 | 381 | 382) || self.u(caster).kind != UNIT_PLAYER {
            return;
        }
        let Some(serial) = self.st.combat.warlock.serial.checked_add(1) else {
            self.unported(caster, "Warlock success serial exceeds the native field");
            return;
        };
        let owner_id = self.u(caster).guid;
        let rooms = [self.u(caster).room, target.and_then(|id| self.u(id).room)];
        // Consumed and replaced monsters retain their original arena slot after removal.
        let target_id = target.map(|id| self.u(id)).filter(|u| u.kind == UNIT_MONSTER).map_or(u32::MAX, |u| u.guid);
        let event = NativeEvent::WarlockSkillSuccess { owner_id, skill_id: skill as u16, serial, target_id };
        let packet = event.encode().expect("supported Warlock skill with a nonzero serial");
        self.st.combat.warlock.serial = serial;
        self.st.combat.warlock.successes.push((owner_id, rooms, packet));
    }
}

impl WarlockEvents {
    pub(crate) fn minion_level(&self, guid: u32) -> Option<i32> {
        self.summons.get(&guid).map(|&(_, _, level)| level)
    }

    pub(crate) fn forget_minion(&mut self, guid: u32) {
        self.summons.remove(&guid);
    }

    /// Drain alongside direct combat messages, before joining clients enter the game.
    pub(super) fn flush_successes(&mut self, game: &mut Game) {
        for (owner, rooms, packet) in self.successes.drain(..) {
            for client in &mut game.clients {
                if client.connection_state == STATE_IN_GAME
                    && (client.guid == owner
                        || rooms.into_iter().flatten().any(|r| client.room == Some(r) || client.adjacent_rooms.contains(&r)))
                {
                    client.queue_packet(&packet);
                }
            }
        }
    }
}

impl Area {
    /// Follow the game-wide player and pet lists, in pet type and acquisition order.
    /// Act changes resynchronize the recipient even when every roster is unchanged.
    pub(crate) fn sync_warlock_states(&mut self, game: &mut Game, before: &[u32]) -> io::Result<()> {
        if !self.st.rules.native_d2r {
            return Ok(());
        }
        let combat = &self.st.combat;
        let mut current = BTreeMap::<u32, Vec<WarlockMinion>>::new();
        let mut listed = BTreeSet::new();
        for client in &game.clients {
            if matches!(client.connection_state, STATE_IN_GAME | STATE_CHANGING_ACT)
                && (client.class == 7 || combat.warlock.sent.contains_key(&client.guid))
            {
                current.insert(client.guid, Vec::new());
            }
        }
        for (&owner, lists) in &combat.summon.pets {
            let player = &self.st.units[owner as usize];
            let Some(index) = player.client else { continue };
            for &guid in lists.iter().flat_map(|list| &list.pets) {
                let Some(&(pet, skill, level)) = combat.warlock.summons.get(&guid) else { continue };
                let unit = &self.st.units[pet as usize];
                if combat.summon.freed.contains(&pet) || summon::check_for_mode_zero_death(&self.st, pet)
                    || unit.stat(stat::HITPOINTS) <= 0
                {
                    continue;
                }
                // A restored minion can precede its owner's first complete room load.
                listed.insert(guid);
                if !matches!(game.clients[index].connection_state, STATE_IN_GAME | STATE_CHANGING_ACT) {
                    continue;
                }
                current.entry(player.guid).or_default().push(WarlockMinion {
                    unit_id: guid,
                    class_id: u16::try_from(unit.class_id).map_err(|_| io::Error::other("Warlock minion class outside u16"))?,
                    skill_id: skill as u16,
                    skill_level: u8::try_from(level).map_err(|_| io::Error::other("Warlock minion skill level outside u8"))?,
                    bound: skill == 382,
                });
            }
        }
        let events = &mut self.st.combat.warlock;
        let resync = game.clients.iter().zip(before).any(|(c, &old)| c.connection_state == STATE_IN_GAME && old != STATE_IN_GAME);
        for (&owner_id, minions) in &current {
            let changed = events.sent.get(&owner_id) != Some(minions);
            if !changed && !resync {
                continue;
            }
            let packet = NativeEvent::WarlockState(WarlockState { owner_id, minions: minions.clone() }).encode()?;
            for (client, &old) in game.clients.iter_mut().zip(before) {
                if client.connection_state == STATE_IN_GAME && (changed || old != STATE_IN_GAME) {
                    client.queue_packet(&packet);
                }
            }
        }
        events.summons.retain(|guid, _| listed.contains(guid));
        events.sent = current;
        Ok(())
    }

    pub(crate) fn clear_warlock_owner(&mut self, game: &mut Game, leaving: usize) {
        let owner_id = game.clients[leaving].guid;
        if self.st.rules.native_d2r && self.st.combat.warlock.sent.remove(&owner_id).is_some() {
            let event = NativeEvent::WarlockState(WarlockState { owner_id, minions: Vec::new() });
            let packet = event.encode().expect("empty Warlock roster");
            for (index, client) in game.clients.iter_mut().enumerate() {
                if index != leaving && matches!(client.connection_state, STATE_IN_GAME | STATE_CHANGING_ACT) {
                    client.queue_packet(&packet);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "warlock_events_tests.rs"]
mod tests;
