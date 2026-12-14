//! Restore the realm owner's inventory into `item::Loot`. Send updates head first after 0x0B, 0x5F
//! and changed stats, before hotkeys (0x7B) and both selected skills (0x23). Clear the update list
//! before load returns.
//!
//! Stored and belt items use 0x9C actions 4 and 0x0E. Equipped items use 0x9D action 6 with the
//! player as owner.
//!
//! Verify every retained record before applying newly eligible runewords.
//! Otherwise keep the saved bytes and skip the inventory messages.

use std::sync::{Arc, Mutex};

use d2_save::{item_save::{ItemSaveTables, read_validated_player_items}, save_sections::CountedCharacterSections};
use d2_gs::d2gs_messages::ServerMessage;

use super::save_file::STAT_GOLD;
use crate::{
    item::ground::{Loot, LootData},
    seed::streams::FORCED_SEED_SENTINEL,
};

/// The owner's client on the item area; a realm admission hosts one player.
const CLIENT: usize = 0;

pub(crate) struct CarriedItems {
    data: Arc<LootData>,
    /// The checkpoint save reads the list through a shared admission.
    live: Mutex<Option<LiveList>>,
}

struct LiveList {
    loot: Loot,
    saved_list: Vec<u8>,
    saved_gold: i32,
}

impl CarriedItems {
    pub(crate) fn new(data: Arc<LootData>) -> Self {
        Self {
            data,
            live: Mutex::new(None),
        }
    }

    /// Restore the save's player list on a new item area and return the load's item
    /// messages. An empty result keeps the list on the saved bytes.
    pub(super) fn restore(
        &mut self,
        save: &[u8],
        sections: &CountedCharacterSections<'_>,
        tables: &ItemSaveTables,
        unit_id: u32,
        ladder: bool,
    ) -> Vec<ServerMessage> {
        *self.live.get_mut().unwrap_or_else(|poison| poison.into_inner()) = None;
        let Ok(items) = read_validated_player_items(save, sections.items_offset, tables) else {
            return Vec::new();
        };
        let saved_list = save[items.inventory.clone()].to_vec();
        let records: Vec<_> = items.records.into_iter().map(|record| record.item).collect();
        let saved_gold = sections
            .stats
            .iter()
            .rfind(|stat| stat.id == STAT_GOLD && stat.param as u16 == 0)
            .map_or(0, |stat| stat.value as i32);
        // Seed the item stream from the clock like the hosted game.
        let mut loot = Loot::new(Arc::clone(&self.data), FORCED_SEED_SENTINEL);
        let mut restored = loot.restore_carried(CLIENT, &records, saved_gold);
        let verified = loot.unported.is_empty() && loot.prepare_restored_player(CLIENT, &mut restored, &records, &saved_list, ladder, None);
        let messages = loot.updated_item_messages(CLIENT, unit_id);
        // Finishing the load clears transient inventory flags, including RELOAD.
        loot.end_frame();
        if !verified || !loot.unported.is_empty() {
            eprintln!(
                "realm item list kept as saved: {} records, {:?}",
                records.len(),
                loot.unported
            );
            return Vec::new();
        }
        *self.live.get_mut().unwrap_or_else(|poison| poison.into_inner()) = Some(LiveList {
            loot,
            saved_list,
            saved_gold,
        });
        messages
    }

    /// Return live items and gold for saving when they differ from the loaded save.
    pub(super) fn changed_list(&self) -> Option<(Vec<u8>, i32)> {
        let mut live = self.live.lock().unwrap_or_else(|poison| poison.into_inner());
        let live = live.as_mut()?;
        let list = live.loot.carried_item_list(CLIENT);
        let gold = live.loot.inventory(CLIENT).gold;
        (list != live.saved_list || gold != live.saved_gold).then_some((list, gold))
    }
}
