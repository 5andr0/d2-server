//! Use one carried item on another. Identify activates the target, queues a stat refresh and plays
//! sound 6. Identified charms contribute on the next stat sync. Consume the scroll or decrement one
//! tome charge. Other spells act on the player through [`Loot::dispatch_item_spell`].

use super::belt_use::{BeltUse, Drinker, clear_cursor_flags, item_spell, set_spell_icon, spell};
use super::generate::{flag, mode, stat};
use super::ground::Loot;
use super::pickup::{Status, UNIT_ITEM, Update};
use super::serialize::action;
use super::tables::item_type;

/// Identification sound.
const SOUND_FREE_HOVER: u16 = 6;

/// Send a command with unit type and ID.
fn use_done(guid: u32) -> Vec<u8> {
    let mut p = vec![0x7C, UNIT_ITEM];
    p.extend_from_slice(&guid.to_le_bytes());
    p
}

impl Loot {
    /// Command 0x27 carries the target ID then the scroll ID. Invalid length or a flagged failure
    /// means bad parameters. Missing inventory items mean a bad target. Queue replies directly.
    pub(crate) fn use_item_on_item(&mut self, client: usize, drinker: &mut Drinker<'_>, packet: &[u8]) -> BeltUse {
        let mut out = BeltUse::default();
        out.status = Some(self.use_item_on_item_status(client, drinker, packet, &mut out));
        out
    }

    fn use_item_on_item_status(&mut self, client: usize, drinker: &mut Drinker<'_>, packet: &[u8], out: &mut BeltUse) -> Status {
        if packet.len() != 9 {
            return Status::BadParams;
        }
        let word = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("four bytes"));
        let (target, scroll) = (word(1), word(5));
        for guid in [target, scroll] {
            if !self.inventory(client).items.iter().any(|i| i.guid == guid) {
                return Status::BadTarget;
            }
        }
        let (result, bad) = self.use_on_item(client, drinker, target, scroll, out);
        if !result && bad { Status::BadParams } else { Status::Ok }
    }

    /// Return success and the bad-parameter flag.
    fn use_on_item(&mut self, client: usize, drinker: &mut Drinker<'_>, target: u32, scroll: u32, out: &mut BeltUse) -> (bool, bool) {
        let player_guid = drinker.guid;
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        let Some(si) = inventory.items.iter().position(|i| i.guid == scroll) else { return (false, true) };
        if target == scroll {
            clear_cursor_flags(&mut inventory.items, &mut out.packets);
            return (false, false);
        }
        let Some(ti) = inventory.items.iter().position(|i| i.guid == target) else { return (false, false) };
        let scroll_mode = inventory.items[si].mode;
        if scroll_mode == mode::BELT && !tables.is_a(inventory.items[si].class_id, item_type::SCROLL) {
            return (false, true);
        }
        // A trade or busy hand rejects the target without cancelling Identify.
        if drinker.trade_blocks_use || inventory.items.iter().any(|i| i.mode == mode::CURSOR) {
            return (false, false);
        }
        let is_book = inventory.items[si].item_type == item_type::BOOK;
        let target_mode = inventory.items[ti].mode;
        if target_mode != mode::CONTAINER && target_mode != mode::EQUIPMENT {
            if scroll_mode == mode::BELT {
                clear_cursor_flags(&mut inventory.items, &mut out.packets);
                self.consume_item_and_remove(client, si, &mut out.packets);
                return (false, false);
            }
            if scroll_mode == mode::CONTAINER {
                if !is_book {
                    return (false, false);
                }
                let book = &mut inventory.items[si];
                let quantity = (super::stack::current(book, stat::QUANTITY) - 1).max(0);
                book.set(stat::QUANTITY, quantity);
                out.packets.push(super::stack::update_item_stats(scroll, true, stat::QUANTITY, quantity as u32, 0));
                return (false, false);
            }
            return (false, true);
        }
        if is_book && super::stack::current(&inventory.items[si], stat::QUANTITY) <= 0 {
            clear_cursor_flags(&mut inventory.items, &mut out.packets);
            out.packets.push(use_done(scroll));
            return (false, false);
        }
        if !self.dispatch_on_item(client, drinker, si, ti, out) {
            return (true, false);
        }
        out.used = true;
        let inventory = self.inventory(client);
        let Some(si) = inventory.items.iter().position(|i| i.guid == scroll) else { return (true, false) };
        let cast_skill = super::stack::item_skill_id(tables, &inventory.items[si]);
        if scroll_mode == mode::BELT {
            if cast_skill != -1 {
                self.lower_cast_skill(client, player_guid, si, out);
                self.consume_item_and_remove(client, si, &mut out.packets);
            } else {
                out.packets.push(use_done(scroll));
            }
        } else if scroll_mode != mode::CONTAINER {
            return (false, true);
        } else if is_book {
            let quantity = super::stack::current(&inventory.items[si], stat::QUANTITY);
            if cast_skill == -1 || quantity <= 0 {
                self.consume_item(client, player_guid, si, &mut out.packets);
            } else {
                let book = &mut inventory.items[si];
                book.set(stat::QUANTITY, book.stat(stat::QUANTITY).wrapping_sub(1));
                let quantity = super::stack::current(book, stat::QUANTITY);
                out.packets.push(super::stack::update_item_stats(scroll, true, stat::QUANTITY, quantity as u32, 0));
                self.lower_cast_skill(client, player_guid, si, out);
                out.packets.push(use_done(scroll));
            }
        } else {
            if cast_skill != -1 {
                self.lower_cast_skill(client, player_guid, si, out);
            }
            self.consume_item(client, player_guid, si, &mut out.packets);
        }
        // Clear outstanding item spell cursors.
        clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
        (true, false)
    }

    /// Return true if the spell succeeded.
    fn dispatch_on_item(&mut self, client: usize, drinker: &mut Drinker<'_>, si: usize, ti: usize, out: &mut BeltUse) -> bool {
        let data = std::sync::Arc::clone(&self.data);
        let inventory = self.inventory(client);
        let scroll = inventory.items[si].guid;
        let Some((item_spell, skill, icon)) = item_spell(&data.tables, &inventory.items[si]) else { return false };
        let has_cursor = inventory.items[si].flags & flag::CURSOR != 0;
        if item_spell == spell::IDENTIFY && !has_cursor {
            // Start targeting with the cursor flag and 0x3F.
            inventory.items[si].flags |= flag::CURSOR;
            if let Some(icon) = icon {
                out.packets.push(set_spell_icon(scroll, icon, skill as u16));
            }
            return false;
        }
        if item_spell != spell::IDENTIFY {
            // Spells 2 through 11 skip initialization and ignore the target.
            return self.dispatch_item_spell(client, drinker, si, out) != 0;
        }
        inventory.items[si].flags |= flag::CURSOR;
        if self.identify_scroll_spell(client, ti) {
            return true;
        }
        clear_cursor_flags(&mut self.inventory(client).items, &mut out.packets);
        out.packets.push(use_done(scroll));
        false
    }

    /// Reject already identified targets before identifying the carried item.
    fn identify_scroll_spell(&mut self, client: usize, ti: usize) -> bool {
        let inventory = self.inventory(client);
        let item = &mut inventory.items[ti];
        if item.flags & flag::IDENTIFIED != 0 {
            return false;
        }
        // Mark identified, request reload, clear disabled and queue an inventory refresh and sound.
        item.flags |= flag::IDENTIFIED | flag::RELOAD;
        item.flags &= !flag::DISABLED;
        let guid = item.guid;
        inventory.upsert(guid, Update::UnitEx(action::UPDATE_STATS));
        inventory.set_owner_sound(SOUND_FREE_HOVER);
        true
    }
}
