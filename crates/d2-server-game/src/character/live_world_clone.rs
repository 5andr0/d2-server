//! The Diablo Clone event of one game.
//!
//! Standalone games announce their own Stone of Jordan count and arm on the first sale in
//! Hell. Participating realm games report sales to the host and wait for its aggregate notices.
//! In both cases the next eligible SuperUnique in any act becomes the clone once per game.

use crate::{
    diablo_clone::DiabloClone,
    egress::{
        frame::{STATE_IN_GAME, broadcast_event_message},
        writers::EventMessage,
    },
    item::{drop::quality, generate::Item, tables::ItemTables},
};

use super::LiveWorld;

/// 0x5A type 0x11: the Stones of Jordan sold to merchants, the count in the event's argument.
pub(crate) const EVENT_JORDAN_STONES: u8 = 0x11;
/// 0x5A type 0x12: Diablo walks the earth.
pub(crate) const EVENT_DIABLO_CLONE: u8 = 0x12;
/// The color of both notices.
const EVENT_COLOR: u8 = 4;
/// The UniqueItems row the trigger takes, by its `index` name.
const STONE_OF_JORDAN: &[u8] = b"The Stone of Jordan";
/// Difficulty index for Hell.
const HELL: u8 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TriggerMode {
    #[default]
    Standalone,
    Disabled,
    Realm { confirm_sales: bool },
}

/// Sale IDs and the incoming notice sequence have separate lifetimes from the displayed count.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloneTrigger {
    mode: TriggerMode,
    local_sold: u32,
    last_sale: u64,
    pending_sales: Vec<u64>,
    last_notice: Option<u64>,
}

impl CloneTrigger {
    pub(super) fn requires_confirmation(&self) -> bool {
        matches!(self.mode, TriggerMode::Realm { confirm_sales: true })
    }

    /// Only a genuine ring sold in a participating game consumes the resale copy.
    pub(super) fn record_realm_sale(&mut self, t: &ItemTables, item: &Item) -> bool {
        if !matches!(self.mode, TriggerMode::Realm { .. })
            || !is_stone_of_jordan(t, item)
            || !t.item(item.class_id).is_some_and(|row| row.code_bytes() == *b"rin ")
        {
            return false;
        }
        self.last_sale += 1;
        self.pending_sales.push(self.last_sale);
        true
    }
}

/// Whether `item` is a unique Stone of Jordan.
pub(crate) fn is_stone_of_jordan(t: &ItemTables, item: &Item) -> bool {
    if item.quality != quality::UNIQUE {
        return false;
    }
    let Some(row) = usize::try_from(item.file_index).ok().and_then(|index| t.uniques.get(index)) else {
        return false;
    };
    let end = row.name.iter().position(|&b| b == 0).unwrap_or(row.name.len());
    row.name[..end].eq_ignore_ascii_case(STONE_OF_JORDAN)
}

impl LiveWorld {
    /// Select the standalone trigger (the default) or disable the event.
    pub fn set_diablo_clone_trigger(&mut self, enabled: bool) {
        self.clone_trigger.mode = if enabled { TriggerMode::Standalone } else { TriggerMode::Disabled };
    }

    /// Aggregate sales with immediate vendor payment for hosts without a save acknowledgement.
    pub fn enable_realm_diablo_clone(&mut self) {
        self.clone_trigger.mode = TriggerMode::Realm { confirm_sales: false };
    }

    /// Hold payment for each contribution until the host confirms the sale and seller save.
    /// The host pauses that connection's commands until it calls `finish_realm_sale`.
    pub fn enable_confirmed_realm_sales(&mut self) {
        self.clone_trigger.mode = TriggerMode::Realm { confirm_sales: true };
    }

    /// Drain vendor sales in transaction order. The host pairs each ID with the game's
    /// unique incarnation and keeps that pair across any retries.
    pub fn take_realm_soj_sales(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.clone_trigger.pending_sales)
    }

    /// Capture the transaction immediately after a single vendor command. A save which
    /// preserves an unrestored inventory cannot take part in realm accounting.
    pub fn realm_sale_snapshot(&mut self, peer: super::Peer) -> std::io::Result<super::LiveSave> {
        let save = self.save_state(peer);
        match &save.native_items {
            Some(Ok(_)) => Ok(save),
            Some(Err(error)) => Err(std::io::Error::other(error.clone())),
            None if save.carried.is_some() => Ok(save),
            None => Err(std::io::Error::other("missing seller inventory")),
        }
    }

    /// Apply notices in increasing realm sequence order, even across count resets. The host
    /// selects participating games and requests a walk only in eligible games. Consume notices
    /// received without live players so a later admission cannot replay a missed walk.
    /// Returns true if the count went to in-game players.
    pub fn apply_realm_soj_notice(&mut self, sequence: u64, count: u32, spawn: bool) -> bool {
        let trigger = &mut self.clone_trigger;
        if !matches!(trigger.mode, TriggerMode::Realm { .. }) || trigger.last_notice.is_some_and(|last| sequence <= last) {
            return false;
        }
        trigger.last_notice = Some(sequence);
        if !self.game.clients.iter().any(|client| client.connection_state == STATE_IN_GAME) {
            return false;
        }
        self.announce_soj_count(count, spawn && self.expansion);
        true
    }

    /// The game's Diablo Clone event, shared by every act of the game.
    pub(crate) fn diablo_clone(&self) -> Option<&DiabloClone> {
        self.acts.iter().flatten().next().map(|slot| &slot.world.population.diablo_clone)
    }

    /// The event state of the game (`Idle` without a loaded act).
    #[cfg(any(test, feature = "test-support"))]
    pub fn diablo_clone_state(&self) -> crate::diablo_clone::CloneState {
        self.diablo_clone().map_or(crate::diablo_clone::CloneState::Idle, DiabloClone::state)
    }

    /// Standalone announcements follow the vendor's success reply.
    pub(super) fn diablo_clone_on_sale(&mut self, t: &ItemTables, item: &Item) {
        let trigger = &mut self.clone_trigger;
        if trigger.mode != TriggerMode::Standalone || !is_stone_of_jordan(t, item) {
            return;
        }
        trigger.local_sold = trigger.local_sold.saturating_add(1);
        self.announce_soj_count(self.clone_trigger.local_sold, self.expansion);
    }

    fn announce_soj_count(&mut self, count: u32, spawn: bool) {
        let sold = EventMessage { message_type: EVENT_JORDAN_STONES, color: EVENT_COLOR, arg: count, ..EventMessage::default() };
        if let Err(halt) = broadcast_event_message(&mut self.game, &sold) {
            eprintln!("live world: the Stone of Jordan notice was not sent: {halt:?}");
        }
        if !spawn || !self.expansion || self.difficulty != HELL || !self.diablo_clone().is_some_and(DiabloClone::arm) {
            return;
        }
        let walks = EventMessage { message_type: EVENT_DIABLO_CLONE, color: EVENT_COLOR, ..EventMessage::default() };
        if let Err(halt) = broadcast_event_message(&mut self.game, &walks) {
            eprintln!("live world: the Diablo Clone notice was not sent: {halt:?}");
        }
    }
}
