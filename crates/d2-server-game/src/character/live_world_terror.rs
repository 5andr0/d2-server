//! Native edition 3 uses the installed offline schedule. The game owns one
//! reference player and one frozen selection across all loaded acts.

use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};

use d2_gs::d2r::{Event, TerrorLevel, TerrorZone};

use super::{Client, DataRoot, DataSource, LiveWorld, Quests};
use crate::{
    multi_peer::ConnectionId,
    quest::{self, Record, qs, real},
    terror_zone::{ActiveZone, Calendar},
};

pub(super) fn load(root: &DataRoot, source: &mut DataSource) -> io::Result<Option<Calendar>> {
    let calendar = Calendar::load(source).map_err(io::Error::other)?;
    if root.is_native_d2r() && calendar.is_none() {
        let missing = format!("{}: missing data/hd/global/excel/desecratedzones.json", root.dir.display());
        if root.dir.join(".build.info").is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, missing));
        }
        eprintln!("{missing}, Terror Zones disabled for this extraction");
    }
    Ok(calendar)
}

fn defeated_baal(record: &Record) -> bool {
    quest::get(record, real::EVE, qs::COMPLETED) || quest::get(record, real::EVE, qs::FINISHED_PREVIOUS)
}

#[derive(Clone, Copy)]
enum Gate {
    // A named hosted creator may log in after a guest has already entered.
    AwaitingLogin,
    Waiting(Option<ConnectionId>),
    Locked,
    // The slot index survives departures as a hole and is never reused.
    Open { reference: usize, next: Option<i64> },
}

pub(super) struct Rotation {
    edition: &'static str,
    calendar: Option<Calendar>,
    gate: Gate,
    // A late join replays exactly the same levels even if the reference has leveled or left.
    packet: Vec<u8>,
}

struct Selection {
    zone: Option<ActiveZone>,
    level: i32,
}

impl Selection {
    fn encode(&self) -> io::Result<Vec<u8>> {
        let mut state = TerrorZone { enabled: false, zone_id: 0, expires_at: 0, levels: Vec::new() };
        if let Some(zone) = &self.zone {
            let invalid = |field: &str| {
                io::Error::new(io::ErrorKind::InvalidData, format!("Terror Zone {}: {field} does not fit the native event", zone.id))
            };
            state.enabled = true;
            // Zone names in the calendar have no numeric key. Use the first
            // non-placeholder level as the group identifier, in installation order.
            state.zone_id = zone.levels[0];
            state.expires_at = u64::try_from(zone.expires_at).map_err(|_| invalid("expiration"))?;
            for (id, level) in zone.pairs(self.level) {
                state.levels.push(TerrorLevel {
                    level_id: u16::try_from(id).map_err(|_| invalid("level id"))?,
                    terror_level: u8::try_from(level).map_err(|_| invalid("terror level"))?,
                });
            }
        }
        Event::TerrorZone(state).encode()
    }
}

impl Rotation {
    pub(super) fn new(root: &DataRoot, expansion: bool, calendar: Option<Calendar>) -> io::Result<Option<Self>> {
        if !root.is_native_d2r() || !expansion {
            return Ok(None);
        }
        let edition = if root.is_native_base() { "expansion" } else { "rotw" };
        let gate = if calendar.is_some() { Gate::Waiting(None) } else { Gate::Locked };
        let packet = Selection { zone: None, level: 0 }.encode()?;
        Ok(Some(Self { edition, calendar, gate, packet }))
    }

    fn configure(&mut self, enabled: bool, creator: Option<ConnectionId>) {
        if matches!(self.gate, Gate::AwaitingLogin | Gate::Waiting(None)) {
            self.gate = match (enabled, creator) {
                (false, _) => Gate::Locked,
                (true, None) => Gate::AwaitingLogin,
                (true, Some(id)) => Gate::Waiting(Some(id)),
            };
        }
    }

    fn refresh(
        &mut self,
        now: i64,
        ladder: bool,
        quests: &Quests,
        clients: &mut [Client],
        native: impl Fn(usize) -> Option<ConnectionId>,
        joining: Option<usize>,
    ) -> io::Result<Option<Selection>> {
        let eligible = |index| quests.player_by_client(index).is_some_and(|player| defeated_baal(quests.rec(player)));
        if let Some(index) = joining {
            let Some(connection) = native(index) else { return Ok(None) };
            if let Gate::Waiting(creator) = self.gate
                && creator.is_none_or(|id| id == connection)
            {
                self.gate = if eligible(index) {
                    Gate::Open { reference: index, next: Some(now) }
                } else {
                    Gate::Locked
                };
            }
        }
        let candidates = clients.iter().enumerate().filter_map(|(index, client)| {
            native(index)?;
            eligible(index).then_some((index, client))
        });
        let change = self.advance(now, quests.difficulty, ladder, candidates)?;
        if change.is_some() {
            for (index, client) in clients.iter_mut().enumerate() {
                if native(index).is_some() {
                    client.queue_packet(&self.packet);
                }
            }
        } else if let Some(index) = joining {
            clients[index].queue_packet(&self.packet);
        }
        Ok(change)
    }

    fn advance<'a>(
        &mut self,
        now: i64,
        difficulty: u8,
        ladder: bool,
        eligible: impl Iterator<Item = (usize, &'a Client)>,
    ) -> io::Result<Option<Selection>> {
        let Gate::Open { mut reference, next: Some(next) } = self.gate else { return Ok(None) };
        if now < next {
            return Ok(None);
        }
        let calendar = self.calendar.as_ref().expect("only a loaded calendar can open");
        let mut selection = Selection { zone: None, level: 0 };
        // Choose a successor only when installing a zone. In the absence of an
        // eligible seat leave the whole slot clear, even if someone joins later.
        // Registration records accepted logins. Sockets can connect earlier
        // and save uploads can finish in a different order.
        if let Some(zone) = calendar.active(now, self.edition, difficulty, ladder)
            && let Some((index, client)) = eligible.min_by_key(|&(index, client)| (index != reference, client.registration, index))
        {
            reference = index;
            selection = Selection { zone: Some(zone), level: i32::from(client.level) };
        }
        let packet = selection.encode()?;
        let next = calendar.next_change(now, self.edition, difficulty, ladder);
        self.gate = Gate::Open { reference, next };
        self.packet = packet;
        Ok(Some(selection))
    }
}

impl LiveWorld {
    /// Supply the native creator's choice before admission. An enabled game
    /// waits for the selected character, even when guests upload first.
    pub fn configure_terror_zones(&mut self, enabled: bool, creator: Option<ConnectionId>) {
        if let Some(rotation) = &mut self.terror {
            rotation.configure(enabled, creator);
        }
    }

    pub(super) fn refresh_terror_zone(&mut self, joining: Option<usize>) -> io::Result<()> {
        let Some(rotation) = &mut self.terror else { return Ok(()) };
        let native = |index: usize| {
            self.slots[index].as_ref().filter(|slot| slot.native_items).map(|slot| slot.peer.connection)
        };
        let quests = self.area.quests().expect("live games have quest records");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_secs() as i64;
        let change = rotation.refresh(now, self.area.st.ladder, quests, &mut self.game.clients, native, joining)?;
        if let Some(selection) = change {
            self.area.set_terror_zone(selection.zone.as_ref(), selection.level);
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "live_world_terror_tests.rs"]
mod tests;
