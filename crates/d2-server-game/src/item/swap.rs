//! Exchange equipped and alternate arm items. Save skill selections before moving equipment and
//! validate the incoming set after applying item stat changes.

use super::equip::body;
use super::generate::{PAGE_NONE, flag, mode};
use super::ground::Loot;
use super::skill_select::Hand;
use super::skill_use::can_use_skill;
use super::body::{FLAG_ADDED, FLAG_TAKEN, UPDATE_WEAPON_SWITCH};
use super::pickup::Status;
use crate::monster::ai::UnitId;
use crate::monster::live::State;
use crate::monster::unit_queue::QueuedMsg;

/// Source and destination slots for each move.
const SWAP_SLOTS: [(u8, u8); 4] =
    [(body::RIGHT_ARM, body::SWAP_RIGHT), (body::LEFT_ARM, body::SWAP_LEFT), (body::SWAP_RIGHT, body::RIGHT_ARM), (body::SWAP_LEFT, body::LEFT_ARM)];

impl Loot {
    /// Reject arm items outside equipped mode. Empty all occupied slots before placing their
    /// replacements.
    pub(crate) fn weapon_swap_items(&mut self, client: usize) -> Result<(), ()> {
        let found = self.take_weapon_set(client)?;
        self.put_weapon_set(client, found)
    }

    pub(crate) fn take_weapon_set(&mut self, client: usize) -> Result<[Option<u32>; 4], ()> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        // Reset fallback skills to Attack, clear the weapon ID and save the current selections.
        let saved = (inventory.hands.switch_left, inventory.hands.switch_right);
        inventory.hands.left_data = Hand::default();
        inventory.hands.right_data = Hand::default();
        inventory.weapon_guid = None;
        inventory.hands.switch_right = inventory.hands.right;
        inventory.hands.switch_left = inventory.hands.left;
        inventory.hands.pending_switch = Some(saved);
        let mut found = [None; 4];
        for (slot, &(source, _)) in SWAP_SLOTS.iter().enumerate() {
            // Reject an arm item in any other mode.
            if let Some(item) = inventory.items.iter().find(|i| i.body_loc == source && i.mode != mode::CURSOR && i.mode != mode::CONTAINER && i.mode != mode::BELT) {
                if item.mode != mode::EQUIPMENT {
                    return Err(());
                }
                found[slot] = Some(item.guid);
            }
        }
        // Carried equipment determines the updated stats.
        for (slot, guid) in found.iter().enumerate() {
            let Some(guid) = *guid else { continue };
            let index = inventory.items.iter().position(|i| i.guid == guid).ok_or(())?;
            if slot < 2 {
                let item = inventory.items[index].clone();
                inventory.swap_primary_weapon_on_removal(tables, &item);
            }
            let item = &mut inventory.items[index];
            // Temporarily vacate the slot.
            item.mode = mode::CURSOR;
            item.page = PAGE_NONE;
            item.flags |= flag::RELOAD;
            item.flags &= !flag::DISABLED;
            inventory.upsert(guid, UPDATE_WEAPON_SWITCH);
        }
        Ok(found)
    }

    pub(crate) fn put_weapon_set(&mut self, client: usize, found: [Option<u32>; 4]) -> Result<(), ()> {
        let data = std::sync::Arc::clone(&self.data);
        let tables = &data.tables;
        let inventory = self.inventory(client);
        for (slot, guid) in found.iter().enumerate() {
            let Some(guid) = *guid else { continue };
            let target = SWAP_SLOTS[slot].1;
            let index = inventory.items.iter().position(|i| i.guid == guid).ok_or(())?;
            let item = &mut inventory.items[index];
            item.place_on_body(target);
            item.flags |= flag::RELOAD;
            if target == body::RIGHT_ARM || target == body::LEFT_ARM {
                item.flags |= FLAG_ADDED;
                let placed = item.clone();
                super::stats::update_primary_weapon(tables, inventory, &placed);
            } else {
                item.flags |= FLAG_TAKEN;
            }
        }
        // Toggle the weapon set before sending 0x97.
        inventory.hands.weapon_swapped = !inventory.hands.weapon_swapped;
        inventory.direct.push(vec![0x97]);
        Ok(())
    }
}

/// After stat changes, restore the saved skills left hand first. Keep the current selection for
/// missing skills or failures 2 and 7. Send selections to the owner immediately and return both
/// hand messages for the unit update queue.
pub(crate) fn weapon_swap_skills(st: &mut State, player: UnitId) -> Vec<QueuedMsg> {
    let mut queued = Vec::new();
    let Some(client) = st.units.get(player as usize).and_then(|u| u.client) else { return queued };
    let guid = st.units[player as usize].guid;
    let Some(saved) = st.loot.as_mut().and_then(|l| l.inventories.iter_mut().find(|i| i.client == client)).and_then(|i| i.hands.pending_switch.take()) else {
        return queued;
    };
    for (left, wanted) in [(true, saved.0), (false, saved.1)] {
        let has = super::skill_select::skill_level(st, player, wanted.skill, wanted.owner).is_some();
        let usable = has && !matches!(can_use_skill(st, player, wanted), 2 | 7);
        let Some(loot) = st.loot.as_mut() else { return queued };
        let data = std::sync::Arc::clone(&loot.data);
        let inventory = loot.inventory(client);
        let hand = if usable {
            let mut unported = Vec::new();
            let mut select = Vec::new();
            inventory.server_select_skill(&data.skill_rules, guid, left, wanted.skill, wanted.owner, &mut select, &mut unported);
            inventory.direct.extend(select);
            loot.unported.extend(unported);
            wanted
        } else if left {
            inventory.hands.left
        } else {
            inventory.hands.right
        };
        queued.push(QueuedMsg::SetSkill { left, skill: hand.skill, owner: hand.owner });
    }
    queued
}

/// Command 0x60 requires one byte and expansion rules. Skip swaps while using a skill or dying.
/// Return `None` to proceed.
pub(crate) fn weapon_swap_status(packet: &[u8], expansion: bool, busy: bool, dead: bool) -> Option<Status> {
    if packet.len() != 1 || !expansion {
        return Some(Status::BadParams);
    }
    if busy || dead {
        return Some(Status::Ok);
    }
    None
}
